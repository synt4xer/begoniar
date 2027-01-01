use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chargerd::metrics::render_prometheus;
use chargerd::policy::{evaluate, needs_suspend_reassert, ChargePolicy};
use chargerd::sysfs::{read_battery_snapshot, read_thermal_zones, ChargeActuator, RealSysfs};

struct Config {
    listen: String,
    interval_secs: u64,
    dry_run: bool,
    policy: ChargePolicy,
}

fn parse_args() -> Result<Config, String> {
    let mut cfg = Config {
        listen: "127.0.0.1:9108".to_string(),
        interval_secs: 30,
        dry_run: false,
        policy: ChargePolicy::default(),
    };

    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--listen" => {
                i += 1;
                cfg.listen = args.get(i).ok_or("--listen requires a value")?.clone();
            }
            "--interval-secs" => {
                i += 1;
                let v = args.get(i).ok_or("--interval-secs requires a value")?;
                cfg.interval_secs = v.parse().map_err(|_| format!("invalid interval: {v}"))?;
            }
            "--stop-capacity" => {
                i += 1;
                let v = args.get(i).ok_or("--stop-capacity requires a value")?;
                cfg.policy.stop_capacity = v.parse().map_err(|_| format!("invalid stop: {v}"))?;
            }
            "--start-capacity" => {
                i += 1;
                let v = args.get(i).ok_or("--start-capacity requires a value")?;
                cfg.policy.start_capacity = v.parse().map_err(|_| format!("invalid start: {v}"))?;
            }
            "--stop-voltage-mv" => {
                i += 1;
                let v = args.get(i).ok_or("--stop-voltage-mv requires a value")?;
                let mv: i64 = v.parse().map_err(|_| format!("invalid stop-voltage-mv: {v}"))?;
                cfg.policy.stop_voltage_uv = mv.saturating_mul(1000);
            }
            "--start-voltage-mv" => {
                i += 1;
                let v = args.get(i).ok_or("--start-voltage-mv requires a value")?;
                let mv: i64 = v.parse().map_err(|_| format!("invalid start-voltage-mv: {v}"))?;
                cfg.policy.start_voltage_uv = mv.saturating_mul(1000);
            }
            "--safety-voltage-mv" => {
                i += 1;
                let v = args.get(i).ok_or("--safety-voltage-mv requires a value")?;
                let mv: i64 = v.parse().map_err(|_| format!("invalid safety-voltage-mv: {v}"))?;
                cfg.policy.safety_voltage_uv = mv.saturating_mul(1000);
            }
            "--max-temp-c" => {
                i += 1;
                let v = args.get(i).ok_or("--max-temp-c requires a value")?;
                let c: i32 = v.parse().map_err(|_| format!("invalid max-temp-c: {v}"))?;
                cfg.policy.max_battery_temp_mc = c.saturating_mul(1000);
            }
            "--resume-temp-c" => {
                i += 1;
                let v = args.get(i).ok_or("--resume-temp-c requires a value")?;
                let c: i32 = v.parse().map_err(|_| format!("invalid resume-temp-c: {v}"))?;
                cfg.policy.resume_battery_temp_mc = c.saturating_mul(1000);
            }
            "--dry-run" => cfg.dry_run = true,
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    cfg.policy.validate()?;
    Ok(cfg)
}

fn handle_client(mut stream: TcpStream, metrics: &Arc<Mutex<String>>) {
    let mut buf = [0u8; 512];
    let n = match stream.read(&mut buf) {
        Ok(n) => n,
        Err(_) => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let is_metrics = first_line.starts_with("GET /metrics ") || first_line.starts_with("GET /metrics?");

    if is_metrics {
        let body = metrics.lock().map(|g| g.clone()).unwrap_or_default();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes());
    } else {
        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 10\r\nConnection: close\r\n\r\nnot found\n";
        let _ = stream.write_all(resp.as_bytes());
    }
}

