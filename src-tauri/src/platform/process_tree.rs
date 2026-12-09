//! Cross-platform child process-tree lifecycle management.
//!
//! Ensures cancelling or dropping a Git command cleanly terminates and reaps the entire
//! child process tree (e.g. `git.exe` plus spawned `ssh`, `git-remote-https`, `git-lfs`,
//! or hook helpers) without leaving orphaned descendants holding pipe handles open.
//!
//! - **Windows:** Spawns the child with `CREATE_NO_WINDOW | CREATE_SUSPENDED`, assigns it to
//!   a Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) **before** resuming its primary
//!   thread so no descendant can escape the job. Dropping the guard closes the job handle and
//!   terminates the entire tree automatically.
//! - **Unix:** Places each spawned child in its own process group (`process_group(0)` / `setpgid`)
//!   and sends `SIGTERM` followed by `SIGKILL` to `-pgid` on explicit termination (or immediate
//!   `SIGKILL` when dropped before [`ProcessTreeGuard::disarm`]).

use tokio::process::{Child, Command};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

#[cfg(unix)]
const SIGKILL: i32 = 9;
#[cfg(unix)]
const SIGTERM: i32 = 15;
#[cfg(unix)]
const UNIX_SIGTERM_GRACE_MS: u64 = 250;

/// Configures OS-specific process creation flags on `cmd` before spawning:
/// - Windows: `CREATE_NO_WINDOW` (plus `CREATE_SUSPENDED` when `start_suspended` is `true` so
///   the child can be assigned to a Job Object before executing any instruction).
/// - Unix: `process_group(0)` so the child leads its own process group.
/// - All platforms: `kill_on_drop(true)` when `start_suspended` is `true` (managed lifecycle).
pub fn configure_command(cmd: &mut Command, managed_tree: bool) {
    if managed_tree {
        cmd.kill_on_drop(true);
    }

    #[cfg(windows)]
    {
        let flags = if managed_tree {
            CREATE_NO_WINDOW | CREATE_SUSPENDED
        } else {
            CREATE_NO_WINDOW
        };
        cmd.creation_flags(flags);
    }

    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
}

/// Guard owning OS process-tree resources for a spawned child process.
///
/// Dropping this guard without calling [`ProcessTreeGuard::disarm`] terminates the entire
/// process tree (Windows Job Object `KILL_ON_JOB_CLOSE` / Unix `kill(-pgid, SIGKILL)`).
pub struct ProcessTreeGuard {
    #[cfg(windows)]
    job: Option<windows_sys::Win32::Foundation::HANDLE>,
    #[cfg(unix)]
    pgid: Option<i32>,
}

// SAFETY: A Win32 Job Object HANDLE is an opaque OS kernel handle that is safe to send
// across threads and close from any thread.
#[cfg(windows)]
unsafe impl Send for ProcessTreeGuard {}
#[cfg(windows)]
unsafe impl Sync for ProcessTreeGuard {}

impl ProcessTreeGuard {
    /// Creates an unmanaged guard that does not bind the child to a kill-on-close Job Object
    /// or process-group teardown on completion (used for detached launcher scripts such as
    /// `OpenTerminal` whose spawned interactive terminal must outlive the launcher).
    pub const fn detached() -> Self {
        #[cfg(windows)]
        {
            Self { job: None }
        }
        #[cfg(unix)]
        {
            Self { pgid: None }
        }
        #[cfg(not(any(windows, unix)))]
        {
            Self {}
        }
    }

    /// Assigns a newly spawned (suspended on Windows) child process to a process-tree guard
    /// and resumes its primary thread so execution begins strictly inside the job.
    ///
    /// If assignment or resume fails, the child is immediately terminated and an error is returned.
    pub fn attach_and_resume(child: &mut Child) -> Result<Self, String> {
        #[cfg(windows)]
        {
            match create_assign_and_resume_job(child) {
                Ok(job) => Ok(Self { job: Some(job) }),
                Err(err) => {
                    let _ = child.start_kill();
                    Err(err)
                }
            }
        }

        #[cfg(unix)]
        {
            let pgid = child.id().and_then(|id| i32::try_from(id).ok());
            Ok(Self { pgid })
        }

        #[cfg(not(any(windows, unix)))]
        {
            let _ = child;
            Ok(Self {})
        }
    }

