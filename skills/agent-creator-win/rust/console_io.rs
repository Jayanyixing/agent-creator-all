//! Both native AcCoreConsole clients need the same timeout for the process
//! and its pipes. A helper can inherit a pipe and outlive the console.
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(windows)]
struct JobGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl JobGuard {
    fn assign_child(child: &std::process::Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                CloseHandle(job);
                return None;
            }
            if AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self(job))
        }
    }

    fn terminate(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        if !self.0.is_null() {
            unsafe {
                TerminateJobObject(self.0, 1);
                CloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
impl Drop for JobGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

fn drain(mut pipe: impl Read + Send + 'static) -> JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut data = Vec::new();
        pipe.read_to_end(&mut data)?;
        Ok(data)
    })
}

pub(super) fn run(cmd: &mut Command, input: Option<&[u8]>, seconds: u64) -> io::Result<Output> {
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        // SAFETY: setsid is async-signal-safe. Never start the console if its
        // private session cannot be established.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn()?;
    #[cfg(windows)]
    let mut job = JobGuard::assign_child(&child);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let stdout = drain(child.stdout.take().unwrap());
    let stderr = drain(child.stderr.take().unwrap());
    let writer = child.stdin.take().map(|mut pipe| {
        let data = input.unwrap_or_default().to_vec();
        thread::spawn(move || pipe.write_all(&data))
    });
    // Keep the leader unreaped until the pipes close. This also pins its
    // PID while we still need the corresponding process group on timeout.
    let status = loop {
        if stdout.is_finished()
            && stderr.is_finished()
            && writer.as_ref().is_none_or(JoinHandle::is_finished)
        {
            if let Some(status) = child.try_wait()? {
                break status;
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            #[cfg(unix)]
            {
                let pid = child.id() as libc::pid_t;
                // SAFETY: only the new session's unreaped leader identifies this group.
                if pid <= 1
                    || pid == unsafe { libc::getpgrp() }
                    || unsafe { libc::killpg(pid, libc::SIGKILL) } != 0
                {
                    let _ = child.kill();
                }
            }
            #[cfg(windows)]
            {
                if let Some(ref mut job) = job {
                    job.terminate();
                }
                let _ = child.kill();
            }
            let _ = child.wait();
            // A deliberately detached child might still be holding a pipe.
            // Do not wait on its descriptors past the deadline.
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(remaining.min(Duration::from_millis(10)));
    };
    let failed = |_| io::Error::other("AcCoreConsole pipe thread failed");
    if let Some(writer) = writer {
        writer.join().map_err(failed)??;
    }
    Ok(Output {
        status,
        stdout: stdout.join().map_err(failed)??,
        stderr: stderr.join().map_err(failed)??,
    })
}
