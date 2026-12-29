//! Pure `/dev/stpwmt` bring-up state machine behind the `WmtDevice` trait.

use std::io;

use crate::ioctl::{
    DEFAULT_DEVICE_PATH, DEFAULT_LAUNCHER_STATE, DEFAULT_POWER_CTRL, DEFAULT_STP_MODE, O_NOCTTY,
    O_RDWR, POLLERR, POLLHUP, WMT_IOCTL_LPBK_POWER_CTRL, WMT_IOCTL_SET_LAUNCHER_KILL,
    WMT_IOCTL_SET_STP_MODE, WMT_POLL_EVENTS,
};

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