    /// Terminates the child process and all of its descendants cleanly, then reaps the child.
    ///
    /// - **Windows:** Calls `TerminateJobObject` + `CloseHandle` on the owned Job Object.
    /// - **Unix:** Sends `SIGTERM` to `-pgid`, waits a brief grace period **without** reaping
    ///   the group leader yet (keeping the PGID pinned in the process table so it cannot be
    ///   reused even if the leader exited promptly on `SIGTERM`), escalates to `SIGKILL` on
    ///   `-pgid` to kill any `SIGTERM`-resistant descendants, and finally reaps the leader.
    ///   Dropping this future mid-grace still triggers synchronous `SIGKILL` in `Drop`.
    pub async fn terminate(&mut self, child: &mut Child) {
        #[cfg(unix)]
        {
            if let Some(pgid) = self.pgid {
                unsafe {
                    kill(-pgid, SIGTERM);
                }
                let grace = std::time::Duration::from_millis(UNIX_SIGTERM_GRACE_MS);
                tokio::time::sleep(grace).await;
                // Leader is still unreaped, so `-pgid` identity is guaranteed safe to signal
                // even when the parent shell exited promptly on SIGTERM while a worker ignored it.
                unsafe {
                    kill(-pgid, SIGKILL);
                }
                self.pgid = None;
                let _ = child.start_kill();
                let _ = child.wait().await;
                return;
            }
        }

        self.terminate_descendants();
        let _ = child.start_kill();
        let _ = child.wait().await;
    }

    /// Terminates any surviving processes in the owned job / process group.
    pub fn terminate_descendants(&mut self) {
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                unsafe {
                    windows_sys::Win32::System::JobObjects::TerminateJobObject(job, 1);
                    windows_sys::Win32::Foundation::CloseHandle(job);
                }
            }
        }

        #[cfg(unix)]
        {
            if let Some(pgid) = self.pgid.take() {
                // Signal the entire process group (-pgid) with SIGKILL.
                unsafe {
                    kill(-pgid, SIGKILL);
                }
            }
        }
    }

    /// Disarms the guard after the child has cleanly exited and all pipes have drained.
    pub fn disarm(&mut self) {
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                unsafe {
                    windows_sys::Win32::Foundation::CloseHandle(job);
                }
            }
        }

        #[cfg(unix)]
        {
            self.pgid = None;
        }
    }
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        self.terminate_descendants();
    }
}

