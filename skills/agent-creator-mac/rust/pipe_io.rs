//! A JSON line can exceed the OS pipe buffer. A child which stopped reading
//! must not make the reply timeout or request cancellation unreachable.
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use serde_json::Value;
use std::{
    io::{self, ErrorKind, Write},
    process::ChildStdin,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// The caller must drop the worker on any error, including partial writes.
/// Reusing the pipe could complete an abandoned line on the next request.
pub(crate) fn write_line(
    pipe: &mut ChildStdin,
    message: &Value,
    deadline: Instant,
    cancelled: Option<&AtomicBool>,
) -> io::Result<()> {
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
