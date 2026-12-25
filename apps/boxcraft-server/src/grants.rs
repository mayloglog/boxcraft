//! Scoped, expiring, revocable access grants and host identity fingerprint for `boxcraft-server`.
//!
//! Raw bearer tokens are generated with OS entropy, returned once on creation, and never written to
//! disk; only their SHA-256 digests are stored in the private grants file. Every authenticated
//! request checks the store fresh so newly created or revoked grants take effect immediately
//! without restarting `boxcraft-server web`.
use boxcraft_engine::MachineId;
use boxcraft_provider::Permissions;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub const HOST_FINGERPRINT_HEADER: &str = "X-BoxCraft-Host-Fingerprint";
pub const DEFAULT_TTL_SECONDS: u64 = 3600;
pub const MIN_TTL_SECONDS: u64 = 60;
pub const MAX_TTL_SECONDS: u64 = 30 * 24 * 3600;

const STORE_VERSION: u32 = 1;
const MAX_STORE_BYTES: u64 = 256 * 1024;
const MAX_GRANTS: usize = 256;
const MAX_LABEL_LEN: usize = 80;

pub type Failure = Box<dyn std::error::Error>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantStore {
    version: u32,
    host_fingerprint: String,
    #[serde(default)]
    grants: Vec<GrantRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantRecord {
    id: String,
    label: String,
    token_sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    machines: Vec<MachineId>,
    #[serde(default)]
    power: bool,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    input: bool,
    created_at: u64,
    expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoked_at: Option<u64>,
}

pub struct CreateSpec {
    pub label: String,
    pub machines: Vec<MachineId>,
    pub power: bool,
    pub preview: bool,
    pub input: bool,
    pub ttl_seconds: u64,
}

/// Returned once when a grant is issued. The raw `token` is never stored or listed again.
#[derive(Debug, Serialize)]
pub struct IssuedGrant {
    pub id: String,
    pub label: String,
    pub token: String,
    pub host_fingerprint: String,
    pub machines: Vec<MachineId>,
    pub power: bool,
    pub preview: bool,
    pub input: bool,
    pub created_at: u64,
    pub expires_at: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GrantSummary {
    pub id: String,
    pub label: String,
    pub machines: Vec<MachineId>,
    pub power: bool,
    pub preview: bool,
    pub input: bool,
    pub created_at: u64,
    pub expires_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
    pub expired: bool,
    pub active: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GrantListing {
    pub host_fingerprint: String,
    pub grants: Vec<GrantSummary>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RevokeOutcome {
    pub host_fingerprint: String,
    pub revoked_ids: Vec<String>,
}

pub struct AuthorizedGrant {
    pub permissions: Permissions,
    pub host_fingerprint: String,
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn random_hex(bytes_len: usize) -> Result<Zeroizing<String>, Failure> {
    let mut raw = Zeroizing::new(vec![0u8; bytes_len]);
    getrandom::fill(&mut raw).map_err(|error| format!("No random source for credentials: {error}"))?;
    Ok(Zeroizing::new(hex_encode(&raw)))
}

fn sha256_hex(input: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    hex_encode(&hasher.finalize())
}

fn is_lower_hex_64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_fingerprint(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(is_lower_hex_64)
}

fn validate_label(raw: &str) -> Result<String, Failure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_LABEL_LEN || !trimmed.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return Err("Grant label must be 1 to 80 printable ASCII characters.".into());
    }
    Ok(trimmed.to_owned())
}

fn validate_store(store: &GrantStore) -> Result<(), Failure> {
    if store.version != STORE_VERSION {
        return Err(format!("Unsupported grants store version {}", store.version).into());
    }
    if !valid_fingerprint(&store.host_fingerprint) {
        return Err("Grants store has an invalid host_fingerprint.".into());
    }
    if store.grants.len() > MAX_GRANTS {
        return Err(format!("Grants store exceeds maximum of {MAX_GRANTS} entries.").into());
    }
    let mut seen = BTreeSet::new();
    for grant in &store.grants {
        if grant.id.is_empty() || !seen.insert(&grant.id) {
            return Err("Grants store contains an empty or duplicate grant ID.".into());
        }
        if !is_lower_hex_64(&grant.token_sha256) {
            return Err("Grants store contains an invalid token digest.".into());
        }
    }
    Ok(())
}

fn check_private_regular_file(path: &Path) -> Result<(), Failure> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("The grants file must be a regular file, not a symlink or directory.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err("The grants file must be readable only by you (chmod 600).".into());
        }
    }
    Ok(())
}

fn load_store(path: &Path) -> Result<GrantStore, Failure> {
    check_private_regular_file(path)?;
    let file = File::open(path)?;
    let mut buf = Vec::new();
    file.take(MAX_STORE_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_STORE_BYTES {
        return Err("The grants file exceeds the 256 KiB size limit.".into());
    }
    let store: GrantStore = serde_json::from_slice(&buf)?;
    validate_store(&store)?;
    Ok(store)
}

fn save_store(path: &Path, store: &GrantStore) -> Result<(), Failure> {
    validate_store(store)?;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("Refusing to write grants store over a symlink or non-file.".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err("The grants file must be readable only by you (chmod 600).".into());
            }
        }
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let suffix = random_hex(8)?;
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("grants");
    let temp = parent.join(format!(".{file_name}.{}.tmp", *suffix));

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    let mut bytes = serde_json::to_vec_pretty(store)?;
    bytes.push(b'\n');

    let mut file = options.open(&temp)?;
    let write_res = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    Ok(())
}

fn new_store() -> Result<GrantStore, Failure> {
    let secret = random_hex(32)?;
    let host_fingerprint = format!("sha256:{}", sha256_hex(secret.as_bytes()));
    Ok(GrantStore { version: STORE_VERSION, host_fingerprint, grants: Vec::new() })
}

/// Ensure a grants file exists (creating an empty store with a fresh host fingerprint if absent)
/// and return the stable `sha256:...` host fingerprint.
pub fn ensure_initialized(path: &Path) -> Result<String, Failure> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(load_store(path)?.host_fingerprint),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let store = new_store()?;
            save_store(path, &store)?;
            Ok(store.host_fingerprint)
        }
        Err(error) => Err(error.into()),
    }
}

