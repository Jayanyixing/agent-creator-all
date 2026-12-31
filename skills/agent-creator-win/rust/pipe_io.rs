//! A JSON line can exceed the OS pipe buffer. A child which stopped reading
//! must not make the reply timeout or request cancellation unreachable.
use serde_json::Value;
use std::{
    io::{self, ErrorKind, Write},
    process::ChildStdin,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// The caller must drop the worker on any error, including partial writes.
/// Reusing the pipe could complete an abandoned line on the next request.
#[cfg(unix)]
pub(crate) fn write_line(
    pipe: &mut ChildStdin,
    message: &Value,
    deadline: Instant,
    cancelled: Option<&AtomicBool>,
) -> io::Result<()> {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};

    let mut data = serde_json::to_vec(message)?;
    data.push(b'\n');
    rustix::io::ioctl_fionbio(&*pipe, true)?;
    let mut rest = &data[..];
    while !rest.is_empty() {
        if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(io::Error::new(
                ErrorKind::Interrupted,
                "Cancelled during dispatch",
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "timed out writing to child",
            ));
        }
        match pipe.write(rest) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => rest = &rest[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                let mut fds = [PollFd::new(&*pipe, PollFlags::OUT)];
                let wait = remaining.min(Duration::from_millis(25));
                let timeout = Timespec::try_from(wait).map_err(io::Error::other)?;
                match poll(&mut fds, Some(&timeout)) {
                    Ok(_) | Err(rustix::io::Errno::INTR) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Windows implementation: writes in chunks on a helper thread using a duplicated
/// pipe handle so deadline/cancellation never stalls indefinitely on a full pipe.
/// On timeout or cancellation, issues `CancelSynchronousIo` best-effort and returns
/// immediately; the caller then drops/kills the worker to close the pipe.
#[cfg(windows)]
pub(crate) fn write_line(
    pipe: &mut ChildStdin,
    message: &Value,
    deadline: Instant,
    cancelled: Option<&AtomicBool>,
) -> io::Result<()> {
    use std::fs::File;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
    use std::sync::mpsc;
    use std::thread;
    use windows_sys::Win32::Foundation::{
        CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
    use windows_sys::Win32::System::IO::CancelSynchronousIo;

    if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(io::Error::new(
            ErrorKind::Interrupted,
            "Cancelled during dispatch",
        ));
    }
    if deadline.saturating_duration_since(Instant::now()).is_zero() {
        return Err(io::Error::new(
            ErrorKind::TimedOut,
            "timed out writing to child",
        ));
    }

    let mut data = serde_json::to_vec(message)?;
    data.push(b'\n');

    let mut dup_pipe: HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        let proc = GetCurrentProcess();
        DuplicateHandle(
            proc,
            pipe.as_raw_handle() as HANDLE,
            proc,
            &mut dup_pipe,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 || dup_pipe.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut writer = unsafe { File::from_raw_handle(dup_pipe as RawHandle) };

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    let (tid_tx, tid_rx) = mpsc::sync_channel::<usize>(1);
    let (done_tx, done_rx) = mpsc::sync_channel::<io::Result<()>>(1);
    let stop_flag = std::sync::Arc::new(AtomicBool::new(false));
    let stop_bg = stop_flag.clone();

    let _join = thread::spawn(move || {
        let mut th: HANDLE = std::ptr::null_mut();
        unsafe {
            let proc = GetCurrentProcess();
            let _ = DuplicateHandle(
                proc,
                GetCurrentThread(),
                proc,
                &mut th,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            );
        }
        let _ = tid_tx.send(th as usize);

        let mut res = Ok(());
        for chunk in data.chunks(4096) {
            if stop_bg.load(Ordering::Acquire) {
                res = Err(io::Error::new(
                    ErrorKind::Interrupted,
                    "Cancelled during dispatch",
                ));
                break;
            }
            if let Err(e) = writer.write_all(chunk) {
                res = Err(e);
                break;
            }
        }
        if res.is_ok() {
            res = writer.flush();
        }
        let _ = done_tx.send(res);
    });

    let thread_guard = HandleGuard(
        tid_rx
            .recv_timeout(Duration::from_millis(200))
            .ok()
            .map(|v| v as HANDLE)
            .unwrap_or(std::ptr::null_mut()),
    );

    loop {
        if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            stop_flag.store(true, Ordering::Release);
            if !thread_guard.0.is_null() {
                unsafe {
                    CancelSynchronousIo(thread_guard.0);
                }
            }
            return Err(io::Error::new(
                ErrorKind::Interrupted,
                "Cancelled during dispatch",
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            stop_flag.store(true, Ordering::Release);
            if !thread_guard.0.is_null() {
                unsafe {
                    CancelSynchronousIo(thread_guard.0);
                }
            }
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "timed out writing to child",
            ));
        }
        let wait = remaining.min(Duration::from_millis(25));
        match done_rx.recv_timeout(wait) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    ErrorKind::BrokenPipe,
                    "pipe writer thread terminated unexpectedly",
                ));
            }
        }
    }
}
