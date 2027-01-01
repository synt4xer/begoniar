use std::fs;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuTimes {
    pub idle: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SystemSnapshot {
    pub os_name: String,
    pub alpine_version: String,
    pub kernel_release: String,
    pub active_slot: String,
    pub soc: String,
    pub cpu_cores: usize,
    pub cpu_percent: Option<u8>,
    pub mem_used_mib: u64,
    pub mem_total_mib: u64,
    pub data_used_gib: Option<f32>,
    pub data_total_gib: Option<f32>,
    pub cpu_temp_c: Option<f32>,
    pub battery_percent: Option<u8>,
    pub battery_voltage_v: Option<f32>,
    pub battery_status: String,
    pub battery_temp_c: Option<f32>,
    pub uptime_str: String,
    pub tailscale_ip: String,
    pub wlan_ip: String,
    pub podman_running: Option<usize>,
}

pub fn parse_os_release_version(content: &str) -> String {
    for line in content.lines() {
        if let Some(val) = line.strip_prefix("VERSION_ID=") {
            return val.trim().trim_matches('"').to_string();
        }
    }
    "unknown".to_string()
}

pub fn parse_boot_state_slot(json: &str) -> String {
    for line in json.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("\"active\"") {
            if let Some(val) = rest.trim_start().strip_prefix(':') {
                let slot = val.trim().trim_end_matches(',').trim().trim_matches('"');
                if !slot.is_empty() {
                    return slot.to_string();
                }
            }
        }
    }
    "?".to_string()
}

pub fn parse_proc_stat_cpu(content: &str) -> Option<CpuTimes> {
    let first = content.lines().find(|l| l.starts_with("cpu "))?;
    let mut vals = first
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse::<u64>().ok());
    let user = vals.next()?;
    let nice = vals.next()?;
    let system = vals.next()?;
    let idle = vals.next()?;
    let iowait = vals.next().unwrap_or(0);
    let irq = vals.next().unwrap_or(0);
    let softirq = vals.next().unwrap_or(0);
    let steal = vals.next().unwrap_or(0);
    let idle_all = idle.saturating_add(iowait);
    let total = user
        .saturating_add(nice)
        .saturating_add(system)
        .saturating_add(idle_all)
        .saturating_add(irq)
        .saturating_add(softirq)
        .saturating_add(steal);
    Some(CpuTimes {
        idle: idle_all,
        total,
    })
}

pub fn cpu_usage_percent(prev: &CpuTimes, curr: &CpuTimes) -> Option<u8> {
    let total_delta = curr.total.checked_sub(prev.total)?;
    if total_delta == 0 {
        return None;
    }
    let idle_delta = curr.idle.saturating_sub(prev.idle).min(total_delta);
    let busy = total_delta - idle_delta;
    Some(((busy * 100) / total_delta).min(100) as u8)
}

pub fn parse_meminfo_mib(content: &str) -> (u64, u64) {
    let mut total_kib = 0u64;
    let mut avail_kib = 0u64;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kib = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kib = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    let total_mib = total_kib / 1024;
    let used_mib = total_kib.saturating_sub(avail_kib) / 1024;
    (used_mib, total_mib)
}

pub fn format_uptime(content: &str) -> String {
    let secs = content
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

pub fn parse_ip_addr_show(output: &str) -> Option<String> {
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        while let Some(tok) = parts.next() {
            if tok == "inet" {
                if let Some(cidr) = parts.next() {
                    let ip = cidr.split('/').next().unwrap_or(cidr);
                    if !ip.is_empty() {
                        return Some(ip.to_string());
                    }
                }
            }
        }
    }
    None
}

pub fn parse_data_df_kib(output: &str) -> (Option<f32>, Option<f32>) {
    // BusyBox/GNU `df -k /data` second line: fs total used avail use% mount
    let Some(line) = output.lines().nth(1) else {
        return (None, None);
    };
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 4 {
        return (None, None);
    }
    let total_kib = cols[1].parse::<f64>().ok();
    let used_kib = cols[2].parse::<f64>().ok();
    let div = 1024.0 * 1024.0;
    (
        used_kib.map(|v| (v / div) as f32),
        total_kib.map(|v| (v / div) as f32),
    )
}

