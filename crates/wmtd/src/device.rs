//! POSIX `/dev/stpwmt` implementation of `WmtDevice`.

#[cfg(not(target_os = "linux"))]
use std::io;

#[cfg(not(target_os = "linux"))]
use crate::protocol::{PollResult, WmtDevice};

pub struct RealWmtDevice {
    fd: Option<i32>,
}

impl RealWmtDevice {
    pub fn new() -> Self {
        Self { fd: None }
    }
}

impl Default for RealWmtDevice {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::ffi::CString;
    use std::io;

    use crate::protocol::{PollResult, WmtDevice};

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    extern "C" {
        fn open(pathname: *const u8, flags: i32, ...) -> i32;
        fn close(fd: i32) -> i32;
        fn ioctl(fd: i32, request: u64, ...) -> i32;
        fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
    }

    impl WmtDevice for super::RealWmtDevice {
        fn open(&mut self, path: &str, flags: i32) -> io::Result<()> {
            if self.fd.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "WMT device is already open",
                ));
            }

            let c_path = CString::new(path).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "WMT device path contains NUL")
            })?;

            // SAFETY: `c_path` is a valid NUL-terminated string living across the call.
            let fd = unsafe { open(c_path.as_ptr().cast(), flags) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            self.fd = Some(fd);
            Ok(())
        }

        fn ioctl_u32(&mut self, request: u64, arg: u32) -> io::Result<()> {
            let fd = self.fd.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "WMT device is not open")
            })?;

            // SAFETY: `fd` is an open descriptor owned by `self`; `arg` is passed by value as expected by `_IOW(0xa0, nr, 4)` in MediaTek WMT drivers.
            let rc = unsafe { ioctl(fd, request, arg as u64) };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        fn poll(&mut self, events: i16, timeout_ms: i32) -> io::Result<PollResult> {
            let fd = self.fd.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "WMT device is not open")
            })?;

            let mut pfd = PollFd {
                fd,
                events,
                revents: 0,
            };

            // SAFETY: `pfd` points to a valid single-element array for the duration of `poll`.
            let rc = unsafe { poll(&mut pfd, 1, timeout_ms) };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(PollResult {
                revents: pfd.revents,
            })
        }
    }

    impl Drop for super::RealWmtDevice {
        fn drop(&mut self) {
            if let Some(fd) = self.fd.take() {
                // SAFETY: `fd` is owned exclusively by `self` and closed once.
                unsafe {
                    close(fd);
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
impl WmtDevice for RealWmtDevice {
    fn open(&mut self, _path: &str, _flags: i32) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "RealWmtDevice requires Linux /dev/stpwmt",
        ))
    }

    fn ioctl_u32(&mut self, _request: u64, _arg: u32) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "RealWmtDevice requires Linux /dev/stpwmt",
        ))
    }

    fn poll(&mut self, _events: i16, _timeout_ms: i32) -> io::Result<PollResult> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "RealWmtDevice requires Linux /dev/stpwmt",
        ))
    }
}
