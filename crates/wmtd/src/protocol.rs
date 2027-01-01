//! Pure `/dev/stpwmt` bring-up state machine behind the `WmtDevice` trait.

use std::io;

use crate::ioctl::{
    COMBO_IOCTL_DO_MODULE_INIT, COMBO_IOCTL_GET_SOC_CHIP_ID, COMBO_IOCTL_SET_CHIP_ID,
    DEFAULT_DEVICE_PATH, DEFAULT_LAUNCHER_STATE, DEFAULT_POWER_CTRL, DEFAULT_STP_MODE, O_NOCTTY,
    O_RDWR, POLLERR, POLLHUP, WMTDRV_TYPE_ANT, WMT_IOCTL_LPBK_POWER_CTRL,
    WMT_IOCTL_SET_LAUNCHER_KILL, WMT_IOCTL_SET_ROM_PATCH_INFO, WMT_IOCTL_SET_STP_MODE,
    WMT_POLL_EVENTS,
};

pub const ROM_PATCH_HEADER_LEN: usize = 32;

/// Mirrors MediaTek kernel `struct wmt_rom_patch_info` (`264` bytes).
#[repr(C)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WmtRomPatchInfo {
    pub patch_type: u32,
    pub address: [u8; 4],
    pub patch_name: [u8; 256],
}

/// Parses a 32-byte MediaTek `struct wmt_rom_patch` header from `/vendor/firmware`.
/// Returns `Ok(None)` when the patch type is not a runtime RAM patch (`>= WMTDRV_TYPE_ANT`).
pub fn parse_rom_patch_header(
    name: &str,
    header: &[u8],
) -> io::Result<Option<WmtRomPatchInfo>> {
    if header.len() < ROM_PATCH_HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "ROM patch header for {name} too short: {} < {ROM_PATCH_HEADER_LEN}",
                header.len()
            ),
        ));
    }
    if name.is_empty() || name.len() >= 256 || name.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid ROM patch name: {name}"),
        ));
    }

    let patch_type = u32::from_be_bytes([header[28], header[29], header[30], header[31]]);
    if patch_type >= WMTDRV_TYPE_ANT {
        return Ok(None);
    }

    // Kernel computes `patchEmiOffset = (address[2] << 16) | (address[1] << 8) | address[0]`.
    // In `soc1_0_ram_*_hdr.bin`, bytes 24..28 encode `[0x11, addr_lo, addr_mid, 0xf0]`.
    let address = [0x00, header[25], header[26], 0x00];
    let mut patch_name = [0u8; 256];
    patch_name[..name.len()].copy_from_slice(name.as_bytes());

    Ok(Some(WmtRomPatchInfo {
        patch_type,
        address,
        patch_name,
    }))
}

/// Parses a 32-byte MediaTek MCU patch header (`soc1_0_patch_*_hdr.bin`) for `WMT_PATCH_INFO`.
/// `WMT_PATCH_INFO` is layout-compatible with `WmtRomPatchInfo` (`dowloadSeq` in `patch_type`).
pub fn parse_mcu_patch_header(
    seq: u32,
    name: &str,
    header: &[u8],
) -> io::Result<WmtRomPatchInfo> {
    if header.len() < ROM_PATCH_HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "MCU patch header for {name} too short: {} < {ROM_PATCH_HEADER_LEN}",
                header.len()
            ),
        ));
    }
    if name.is_empty() || name.len() >= 256 || name.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid MCU patch name: {name}"),
        ));
    }

    // Bytes 24..28 encode `[0x11, addr_lo, addr_mid, addr_hi]`; LE target addr is `[0x00, lo, mid, hi]`.
    let address = [0x00, header[25], header[26], header[27]];
    let mut patch_name = [0u8; 256];
    patch_name[..name.len()].copy_from_slice(name.as_bytes());

    Ok(WmtRomPatchInfo {
        patch_type: seq,
        address,
        patch_name,
    })
}

pub trait WmtDetectDevice {
    fn open(&mut self, path: &str, flags: i32) -> io::Result<()>;
    fn ioctl_ret(&mut self, request: u64, arg: u32) -> io::Result<i32>;
}