pub fn read_cpu_cores() -> usize {
    fs::read_to_string("/proc/cpuinfo")
        .map(|s| s.lines().filter(|l| l.starts_with("processor")).count())
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or(1)
}

fn read_kernel_release() -> String {
    if let Ok(s) = fs::read_to_string("/proc/sys/kernel/osrelease") {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "unknown".to_string()
}

fn read_cpu_temp_c() -> Option<f32> {
    let entries = fs::read_dir("/sys/class/thermal").ok()?;
    let mut best: Option<f32> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("thermal_zone") {
            continue;
        }
        let ty = fs::read_to_string(entry.path().join("type"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !(ty.contains("cpu") || ty.contains("soc") || ty.contains("ap")) {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(entry.path().join("temp")) {
            if let Ok(mc) = raw.trim().parse::<i64>() {
                let c = (mc as f32) / 1000.0;
                if (0.0..=120.0).contains(&c) {
                    best = Some(best.map_or(c, |b| b.max(c)));
                }
            }
        }
    }
    best
}

pub fn parse_battery_capacity(raw: &str) -> Option<u8> {
    let val = raw.trim().parse::<i64>().ok()?;
    if (0..=100).contains(&val) {
        Some(val as u8)
    } else {
        None
    }
}

pub fn parse_battery_voltage_v(raw: &str) -> Option<f32> {
    let uv = raw.trim().parse::<i64>().ok()?;
    let v = (uv as f32) / 1_000_000.0;
    if v > 0.0 && v < 10.0 {
        Some(v)
    } else {
        None
    }
}

pub fn normalize_battery_status(raw_status: &str, external_power_online: bool) -> String {
    if raw_status.eq_ignore_ascii_case("charging") && !external_power_online {
        "Discharging".to_string()
    } else {
        raw_status.to_string()
    }
}

fn read_supply_online(name: &str) -> bool {
    fs::read_to_string(format!("/sys/class/power_supply/{name}/online"))
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .is_some_and(|v| v != 0)
}

fn read_battery() -> (Option<u8>, Option<f32>, String, Option<f32>) {
    let base = "/sys/class/power_supply/battery";
    let percent = fs::read_to_string(format!("{base}/capacity"))
        .ok()
        .and_then(|s| parse_battery_capacity(&s));
    let voltage_v = fs::read_to_string(format!("{base}/voltage_now"))
        .ok()
        .and_then(|s| parse_battery_voltage_v(&s));
    let external_online =
        read_supply_online("usb") || read_supply_online("ac") || read_supply_online("charger");
    let raw_status = fs::read_to_string(format!("{base}/status"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let status = normalize_battery_status(&raw_status, external_online);
    let temp = fs::read_to_string(format!("{base}/temp"))
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .map(|v| (v as f32) / 10.0);
    (percent, voltage_v, status, temp)
}

fn read_iface_ip(iface: &str) -> String {
    let Ok(out) = Command::new("ip")
        .args(["-4", "-o", "addr", "show", iface])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return "n/a".to_string();
    };
    if !out.status.success() {
        return "n/a".to_string();
    }
    parse_ip_addr_show(&String::from_utf8_lossy(&out.stdout)).unwrap_or_else(|| "n/a".to_string())
}

fn read_data_df() -> (Option<f32>, Option<f32>) {
    let Ok(out) = Command::new("df")
        .args(["-k", "/data"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return (None, None);
    };
    if !out.status.success() {
        return (None, None);
    }
    parse_data_df_kib(&String::from_utf8_lossy(&out.stdout))
}

/// Runs `podman ps -q` with a strict wall-clock timeout (ADR-0005: 2s, awake-only).
pub fn query_podman_running(timeout: Duration) -> Option<usize> {
    let mut child = Command::new("podman")
        .args(["ps", "-q"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let out = child.wait_with_output().ok()?;
                let text = String::from_utf8_lossy(&out.stdout);
                return Some(text.lines().filter(|l| !l.trim().is_empty()).count());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
}

pub fn collect_snapshot(prev_cpu: &mut Option<CpuTimes>, podman_running: Option<usize>) -> SystemSnapshot {
    let os_release = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let alpine_version = parse_os_release_version(&os_release);
    let kernel_release = read_kernel_release();
    let boot_state = fs::read_to_string("/data/boot-state.json").unwrap_or_default();
    let active_slot = parse_boot_state_slot(&boot_state);
    let cpu_cores = read_cpu_cores();

    let curr_cpu = fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|s| parse_proc_stat_cpu(&s));
    let cpu_percent = match (&*prev_cpu, &curr_cpu) {
        (Some(p), Some(c)) => cpu_usage_percent(p, c),
        _ => None,
    };
    if curr_cpu.is_some() {
        *prev_cpu = curr_cpu;
    }

    let (mem_used_mib, mem_total_mib) = fs::read_to_string("/proc/meminfo")
        .map(|s| parse_meminfo_mib(&s))
        .unwrap_or((0, 0));
    let (data_used_gib, data_total_gib) = read_data_df();
    let cpu_temp_c = read_cpu_temp_c();
    let (battery_percent, battery_voltage_v, battery_status, battery_temp_c) = read_battery();
    let uptime_str = fs::read_to_string("/proc/uptime")
        .map(|s| format_uptime(&s))
        .unwrap_or_else(|_| "n/a".to_string());
    let tailscale_ip = read_iface_ip("tailscale0");
    let wlan_ip = read_iface_ip("wlan0");

    SystemSnapshot {
        os_name: "begoniar".to_string(),
        alpine_version,
        kernel_release,
        active_slot,
        soc: "MT6785".to_string(),
        cpu_cores,
        cpu_percent,
        mem_used_mib,
        mem_total_mib,
        data_used_gib,
        data_total_gib,
        cpu_temp_c,
        battery_percent,
        battery_voltage_v,
        battery_status,
        battery_temp_c,
        uptime_str,
        tailscale_ip,
        wlan_ip,
        podman_running,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_core_proc_and_sys_strings() {
        assert_eq!(parse_os_release_version("NAME=\"Alpine\"\nVERSION_ID=3.21.2\n"), "3.21.2");
        assert_eq!(parse_boot_state_slot("{\n  \"active\": \"b\",\n  \"healthy\": \"b\"\n}\n"), "b");

        let p1 = parse_proc_stat_cpu("cpu  100 0 50 850 0 0 0 0\n").unwrap();
        let p2 = parse_proc_stat_cpu("cpu  150 0 100 950 0 0 0 0\n").unwrap();
        assert_eq!(cpu_usage_percent(&p1, &p2), Some(50));

        assert_eq!(parse_meminfo_mib("MemTotal:       6000000 kB\nMemAvailable:   4000000 kB\n"), (1953, 5859));
        assert_eq!(format_uptime("90061.5 1234.0\n"), "1d 1h 1m");
        assert_eq!(
            parse_ip_addr_show("12: tailscale0    inet 100.64.0.10/32 scope global tailscale0\n"),
            Some("100.64.0.10".to_string())
        );
        let (used, total) = parse_data_df_kib("Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/sdc44 115343360 12582912 102760448 11% /data\n");
        assert!((used.unwrap() - 12.0).abs() < 0.01);
        assert!((total.unwrap() - 110.0).abs() < 0.01);

        assert_eq!(parse_battery_capacity("78\n"), Some(78));
        assert_eq!(parse_battery_capacity("-1\n"), None);
        assert_eq!(parse_battery_capacity("101\n"), None);
        assert!((parse_battery_voltage_v("3791000\n").unwrap() - 3.791).abs() < 0.001);
        assert_eq!(parse_battery_voltage_v("-1\n"), None);
    }

    #[test]
    fn normalizes_battery_status_when_external_supplies_offline() {
        assert_eq!(normalize_battery_status("Charging", false), "Discharging");
        assert_eq!(normalize_battery_status("charging", false), "Discharging");
        assert_eq!(normalize_battery_status("Charging", true), "Charging");
        for status in ["Discharging", "Full", "Not charging", "unknown"] {
            assert_eq!(normalize_battery_status(status, false), status);
            assert_eq!(normalize_battery_status(status, true), status);
        }
    }
}
