use crate::art::{braille_dimensions, braille_dot_is_set, decode_braille_cell, BRAILLE_ART};
use crate::font::{glyph, FONT_HEIGHT, FONT_WIDTH};
use crate::metrics::SystemSnapshot;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

pub const DEFAULT_FB_DEV: &str = "/dev/fb0";
pub const DEFAULT_FB_SYSFS: &str = "/sys/class/graphics/fb0";
pub const DEFAULT_BACKLIGHT_DIR: &str = "/sys/class/leds/lcd-backlight";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const BLACK: Self = Self { r: 0, g: 0, b: 0, a: 255 };
    pub const LIGHT: Self = Self { r: 230, g: 237, b: 243, a: 255 };
    pub const MUTED: Self = Self { r: 139, g: 148, b: 158, a: 255 };
    pub const GREEN: Self = Self { r: 63, g: 185, b: 80, a: 255 };
    pub const AMBER: Self = Self { r: 210, g: 153, b: 34, a: 255 };
    pub const RED: Self = Self { r: 248, g: 81, b: 73, a: 255 };
    pub const DIVIDER: Self = Self { r: 48, g: 54, b: 61, a: 255 };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FbGeometry {
    pub xres: usize,
    pub yres: usize,
    pub stride: usize,
    pub bpp: usize,
}

impl FbGeometry {
    pub fn frame_bytes(&self) -> usize {
        self.stride * self.yres
    }

    pub fn from_sysfs(sysfs_dir: &str) -> io::Result<Self> {
        let modes = fs::read_to_string(format!("{sysfs_dir}/modes")).unwrap_or_default();
        let vsize = fs::read_to_string(format!("{sysfs_dir}/virtual_size")).unwrap_or_default();
        let bpp_raw = fs::read_to_string(format!("{sysfs_dir}/bits_per_pixel"))?;
        let stride_raw = fs::read_to_string(format!("{sysfs_dir}/stride"))?;
        let (xres, yres) = parse_mode_resolution(&modes)
            .or_else(|| parse_virtual_size(&vsize))
            .unwrap_or((1080, 2340));
        let bpp = bpp_raw.trim().parse::<usize>().unwrap_or(32);
        let stride = stride_raw.trim().parse::<usize>().unwrap_or(xres * 4);
        Ok(Self { xres, yres, stride, bpp })
    }
}

