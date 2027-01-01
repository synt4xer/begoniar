use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use wmtd::device::{RealWmtDetectDevice, RealWmtDevice};
use wmtd::ioctl::{
    DEFAULT_DETECT_DEVICE_PATH, DEFAULT_FIRMWARE_DIR, O_NOCTTY, O_RDWR, POLLERR, POLLHUP,
    WMT_IOCTL_LPBK_POWER_CTRL, WMT_IOCTL_SET_LAUNCHER_KILL, WMT_IOCTL_SET_PATCH_INFO,
    WMT_IOCTL_SET_PATCH_NUM, WMT_IOCTL_SET_ROM_PATCH_INFO, WMT_IOCTL_SET_STP_MODE, WMT_POLL_EVENTS,
};
use wmtd::metrics::{format_http_response, render_prometheus, WmtMetricsSnapshot};
#[cfg(not(target_os = "linux"))]
use wmtd::protocol::WmtDaemon;
use wmtd::protocol::{
    detect_and_init, parse_mcu_patch_header, parse_rom_patch_header, WmtConfig, WmtDevice,
    WmtRomPatchInfo, WmtState, ROM_PATCH_HEADER_LEN,
};

const DEFAULT_METRICS_LISTEN: &str = "127.0.0.1:9109";

struct CliArgs {
    config: WmtConfig,
    detect_device: String,
    firmware_dir: String,
    poll_timeout_ms: i32,
    max_polls: Option<usize>,
    metrics_listen: String,
    dry_run: bool,
}

fn load_rom_patches(firmware_dir: &str) -> Vec<WmtRomPatchInfo> {
    let entries = match fs::read_dir(firmware_dir) {
        Ok(e) => e,
        Err(err) => {
            eprintln!("wmtd: cannot read firmware dir {firmware_dir}: {err}");
            return Vec::new();
        }
    };

    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("soc1_0_ram_") && n.ends_with("_hdr.bin"))
        .collect();
    names.sort();

    let mut patches = Vec::new();
    for name in names {
        let full = Path::new(firmware_dir).join(&name);
        let mut hdr = [0u8; ROM_PATCH_HEADER_LEN];
        let mut file = match File::open(&full) {
            Ok(f) => f,
            Err(err) => {
                eprintln!("wmtd: skipping {name}: open failed: {err}");
                continue;
            }
        };
        if let Err(err) = file.read_exact(&mut hdr) {
            eprintln!("wmtd: skipping {name}: header read failed: {err}");
            continue;
        }
        match parse_rom_patch_header(&name, &hdr) {
            Ok(Some(info)) => {
                eprintln!(
                    "wmtd: discovered ROM patch {name} type={} addr={:02x?}",
                    info.patch_type, info.address
                );
                patches.push(info);
            }
            Ok(None) => {}
            Err(err) => {
                eprintln!("wmtd: skipping {name}: {err}");
            }
        }
    }
    patches
}

fn load_mcu_patches(firmware_dir: &str) -> Vec<WmtRomPatchInfo> {
    let entries = match fs::read_dir(firmware_dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };

    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("soc1_0_patch_") && n.ends_with("_hdr.bin"))
        .collect();
    names.sort();

    let mut patches = Vec::new();
    for (idx, name) in names.iter().enumerate() {
        let full = Path::new(firmware_dir).join(name);
        let mut hdr = [0u8; ROM_PATCH_HEADER_LEN];
        let mut file = match File::open(&full) {
            Ok(f) => f,
            Err(err) => {
                eprintln!("wmtd: skipping MCU patch {name}: open failed: {err}");
                continue;
            }
        };
        if let Err(err) = file.read_exact(&mut hdr) {
            eprintln!("wmtd: skipping MCU patch {name}: header read failed: {err}");
            continue;
        }
        match parse_mcu_patch_header((idx + 1) as u32, name, &hdr) {
            Ok(info) => {
                eprintln!(
                    "wmtd: discovered MCU patch {name} seq={} addr={:02x?}",
                    info.patch_type, info.address
                );
                patches.push(info);
            }
            Err(err) => eprintln!("wmtd: skipping MCU patch {name}: {err}"),
        }
    }
    patches
}

