use stage1::boot_flow::{
    eviocgkey_request, key_override_from_events, key_override_from_key_bits, parse_uevent_partname,
    BootConfig, EVIOCGKEY_LEN, INPUT_EVENT_SIZE,
};
use stage1::boot_state::{
    decide_boot, write_boot_state_atomic, BootDecision, BootState, KeyOverride, Slot,
};
use stage1::{
    select_udc, shell_tty_path, usb_gadget_dirs, usb_gadget_links, usb_gadget_writes,
    DISPLAY_BLANK_WRITES, EARLY_MOUNTS, GADGET_ROOT, PERSISTENT_BIND_MOUNTS, USB0_CIDR,
    WRITABLE_TMPFS_MOUNTS,
};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{symlink, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const O_NONBLOCK: i32 = 0x800;

fn log_msg(msg: &str) {
    let line = format!("<6>stage1: {msg}\n");
    eprintln!("stage1: {msg}");
    if let Ok(mut kmsg) = OpenOptions::new().write(true).open("/dev/kmsg") {
        let _ = kmsg.write_all(line.as_bytes());
    }
}

fn main() {
    log_msg("begoniar initrd starting");

    mount_early_filesystems();
    populate_dev_nodes();
    blank_display();

    if let Err(e) = configure_usb_gadget() {
        log_msg(&format!("usb gadget setup skipped/failed: {e}"));
    }

    let cmdline = fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let cfg = BootConfig::from_cmdline(&cmdline);
    log_msg(&format!(
        "config userdata={} key_window_ms={} skip_vendor={}",
        cfg.userdata_dev, cfg.key_window_ms, cfg.skip_vendor
    ));

    if cfg.force_rescue {
        rescue_shell("cmdline begoniar.rescue=1");
    }

    let key_override = if cfg.force_key != KeyOverride::None {
        eprintln!("stage1: cmdline force_key={:?}", cfg.force_key);
        cfg.force_key
    } else {
        poll_volume_keys(&cfg.input_dir, cfg.key_window_ms)
    };

    if key_override == KeyOverride::UsbRescueMode {
        rescue_shell("volume-down rescue key held");
    }

    if let Err(e) = mount_and_switch_root(&cfg, key_override) {
        rescue_shell(&e);
    }
}

fn mount_early_filesystems() {
    for m in EARLY_MOUNTS {
        let _ = fs::create_dir_all(m.target);
        if m.fstype == "devtmpfs" && Path::new("/dev/null").exists() {
            eprintln!("stage1: {} already mounted", m.target);
            continue;
        }
        let status = Command::new("mount")
            .args(["-t", m.fstype, m.source, m.target])
            .status();
        match status {
            Ok(s) if s.success() => eprintln!("stage1: mounted {}", m.target),
            Ok(s) => eprintln!("stage1: mount {} exited with {s}", m.target),
            Err(e) => eprintln!("stage1: mount {} failed: {e}", m.target),
        }
    }
}

fn poll_volume_keys(input_dir: &str, window_ms: u64) -> KeyOverride {
    if window_ms == 0 {
        return KeyOverride::None;
    }
    let deadline = Instant::now() + Duration::from_millis(window_ms);
    let mut files = open_input_event_files(input_dir);
    if files.is_empty() {
        log_msg(&format!(
            "no input event devices under {input_dir}; waiting {window_ms}ms"
        ));
        thread::sleep(Duration::from_millis(window_ms));
        return KeyOverride::None;
    }

    let names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    log_msg(&format!(
        "polling volume keys on [{}] for {window_ms}ms",
        names.join(",")
    ));

    let mut ioctl_err_logged = vec![false; files.len()];
    let mut non_zero_logged = vec![false; files.len()];
    let mut override_found = KeyOverride::None;
    let mut buf = [0u8; INPUT_EVENT_SIZE * 16];
    while Instant::now() < deadline {
        for (idx, (name, f)) in files.iter_mut().enumerate() {
            match poll_held_key_override(f) {
                Ok((KeyOverride::UsbRescueMode, _)) => {
                    log_msg(&format!("held Vol-Down detected on {name}"));
                    return KeyOverride::UsbRescueMode;
                }
                Ok((KeyOverride::ForceAlternateSlot, _)) => {
                    if override_found != KeyOverride::ForceAlternateSlot {
                        log_msg(&format!("held Vol-Up detected on {name}"));
                    }
                    override_found = KeyOverride::ForceAlternateSlot;
                }
                Ok((KeyOverride::None, true)) => {
                    if !non_zero_logged[idx] {
                        log_msg(&format!("EVIOCGKEY non-zero bits on {name} (other key)"));
                        non_zero_logged[idx] = true;
                    }
                }
                Ok((KeyOverride::None, false)) => {}
                Err(err) => {
                    if !ioctl_err_logged[idx] {
                        log_msg(&format!("EVIOCGKEY failed on {name}: {err}"));
                        ioctl_err_logged[idx] = true;
                    }
                }
            }
            match f.read(&mut buf) {
                Ok(n) if n >= INPUT_EVENT_SIZE => {
                    let ev = key_override_from_events(&buf[..n]);
                    match ev {
                        KeyOverride::UsbRescueMode => {
                            log_msg(&format!("event Vol-Down detected on {name}"));
                            return KeyOverride::UsbRescueMode;
                        }
                        KeyOverride::ForceAlternateSlot => {
                            if override_found != KeyOverride::ForceAlternateSlot {
                                log_msg(&format!("event Vol-Up detected on {name}"));
                            }
                            override_found = KeyOverride::ForceAlternateSlot;
                        }
                        KeyOverride::None => {}
                    }
                }
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    log_msg(&format!("poll_volume_keys done: {override_found:?}"));
    override_found
}

#[cfg(target_os = "linux")]
extern "C" {
    fn ioctl(fd: i32, request: usize, ...) -> i32;
}

#[cfg(target_os = "linux")]
fn poll_held_key_override(file: &File) -> Result<(KeyOverride, bool), String> {
    use std::os::unix::io::AsRawFd;
    let mut bits = [0u8; EVIOCGKEY_LEN];
    let rc = unsafe { ioctl(file.as_raw_fd(), eviocgkey_request(bits.len()), bits.as_mut_ptr()) };
    if rc >= 0 {
        let non_zero = bits.iter().any(|&b| b != 0);
        Ok((key_override_from_key_bits(&bits), non_zero))
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

#[cfg(not(target_os = "linux"))]
fn poll_held_key_override(_file: &File) -> Result<(KeyOverride, bool), String> {
    Ok((KeyOverride::None, false))
}

fn open_input_event_files(input_dir: &str) -> Vec<(String, File)> {
    let Ok(entries) = fs::read_dir(input_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("event") {
            continue;
        }
        if let Ok(f) = OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(entry.path())
        {
            files.push((name, f));
        }
    }
    files
}

fn wait_for_path(path: &str, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if Path::new(path).exists() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn resolve_block_device(path: &str) -> Option<String> {
    if Path::new(path).exists() {
        return Some(path.to_string());
    }
    let partname = path.strip_prefix("/dev/block/by-name/")?;
    let read_dir = fs::read_dir("/sys/class/block").ok()?;
    for entry in read_dir.flatten() {
        let dev_name = entry.file_name();
        let dev_name_str = dev_name.to_string_lossy();
        let uevent_path = entry.path().join("uevent");
        let Ok(uevent) = fs::read_to_string(uevent_path) else {
            continue;
        };
        if parse_uevent_partname(&uevent) == Some(partname) {
            let candidate = format!("/dev/{dev_name_str}");
            if Path::new(&candidate).exists() {
                return Some(candidate);
            }
        }
    }
    None
}

fn wait_for_block_device(path: &str, timeout_ms: u64) -> Option<String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if let Some(resolved) = resolve_block_device(path) {
            return Some(resolved);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn mount_and_switch_root(cfg: &BootConfig, key_override: KeyOverride) -> Result<(), String> {
    let userdata_dev = wait_for_block_device(&cfg.userdata_dev, 5000)
        .ok_or_else(|| format!("userdata device not found: {}", cfg.userdata_dev))?;

    fs::create_dir_all(&cfg.userdata_mount)
        .map_err(|e| format!("mkdir {}: {e}", cfg.userdata_mount))?;
    run_mount(&[
        "-t",
        "ext4",
        "-o",
        stage1::USERDATA_MOUNT_OPTS,
        &userdata_dev,
        &cfg.userdata_mount,
    ])?;
    eprintln!("stage1: mounted userdata {userdata_dev} -> {}", cfg.userdata_mount);

    let state_path_str = cfg.boot_state_path();
    let state_path = Path::new(&state_path_str);
    let state = load_or_init_boot_state(state_path, &cfg.userdata_mount)?;

    let (slot, next_state, rolled_back, overridden) = match decide_boot(&state, key_override) {
        BootDecision::Rescue { reason } => return Err(reason),
        BootDecision::BootSlot {
            slot,
            next_state,
            rolled_back,
            overridden,
        } => (slot, next_state, rolled_back, overridden),
    };

    log_msg(&format!(
        "selected slot={} rolled_back={} overridden={} attempts={}",
        slot.as_str(),
        rolled_back,
        overridden,
        next_state.attempts
    ));

    if next_state != state {
        write_boot_state_atomic(state_path, &next_state)
            .map_err(|e| format!("persist boot-state.json: {e}"))?;
    }

    let sqsh_path = format!("{}/{}", cfg.userdata_mount, slot.sqsh_filename());
    if !Path::new(&sqsh_path).exists() {
        return Err(format!("slot image missing: {sqsh_path}"));
    }

    fs::create_dir_all(&cfg.newroot).map_err(|e| format!("mkdir {}: {e}", cfg.newroot))?;
    run_mount(&["-t", "squashfs", "-o", "loop,ro,noatime", &sqsh_path, &cfg.newroot])?;
    eprintln!("stage1: loop-mounted {sqsh_path} -> {} (ro)", cfg.newroot);

    if !cfg.skip_vendor {
        for m in cfg.stock_mounts() {
            let Some(source) = resolve_block_device(&m.source) else {
                eprintln!("stage1: stock partition absent, skipping: {}", m.source);
                continue;
            };
            if !Path::new(&m.target).exists() {
                eprintln!("stage1: target mountpoint absent in slot, skipping: {}", m.target);
                continue;
            }
            match run_mount(&["-o", "ro,noatime", &source, &m.target]) {
                Ok(()) => eprintln!("stage1: mounted {source} -> {} (ro)", m.target),
                Err(e) => eprintln!("stage1: WARN ro mount {} failed: {e}", m.name),
            }
        }
    }

    let data_target = format!("{}/data", cfg.newroot);
    if Path::new(&data_target).exists() {
        run_mount(&["--bind", &cfg.userdata_mount, &data_target])?;
        eprintln!("stage1: bound {} -> {}", cfg.userdata_mount, data_target);
    } else {
        eprintln!("stage1: WARN {data_target} missing in slot image");
    }

    mount_writable_overlays(&cfg.newroot, &cfg.userdata_mount)?;

    eprintln!(
        "stage1: switch_root {} {}",
        cfg.newroot, cfg.switch_root_init
    );
    let err = Command::new("/bin/busybox")
        .args(["switch_root", &cfg.newroot, &cfg.switch_root_init])
        .exec();
    Err(format!("exec switch_root failed: {err}"))
}

fn mount_writable_overlays(newroot: &str, userdata_mount: &str) -> Result<(), String> {
    for spec in WRITABLE_TMPFS_MOUNTS {
        let target = format!("{newroot}{}", spec.target);
        if !Path::new(&target).exists() {
            eprintln!("stage1: tmpfs target absent in slot, skipping: {target}");
            continue;
        }
        run_mount(&["-t", "tmpfs", "-o", spec.options, "tmpfs", &target])?;
        eprintln!("stage1: mounted tmpfs -> {target} ({})", spec.options);
    }

    for bind in PERSISTENT_BIND_MOUNTS {
        let target = format!("{newroot}{}", bind.target);
        if !Path::new(&target).exists() {
            eprintln!("stage1: bind target absent in slot, skipping: {target}");
            continue;
        }
        let backing = format!("{userdata_mount}/{}", bind.userdata_subdir);
        fs::create_dir_all(&backing).map_err(|e| format!("mkdir {backing}: {e}"))?;
        run_mount(&["--bind", &backing, &target])?;
        eprintln!("stage1: bound {backing} -> {target}");
    }

    Ok(())
}

fn load_or_init_boot_state(state_path: &Path, userdata_mount: &str) -> Result<BootState, String> {
    if state_path.exists() {
        let raw = fs::read_to_string(state_path)
            .map_err(|e| format!("read {}: {e}", state_path.display()))?;
        return BootState::from_json(&raw)
            .map_err(|e| format!("invalid {}: {e}", state_path.display()));
    }

    let slot_a = format!("{}/{}", userdata_mount, Slot::A.sqsh_filename());
    if !Path::new(&slot_a).exists() {
        return Err(format!(
            "missing {} and fallback {}",
            state_path.display(),
            slot_a
        ));
    }
    let initial = BootState {
        active: Slot::A,
        healthy: Slot::A,
        pending: None,
        attempts: 0,
    };
    write_boot_state_atomic(state_path, &initial)
        .map_err(|e| format!("init {}: {e}", state_path.display()))?;
    eprintln!("stage1: initialized default boot-state.json at slot=a");
    Ok(initial)
}

fn run_mount(args: &[&str]) -> Result<(), String> {
    let status = Command::new("mount")
        .args(args)
        .status()
        .map_err(|e| format!("spawn mount {:?}: {e}", args))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("mount {:?} exited with {status}", args))
    }
}

fn blank_display() {
    for (path, value) in DISPLAY_BLANK_WRITES {
        if !Path::new(path).exists() {
            continue;
        }
        match fs::write(path, value) {
            Ok(()) => log_msg(&format!("display blanked via {path}")),
            Err(e) => log_msg(&format!("display blank {path} failed: {e}")),
        }
    }
}

fn populate_dev_nodes() {
    if !Path::new("/bin/mdev").exists() {
        return;
    }
    match Command::new("/bin/mdev").arg("-s").status() {
        Ok(s) if s.success() => log_msg("mdev -s completed"),
        Ok(s) => log_msg(&format!("mdev -s exited with {s}")),
        Err(e) => log_msg(&format!("mdev -s failed: {e}")),
    }
}

fn wait_for_udc(timeout_ms: u64) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if let Ok(read_dir) = fs::read_dir("/sys/class/udc") {
            let entries = read_dir
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned());
            if let Some(udc_name) = select_udc(entries) {
                return Ok(udc_name);
            }
        }
        if Instant::now() >= deadline {
            return Err("no UDC found under /sys/class/udc after wait".to_string());
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn configure_usb0_ip() {
    if !wait_for_path("/sys/class/net/usb0", 3000) {
        log_msg("usb0 netdev not present after UDC bind; skipping IP config");
        return;
    }
    let ip_bin = if Path::new("/bin/ip").exists() {
        "/bin/ip"
    } else {
        "ip"
    };
    let _ = Command::new(ip_bin)
        .args(["addr", "add", USB0_CIDR, "dev", "usb0"])
        .status();
    match Command::new(ip_bin)
        .args(["link", "set", "usb0", "up"])
        .status()
    {
        Ok(s) if s.success() => log_msg(&format!("configured usb0 {USB0_CIDR}")),
        Ok(s) => log_msg(&format!("ip link set usb0 up exited with {s}")),
        Err(e) => log_msg(&format!("ip link set usb0 up failed: {e}")),
    }
}

fn configure_usb_gadget() -> Result<(), String> {
    let udc_name = wait_for_udc(5000)?;

    for dir in usb_gadget_dirs(GADGET_ROOT) {
        fs::create_dir_all(&dir).map_err(|e| format!("mkdir {dir}: {e}"))?;
    }
    for (target, link) in usb_gadget_links(GADGET_ROOT) {
        if fs::symlink_metadata(&link).is_err() {
            symlink(&target, &link).map_err(|e| format!("symlink {link} -> {target}: {e}"))?;
        }
    }
    for (path, value) in usb_gadget_writes(GADGET_ROOT, &udc_name) {
        fs::write(&path, format!("{value}\n")).map_err(|e| format!("write {path}: {e}"))?;
    }
    log_msg(&format!("usb gadget bound to UDC {udc_name} (ncm+acm)"));
    configure_usb0_ip();
    Ok(())
}

fn rescue_shell(reason: &str) -> ! {
    eprintln!("stage1: ENTERING USB RESCUE MODE: {reason}");
    loop {
        if Path::new("/bin/sh").exists() {
            let mut cmd = Command::new("/bin/sh");
            if let Some(tty_path) = shell_tty_path(Path::new("/dev/ttyGS0").exists()) {
                match OpenOptions::new().read(true).write(true).open(tty_path) {
                    Ok(tty) => {
                        if let (Ok(out), Ok(err)) = (tty.try_clone(), tty.try_clone()) {
                            cmd.stdin(Stdio::from(tty))
                                .stdout(Stdio::from(out))
                                .stderr(Stdio::from(err));
                            eprintln!("stage1: binding /bin/sh to {tty_path}");
                        }
                    }
                    Err(e) => eprintln!("stage1: open {tty_path} failed: {e}"),
                }
            }
            let status = cmd.status();
            eprintln!("stage1: /bin/sh exited: {status:?}");
        } else {
            eprintln!("stage1: no /bin/sh present; idling");
        }
        thread::sleep(Duration::from_secs(2));
    }
}