#[cfg(windows)]
fn create_assign_and_resume_job(
    child: &Child,
) -> Result<windows_sys::Win32::Foundation::HANDLE, String> {
    use std::mem::{size_of, zeroed};
    use std::ptr::null;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
    };

    let process_handle = child
        .raw_handle()
        .ok_or_else(|| "Spawned child process has no OS handle".to_string())?;
    let pid = child
        .id()
        .ok_or_else(|| "Spawned child process has no PID".to_string())?;

    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err(format!(
                "CreateJobObjectW failed with Win32 error {}",
                GetLastError()
            ));
        }

        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            let err = GetLastError();
            CloseHandle(job);
            return Err(format!(
                "SetInformationJobObject failed with Win32 error {err}"
            ));
        }

        if AssignProcessToJobObject(job, process_handle) == 0 {
            let err = GetLastError();
            CloseHandle(job);
            return Err(format!(
                "AssignProcessToJobObject failed with Win32 error {err}"
            ));
        }

        // Resume the suspended process's primary thread now that it is inside the Job Object.
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            let err = GetLastError();
            TerminateJobObject(job, 1);
            CloseHandle(job);
            return Err(format!(
                "CreateToolhelp32Snapshot failed with Win32 error {err}"
            ));
        }

        let mut resumed_any = false;
        let mut entry: THREADENTRY32 = zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;

        if Thread32First(snapshot, &mut entry) != 0 {
            loop {
                if entry.th32OwnerProcessID == pid {
                    let thread_handle = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !thread_handle.is_null() {
                        let prev_count = ResumeThread(thread_handle);
                        CloseHandle(thread_handle);
                        if prev_count != u32::MAX {
                            resumed_any = true;
                        }
                    }
                }
                if Thread32Next(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);

        if !resumed_any {
            TerminateJobObject(job, 1);
            CloseHandle(job);
            return Err(format!(
                "Could not resume primary thread of suspended child process (PID {pid})"
            ));
        }

        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use std::time::Duration;
    use sysinfo::{Pid, ProcessStatus, ProcessesToUpdate, System};
    use tokio::io::{AsyncBufReadExt, BufReader};

    fn is_pid_alive(pid: u32) -> bool {
        let mut sys = System::new();
        let target = Pid::from_u32(pid);
        sys.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
        sys.process(target)
            .is_some_and(|p| !matches!(p.status(), ProcessStatus::Zombie | ProcessStatus::Dead))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_terminate_escalates_to_sigkill_when_parent_exits_on_sigterm_but_descendant_ignores_it() {
        // Parent shell traps TERM to exit 0 immediately, while its background descendant
        // installs `trap '' TERM` FIRST and only THEN prints `WORKER:<pid>` so readiness
        // guarantees the SIGTERM trap is already active before `terminate()` is called.
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg(
                "trap 'exit 0' TERM; \
                 /bin/sh -c \"trap '' TERM; echo WORKER:\\$\\$; sleep 60\" & \
                 sleep 60",
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure_command(&mut cmd, true);

        let mut child = cmd.spawn().expect("spawn sh");
        let mut guard = ProcessTreeGuard::attach_and_resume(&mut child).expect("attach guard");

        let stdout = child.stdout.take().expect("stdout pipe");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
            .await
            .expect("read worker pid line timed out")
            .expect("read worker pid line");

        let worker_pid: u32 = line
            .trim()
            .strip_prefix("WORKER:")
            .expect("expected WORKER:<pid>")
            .parse()
            .expect("valid worker pid");

        assert!(
            is_pid_alive(worker_pid),
            "SIGTERM-resistant worker (PID {worker_pid}) must be alive before terminate"
        );

        guard.terminate(&mut child).await;

        let mut still_alive = true;
        for _ in 0..40 {
            if !is_pid_alive(worker_pid) {
                still_alive = false;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !still_alive,
            "SIGTERM-resistant worker (PID {worker_pid}) survived ProcessTreeGuard::terminate!"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_terminate_kills_job_descendant_even_if_parent_exits_early() {
        // Parent PowerShell spawns a detached hidden child `Start-Sleep -Seconds 60`,
        // prints its PID, and exits while the Job Object still owns the child.
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$p = Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoLogo','-NoProfile','-Command','Start-Sleep -Seconds 60') -WindowStyle Hidden -PassThru; [Console]::Out.WriteLine('WORKER:' + $p.Id); [Console]::Out.Flush(); Start-Sleep -Seconds 60",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        configure_command(&mut cmd, true);

        let mut child = cmd.spawn().expect("spawn powershell");
        let mut guard = ProcessTreeGuard::attach_and_resume(&mut child).expect("attach guard");

        let stdout = child.stdout.take().expect("stdout pipe");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(15), reader.read_line(&mut line))
            .await
            .expect("read worker pid line timed out")
            .expect("read worker pid line");

        let worker_pid: u32 = line
            .trim()
            .strip_prefix("WORKER:")
            .expect("expected WORKER:<pid>")
            .parse()
            .expect("valid worker pid");

        assert!(
            is_pid_alive(worker_pid),
            "worker process (PID {worker_pid}) must be alive before terminate"
        );

        guard.terminate(&mut child).await;

        let mut still_alive = true;
        for _ in 0..40 {
            if !is_pid_alive(worker_pid) {
                still_alive = false;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !still_alive,
            "worker process (PID {worker_pid}) survived Job Object termination!"
        );
    }
}