#[cfg(target_os = "linux")]
fn run_linux_wmt(
    config: WmtConfig,
    rom_patches: Vec<WmtRomPatchInfo>,
    mcu_patches: Vec<WmtRomPatchInfo>,
    poll_timeout_ms: i32,
    max_polls: Option<usize>,
    metrics: Arc<Mutex<WmtMetricsSnapshot>>,
) -> Result<(), String> {
    let mut dev = RealWmtDevice::new();
    dev.open(&config.device_path, O_RDWR | O_NOCTTY)
        .map_err(|e| format!("open {} failed: {e}", config.device_path))?;
    dev.ioctl_u32(WMT_IOCTL_SET_STP_MODE, config.stp_mode)
        .map_err(|e| format!("WMT_IOCTL_SET_STP_MODE failed: {e}"))?;
    dev.ioctl_u32(WMT_IOCTL_SET_LAUNCHER_KILL, config.launcher_state)
        .map_err(|e| format!("WMT_IOCTL_SET_LAUNCHER_KILL failed: {e}"))?;

    for patch in &rom_patches {
        dev.ioctl_patch_info(WMT_IOCTL_SET_ROM_PATCH_INFO, patch)
            .map_err(|e| format!("WMT_IOCTL_SET_ROM_PATCH_INFO failed: {e}"))?;
    }

    if let Ok(mut s) = metrics.lock() {
        s.state = WmtState::LauncherRegistered;
    }

    // Spawn worker thread for `WMT_IOCTL_LPBK_POWER_CTRL` so main thread immediately polls
    // and responds to kernel `wmt_ctrl_ul_cmd` requests (`srh_patch`, `srh_rom_patch`).
    let raw_fd = dev
        .raw_fd()
        .ok_or_else(|| "missing open fd on /dev/stpwmt".to_string())?;
    let power_ctrl = config.power_ctrl;
    let metrics_pwr = Arc::clone(&metrics);
    let device_path_log = config.device_path.clone();
    let pwr_handle = thread::spawn(move || {
        match RealWmtDevice::ioctl_u32_fd(raw_fd, WMT_IOCTL_LPBK_POWER_CTRL, power_ctrl) {
            Ok(()) => {
                if let Ok(mut s) = metrics_pwr.lock() {
                    s.state = WmtState::Ready;
                }
                eprintln!("wmtd: brought up {device_path_log} (state=Ready)");
                Ok(())
            }
            Err(err) => {
                eprintln!("wmtd: power-on ioctl failed: {err}");
                Err(err)
            }
        }
    });

    let mut completed = 0usize;
    let mut cmd_buf = [0u8; 256];
    let mut mcu_registered = false;
    loop {
        if let Some(limit) = max_polls {
            if completed >= limit {
                break;
            }
        }

        let res = dev
            .poll(WMT_POLL_EVENTS, poll_timeout_ms)
            .map_err(|e| format!("poll failed: {e}"))?;
        if res.revents & (POLLERR | POLLHUP) != 0 {
            if let Ok(mut s) = metrics.lock() {
                s.poll_errors_total += 1;
            }
            return Err(format!(
                "WMT device poll returned error/hangup revents=0x{:x}",
                res.revents
            ));
        }

        if res.revents & WMT_POLL_EVENTS != 0 {
            match dev.read_cmd(&mut cmd_buf) {
                Ok(n) if n > 0 => {
                    let cmd = String::from_utf8_lossy(&cmd_buf[..n])
                        .trim_end_matches('\0')
                        .trim()
                        .to_string();
                    eprintln!("wmtd: kernel cmd: {cmd}");
                    match cmd.as_str() {
                        "srh_rom_patch" => {
                            for patch in &rom_patches {
                                let _ = dev.ioctl_patch_info(WMT_IOCTL_SET_ROM_PATCH_INFO, patch);
                            }
                            let _ = dev.write_resp(b"ok");
                        }
                        "srh_patch" => {
                            if !mcu_registered && !mcu_patches.is_empty() {
                                dev.ioctl_u32(WMT_IOCTL_SET_PATCH_NUM, mcu_patches.len() as u32)
                                    .map_err(|e| format!("WMT_IOCTL_SET_PATCH_NUM failed: {e}"))?;
                                for patch in &mcu_patches {
                                    dev.ioctl_patch_info(WMT_IOCTL_SET_PATCH_INFO, patch)
                                        .map_err(|e| {
                                            format!("WMT_IOCTL_SET_PATCH_INFO failed: {e}")
                                        })?;
                                }
                                mcu_registered = true;
                            }
                            let _ = dev.write_resp(b"ok");
                        }
                        _ => {
                            let _ = dev.write_resp(b"ok");
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => eprintln!("wmtd: read_cmd error: {err}"),
            }
        }

        completed += 1;
        if let Ok(mut s) = metrics.lock() {
            s.polls_total += 1;
        }
        if pwr_handle.is_finished() && max_polls.is_some() {
            break;
        }
    }

    if pwr_handle.is_finished() {
        match pwr_handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(format!("power-on failed: {err}")),
            Err(_) => return Err("power-on thread panicked".to_string()),
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn run_linux_wmt(
    config: WmtConfig,
    rom_patches: Vec<WmtRomPatchInfo>,
    _mcu_patches: Vec<WmtRomPatchInfo>,
    poll_timeout_ms: i32,
    max_polls: Option<usize>,
    metrics: Arc<Mutex<WmtMetricsSnapshot>>,
) -> Result<(), String> {
    let mut daemon =
        WmtDaemon::new(config, RealWmtDevice::new()).map_err(|e| format!("init failed: {e}"))?;
    daemon
        .bring_up_with_patches(&rom_patches)
        .map_err(|e| format!("bring-up failed: {e}"))?;
    if let Ok(mut s) = metrics.lock() {
        s.state = daemon.state();
    }
    daemon
        .run_loop_with_hook(poll_timeout_ms, max_polls, |_| {
            if let Ok(mut s) = metrics.lock() {
                s.polls_total += 1;
            }
        })
        .map_err(|e| format!("poll loop failed: {e}"))
}

fn parse_u32(raw: &str, flag: &str) -> Result<u32, String> {
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).map_err(|_| format!("invalid hex value for {flag}: {raw}"))
    } else {
        raw.parse::<u32>()
            .map_err(|_| format!("invalid integer value for {flag}: {raw}"))
    }
}

fn parse_args() -> Result<CliArgs, String> {
    let mut config = WmtConfig::default();
    let mut detect_device = DEFAULT_DETECT_DEVICE_PATH.to_string();
    let mut firmware_dir = DEFAULT_FIRMWARE_DIR.to_string();
    let mut poll_timeout_ms = -1i32;
    let mut max_polls = None;
    let mut metrics_listen = DEFAULT_METRICS_LISTEN.to_string();
    let mut dry_run = false;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--device" => {
                config.device_path = args
                    .next()
                    .ok_or_else(|| "--device requires a path".to_string())?;
            }
            "--detect-device" => {
                detect_device = args
                    .next()
                    .ok_or_else(|| "--detect-device requires a path".to_string())?;
            }
            "--firmware-dir" => {
                firmware_dir = args
                    .next()
                    .ok_or_else(|| "--firmware-dir requires a path".to_string())?;
            }
            "--stp-mode" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--stp-mode requires a value".to_string())?;
                config.stp_mode = parse_u32(&raw, "--stp-mode")?;
            }
            "--poll-timeout-ms" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--poll-timeout-ms requires a value".to_string())?;
                poll_timeout_ms = raw
                    .parse::<i32>()
                    .map_err(|_| format!("invalid integer for --poll-timeout-ms: {raw}"))?;
            }
            "--max-polls" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--max-polls requires a value".to_string())?;
                max_polls = Some(
                    raw.parse::<usize>()
                        .map_err(|_| format!("invalid integer for --max-polls: {raw}"))?,
                );
            }
            "--metrics-listen" => {
                metrics_listen = args
                    .next()
                    .ok_or_else(|| "--metrics-listen requires an address".to_string())?;
            }
            "--dry-run" => {
                dry_run = true;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: wmtd [--device PATH] [--detect-device PATH] [--stp-mode HEX|DEC] [--poll-timeout-ms MS] [--max-polls N] [--metrics-listen ADDR] [--dry-run]"
                );
                process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(CliArgs {
        config,
        detect_device,
        firmware_dir,
        poll_timeout_ms,
        max_polls,
        metrics_listen,
        dry_run,
    })
}

