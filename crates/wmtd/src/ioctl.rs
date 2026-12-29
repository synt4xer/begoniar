//! MediaTek WMT/STP ioctl encoding and symbolic constants for `/dev/stpwmt`.

const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = 8;
const IOC_SIZESHIFT: u32 = 16;
const IOC_DIRSHIFT: u32 = 30;
const IOC_WRITE: u64 = 1;

/// Encodes a Linux `_IOW(type, nr, size)` ioctl request number.
pub const fn iow(ty: u8, nr: u8, size: usize) -> u64 {
    (IOC_WRITE << IOC_DIRSHIFT)
        | ((size as u64) << IOC_SIZESHIFT)
        | ((ty as u64) << IOC_TYPESHIFT)
        | ((nr as u64) << IOC_NRSHIFT)
}

pub const WMT_IOC_MAGIC: u8 = 0xa0;

/// Configure STP transport mode and interface settings (`_IOW(0xa0, 0x5, 4)`).
pub const WMT_IOCTL_SET_STP_MODE: u64 = iow(WMT_IOC_MAGIC, 0x5, 4);
/// Power-control / loopback state during init (`_IOW(0xa0, 0x7, 4)`).
pub const WMT_IOCTL_LPBK_POWER_CTRL: u64 = iow(WMT_IOC_MAGIC, 0x7, 4);
/// Notify driver of launcher lifecycle state (`_IOW(0xa0, 0xd, 4)`).
pub const WMT_IOCTL_SET_LAUNCHER_KILL: u64 = iow(WMT_IOC_MAGIC, 0xd, 4);

pub const DEFAULT_DEVICE_PATH: &str = "/dev/stpwmt";
pub const DEFAULT_STP_MODE: u32 = 0x23;
pub const DEFAULT_LAUNCHER_STATE: u32 = 0;
pub const DEFAULT_POWER_CTRL: u32 = 0x2;

// Linux open(2) and poll(2) flags.
pub const O_RDWR: i32 = 0x2;
pub const O_NOCTTY: i32 = 0x100;
pub const POLLIN: i16 = 0x0001;
pub const POLLERR: i16 = 0x0008;
pub const POLLHUP: i16 = 0x0010;
pub const POLLRDNORM: i16 = 0x0040;
pub const WMT_POLL_EVENTS: i16 = POLLIN | POLLRDNORM;
