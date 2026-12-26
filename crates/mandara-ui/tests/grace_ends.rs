#![cfg(target_os = "linux")]
//! An explicit lock request ends the grace period of a locker that is already
//! running, through the shell's public entry point. On its own: it needs a
//! runtime folder and an environment without a compositor.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(10);
/// How often the test looks for what the shell's threads announced.
const POLL: Duration = Duration::from_millis(10);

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

    // Stands in for a running `mandara lock`, told by its command line: `cat`
    // waits on a FIFO called `lock` until it is killed. No script runs.
    let fifo = std::ffi::CString::new(runtime.path().join("lock").into_os_string().into_encoded_bytes()).unwrap();
    // SAFETY: mkfifo(3) on a NUL-terminated path that lives through the call.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let mut locker = Command::new("cat").arg("lock").current_dir(runtime.path()).stdin(Stdio::null()).spawn().unwrap();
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
    assert!(!permit.exists());

    // Too late: it claimed its grace and is unlocking. It is watched, the
    // session doesn't count as locked any more, and the request outlives a
    // restart of the shell. Its marker is gone already: the claim names it.
    std::fs::write(marker.with_file_name("lock-grace.claimed"), locker.id().to_string()).unwrap();
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(mandara_ui::lock::lock_now(), Ok(true));
    assert!(marker.with_file_name("relock").exists());
    assert!(mandara_ui::lock::is_locked());

    // Once it is gone the session is locked again: a new locker starts (this
    // test binary, which runs no test as `lock` and ends at once: no test
    // here may have "lock" in its name, or each relock would run it again).
    let heard = mandara_ui::lock::subscribe();
    locker.kill().unwrap();
    locker.wait().unwrap();
    let started = Instant::now();
    let mut events = Vec::new();
    while !events.ends_with(&[false, true]) {
        assert!(started.elapsed() < DEADLINE, "no new lock after the unlock (heard {events:?})");
        match heard.try_recv() {
            Ok(locked) => events.push(locked),
            Err(_) => std::thread::sleep(POLL),
        }
    }
    assert!(!marker.with_file_name("relock").exists());
}
