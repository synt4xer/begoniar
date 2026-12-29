use std::env;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process;
use std::sync::{Arc, Mutex};
use std::thread;

use wmtd::device::RealWmtDevice;
use wmtd::ioctl::{
    WMT_IOCTL_LPBK_POWER_CTRL, WMT_IOCTL_SET_LAUNCHER_KILL, WMT_IOCTL_SET_STP_MODE,
};
use wmtd::metrics::{format_http_response, render_prometheus, WmtMetricsSnapshot};
use wmtd::protocol::{WmtConfig, WmtDaemon};

const DEFAULT_METRICS_LISTEN: &str = "127.0.0.1:9109";

struct CliArgs {
    config: WmtConfig,
    poll_timeout_ms: i32,
    max_polls: Option<usize>,
    metrics_listen: String,
    dry_run: bool,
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
                    "Usage: wmtd [--device PATH] [--stp-mode HEX|DEC] [--poll-timeout-ms MS] [--max-polls N] [--metrics-listen ADDR] [--dry-run]"
                );
                process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(CliArgs {
        config,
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

    let mut daemon = match WmtDaemon::new(args.config, RealWmtDevice::new()) {
        Ok(daemon) => daemon,
        Err(err) => {
            eprintln!("wmtd: failed to initialize daemon: {err}");
            process::exit(1);
        }
    };

    if let Err(err) = daemon.bring_up() {
        if let Ok(mut s) = metrics.lock() {
            s.state = daemon.state();
        }
        eprintln!("wmtd: bring-up failed in state {:?}: {err}", daemon.state());
        process::exit(1);
    }

    if let Ok(mut s) = metrics.lock() {
        s.state = daemon.state();
    }

    eprintln!(
        "wmtd: brought up {} (state={:?})",
        daemon.config().device_path,
        daemon.state()
    );

    let metrics_loop = Arc::clone(&metrics);
    if let Err(err) = daemon.run_loop_with_hook(args.poll_timeout_ms, args.max_polls, |_| {
        if let Ok(mut s) = metrics_loop.lock() {
            s.polls_total += 1;
        }
    }) {
        if let Ok(mut s) = metrics.lock() {
            s.poll_errors_total += 1;
        }
        eprintln!("wmtd: poll loop exited with error: {err}");
        process::exit(1);
    }
}
