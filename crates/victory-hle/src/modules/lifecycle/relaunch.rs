//! Process handoff for both game and settings restarts. The successor
//! cannot open the title's data until the predecessor's process has exited.

use std::ffi::OsString;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Child, Command};
use windows_sys::Win32::Foundation::{
    DuplicateHandle, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessId, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

const FROM: &str = "VICTORY_RELAUNCHED_FROM";
const WAIT_MS: u32 = 30_000;

pub(crate) fn relaunch(args: Vec<OsString>) {
    let result =
        std::env::current_exe().and_then(|exe| spawn_replacement(Command::new(exe).args(args)));
    match result {
        Ok(child) => tracing::info!(pid = child.id(), "relaunched"),
        Err(e) => tracing::warn!(%e, "relaunch failed; the title just ends"),
    }
}

pub(super) fn spawn_replacement(command: &mut Command) -> io::Result<Child> {
    let mut handle = std::ptr::null_mut();
    // SAFETY: duplicate our own process as an inheritable, wait-only handle
    // with just enough query permission for the successor to identify it.
    unsafe {
        let me = GetCurrentProcess();
        if DuplicateHandle(
            me,
            me,
            me,
            &mut handle,
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            1,
            0,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let predecessor = OwnedHandle::from_raw_handle(handle);
        // Keep it live through CreateProcess. Each process then owns its copy.
        command
            .env(FROM, (predecessor.as_raw_handle() as usize).to_string())
            .spawn()
    }
}

/// Called at process entry, before launch settings are read or other child
/// processes can inherit the marker. No handoff is needed on a normal start.
pub fn wait_for_previous() -> io::Result<()> {
    wait_for_handoff(WAIT_MS)
}

fn wait_for_handoff(timeout_ms: u32) -> io::Result<()> {
    let Some(value) = std::env::var_os(FROM) else {
        return Ok(());
    };
    // SAFETY: Windows environment mutation is safe; the marker is single-use.
    unsafe { std::env::remove_var(FROM) };
    let handle = value
        .to_str()
        .and_then(|text| text.parse::<usize>().ok())
        .filter(|&raw| raw != 0 && raw != usize::MAX)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid predecessor handle"))?
        as HANDLE;
    // SAFETY: validate the handle before taking ownership. The launcher
    // passes the inheritable process handle made by spawn_replacement.
    unsafe {
        let pid = GetProcessId(handle);
        if pid == 0 || pid == GetCurrentProcessId() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid predecessor process handle",
            ));
        }
        let predecessor = OwnedHandle::from_raw_handle(handle);
        match WaitForSingleObject(predecessor.as_raw_handle(), timeout_ms) {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the previous process is still running",
            )),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => Err(io::Error::other("could not confirm previous process exit")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const ROLE: &str = "VICTORY_TEST_RESTART_ROLE";
    const DIR: &str = "VICTORY_TEST_RESTART_DIR";
    const LIMIT: Duration = Duration::from_secs(12);

    fn command(role: &str, dir: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "modules::lifecycle::relaunch::tests::handoff_fixture",
            ])
            .env(ROLE, role)
            .env(DIR, dir)
            .env_remove(FROM);
        command
    }

    fn ready(mut check: impl FnMut() -> bool) {
        let start = Instant::now();
        while !check() {
            assert!(start.elapsed() < LIMIT, "restart fixture did not complete");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    struct Predecessor(Child);
    impl Drop for Predecessor {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn dir() -> PathBuf {
        PathBuf::from(std::env::var_os(DIR).unwrap())
    }

    extern "system" fn constrained(_: u8, _: *mut std::ffi::c_void) {
        std::fs::write(dir().join("constrained"), []).unwrap();
    }

    extern "system" fn suspended(_: u8, _: *mut std::ffi::c_void) {
        assert!(dir().join("constrained").is_file());
        std::fs::write(dir().join("suspended"), []).unwrap();
    }

    #[test]
    fn handoff_fixture() {
        let Ok(role) = std::env::var(ROLE) else {
            return;
        };
        let dir = dir();
        match role.as_str() {
            "predecessor" => {
                let null = std::ptr::null_mut();
                super::super::RegisterAppConstrainedChangeNotification(
                    Some(constrained),
                    null,
                    &mut 0,
                );
                super::super::RegisterAppStateChangeNotification(Some(suspended), null, &mut 0);
                super::super::end_title(
                    "test restart",
                    Box::new(move || {
                        assert!(dir.join("suspended").is_file());
                        assert!(
                            spawn_replacement(&mut command("probe", &dir))
                                .unwrap()
                                .wait()
                                .unwrap()
                                .success()
                        );
                        spawn_replacement(&mut command("successor", &dir)).unwrap();
                        ready(|| dir.join("may-exit").is_file());
                    }),
                );
                loop {
                    std::thread::park();
                }
            }
            "probe" => {
                // A real inherited handle to a live predecessor cannot satisfy the wait.
                let error = wait_for_handoff(0).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                assert!(std::env::var_os(FROM).is_none());
            }
            "successor" => {
                assert!(dir.join("suspended").is_file());
                std::fs::write(dir.join("successor-started"), []).unwrap();
                wait_for_previous().unwrap();
                assert!(std::env::var_os(FROM).is_none());
                assert!(dir.join("may-exit").is_file());
                std::fs::write(dir.join("successor-ready"), []).unwrap();
            }
            _ => panic!("unknown fixture role"),
        }
    }

    #[test]
    fn native_handoff_waits_for_suspend_and_previous_process_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut previous = Predecessor(command("predecessor", path).spawn().unwrap());
        ready(|| {
            assert!(previous.0.try_wait().unwrap().is_none());
            path.join("successor-started").is_file()
        });
        assert!(!path.join("successor-ready").exists());
        std::fs::write(path.join("may-exit"), []).unwrap();
        ready(|| {
            previous
                .0
                .try_wait()
                .unwrap()
                .is_some_and(|status| status.success())
        });
        ready(|| path.join("successor-ready").is_file());
    }
}
