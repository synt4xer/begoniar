//! POSIX `/dev/stpwmt` implementation of `WmtDevice`.

#[cfg(not(target_os = "linux"))]
use std::io;

#[cfg(not(target_os = "linux"))]
use crate::protocol::{PollResult, WmtDetectDevice, WmtDevice};

pub struct RealWmtDetectDevice {
    fd: Option<i32>,
}

impl RealWmtDetectDevice {
    pub fn new() -> Self {
        Self { fd: None }
    }
}

impl Default for RealWmtDetectDevice {
    fn default() -> Self {
        Self::new()
    }
}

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

    use crate::protocol::{PollResult, WmtDetectDevice, WmtDevice, WmtRomPatchInfo};

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    extern "C" {
        fn open(pathname: *const u8, flags: i32, ...) -> i32;
        fn close(fd: i32) -> i32;
        fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
        fn write(fd: i32, buf: *const u8, count: usize) -> isize;
        fn ioctl(fd: i32, request: u64, ...) -> i32;
        fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
    }

    impl super::RealWmtDevice {
        pub fn raw_fd(&self) -> Option<i32> {
            self.fd
        }

        pub fn read_cmd(&self, buf: &mut [u8]) -> io::Result<usize> {
            let fd = self.fd.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "WMT device is not open")
            })?;
            // SAFETY: `buf` is writable for `buf.len()` bytes.
            let n = unsafe { read(fd, buf.as_mut_ptr(), buf.len()) };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(n as usize)
        }

        pub fn write_resp(&self, resp: &[u8]) -> io::Result<usize> {
            let fd = self.fd.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "WMT device is not open")
            })?;
            // SAFETY: `resp` is readable for `resp.len()` bytes.
            let n = unsafe { write(fd, resp.as_ptr(), resp.len()) };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(n as usize)
        }

        pub fn ioctl_u32_fd(fd: i32, request: u64, arg: u32) -> io::Result<()> {
            // SAFETY: caller ensures `fd` remains open for the duration of the ioctl.
            let rc = unsafe { ioctl(fd, request, arg as u64) };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl WmtDetectDevice for super::RealWmtDetectDevice {
        fn open(&mut self, path: &str, flags: i32) -> io::Result<()> {
            if self.fd.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "WMT detect device is already open",
                ));
            }

            let c_path = CString::new(path).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "WMT detect device path contains NUL",
                )
            })?;

            // SAFETY: `c_path` is a valid NUL-terminated string living across the call.
            let fd = unsafe { open(c_path.as_ptr().cast(), flags) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            self.fd = Some(fd);
            Ok(())
        }

        fn ioctl_ret(&mut self, request: u64, arg: u32) -> io::Result<i32> {
            let fd = self.fd.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "WMT detect device is not open")
            })?;

            // SAFETY: `fd` is an open descriptor owned by `self`; `wmt_detect_unlocked_ioctl` takes `arg` by value and returns `retval`.
            let rc = unsafe { ioctl(fd, request, arg as u64) };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(rc)
        }
    }

    impl Drop for super::RealWmtDetectDevice {
        fn drop(&mut self) {
            if let Some(fd) = self.fd.take() {
                // SAFETY: `fd` is owned exclusively by `self` and closed once.
                unsafe {
                    close(fd);
                }
            }
        }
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

        fn ioctl_patch_info(&mut self, request: u64, info: &WmtRomPatchInfo) -> io::Result<()> {
            let fd = self.fd.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "WMT device is not open")
            })?;

            // SAFETY: `fd` is open and `info` points to a valid `#[repr(C)]` `struct wmt_rom_patch_info` for the call duration.
            let rc = unsafe { ioctl(fd, request, info as *const WmtRomPatchInfo) };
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
impl WmtDetectDevice for RealWmtDetectDevice {
    fn open(&mut self, _path: &str, _flags: i32) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "RealWmtDetectDevice requires Linux /dev/wmtdetect",
        ))
    }

    fn ioctl_ret(&mut self, _request: u64, _arg: u32) -> io::Result<i32> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "RealWmtDetectDevice requires Linux /dev/wmtdetect",
        ))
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