/// Read the stable host fingerprint from an existing grants store without modifying it.
pub fn read_fingerprint(path: &Path) -> Result<String, Failure> {
    Ok(load_store(path)?.host_fingerprint)
}

/// Issue a new scoped, expiring bearer grant and persist only its SHA-256 digest.
pub fn create_grant(path: &Path, spec: CreateSpec) -> Result<IssuedGrant, Failure> {
    create_grant_at(path, spec, now_unix())
}

fn create_grant_at(path: &Path, spec: CreateSpec, now: u64) -> Result<IssuedGrant, Failure> {
    let label = validate_label(&spec.label)?;
    if !(MIN_TTL_SECONDS..=MAX_TTL_SECONDS).contains(&spec.ttl_seconds) {
        return Err(format!(
            "Grant TTL must be between {MIN_TTL_SECONDS} seconds and {MAX_TTL_SECONDS} seconds (30 days)."
        )
        .into());
    }
    let mut store = match fs::symlink_metadata(path) {
        Ok(_) => load_store(path)?,
        Err(error) if error.kind() == ErrorKind::NotFound => new_store()?,
        Err(error) => return Err(error.into()),
    };
    if store.grants.len() >= MAX_GRANTS {
        return Err(format!("Grants store has reached its {MAX_GRANTS}-grant limit.").into());
    }
    let id = format!("gr_{}", *random_hex(12)?);
    let token = Zeroizing::new(format!("bcg_{}", *random_hex(32)?));
    let token_sha256 = sha256_hex(token.as_bytes());
    let machines: Vec<MachineId> = spec.machines.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
    let expires_at = now.saturating_add(spec.ttl_seconds);
    store.grants.push(GrantRecord {
        id: id.clone(),
        label: label.clone(),
        token_sha256,
        machines: machines.clone(),
        power: spec.power,
        preview: spec.preview,
        input: spec.input,
        created_at: now,
        expires_at,
        revoked_at: None,
    });
    save_store(path, &store)?;
    Ok(IssuedGrant {
        id,
        label,
        token: (*token).clone(),
        host_fingerprint: store.host_fingerprint,
        machines,
        power: spec.power,
        preview: spec.preview,
        input: spec.input,
        created_at: now,
        expires_at,
    })
}

/// List grant metadata without ever exposing tokens or token hashes.
pub fn list_grants(path: &Path) -> Result<GrantListing, Failure> {
    list_grants_at(path, now_unix())
}

fn list_grants_at(path: &Path, now: u64) -> Result<GrantListing, Failure> {
    let store = load_store(path)?;
    let grants = store
        .grants
        .into_iter()
        .map(|record| {
            let expired = now >= record.expires_at;
            let active = record.revoked_at.is_none() && !expired;
            GrantSummary {
                id: record.id,
                label: record.label,
                machines: record.machines,
                power: record.power,
                preview: record.preview,
                input: record.input,
                created_at: record.created_at,
                expires_at: record.expires_at,
                revoked_at: record.revoked_at,
                expired,
                active,
            }
        })
        .collect();
    Ok(GrantListing { host_fingerprint: store.host_fingerprint, grants })
}

/// Revoke one grant by ID or all active grants immediately.
pub fn revoke_grant(path: &Path, id: Option<&str>, all: bool) -> Result<RevokeOutcome, Failure> {
    revoke_grant_at(path, id, all, now_unix())
}

fn revoke_grant_at(path: &Path, id: Option<&str>, all: bool, now: u64) -> Result<RevokeOutcome, Failure> {
    let mut store = load_store(path)?;
    let mut revoked_ids = Vec::new();
    if all {
        for record in &mut store.grants {
            if record.revoked_at.is_none() {
                record.revoked_at = Some(now);
                revoked_ids.push(record.id.clone());
            }
        }
    } else if let Some(target) = id {
        let Some(record) = store.grants.iter_mut().find(|g| g.id == target) else {
            return Err(format!("No grant with ID {target:?} found.").into());
        };
        if record.revoked_at.is_none() {
            record.revoked_at = Some(now);
        }
        revoked_ids.push(record.id.clone());
    } else {
        return Err("Pass --id GRANT_ID or --all to revoke grants.".into());
    }
    save_store(path, &store)?;
    Ok(RevokeOutcome { host_fingerprint: store.host_fingerprint, revoked_ids })
}

