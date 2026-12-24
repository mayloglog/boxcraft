//! Thin adapters to system-supplied management and console APIs.
use super::Status;
use std::process::{Command, Stdio};

#[cfg(target_os = "windows")]
const BACKEND: &str = "Hyper-V";
#[cfg(target_os = "macos")]
const BACKEND: &str = "Virtualization.framework";

#[cfg(target_os = "windows")]
pub(crate) fn powershell(script: &str) -> Result<Command, String> {
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot is unavailable")?;
    let mut command = Command::new(PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW for the management process
    command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script]);
    Ok(command)
}

#[cfg(target_os = "windows")]
pub fn command(action: &str) -> Result<Command, String> {
    let mut command = powershell(include_str!("../native/hyper-v.ps1"))?;
    command.env("BOXCRAFT_ACTION", action);
    Ok(command)
}

/// Both system tools need elevation. Start them through the shell so Windows asks for consent.
#[cfg(target_os = "windows")]
pub fn open_hypervisor_setup(reason: &str) -> Result<(), String> {
    let script = if reason.contains("Hyper-V Administrators") {
        "Start-Process lusrmgr.msc -Verb RunAs"
    } else {
        "Start-Process optionalfeatures"
    };
    let status = powershell(script)?.status().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("The Windows tool did not open. Open it from the Start menu instead.".into())
    }
}

#[cfg(target_os = "macos")]
pub fn command(action: &str) -> Result<Command, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let Some(path) = helper_for(&exe) else {
        return Err("Apple VM helper missing beside BoxCraft. Reinstall BoxCraft, or rebuild it with the Xcode command line tools installed.".into());
    };
    let mut command = Command::new(path);
    command.arg(action);
    Ok(command)
}

/// The helper beside `exe`. A Cargo test binary is not beside the executables: it sits in `deps`, or
/// with a newer Cargo under `build/<package>/<hash>/out`, so from one of those folders the helper is
/// also taken from the profile folder that holds it, where the build puts it.
#[cfg(target_os = "macos")]
fn helper_for(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let beside = exe.with_file_name("boxcraft-vz");
    if beside.is_file() {
        return Some(beside);
    }
    exe.ancestors()
        .skip(1)
        .filter(|folder| folder.file_name().is_some_and(|name| name == "deps" || name == "build"))
        .filter_map(|folder| Some(folder.parent()?.join("boxcraft-vz")))
        .find(|helper| helper.is_file())
}

#[cfg(target_os = "macos")]
#[test]
fn the_helper_is_found_beside_an_executable_and_from_a_test_binary_in_either_cargo_layout() {
    let target = tempfile::tempdir().unwrap();
    let profile = target.path().join("debug");
    let installed = target.path().join("BoxCraft.app/Contents/MacOS");
    let nested = profile.join("build/boxcraft-host/0123abcd/out");
    for folder in [&installed, &nested, &profile.join("deps")] {
        std::fs::create_dir_all(folder).unwrap();
    }
    // Nothing built yet: no place may be reported.
    assert_eq!(helper_for(&nested.join("it-0123abcd")), None);
    std::fs::write(profile.join("boxcraft-vz"), b"").unwrap();
    let helper = Some(profile.join("boxcraft-vz"));
    assert_eq!(helper_for(&profile.join("boxcraft-cli")), helper);
    assert_eq!(helper_for(&profile.join("deps/it-0123abcd")), helper);
    assert_eq!(helper_for(&nested.join("it-0123abcd")), helper);
    // An installed copy takes only the helper beside it, and that one wins over any other.
    assert_eq!(helper_for(&installed.join("boxcraft")), None);
    std::fs::write(nested.join("boxcraft-vz"), b"").unwrap();
    assert_eq!(helper_for(&nested.join("it-0123abcd")), Some(nested.join("boxcraft-vz")));
}

fn run(action: &str) -> Result<(), String> {
    let output = command(action)?.stdin(Stdio::null()).output().map_err(|e| format!("Cannot run {BACKEND} ({e})"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(reason(&output.stderr))
}

/// Decode a helper's output as UTF-8, falling back to Windows' ANSI code page (GBK on Chinese
/// Windows) when PowerShell wrote a localized error in the system encoding.
#[cfg(target_os = "windows")]
pub(crate) fn decode_output(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => encoding_rs::GBK.decode(bytes).0.into_owned(),
    }
}

/// What the helper said on its first line, such as a missing virtualization entitlement.
fn reason(stderr: &[u8]) -> String {
    #[cfg(target_os = "windows")]
    let detail = decode_output(stderr);
    #[cfg(not(target_os = "windows"))]
    let detail = String::from_utf8_lossy(stderr);
    let reason = detail.lines().find(|s| !s.trim().is_empty()).unwrap_or("Host check failed");
    format!("{BACKEND} · {}", reason.chars().take(220).collect::<String>())
}

#[test]
fn a_failed_probe_reports_the_helpers_first_line_and_is_never_ready() {
    let entitlement = "\nInvalid virtual machine configuration. The process doesn’t have the entitlement.\nmore";
    assert_eq!(
        reason(entitlement.as_bytes()),
        format!("{BACKEND} · Invalid virtual machine configuration. The process doesn’t have the entitlement.")
    );
    assert_eq!(reason(b""), format!("{BACKEND} · Host check failed"));
    assert_eq!(reason("é".repeat(300).as_bytes()).chars().count(), BACKEND.len() + 3 + 220);
    // Without the helper beside this test binary the probe must say so, not report a ready engine.
    #[cfg(target_os = "macos")]
    if command("probe").is_err() {
        assert!(matches!(probe().1, Status::Unavailable { .. }));
    }
}

pub fn probe() -> (&'static str, Status) {
    let status = match run("probe") {
        Ok(()) => Status::NativeReady,
        Err(reason) => Status::Unavailable { reason },
    };
    (BACKEND, status)
}

pub fn check_vm_creation() -> Result<(), String> {
    run("check")
}
