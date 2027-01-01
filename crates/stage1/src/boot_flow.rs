//! Pure boot configuration, cmdline parsing, stock mount specs, and evdev key parsing.

use crate::boot_state::{classify_key_code, KeyOverride};

pub const DEFAULT_USERDATA_DEV: &str = "/dev/block/by-name/userdata";
pub const DEFAULT_USERDATA_MOUNT: &str = "/mnt/userdata";
pub const DEFAULT_NEWROOT: &str = "/newroot";
pub const DEFAULT_BOOT_STATE_REL: &str = "boot-state.json";
pub const DEFAULT_KEY_WINDOW_MS: u64 = 3000;
pub const DEFAULT_INPUT_DIR: &str = "/dev/input";
pub const DEFAULT_SWITCH_ROOT_INIT: &str = "/sbin/init";

pub const INPUT_EVENT_SIZE: usize = 24;
pub const EV_KEY: u16 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StockMount {
    pub name: &'static str,
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootConfig {
    pub userdata_dev: String,
    pub userdata_mount: String,
    pub newroot: String,
    pub boot_state_rel: String,
    pub key_window_ms: u64,
    pub input_dir: String,
    pub skip_vendor: bool,
    pub switch_root_init: String,
    pub force_rescue: bool,
    pub force_key: KeyOverride,
}

impl Default for BootConfig {
    fn default() -> Self {
        Self {
            userdata_dev: DEFAULT_USERDATA_DEV.to_string(),
            userdata_mount: DEFAULT_USERDATA_MOUNT.to_string(),
            newroot: DEFAULT_NEWROOT.to_string(),
            boot_state_rel: DEFAULT_BOOT_STATE_REL.to_string(),
            key_window_ms: DEFAULT_KEY_WINDOW_MS,
            input_dir: DEFAULT_INPUT_DIR.to_string(),
            skip_vendor: false,
            switch_root_init: DEFAULT_SWITCH_ROOT_INIT.to_string(),
            force_rescue: false,
            force_key: KeyOverride::None,
        }
    }
}

impl BootConfig {
    /// Parses kernel cmdline tokens for `begoniar.*` overrides while preserving defaults.
    pub fn from_cmdline(cmdline: &str) -> Self {
        let mut cfg = Self::default();
        for token in cmdline.split_whitespace() {
            if let Some(val) = token.strip_prefix("begoniar.userdata=") {
                if is_abs_path(val) {
                    cfg.userdata_dev = val.to_string();
                }
            } else if let Some(val) = token.strip_prefix("begoniar.key_window_ms=") {
                if let Ok(ms) = val.parse::<u64>() {
                    cfg.key_window_ms = ms;
                }
            } else if let Some(val) = token.strip_prefix("begoniar.init=") {
                if is_abs_path(val) {
                    cfg.switch_root_init = val.to_string();
                }
            } else if token == "begoniar.skip_vendor=1" {
                cfg.skip_vendor = true;
            } else if token == "begoniar.rescue=1" {
                cfg.force_rescue = true;
            } else if let Some(val) = token.strip_prefix("begoniar.force_key=") {
                cfg.force_key = match val {
                    "up" => KeyOverride::ForceAlternateSlot,
                    "down" => KeyOverride::UsbRescueMode,
                    _ => KeyOverride::None,
                };
            }
        }
        cfg
    }

    pub fn boot_state_path(&self) -> String {
        format!("{}/{}", self.userdata_mount, self.boot_state_rel)
    }

    pub fn stock_mounts(&self) -> Vec<StockMount> {
        ["vendor", "nvdata", "nvram", "persist"]
            .into_iter()
            .map(|name| StockMount {
                name,
                source: format!("/dev/block/by-name/{name}"),
                target: format!("{}/{name}", self.newroot),
            })
            .collect()
    }
}

/// Extracts the GPT partition name (`PARTNAME=<name>`) from a sysfs block `uevent` payload.
pub fn parse_uevent_partname(uevent: &str) -> Option<&str> {
    uevent
        .lines()
        .find_map(|line| line.strip_prefix("PARTNAME="))
        .filter(|name| !name.is_empty())
}

/// Resolves a GPT partition name to `/dev/<block_dev>` using `(dev_name, uevent_text)` pairs.
pub fn resolve_partname_in_uevents<'a>(
    partname: &str,
    entries: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<String> {
    for (dev_name, uevent) in entries {
        if dev_name.is_empty() || dev_name.contains('/') {
            continue;
        }
        if parse_uevent_partname(uevent) == Some(partname) {
            return Some(format!("/dev/{dev_name}"));
        }
    }
    None
}

fn is_abs_path(s: &str) -> bool {
    s.starts_with('/') && s.len() > 1 && !s.contains('\0')
}

/// Parses one 64-bit Linux `struct input_event` (24 bytes) into `(type, code, value)`.
pub fn parse_input_event(buf: &[u8]) -> Option<(u16, u16, i32)> {
    if buf.len() < INPUT_EVENT_SIZE {
        return None;
    }
    let ev_type = u16::from_le_bytes([buf[16], buf[17]]);
    let code = u16::from_le_bytes([buf[18], buf[19]]);
    let value = i32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);
    Some((ev_type, code, value))
}

/// Number of bytes queried via `EVIOCGKEY` (covers keycodes 0..768).
pub const EVIOCGKEY_LEN: usize = 96;

/// Linux `EVIOCGKEY(len)` ioctl request number (`_IOR('E', 0x18, len)`).
pub const fn eviocgkey_request(len: usize) -> usize {
    (2usize << 30) | (len << 16) | ((b'E' as usize) << 8) | 0x18
}

/// Inspects an `EVIOCGKEY` bitmask for currently held volume keys.
/// Volume-Down (USB Rescue Mode) always takes precedence over Volume-Up (alternate slot).
pub fn key_override_from_key_bits(bits: &[u8]) -> KeyOverride {
    let is_set = |code: u16| -> bool {
        let byte = (code as usize) / 8;
        let bit = (code as usize) % 8;
        bits.get(byte).is_some_and(|b| (b & (1 << bit)) != 0)
    };
    if is_set(crate::boot_state::KEY_VOLUMEDOWN) {
        KeyOverride::UsbRescueMode
    } else if is_set(crate::boot_state::KEY_VOLUMEUP) {
        KeyOverride::ForceAlternateSlot
    } else {
        KeyOverride::None
    }
}

/// Scans a raw buffer of 64-bit `input_event` records and returns the highest-priority key override.
/// Volume-Down (USB Rescue Mode) always takes precedence over Volume-Up (alternate slot).
pub fn key_override_from_events(buf: &[u8]) -> KeyOverride {
    let mut override_found = KeyOverride::None;
    for chunk in buf.chunks_exact(INPUT_EVENT_SIZE) {
        if let Some((ev_type, code, value)) = parse_input_event(chunk) {
            if ev_type == EV_KEY && value >= 1 {
                match classify_key_code(code) {
                    KeyOverride::UsbRescueMode => return KeyOverride::UsbRescueMode,
                    KeyOverride::ForceAlternateSlot => {
                        override_found = KeyOverride::ForceAlternateSlot;
                    }
                    KeyOverride::None => {}
                }
            }
        }
    }
    override_found
}
