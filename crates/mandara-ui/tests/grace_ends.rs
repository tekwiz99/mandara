#![cfg(target_os = "linux")]
//! An explicit lock request ends the grace period of a locker that is already
//! running, through the shell's public entry point. On its own: it needs a
//! runtime folder and an environment without a compositor.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(10);

#[test]
fn explicit_request_ends_the_grace() {
    let runtime = tempfile::tempdir().unwrap();
    // SAFETY: the only test of this binary, so no other thread reads the
    // environment meanwhile (libtest runs it on a thread of its own). Nothing
    // here may reach the desktop the tests run on.
    unsafe {
        for (name, _) in std::env::vars_os().filter(|(name, _)| name != "PATH" && name != "LD_LIBRARY_PATH") {
            std::env::remove_var(name);
        }
        std::env::set_var("XDG_RUNTIME_DIR", runtime.path());
    }
    assert_eq!(mandara_compositor::detect(), None);
    let marker = mandara_ui::lock::locked_marker();
    assert!(marker.starts_with(runtime.path()));
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();

    // Stands in for a running `mandara lock`: told by its command line.
    std::fs::write(runtime.path().join("lock"), "read _\n").unwrap();
    let mut locker = Command::new("sh").arg("lock").current_dir(runtime.path()).stdin(Stdio::piped()).spawn().unwrap();
    std::fs::write(&marker, locker.id().to_string()).unwrap();
    let cmdline = format!("/proc/{}/cmdline", locker.id());
    let started = Instant::now();
    while !std::fs::read(&cmdline).is_ok_and(|raw| raw.ends_with(b"\0lock\0")) {
        assert!(started.elapsed() < DEADLINE, "the stand-in did not start");
        std::thread::yield_now();
    }

    let permit = marker.with_file_name("lock-grace");
    std::fs::write(&permit, "").unwrap();
    assert_eq!(mandara_ui::lock::lock_with_grace(Some(Duration::from_secs(30))), Ok(false));
    assert!(permit.exists(), "another automatic lock leaves it");
    assert_eq!(mandara_ui::lock::lock_now(), Ok(false));
    let ended = !permit.exists();
    locker.kill().unwrap();
    locker.wait().unwrap();
    assert!(ended);
}