/// Runs the `/dev/wmtdetect` probe and module-init sequence that replaces `wmt_loader`.
/// Returns the detected SoC chip ID on success.
pub fn detect_and_init<D: WmtDetectDevice>(device: &mut D, detect_path: &str) -> io::Result<u32> {
    if detect_path.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "WMT detect device path must not be empty",
        ));
    }

    device.open(detect_path, O_RDWR | O_NOCTTY)?;

    let raw_chip_id = device.ioctl_ret(COMBO_IOCTL_GET_SOC_CHIP_ID, 0)?;
    if raw_chip_id <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid SoC chip ID from {detect_path}: {raw_chip_id}"),
        ));
    }
    let chip_id = raw_chip_id as u32;

    device.ioctl_ret(COMBO_IOCTL_SET_CHIP_ID, chip_id)?;

    let init_ret = device.ioctl_ret(COMBO_IOCTL_DO_MODULE_INIT, chip_id)?;
    if init_ret < 0 {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("COMBO_IOCTL_DO_MODULE_INIT failed with {init_ret}"),
        ));
    }

    Ok(chip_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WmtConfig {
    pub device_path: String,
    pub stp_mode: u32,
    pub launcher_state: u32,
    pub power_ctrl: u32,
}

impl Default for WmtConfig {
    fn default() -> Self {
        Self {
            device_path: DEFAULT_DEVICE_PATH.to_string(),
            stp_mode: DEFAULT_STP_MODE,
            launcher_state: DEFAULT_LAUNCHER_STATE,
            power_ctrl: DEFAULT_POWER_CTRL,
        }
    }
}

impl WmtConfig {
    pub fn validate(&self) -> io::Result<()> {
        if self.device_path.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "WMT device path must not be empty",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WmtState {
    Uninitialized,
    Opened,
    StpModeConfigured,
    LauncherRegistered,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PollResult {
    pub revents: i16,
}

pub trait WmtDevice {
    fn open(&mut self, path: &str, flags: i32) -> io::Result<()>;
    fn ioctl_u32(&mut self, request: u64, arg: u32) -> io::Result<()>;
    fn ioctl_patch_info(&mut self, _request: u64, _info: &WmtRomPatchInfo) -> io::Result<()> {
        Ok(())
    }
    fn poll(&mut self, events: i16, timeout_ms: i32) -> io::Result<PollResult>;
}

pub struct WmtDaemon<D: WmtDevice> {
    config: WmtConfig,
    device: D,
    state: WmtState,
}

impl<D: WmtDevice> WmtDaemon<D> {
    pub fn new(config: WmtConfig, device: D) -> io::Result<Self> {
        config.validate()?;
        Ok(Self {
            config,
            device,
            state: WmtState::Uninitialized,
        })
    }

    pub fn state(&self) -> WmtState {
        self.state
    }

    pub fn config(&self) -> &WmtConfig {
        &self.config
    }

    pub fn into_device(self) -> D {
        self.device
    }

    /// Executes the coldboot WMT/STP initialization sequence on `/dev/stpwmt`.
    pub fn bring_up(&mut self) -> io::Result<()> {
        self.bring_up_with_patches(&[])
    }

    /// Executes coldboot WMT/STP init and registers runtime ROM patch entries before power-on.
    pub fn bring_up_with_patches(&mut self, patches: &[WmtRomPatchInfo]) -> io::Result<()> {
        if self.state != WmtState::Uninitialized {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("bring_up requires Uninitialized state, got {:?}", self.state),
            ));
        }

        self.device.open(&self.config.device_path, O_RDWR | O_NOCTTY)?;
        self.state = WmtState::Opened;

        self.device
            .ioctl_u32(WMT_IOCTL_SET_STP_MODE, self.config.stp_mode)?;
        self.state = WmtState::StpModeConfigured;

        self.device
            .ioctl_u32(WMT_IOCTL_SET_LAUNCHER_KILL, self.config.launcher_state)?;
        self.state = WmtState::LauncherRegistered;

        for patch in patches {
            self.device
                .ioctl_patch_info(WMT_IOCTL_SET_ROM_PATCH_INFO, patch)?;
        }

        self.device
            .ioctl_u32(WMT_IOCTL_LPBK_POWER_CTRL, self.config.power_ctrl)?;
        self.state = WmtState::Ready;

        Ok(())
    }

    /// Polls `/dev/stpwmt` once for `POLLIN | POLLRDNORM`.
    pub fn poll_once(&mut self, timeout_ms: i32) -> io::Result<PollResult> {
        if self.state != WmtState::Ready {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("poll_once requires Ready state, got {:?}", self.state),
            ));
        }

        self.device.poll(WMT_POLL_EVENTS, timeout_ms)
    }

    /// Blocks in the poll loop until `max_polls` iterations finish or the driver signals an error/hangup.
    pub fn run_loop(&mut self, poll_timeout_ms: i32, max_polls: Option<usize>) -> io::Result<()> {
        self.run_loop_with_hook(poll_timeout_ms, max_polls, |_| {})
    }

    /// Blocks in the poll loop, invoking `on_poll` after each successful poll iteration.
    pub fn run_loop_with_hook<F>(
        &mut self,
        poll_timeout_ms: i32,
        max_polls: Option<usize>,
        mut on_poll: F,
    ) -> io::Result<()>
    where
        F: FnMut(&PollResult),
    {
        let mut completed = 0usize;
        loop {
            if let Some(limit) = max_polls {
                if completed >= limit {
                    return Ok(());
                }
            }

            let res = self.poll_once(poll_timeout_ms)?;
            if res.revents & (POLLERR | POLLHUP) != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    format!(
                        "WMT device poll returned error/hangup revents=0x{:x}",
                        res.revents
                    ),
                ));
            }
            completed += 1;
            on_poll(&res);
        }
    }
}
