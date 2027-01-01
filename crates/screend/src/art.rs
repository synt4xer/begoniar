/// User-supplied verbatim 14x30 Unicode Braille art for the begoniar Status Screen.
pub const BRAILLE_ART: &[&str] = &[
    "⣇⣿⠘⣿⣿⣿⡿⡿⣟⣟⢟⢟⢝⠵⡝⣿⡿⢂⣼⣿⣷⣌⠩⡫⡻⣝⠹⢿⣿⣷",
    "⡆⣿⣆⠱⣝⡵⣝⢅⠙⣿⢕⢕⢕⢕⢝⣥⢒⠅⣿⣿⣿⡿⣳⣌⠪⡪⣡⢑⢝⣇",
    "⡆⣿⣿⣦⠹⣳⣳⣕⢅⠈⢗⢕⢕⢕⢕⢕⢈⢆⠟⠋⠉⠁⠉⠉⠁⠈⠼⢐⢕⢽",
    "⡗⢰⣶⣶⣦⣝⢝⢕⢕⠅⡆⢕⢕⢕⢕⢕⣴⠏⣠⡶⠛⡉⡉⡛⢶⣦⡀⠐⣕⢕",
    "⡝⡄⢻⢟⣿⣿⣷⣕⣕⣅⣿⣔⣕⣵⣵⣿⣿⢠⣿⢠⣮⡈⣌⠨⠅⠹⣷⡀⢱⢕",
    "⡝⡵⠟⠈⢀⣀⣀⡀⠉⢿⣿⣿⣿⣿⣿⣿⣿⣼⣿⢈⡋⠴⢿⡟⣡⡇⣿⡇⡀⢕",
    "⡝⠁⣠⣾⠟⡉⡉⡉⠻⣦⣻⣿⣿⣿⣿⣿⣿⣿⣿⣧⠸⣿⣦⣥⣿⡇⡿⣰⢗⢄",
    "⠁⢰⣿⡏⣴⣌⠈⣌⠡⠈⢻⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣬⣉⣉⣁⣄⢖⢕⢕⢕",
    "⡀⢻⣿⡇⢙⠁⠴⢿⡟⣡⡆⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣷⣵⣵⣿",
    "⡻⣄⣻⣿⣌⠘⢿⣷⣥⣿⠇⣿⣿⣿⣿⣿⣿⠛⠻⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿",
    "⣷⢄⠻⣿⣟⠿⠦⠍⠉⣡⣾⣿⣿⣿⣿⣿⣿⢸⣿⣦⠙⣿⣿⣿⣿⣿⣿⣿⣿⠟",
    "⡕⡑⣑⣈⣻⢗⢟⢞⢝⣻⣿⣿⣿⣿⣿⣿⣿⠸⣿⠿⠃⣿⣿⣿⣿⣿⣿⡿⠁⣠",
    "⡝⡵⡈⢟⢕⢕⢕⢕⣵⣿⣿⣿⣿⣿⣿⣿⣿⣿⣶⣶⣿⣿⣿⣿⣿⠿⠋⣀⣈⠙",
    "⡝⡵⡕⡀⠑⠳⠿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⠿⠛⢉⡠⡲⡫⡪⡪⡣",
];

/// Returns the `(cols, rows)` cell dimensions of a Braille art slice.
pub fn braille_dimensions(lines: &[&str]) -> (usize, usize) {
    let rows = lines.len();
    let cols = lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(0);
    (cols, rows)
}

/// Decodes a Unicode Braille character (`U+2800..=U+28FF`) into its 8-dot bitmask.
pub fn decode_braille_cell(ch: char) -> Option<u8> {
    let cp = ch as u32;
    if (0x2800..=0x28FF).contains(&cp) {
        Some((cp - 0x2800) as u8)
    } else {
        None
    }
}

/// Returns `true` if the dot at `(col, row)` in a 2x4 Braille cell (`col` in 0..2, `row` in 0..4) is set.
pub fn braille_dot_is_set(mask: u8, col: usize, row: usize) -> bool {
    let bit = match (col, row) {
        (0, 0) => 0x01,
        (0, 1) => 0x02,
        (0, 2) => 0x04,
        (0, 3) => 0x40,
        (1, 0) => 0x08,
        (1, 1) => 0x10,
        (1, 2) => 0x20,
        (1, 3) => 0x80,
        _ => return false,
    };
    (mask & bit) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braille_art_is_14_by_30_and_all_valid_braille() {
        assert_eq!(braille_dimensions(BRAILLE_ART), (30, 14));
        for line in BRAILLE_ART {
            for ch in line.chars() {
                assert!(
                    decode_braille_cell(ch).is_some(),
                    "unexpected non-braille char: {ch:?}"
                );
            }
        }
    }

    #[test]
    fn decode_braille_dot_mapping() {
        assert_eq!(decode_braille_cell('⠀'), Some(0x00));
        assert_eq!(decode_braille_cell('⣿'), Some(0xFF));
        let mask = decode_braille_cell('⣇').unwrap(); // 0xC7: dots 1,2,3,7,8
        assert!(braille_dot_is_set(mask, 0, 0));
        assert!(braille_dot_is_set(mask, 0, 1));
        assert!(braille_dot_is_set(mask, 0, 2));
        assert!(braille_dot_is_set(mask, 0, 3));
        assert!(!braille_dot_is_set(mask, 1, 0));
        assert!(braille_dot_is_set(mask, 1, 3));
        assert_eq!(decode_braille_cell('A'), None);
    }
}