fn handle_client(mut stream: TcpStream, metrics: &Arc<Mutex<WmtMetricsSnapshot>>) {
    let mut buf = [0u8; 512];
    let n = match stream.read(&mut buf) {
        Ok(n) => n,
        Err(_) => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let body = metrics
        .lock()
        .map(|s| render_prometheus(&s))
        .unwrap_or_default();
    let resp = format_http_response(first_line, &body);
    let _ = stream.write_all(resp.as_bytes());
}

fn main() {
    let args = match parse_args() {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("wmtd: {err}");
            process::exit(2);
        }
    };

    if let Err(err) = args.config.validate() {
        eprintln!("wmtd: {err}");
        process::exit(2);
    }

    if args.dry_run {
        println!(
            "dry-run: open={} set_stp_mode=(0x{:x},0x{:x}) set_launcher_kill=(0x{:x},{}) lpbk_power_ctrl=(0x{:x},0x{:x}) poll_timeout_ms={} metrics_listen={}",
            args.config.device_path,
            WMT_IOCTL_SET_STP_MODE,
            args.config.stp_mode,
            WMT_IOCTL_SET_LAUNCHER_KILL,
            args.config.launcher_state,
            WMT_IOCTL_LPBK_POWER_CTRL,
            args.config.power_ctrl,
            args.poll_timeout_ms,
            args.metrics_listen
        );
        return;
    }

    let metrics = Arc::new(Mutex::new(WmtMetricsSnapshot::new(
        args.config.device_path.clone(),
    )));
    let listener = match TcpListener::bind(&args.metrics_listen) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("wmtd: bind {} failed: {err}", args.metrics_listen);
            process::exit(1);
        }
    };
    let metrics_srv = Arc::clone(&metrics);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            handle_client(stream, &metrics_srv);
        }
    });
    eprintln!("wmtd: metrics listening on {}", args.metrics_listen);

    let device_path = Path::new(&args.config.device_path);
    if !device_path.exists() && Path::new(&args.detect_device).exists() {
        let mut detector = RealWmtDetectDevice::new();
        match detect_and_init(&mut detector, &args.detect_device) {
            Ok(chip_id) => {
                eprintln!(
                    "wmtd: initialized {} (chip_id=0x{:x}), waiting for {}",
                    args.detect_device, chip_id, args.config.device_path
                );
            }
            Err(err) => {
                eprintln!("wmtd: detect/init on {} failed: {err}", args.detect_device);
                process::exit(1);
            }
        }
        drop(detector);

        let mut found = false;
        for _ in 0..50 {
            if device_path.exists() {
                found = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if !found {
            eprintln!(
                "wmtd: timed out waiting for {} after detect/init",
                args.config.device_path
            );
            process::exit(1);
        }
    }

    let rom_patches = load_rom_patches(&args.firmware_dir);
    let mcu_patches = load_mcu_patches(&args.firmware_dir);
    if let Err(err) = run_linux_wmt(
        args.config,
        rom_patches,
        mcu_patches,
        args.poll_timeout_ms,
        args.max_polls,
        metrics,
    ) {
        eprintln!("wmtd: {err}");
        process::exit(1);
    }
}
