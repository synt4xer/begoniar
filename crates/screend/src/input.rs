use crate::state::KEY_POWER;

pub const INPUT_EVENT_SIZE: usize = 24;

/// Parses a 64-bit Linux `struct input_event` into `(ev_type, code, value)`.
pub fn parse_input_event(bytes: &[u8]) -> Option<(u16, u16, i32)> {
    if bytes.len() < INPUT_EVENT_SIZE {
        return None;
    }
    let ev_type = u16::from_ne_bytes([bytes[16], bytes[17]]);
    let code = u16::from_ne_bytes([bytes[18], bytes[19]]);
    let value = i32::from_ne_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((ev_type, code, value))
}

/// Checks if a kernel `/proc/bus/input/devices` `B: KEY=...` bitmap line has `target_key` set.
/// Words are space-separated hex `unsigned long` (64-bit on aarch64), ordered MSB word first.
pub fn key_bitmap_has_bit(hex_words: &str, target_key: u16) -> bool {
    let words: Vec<&str> = hex_words.split_whitespace().collect();
    if words.is_empty() {
        return false;
    }
    let word_idx_from_lsb = (target_key as usize) / 64;
    let bit_in_word = (target_key as usize) % 64;
    if word_idx_from_lsb >= words.len() {
        return false;
    }
    let word_str = words[words.len() - 1 - word_idx_from_lsb];
    let Ok(val) = u64::from_str_radix(word_str, 16) else {
        return false;
    };
    (val & (1u64 << bit_in_word)) != 0
}

/// Parses `/proc/bus/input/devices` and returns `/dev/input/eventX` for the first device
/// reporting `KEY_POWER` (116).
pub fn find_power_key_event_device(content: &str) -> Option<String> {
    let mut current_event: Option<String> = None;
    let mut has_power_key = false;

    for line in content.lines().chain(std::iter::once("")) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if has_power_key {
                if let Some(ev) = current_event.take() {
                    return Some(format!("/dev/input/{ev}"));
                }
            }
            current_event = None;
            has_power_key = false;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("H: Handlers=") {
            for token in rest.split_whitespace() {
                if token.starts_with("event") && token[5..].chars().all(|c| c.is_ascii_digit()) {
                    current_event = Some(token.to_string());
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("B: KEY=") {
            if key_bitmap_has_bit(rest, KEY_POWER) {
                has_power_key = true;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEGONIA_INPUT_DEVICES: &str = r#"I: Bus=0019 Vendor=0000 Product=0000 Version=0000
N: Name="ACCDET"
H: Handlers=disp_tphint event0 
B: EV=23
B: KEY=40 0 0 0 0 6 400000000 0 0 0

I: Bus=0019 Vendor=2454 Product=6500 Version=0010
N: Name="mtk-kpd"
H: Handlers=disp_tphint event1 
B: EV=3
B: KEY=1c000000000000 0

I: Bus=001c Vendor=0000 Product=0000 Version=0000
N: Name="NVTCapacitiveTouchScreen"
H: Handlers=disp_tphint event2 
B: EV=b
B: KEY=400 0 0 8000 10000000000000 0
"#;

    #[test]
    fn finds_mtk_kpd_power_key_on_event1() {
        assert_eq!(
            find_power_key_event_device(BEGONIA_INPUT_DEVICES),
            Some("/dev/input/event1".to_string())
        );
    }

    #[test]
    fn parses_64bit_input_event() {
        let mut buf = [0u8; INPUT_EVENT_SIZE];
        buf[16..18].copy_from_slice(&1u16.to_ne_bytes());
        buf[18..20].copy_from_slice(&116u16.to_ne_bytes());
        buf[20..24].copy_from_slice(&1i32.to_ne_bytes());
        assert_eq!(parse_input_event(&buf), Some((1, 116, 1)));
        assert_eq!(parse_input_event(&buf[..10]), None);
    }
}
