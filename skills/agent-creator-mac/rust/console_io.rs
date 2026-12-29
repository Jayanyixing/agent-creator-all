//! Both native AcCoreConsole clients need the same timeout for the process
//! and its pipes. A helper can inherit a pipe and outlive the console.
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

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
    let mut child = cmd.spawn()?;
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
            let pid = child.id() as libc::pid_t;
            // SAFETY: only the new session's unreaped leader identifies this group.
            if pid <= 1
                || pid == unsafe { libc::getpgrp() }
                || unsafe { libc::killpg(pid, libc::SIGKILL) } != 0
            {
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
