//! The Windows side of the QEMU engine: whether the Windows Hypervisor Platform runs, where QEMU is,
//! session folders only this user can open, and a job object that ends QEMU with its owner.
//! The workspace forbids unsafe code, so system calls go through PowerShell, QEMU or a safe crate.
use boxcraft_model::tools::{Found, Origin, Tool, find};
use std::{
    io::{self, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};
// Only QEMU's session folders and job objects use these, and Windows on Arm has no QEMU path yet.
#[cfg(qemu_host)]
use std::{os::windows::io::AsRawHandle, process::Child};

const QEMU: &str = "qemu-system-x86_64.exe";
/// QEMU is a console program. Without this flag Windows would open a console window for it.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The desktop matches this sentence to offer the steps that turn the feature on.
pub const WHPX_OFF: &str =
    "Windows Hypervisor Platform is not turned on. Turn on the Windows Hypervisor Platform feature, then restart.";

/// QEMU for Windows: the copy bundled with BoxCraft first, then the standard installation, which its
/// installer does not put on `PATH`, then `PATH`. `--emulate-with` names another one directly.
pub fn qemu() -> Result<Found, String> {
    let found = find(Tool::QemuX86_64);
    let bundled = found.clone().filter(|found| found.origin == Origin::Bundled);
    let installed = std::env::var_os("ProgramFiles").map(|dir| Path::new(&dir).join("qemu").join(QEMU));
    let installed = installed.filter(|path| path.is_file()).map(|path| Found { path, origin: Origin::System });
    bundled.or(installed).or(found).ok_or_else(|| {
        "QEMU for Windows was not found. Install it from qemu.org into C:\\Program Files\\qemu, then reopen BoxCraft."
            .into()
    })
}

/// The QEMU that runs guests with the Windows Hypervisor Platform, or why guests use Hyper-V instead.
/// The answer is kept for the life of this process: changing it needs a Windows restart anyway.
pub fn ready() -> Result<PathBuf, String> {
    static WHPX: OnceLock<Result<(), String>> = OnceLock::new();
    let qemu = qemu()?.path;
    WHPX.get_or_init(|| whpx(&qemu)).clone()?;
    Ok(qemu)
}

/// Whether QEMU can open a Windows Hypervisor Platform partition, found by asking it to. QEMU sets up the
/// accelerator before it loads the firmware, so a firmware file that does not exist ends it right after.
/// The feature's library only exists when the feature is on.
fn whpx(qemu: &Path) -> Result<(), String> {
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot is unavailable")?;
    if !Path::new(&root).join(r"System32\WinHvPlatform.dll").is_file() {
        return Err(WHPX_OFF.into());
    }
    let mut child = Command::new(qemu)
        .args(["-accel", "whpx", "-machine", "pc", "-m", "16", "-nodefaults", "-no-user-config"])
        .args(["-display", "none", "-monitor", "none", "-bios", "boxcraft-whpx-check.missing"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot run QEMU ({e})"))?;
    let until = Instant::now() + Duration::from_secs(20);
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if Instant::now() > until {
            let _ = child.kill();
            return Err("QEMU did not answer while checking the Windows Hypervisor Platform.".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut error = String::new();
    let _ = child.stderr.take().map(|mut stderr| stderr.read_to_string(&mut error));
    whpx_answer(&error)
}

fn whpx_answer(error: &str) -> Result<(), String> {
    if error.contains("boxcraft-whpx-check.missing") {
        return Ok(());
    }
    let line = error.lines().find(|line| line.contains("WHPX") || line.contains("whpx")).or(error.lines().next());
    Err(format!(
        "QEMU cannot use the Windows Hypervisor Platform ({}). Restart Windows, and check that virtualization is on in the computer's firmware settings.",
        line.unwrap_or("no message").trim()
    ))
}

#[test]
fn only_reaching_the_firmware_proves_the_accelerator_works() {
    let reached = "qemu-system-x86_64.exe: -accel whpx: warning: WHPX: Failed to enable nested virtualization\nqemu: could not load PC BIOS 'boxcraft-whpx-check.missing'\n";
    assert_eq!(whpx_answer(reached), Ok(()));
    let refused = whpx_answer(
        "WHPX: No accelerator found, hr=80370102\nqemu-system-x86_64.exe: failed to initialize whpx: No space left on device\n",
    );
    assert!(refused.unwrap_err().contains("No accelerator found"));
    assert!(whpx_answer("").is_err());
}

/// The UEFI code QEMU for Windows ships. It has no variables template, so a live session's variables
/// stay in the guest's memory.
#[cfg(qemu_host)]
pub fn uefi_code(qemu: &Path) -> Result<PathBuf, String> {
    let installed = qemu.with_file_name("share").join("edk2-x86_64-code.fd");
    let bundled = boxcraft_model::tools::bundle_share().map(|share| share.join("edk2-x86_64-code.fd"));
    bundled.into_iter().chain([installed.clone()]).find(|code| code.is_file()).ok_or_else(|| {
        format!(
            "UEFI guests need {}, which QEMU for Windows installs. Reinstall QEMU, or choose BIOS.",
            installed.display()
        )
    })
}

// .NET creates the folder with its access list in one call. The path comes in an environment variable.
// Only .NET calls: a cmdlet module can fail to load when PSModulePath names PowerShell 7's modules.
const PRIVATE: &str = r#"$ErrorActionPreference = 'Stop'
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
if (-not [IO.Directory]::Exists($env:BOXCRAFT_DIR)) {
    $acl = New-Object Security.AccessControl.DirectorySecurity
    $acl.SetSecurityDescriptorSddlForm("D:P(A;OICI;FA;;;$sid)")
    $null = [IO.Directory]::CreateDirectory($env:BOXCRAFT_DIR, $acl)
}
# Rules by SID: SDDL would name a built-in account by an alias such as LA instead.
$acl = (New-Object IO.DirectoryInfo $env:BOXCRAFT_DIR).GetAccessControl('Access')
$sid
$acl.AreAccessRulesProtected
foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
    "$($rule.AccessControlType) $($rule.IdentityReference.Value)"
}"#;

/// The script's answer: this user's SID, whether the list ignores inherited entries, then one line per
/// entry. Allowed: a protected list whose every entry allows only this user. What QEMU creates inherits it.
fn only(answer: &str) -> bool {
    let mut lines = answer.lines().map(str::trim).filter(|line| !line.is_empty());
    let (Some(sid), Some(protected)) = (lines.next(), lines.next()) else { return false };
    let rules: Vec<_> = lines.collect();
    sid.starts_with("S-1-")
        && protected == "True"
        && !rules.is_empty()
        && rules.iter().all(|rule| *rule == format!("Allow {sid}"))
}

/// Make `path` a folder only this user can open, or check that an existing one is. QEMU's sockets go here:
/// Windows lets a process connect to a socket only with write access to its file.
pub fn private_dir(path: &Path) -> io::Result<()> {
    let output = crate::platform::powershell(PRIVATE)
        .map_err(io::Error::other)?
        .env("BOXCRAFT_DIR", path)
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        let error = crate::platform::decode_output(&output.stderr);
        let line = error.lines().find(|line| !line.trim().is_empty()).unwrap_or("PowerShell failed").trim();
        return Err(io::Error::other(format!("Cannot make the private folder {} ({line})", path.display())));
    }
    let private = only(&String::from_utf8_lossy(&output.stdout));
    let md = path.symlink_metadata()?;
    if !private || !md.is_dir() || md.file_type().is_symlink() {
        return Err(io::Error::other(format!(
            "{} is open to other accounts. Remove it, then try again.",
            path.display()
        )));
    }
    Ok(())
}

/// A new private folder in this user's temporary folder, removed with this value.
#[cfg(qemu_host)]
pub struct TempDir(PathBuf);
#[cfg(qemu_host)]
impl TempDir {
    pub fn new() -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("boxcraft-{}", boxcraft_model::MachineId::new_v4().simple()));
        private_dir(&path)?;
        Ok(Self(path))
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}
#[cfg(qemu_host)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Put `child` in a job that Windows ends, with QEMU, when its last handle closes: when the returned
/// value is dropped, or when this process exits in any way. So QEMU never outlives its owner.
#[cfg(qemu_host)]
pub fn job(child: &Child) -> io::Result<win32job::Job> {
    let mut limits = win32job::ExtendedLimitInfo::new();
    limits.limit_kill_on_job_close();
    let job = win32job::Job::create_with_limit_info(&limits).map_err(io::Error::other)?;
    job.assign_process(child.as_raw_handle() as isize).map_err(io::Error::other)?;
    Ok(job)
}

#[test]
fn a_session_folder_lets_in_only_this_user() {
    let me = "S-1-5-21-1-2-3-1001";
    assert!(only(&format!("{me}\r\nTrue\r\nAllow {me}\r\n")));
    assert!(only(&format!("{me}\nTrue\nAllow {me}\nAllow {me}\n")));
    // Inherited entries, other accounts, a denial and an empty list are all refused.
    assert!(!only(&format!("{me}\nFalse\nAllow {me}\n")));
    assert!(!only(&format!("{me}\nTrue\nAllow {me}\nAllow S-1-5-32-545\n")));
    assert!(!only(&format!("{me}\nTrue\nDeny {me}\n")));
    assert!(!only(&format!("{me}\nTrue\n")));
    assert!(!only(""));
    // A folder that inherits the temporary folder's list is refused, and nothing is changed.
    let open = std::env::temp_dir().join(format!("boxcraft-open-{}", std::process::id()));
    std::fs::create_dir(&open).unwrap();
    assert!(private_dir(&open).is_err());
    std::fs::remove_dir(&open).unwrap();
}

#[cfg(qemu_host)]
#[test]
fn a_session_folder_is_private_and_removed_with_its_value() {
    let dir = TempDir::new().unwrap();
    assert!(private_dir(dir.path()).is_ok());
    let path = dir.path().to_owned();
    drop(dir);
    assert!(!path.exists());
}

#[cfg(qemu_host)]
#[test]
fn a_job_ends_its_process_when_dropped() {
    let mut child = Command::new("cmd").args(["/c", "ping -n 30 127.0.0.1 >nul"]).spawn().unwrap();
    let job = job(&child).unwrap();
    assert!(child.try_wait().unwrap().is_none());
    drop(job);
    let until = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < until, "the process outlived its job");
        std::thread::sleep(Duration::from_millis(20));
    }
}