fn main() {
    let cfg = match parse_args() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("chargerd: config error: {e}");
            std::process::exit(2);
        }
    };

    let metrics = Arc::new(Mutex::new(String::new()));
    let metrics_srv = Arc::clone(&metrics);
    let listen = cfg.listen.clone();

    let listener = match TcpListener::bind(&listen) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("chargerd: bind {listen} failed: {e}");
            std::process::exit(1);
        }
    };

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            handle_client(stream, &metrics_srv);
        }
    });

    eprintln!(
        "chargerd: listening on {listen} (stop={}%, start={}%, fallback_stop={:.3}V, fallback_start={:.3}V, safety_max={:.3}V, max_temp={}mC, interval={}s, dry_run={})",
        cfg.policy.stop_capacity,
        cfg.policy.start_capacity,
        cfg.policy.stop_voltage_uv as f64 / 1_000_000.0,
        cfg.policy.start_voltage_uv as f64 / 1_000_000.0,
        cfg.policy.safety_voltage_uv as f64 / 1_000_000.0,
        cfg.policy.max_battery_temp_mc,
        cfg.interval_secs,
        cfg.dry_run
    );

    let mut sysfs = RealSysfs;
    let mut capacity_invalid_logged = false;
    loop {
        match read_battery_snapshot(&sysfs) {
            Ok(snapshot) => {
                if snapshot.capacity.is_none() && !capacity_invalid_logged {
                    eprintln!(
                        "chargerd: warning: battery capacity unavailable (voltage={:.3}V temp={}mC); using voltage hysteresis fallback (stop={:.3}V, start={:.3}V) and thermal protection",
                        snapshot.voltage_uv as f64 / 1_000_000.0,
                        snapshot.temp_mc(),
                        cfg.policy.stop_voltage_uv as f64 / 1_000_000.0,
                        cfg.policy.start_voltage_uv as f64 / 1_000_000.0,
                    );
                    capacity_invalid_logged = true;
                } else if let Some(cap) = snapshot.capacity {
                    if capacity_invalid_logged {
                        eprintln!("chargerd: battery capacity recovered: {cap}%");
                        capacity_invalid_logged = false;
                    }
                }

                let zones = read_thermal_zones(&sysfs).unwrap_or_default();
                let decision = evaluate(&cfg.policy, &snapshot, snapshot.input_suspended);

                if decision.suspend_input != snapshot.input_suspended {
                    let cap_label = snapshot
                        .capacity
                        .map(|c| format!("{c}%"))
                        .unwrap_or_else(|| "n/a".to_string());
                    eprintln!(
                        "chargerd: capacity={} temp={}mC suspend {} -> {} ({})",
                        cap_label,
                        snapshot.temp_mc(),
                        snapshot.input_suspended,
                        decision.suspend_input,
                        decision.as_str()
                    );
                    if !cfg.dry_run {
                        if let Err(e) = sysfs.set_input_suspend(decision.suspend_input) {
                            eprintln!("chargerd: failed to set input_suspend: {e}");
                        }
                    }
                } else if needs_suspend_reassert(&decision, &snapshot) {
                    eprintln!(
                        "chargerd: warning: input_suspend=1 but current_now={}uA indicates active charging; re-asserting input_suspend (0 -> 1)",
                        snapshot.current_ua
                    );
                    if !cfg.dry_run {
                        if let Err(e) = sysfs.reassert_input_suspend() {
                            eprintln!("chargerd: failed to re-assert input_suspend: {e}");
                        }
                    }
                }

                let rendered = render_prometheus(&snapshot, &zones, &decision, &cfg.policy);
                if let Ok(mut guard) = metrics.lock() {
                    *guard = rendered;
                }
            }
            Err(e) => {
                eprintln!("chargerd: sysfs read error: {e}");
            }
        }
        thread::sleep(Duration::from_secs(cfg.interval_secs));
    }
}
