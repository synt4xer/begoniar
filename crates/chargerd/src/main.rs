use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chargerd::metrics::render_prometheus;
use chargerd::policy::{evaluate, ChargePolicy};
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
        "chargerd: listening on {listen} (stop={}%, start={}%, max_temp={}mC, interval={}s, dry_run={})",
        cfg.policy.stop_capacity,
        cfg.policy.start_capacity,
        cfg.policy.max_battery_temp_mc,
        cfg.interval_secs,
        cfg.dry_run
    );

    let mut sysfs = RealSysfs;
    loop {
        match read_battery_snapshot(&sysfs) {
            Ok(snapshot) => {
                let zones = read_thermal_zones(&sysfs).unwrap_or_default();
                let decision = evaluate(&cfg.policy, &snapshot, snapshot.input_suspended);

                if decision.suspend_input != snapshot.input_suspended {
                    eprintln!(
                        "chargerd: capacity={}% temp={}mC suspend {} -> {} ({})",
                        snapshot.capacity,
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
