//! Pure A/B boot-state machine, volume-key policy, and atomic JSON persistence.

use std::fmt;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MAX_BOOT_ATTEMPTS: u8 = 3;
pub const KEY_VOLUMEDOWN: u16 = 114;
pub const KEY_VOLUMEUP: u16 = 115;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    A,
    B,
}

impl Slot {
    pub fn other(self) -> Self {
        match self {
            Slot::A => Slot::B,
            Slot::B => Slot::A,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Slot::A => "a",
            Slot::B => "b",
        }
    }

    pub fn parse_str(value: &str) -> Option<Self> {
        Self::parse_strict(value.trim())
    }

    pub fn parse_strict(value: &str) -> Option<Self> {
        match value {
            "a" => Some(Slot::A),
            "b" => Some(Slot::B),
            _ => None,
        }
    }

    pub fn sqsh_filename(self) -> &'static str {
        match self {
            Slot::A => "slot-a.sqsh",
            Slot::B => "slot-b.sqsh",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootState {
    pub active: Slot,
    pub healthy: Slot,
    pub pending: Option<Slot>,
    pub attempts: u8,
}

impl BootState {
    /// Serializes to canonical JSON matching `begoniar-boot-ok` shell parser.
    pub fn to_json(&self) -> String {
        let pending = match self.pending {
            Some(slot) => format!("\"{}\"", slot.as_str()),
            None => "null".to_string(),
        };
        format!(
            "{{\n  \"active\": \"{}\",\n  \"healthy\": \"{}\",\n  \"pending\": {pending},\n  \"attempts\": {}\n}}\n",
            self.active.as_str(),
            self.healthy.as_str(),
            self.attempts
        )
    }

    /// Parses canonical or compact JSON for `boot-state.json` without external dependencies.
    /// Enforces a strict object schema: exact required keys, no duplicates, no trailing garbage.
    pub fn from_json(input: &str) -> Result<Self, BootStateError> {
        let mut p = JsonParser::new(input);
        p.skip_ws();
        p.expect_byte(b'{')?;
        p.skip_ws();

        let mut active: Option<Slot> = None;
        let mut healthy: Option<Slot> = None;
        let mut pending: Option<Option<Slot>> = None;
        let mut attempts: Option<u8> = None;

        if p.peek_byte() == Some(b'}') {
            return Err(BootStateError("empty boot-state object".to_string()));
        }

        loop {
            p.skip_ws();
            let key = p.parse_simple_string()?;
            p.skip_ws();
            p.expect_byte(b':')?;
            p.skip_ws();

            match key {
                "active" => {
                    if active.is_some() {
                        return Err(BootStateError("duplicate 'active' field".to_string()));
                    }
                    let val = p.parse_simple_string()?;
                    active = Some(
                        Slot::parse_strict(val)
                            .ok_or_else(|| BootStateError(format!("invalid 'active': \"{val}\"")))?,
                    );
                }
                "healthy" => {
                    if healthy.is_some() {
                        return Err(BootStateError("duplicate 'healthy' field".to_string()));
                    }
                    let val = p.parse_simple_string()?;
                    healthy = Some(
                        Slot::parse_strict(val)
                            .ok_or_else(|| BootStateError(format!("invalid 'healthy': \"{val}\"")))?,
                    );
                }
                "pending" => {
                    if pending.is_some() {
                        return Err(BootStateError("duplicate 'pending' field".to_string()));
                    }
                    if p.consume_literal("null") {
                        pending = Some(None);
                    } else {
                        let val = p.parse_simple_string()?;
                        let slot = Slot::parse_strict(val)
                            .ok_or_else(|| BootStateError(format!("invalid 'pending': \"{val}\"")))?;
                        pending = Some(Some(slot));
                    }
                }
                "attempts" => {
                    if attempts.is_some() {
                        return Err(BootStateError("duplicate 'attempts' field".to_string()));
                    }
                    attempts = Some(p.parse_u8()?);
                }
                other => {
                    return Err(BootStateError(format!("unknown field '{other}'")));
                }
            }

            p.skip_ws();
            match p.next_byte() {
                Some(b',') => continue,
                Some(b'}') => break,
                Some(b) => {
                    return Err(BootStateError(format!(
                        "expected ',' or '}}', got byte 0x{b:02x}"
                    )));
                }
                None => return Err(BootStateError("unexpected EOF inside object".to_string())),
            }
        }

        p.skip_ws();
        if !p.is_eof() {
            return Err(BootStateError("trailing data after JSON object".to_string()));
        }

        Ok(Self {
            active: active.ok_or_else(|| BootStateError("missing 'active' field".to_string()))?,
            healthy: healthy.ok_or_else(|| BootStateError("missing 'healthy' field".to_string()))?,
            pending: pending.ok_or_else(|| BootStateError("missing 'pending' field".to_string()))?,
            attempts: attempts.ok_or_else(|| BootStateError("missing 'attempts' field".to_string()))?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootStateError(pub String);

impl fmt::Display for BootStateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOverride {
    None,
    ForceAlternateSlot,
    UsbRescueMode,
}

pub fn classify_key_code(code: u16) -> KeyOverride {
    match code {
        KEY_VOLUMEUP => KeyOverride::ForceAlternateSlot,
        KEY_VOLUMEDOWN => KeyOverride::UsbRescueMode,
        _ => KeyOverride::None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootDecision {
    BootSlot {
        slot: Slot,
        next_state: BootState,
        rolled_back: bool,
        overridden: bool,
    },
    Rescue {
        reason: String,
    },
}

/// Computes the next boot target and state transition without performing I/O.
pub fn decide_boot(state: &BootState, key: KeyOverride) -> BootDecision {
    match key {
        KeyOverride::UsbRescueMode => BootDecision::Rescue {
            reason: "volume-down rescue key held".to_string(),
        },
        KeyOverride::ForceAlternateSlot => {
            let base = state.pending.unwrap_or(state.active);
            let slot = base.other();
            BootDecision::BootSlot {
                slot,
                next_state: *state,
                rolled_back: false,
                overridden: true,
            }
        }
        KeyOverride::None => {
            if let Some(pending) = state.pending {
                if state.attempts >= MAX_BOOT_ATTEMPTS {
                    return BootDecision::BootSlot {
                        slot: state.healthy,
                        next_state: BootState {
                            active: state.healthy,
                            healthy: state.healthy,
                            pending: None,
                            attempts: 0,
                        },
                        rolled_back: true,
                        overridden: false,
                    };
                }
                return BootDecision::BootSlot {
                    slot: pending,
                    next_state: BootState {
                        active: pending,
                        healthy: state.healthy,
                        pending: Some(pending),
                        attempts: state.attempts.saturating_add(1),
                    },
                    rolled_back: false,
                    overridden: false,
                };
            }

            if state.active != state.healthy {
                if state.attempts >= MAX_BOOT_ATTEMPTS {
                    return BootDecision::BootSlot {
                        slot: state.healthy,
                        next_state: BootState {
                            active: state.healthy,
                            healthy: state.healthy,
                            pending: None,
                            attempts: 0,
                        },
                        rolled_back: true,
                        overridden: false,
                    };
                }
                return BootDecision::BootSlot {
                    slot: state.active,
                    next_state: BootState {
                        active: state.active,
                        healthy: state.healthy,
                        pending: None,
                        attempts: state.attempts.saturating_add(1),
                    },
                    rolled_back: false,
                    overridden: false,
                };
            }

            BootDecision::BootSlot {
                slot: state.active,
                next_state: *state,
                rolled_back: false,
                overridden: false,
            }
        }
    }
}

/// Atomically writes `boot-state.json` via temp file -> fsync -> rename -> dir fsync.
pub fn write_boot_state_atomic(path: &Path, state: &BootState) -> Result<(), BootStateError> {
    let parent = path
        .parent()
        .ok_or_else(|| BootStateError(format!("path has no parent: {}", path.display())))?;
    let tmp_path: PathBuf = parent.join(format!(
        ".boot-state.json.tmp.{}",
        std::process::id()
    ));

    let mut tmp = File::create(&tmp_path)
        .map_err(|e| BootStateError(format!("create {}: {e}", tmp_path.display())))?;
    tmp.write_all(state.to_json().as_bytes())
        .map_err(|e| BootStateError(format!("write {}: {e}", tmp_path.display())))?;
    tmp.sync_all()
        .map_err(|e| BootStateError(format!("fsync {}: {e}", tmp_path.display())))?;
    drop(tmp);

    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        BootStateError(format!(
            "rename {} -> {}: {e}",
            tmp_path.display(),
            path.display()
        ))
    })?;

    let dir = File::open(parent)
        .map_err(|e| BootStateError(format!("open dir {}: {e}", parent.display())))?;
    dir.sync_all()
        .map_err(|e| BootStateError(format!("fsync dir {}: {e}", parent.display())))?;
    Ok(())
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = self.peek_byte()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek_byte() {
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), BootStateError> {
        match self.next_byte() {
            Some(b) if b == expected => Ok(()),
            Some(b) => Err(BootStateError(format!(
                "expected '{}', got byte 0x{b:02x}",
                expected as char
            ))),
            None => Err(BootStateError(format!(
                "expected '{}', got EOF",
                expected as char
            ))),
        }
    }

    fn consume_literal(&mut self, lit: &str) -> bool {
        let lit_bytes = lit.as_bytes();
        if self.bytes[self.pos..].starts_with(lit_bytes) {
            self.pos += lit_bytes.len();
            true
        } else {
            false
        }
    }

    fn parse_simple_string(&mut self) -> Result<&'a str, BootStateError> {
        self.expect_byte(b'"')?;
        let start = self.pos;
        while let Some(b) = self.next_byte() {
            if b == b'"' {
                let end = self.pos - 1;
                return Ok(&self.src[start..end]);
            }
            if b == b'\\' || b < 0x20 {
                return Err(BootStateError(
                    "unsupported escape or control char in string".to_string(),
                ));
            }
        }
        Err(BootStateError("unterminated JSON string".to_string()))
    }

    fn parse_u8(&mut self) -> Result<u8, BootStateError> {
        let start = self.pos;
        while let Some(b) = self.peek_byte() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(BootStateError("expected integer for 'attempts'".to_string()));
        }
        let raw = &self.src[start..self.pos];
        if raw.len() > 1 && raw.starts_with('0') {
            return Err(BootStateError(format!(
                "leading zeros not allowed in 'attempts': {raw}"
            )));
        }
        raw.parse::<u8>()
            .map_err(|e| BootStateError(format!("invalid 'attempts' '{raw}': {e}")))
    }
}