fn parse_mode_resolution(modes: &str) -> Option<(usize, usize)> {
    // Format: "U:1080x2340p-0"
    let first = modes.lines().next()?.trim();
    let res_part = first.split(':').nth(1)?.split(['p', 'i', '-']).next()?;
    let (w, h) = res_part.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

fn parse_virtual_size(vsize: &str) -> Option<(usize, usize)> {
    let (w, h) = vsize.trim().split_once(',')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

pub struct Canvas {
    pub geom: FbGeometry,
    pub buf: Vec<u8>,
}

impl Canvas {
    pub fn new(geom: FbGeometry) -> Self {
        Self {
            buf: vec![0u8; geom.frame_bytes()],
            geom,
        }
    }

    pub fn clear(&mut self, color: Color) {
        if color == Color::BLACK {
            self.buf.fill(0);
            return;
        }
        self.fill_rect(0, 0, self.geom.xres, self.geom.yres, color);
    }

    #[inline]
    pub fn set_pixel(&mut self, x: usize, y: usize, color: Color) {
        if x >= self.geom.xres || y >= self.geom.yres || self.geom.bpp != 32 {
            return;
        }
        let off = y * self.geom.stride + x * 4;
        if off + 4 <= self.buf.len() {
            // mtkfb fbset reports rgba 8/0,8/8,8/16,8/24
            self.buf[off] = color.r;
            self.buf[off + 1] = color.g;
            self.buf[off + 2] = color.b;
            self.buf[off + 3] = color.a;
        }
    }

    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Color) {
        let x_end = x.saturating_add(w).min(self.geom.xres);
        let y_end = y.saturating_add(h).min(self.geom.yres);
        for py in y..y_end {
            for px in x..x_end {
                self.set_pixel(px, py, color);
            }
        }
    }

    pub fn draw_hline(&mut self, x: usize, y: usize, w: usize, thickness: usize, color: Color) {
        self.fill_rect(x, y, w, thickness, color);
    }

    pub fn draw_text(&mut self, x: usize, y: usize, text: &str, scale: usize, color: Color) {
        let s = scale.max(1);
        let advance = (FONT_WIDTH + 1) * s;
        let mut cx = x;
        for ch in text.chars() {
            let g = glyph(ch);
            for (row_idx, &row_bits) in g.iter().enumerate() {
                for col_idx in 0..FONT_WIDTH {
                    if (row_bits & (1u8 << (FONT_WIDTH - 1 - col_idx))) != 0 {
                        self.fill_rect(cx + col_idx * s, y + row_idx * s, s, s, color);
                    }
                }
            }
            cx = cx.saturating_add(advance);
            if cx >= self.geom.xres {
                break;
            }
        }
    }

    pub fn draw_braille_art(
        &mut self,
        lines: &[&str],
        top_y: usize,
        max_w: usize,
        color: Color,
    ) -> usize {
        let (cols, rows) = braille_dimensions(lines);
        if cols == 0 || rows == 0 {
            return top_y;
        }
        // Each Braille cell is 2x4 dots; compute crisp integer dot pitch & gap.
        let total_dot_cols = cols * 2;
        let pitch = (max_w / total_dot_cols).max(2);
        let dot_size = (pitch.saturating_sub(1)).max(1);
        let art_w = total_dot_cols * pitch;
        let start_x = self.geom.xres.saturating_sub(art_w) / 2;

        for (cell_row, line) in lines.iter().enumerate() {
            for (cell_col, ch) in line.chars().enumerate() {
                let Some(mask) = decode_braille_cell(ch) else {
                    continue;
                };
                for dr in 0..4 {
                    for dc in 0..2 {
                        if braille_dot_is_set(mask, dc, dr) {
                            let px = start_x + (cell_col * 2 + dc) * pitch;
                            let py = top_y + (cell_row * 4 + dr) * pitch;
                            self.fill_rect(px, py, dot_size, dot_size, color);
                        }
                    }
                }
            }
        }
        top_y + rows * 4 * pitch
    }
}

pub fn render_status_screen(canvas: &mut Canvas, snap: &SystemSnapshot) {
    canvas.clear(Color::BLACK);

    let pad_x = 56;
    let usable_w = canvas.geom.xres.saturating_sub(pad_x * 2);

    // 1. Braille art header
    let art_bottom = canvas.draw_braille_art(BRAILLE_ART, 90, usable_w, Color::LIGHT);

    let mut y = art_bottom + 48;
    let title_scale = 5;
    let label_scale = 3;
    let row_h = (FONT_HEIGHT * label_scale) + 28;
    let section_gap = 28;

    // 2. OS Identity
    canvas.draw_text(pad_x, y, &snap.os_name, title_scale, Color::GREEN);
    y += FONT_HEIGHT * title_scale + 16;

    let slot_color = if snap.active_slot == "a" || snap.active_slot == "b" {
        Color::GREEN
    } else {
        Color::AMBER
    };
    draw_kv(
        canvas,
        pad_x,
        y,
        "OS",
        &format!("Alpine {} (slot {})", snap.alpine_version, snap.active_slot),
        label_scale,
        slot_color,
    );
    y += row_h;

    draw_kv(canvas, pad_x, y, "KERNEL", &snap.kernel_release, label_scale, Color::LIGHT);
    y += row_h;

    canvas.draw_hline(pad_x, y + 8, usable_w, 2, Color::DIVIDER);
    y += section_gap;

    // 3. Hardware Specs
    draw_kv(
        canvas,
        pad_x,
        y,
        "SOC",
        &format!("{}  {} cores", snap.soc, snap.cpu_cores),
        label_scale,
        Color::LIGHT,
    );
    y += row_h;

    let data_spec = match snap.data_total_gib {
        Some(t) => format!("{:.0} GiB", t),
        None => "n/a".to_string(),
    };
    draw_kv(
        canvas,
        pad_x,
        y,
        "SPEC",
        &format!("RAM {} MiB  /data {}", snap.mem_total_mib, data_spec),
        label_scale,
        Color::LIGHT,
    );
    y += row_h;

    canvas.draw_hline(pad_x, y + 8, usable_w, 2, Color::DIVIDER);
    y += section_gap;

    // 4. Live Usage
    let cpu_str = snap
        .cpu_percent
        .map(|v| format!("{v}%"))
        .unwrap_or_else(|| "n/a".to_string());
    draw_kv(canvas, pad_x, y, "CPU", &cpu_str, label_scale, Color::LIGHT);
    y += row_h;

    draw_kv(
        canvas,
        pad_x,
        y,
        "RAM",
        &format_ram_usage(snap.mem_used_mib, snap.mem_total_mib),
        label_scale,
        Color::LIGHT,
    );
    y += row_h;

    let data_str = match (snap.data_used_gib, snap.data_total_gib) {
        (Some(u), Some(t)) => format!("{u:.1} / {t:.1} GiB"),
        _ => "n/a".to_string(),
    };
    draw_kv(canvas, pad_x, y, "DISK", &data_str, label_scale, Color::LIGHT);
    y += row_h;

    let (cpu_t_str, cpu_t_color) = temp_label(snap.cpu_temp_c, 65.0, 80.0);
    let (bat_t_str, bat_t_color) = temp_label(snap.battery_temp_c, 40.0, 45.0);
    let temp_color = if cpu_t_color == Color::RED || bat_t_color == Color::RED {
        Color::RED
    } else if cpu_t_color == Color::AMBER || bat_t_color == Color::AMBER {
        Color::AMBER
    } else {
        Color::GREEN
    };
    draw_kv(
        canvas,
        pad_x,
        y,
        "TEMP",
        &format!("CPU {cpu_t_str}  BAT {bat_t_str}"),
        label_scale,
        temp_color,
    );
    y += row_h;

    let bat_color = if snap.battery_status.eq_ignore_ascii_case("charging")
        || snap.battery_status.eq_ignore_ascii_case("full")
    {
        Color::GREEN
    } else {
        Color::AMBER
    };
    draw_kv(
        canvas,
        pad_x,
        y,
        "BATT",
        &format_battery_label(snap.battery_percent, snap.battery_voltage_v, &snap.battery_status),
        label_scale,
        bat_color,
    );
    y += row_h;

    draw_kv(canvas, pad_x, y, "UP", &snap.uptime_str, label_scale, Color::LIGHT);
    y += row_h;

    let ts_color = if snap.tailscale_ip == "n/a" { Color::AMBER } else { Color::GREEN };
    draw_kv(canvas, pad_x, y, "TAIL", &snap.tailscale_ip, label_scale, ts_color);
    y += row_h;

    let wlan_color = if snap.wlan_ip == "n/a" { Color::AMBER } else { Color::GREEN };
    draw_kv(canvas, pad_x, y, "WLAN", &snap.wlan_ip, label_scale, wlan_color);
    y += row_h;

    let podman_str = snap
        .podman_running
        .map(|n| format!("{n} running"))
        .unwrap_or_else(|| "n/a".to_string());
    let podman_color = match snap.podman_running {
        Some(n) if n > 0 => Color::GREEN,
        _ => Color::AMBER,
    };
    draw_kv(canvas, pad_x, y, "PODS", &podman_str, label_scale, podman_color);
}

fn draw_kv(
    canvas: &mut Canvas,
    x: usize,
    y: usize,
    label: &str,
    value: &str,
    scale: usize,
    value_color: Color,
) {
    canvas.draw_text(x, y, label, scale, Color::MUTED);
    let val_x = x + 7 * (FONT_WIDTH + 1) * scale;
    canvas.draw_text(val_x, y, value, scale, value_color);
}

fn temp_label(temp: Option<f32>, warn: f32, crit: f32) -> (String, Color) {
    match temp {
        Some(c) if c >= crit => (format!("{c:.1}C"), Color::RED),
        Some(c) if c >= warn => (format!("{c:.1}C"), Color::AMBER),
        Some(c) => (format!("{c:.1}C"), Color::GREEN),
        None => ("n/a".to_string(), Color::MUTED),
    }
}

pub struct DisplayHardware {
    fb_dev: String,
    fb_sysfs: String,
    backlight_dir: String,
    target_brightness: u32,
}

impl DisplayHardware {
    pub fn new(fb_dev: &str, fb_sysfs: &str, backlight_dir: &str) -> Self {
        let max_bl = fs::read_to_string(format!("{backlight_dir}/max_brightness"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(2047);
        // ADR-0005: low backlight (~25% of max_brightness)
        let target_brightness = ((max_bl as u64 * 25) / 100).max(1) as u32;
        Self {
            fb_dev: fb_dev.to_string(),
            fb_sysfs: fb_sysfs.to_string(),
            backlight_dir: backlight_dir.to_string(),
            target_brightness,
        }
    }

    pub fn write_frame(&self, buf: &[u8]) -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).open(&self.fb_dev)?;
        f.write_all(buf)?;
        f.flush()?;
        drop(f);
        // mtkfb on kernel 4.14 does not commit raw /dev/fb0 writes (and leaves
        // DISP_OVL0 pointing at the unmapped bootloader fb_pa) until pan_display
        // triggers primary_display_trigger(). Never write fb0/blank.
        let pan_path = format!("{}/pan", self.fb_sysfs);
        if Path::new(&pan_path).exists() {
            fs::write(&pan_path, "0,0\n")?;
        }
        Ok(())
    }

    pub fn set_awake(&self) {
        let bl_path = format!("{}/brightness", self.backlight_dir);
        if Path::new(&bl_path).exists() {
            let _ = fs::write(&bl_path, format!("{}\n", self.target_brightness));
        }
    }

    pub fn set_off(&self) {
        // Only control lcd-backlight brightness; never write /sys/class/graphics/fb0/blank
        // because mtkfb on kernel 4.14 hung and triggered a reboot on blank=4.
        let bl_path = format!("{}/brightness", self.backlight_dir);
        if Path::new(&bl_path).exists() {
            let _ = fs::write(&bl_path, "0\n");
        }
    }
}

impl Drop for DisplayHardware {
    fn drop(&mut self) {
        // Fail-safe: always turn backlight off on exit.
        self.set_off();
    }
}

fn format_battery_label(percent: Option<u8>, voltage_v: Option<f32>, status: &str) -> String {
    match (percent, voltage_v) {
        (Some(p), _) => format!("{p}% ({status})"),
        (None, Some(v)) => format!("n/a {v:.2}V ({status})"),
        (None, None) => format!("n/a ({status})"),
    }
}

fn format_ram_usage(used_mib: u64, total_mib: u64) -> String {
    if total_mib > 0 {
        let pct = (used_mib.saturating_mul(100) / total_mib).min(100);
        format!("{used_mib} / {total_mib} MiB ({pct}%)")
    } else {
        format!("{used_mib} / {total_mib} MiB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_battery_label_with_voltage_fallback() {
        assert_eq!(
            format_battery_label(Some(77), Some(4.02), "Discharging"),
            "77% (Discharging)"
        );
        assert_eq!(
            format_battery_label(None, Some(3.791), "Discharging"),
            "n/a 3.79V (Discharging)"
        );
        assert_eq!(
            format_battery_label(None, None, "Discharging"),
            "n/a (Discharging)"
        );
    }

    #[test]
    fn formats_ram_usage_with_percentage() {
        assert_eq!(format_ram_usage(1024, 5859), "1024 / 5859 MiB (17%)");
        assert_eq!(format_ram_usage(6000, 5859), "6000 / 5859 MiB (100%)");
        assert_eq!(format_ram_usage(512, 0), "512 / 0 MiB");
    }

    #[test]
    fn renders_braille_and_status_into_canvas_without_panic() {
        let geom = FbGeometry {
            xres: 1080,
            yres: 2340,
            stride: 4352,
            bpp: 32,
        };
        let mut canvas = Canvas::new(geom);
        let snap = SystemSnapshot {
            os_name: "begoniar".into(),
            alpine_version: "3.21.2".into(),
            kernel_release: "4.14.194+".into(),
            active_slot: "b".into(),
            soc: "MT6785".into(),
            cpu_cores: 8,
            cpu_percent: Some(12),
            mem_used_mib: 1024,
            mem_total_mib: 5859,
            data_used_gib: Some(12.3),
            data_total_gib: Some(110.0),
            cpu_temp_c: Some(41.5),
            battery_percent: Some(77),
            battery_voltage_v: Some(4.02),
            battery_status: "Discharging".into(),
            battery_temp_c: Some(33.8),
            uptime_str: "1h 23m".into(),
            tailscale_ip: "100.64.0.10".into(),
            wlan_ip: "192.168.1.50".into(),
            podman_running: Some(6),
        };
        render_status_screen(&mut canvas, &snap);
        assert!(canvas.buf.iter().any(|&b| b != 0));
    }

    #[test]
    fn parses_fb_mode_and_virtual_size() {
        assert_eq!(parse_mode_resolution("U:1080x2340p-0\n"), Some((1080, 2340)));
        assert_eq!(parse_virtual_size("1088,7104\n"), Some((1088, 7104)));
    }

    #[test]
    fn write_frame_commits_via_pan_without_touching_blank() {
        let dir = std::env::temp_dir().join(format!(
            "begoniar-screend-fb-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fb_path = dir.join("fb0");
        let pan_path = dir.join("pan");
        let bl_dir = dir.join("backlight");
        fs::create_dir_all(&bl_dir).unwrap();
        fs::write(&fb_path, []).unwrap();
        fs::write(&pan_path, "0,0\n").unwrap();
        fs::write(bl_dir.join("max_brightness"), "2047\n").unwrap();

        let hw = DisplayHardware::new(
            fb_path.to_str().unwrap(),
            dir.to_str().unwrap(),
            bl_dir.to_str().unwrap(),
        );
        // Clear pan sentinel to verify write_frame actually rewrites it.
        fs::write(&pan_path, "stale\n").unwrap();
        hw.write_frame(&[1, 2, 3, 4]).unwrap();

        assert_eq!(fs::read(&fb_path).unwrap(), vec![1, 2, 3, 4]);
        assert_eq!(fs::read_to_string(&pan_path).unwrap(), "0,0\n");
        assert!(!dir.join("blank").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