/// Authenticate a bearer token against the live grants store using constant-time digest comparison.
/// Effective permissions are intersected with the server's ceiling flags so no grant can escalate
/// beyond what the server operator enabled.
pub fn authenticate(
    path: &Path,
    bearer: &[u8],
    ceiling: &Permissions,
    now: u64,
) -> Result<Option<AuthorizedGrant>, Failure> {
    let store = load_store(path)?;
    let presented = sha256_hex(bearer);
    let mut matched: Option<&GrantRecord> = None;
    for record in &store.grants {
        if bool::from(presented.as_bytes().ct_eq(record.token_sha256.as_bytes())) {
            matched = Some(record);
        }
    }
    let Some(record) = matched else {
        return Ok(None);
    };
    if record.revoked_at.is_some() || now >= record.expires_at {
        return Ok(None);
    }
    let machines = if record.machines.is_empty() { None } else { Some(record.machines.iter().copied().collect()) };
    Ok(Some(AuthorizedGrant {
        permissions: Permissions {
            power: ceiling.power && record.power,
            preview: ceiling.preview && record.preview,
            input: ceiling.input && record.input,
            machines,
        },
        host_fingerprint: store.host_fingerprint,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_lifecycle_enforces_hashing_scoping_ceiling_expiry_and_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grants.json");
        let vm_a = MachineId::new_v4();
        let vm_b = MachineId::new_v4();

        let fp = ensure_initialized(&path).unwrap();
        assert!(valid_fingerprint(&fp));
        assert_eq!(read_fingerprint(&path).unwrap(), fp);

        let issued = create_grant_at(
            &path,
            CreateSpec {
                label: "Browser console".into(),
                machines: vec![vm_a, vm_a],
                power: true,
                preview: true,
                input: true,
                ttl_seconds: 600,
            },
            1_000,
        )
        .unwrap();
        assert_eq!(issued.host_fingerprint, fp);
        assert_eq!(issued.machines, vec![vm_a]);
        assert!(issued.token.starts_with("bcg_"));

        // Raw bearer token must never appear on disk.
        let raw_on_disk = fs::read_to_string(&path).unwrap();
        assert!(!raw_on_disk.contains(&issued.token));

        // Server ceiling intersects grant permissions (input=false on server blocks input even if granted).
        let ceiling = Permissions { power: true, preview: true, input: false, machines: None };
        let auth = authenticate(&path, issued.token.as_bytes(), &ceiling, 1_599).unwrap().unwrap();
        assert_eq!(auth.host_fingerprint, fp);
        assert!(auth.permissions.power);
        assert!(auth.permissions.preview);
        assert!(!auth.permissions.input);
        assert!(auth.permissions.allows_machine(vm_a));
        assert!(!auth.permissions.allows_machine(vm_b));

        // Expiration rejects at and after expires_at.
        assert!(authenticate(&path, issued.token.as_bytes(), &ceiling, 1_600).unwrap().is_none());

        // Listing never exposes token or hash and reports active/expired accurately.
        let active_list = list_grants_at(&path, 1_100).unwrap();
        assert_eq!(active_list.grants.len(), 1);
        assert!(active_list.grants[0].active);
        assert!(!active_list.grants[0].expired);
        assert!(!serde_json::to_string(&active_list).unwrap().contains(&issued.token));

        // Immediate revocation rejects even before expires_at.
        let revoked = revoke_grant_at(&path, Some(&issued.id), false, 1_200).unwrap();
        assert_eq!(revoked.revoked_ids, vec![issued.id.clone()]);
        assert!(authenticate(&path, issued.token.as_bytes(), &ceiling, 1_201).unwrap().is_none());
        assert!(!list_grants_at(&path, 1_201).unwrap().grants[0].active);

        // TTL bounds and bad labels are refused.
        assert!(
            create_grant_at(
                &path,
                CreateSpec {
                    label: "Short".into(),
                    machines: Vec::new(),
                    power: false,
                    preview: false,
                    input: false,
                    ttl_seconds: 10,
                },
                1_200
            )
            .is_err()
        );
        assert!(
            create_grant_at(
                &path,
                CreateSpec {
                    label: "bad\nlabel".into(),
                    machines: Vec::new(),
                    power: false,
                    preview: false,
                    input: false,
                    ttl_seconds: 600,
                },
                1_200
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_group_or_world_readable_grants_files() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        ensure_initialized(&real).unwrap();

        let link = dir.path().join("link.json");
        symlink(&real, &link).unwrap();
        assert!(read_fingerprint(&link).is_err());

        fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_fingerprint(&real).is_err());
    }
}
