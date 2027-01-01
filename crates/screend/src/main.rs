use screend::fb::{
    render_status_screen, Canvas, DisplayHardware, FbGeometry, DEFAULT_BACKLIGHT_DIR,
    DEFAULT_FB_DEV, DEFAULT_FB_SYSFS,
};
use screend::input::{find_power_key_event_device, parse_input_event, INPUT_EVENT_SIZE};
use screend::metrics::{collect_snapshot, query_podman_running, CpuTimes};
use screend::state::{
    PowerButtonTracker, ScreenAction, ScreenState, AUTO_OFF_MS, REFRESH_INTERVAL_MS,
    SHORT_PRESS_MAX_MS,
};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const O_NONBLOCK: i32 = 0x800;
const POLLIN: i16 = 0x0001;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

static RUNNING: AtomicBool = AtomicBool::new(true);

extern "C" fn handle_signal(_sig: i32) {
    RUNNING.store(false, Ordering::SeqCst);
}

#[cfg(unix)]
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg(unix)]
#[repr(C)]
struct SigSet {
    // 1024-bit sigset_t covers both glibc and musl on aarch64/x86_64.
    bits: [u64; 16],
}

#[cfg(unix)]
#[repr(C)]
struct SigAction {
    sa_handler: extern "C" fn(i32),
    sa_mask: SigSet,
    sa_flags: i32,
    sa_restorer: usize,
}

#[cfg(unix)]
extern "C" {
    fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
    fn sigaction(signum: i32, act: *const SigAction, oldact: *mut SigAction) -> i32;
}

fn install_signal_handlers() {
    #[cfg(unix)]
    unsafe {
        // Use sa_flags = 0 (no SA_RESTART) so SIGINT/SIGTERM interrupts blocking poll(2).
        let act = SigAction {
            sa_handler: handle_signal,
            sa_mask: SigSet { bits: [0; 16] },
            sa_flags: 0,
            sa_restorer: 0,
        };
        sigaction(SIGINT, &act, std::ptr::null_mut());
        sigaction(SIGTERM, &act, std::ptr::null_mut());
    }
}

fn wait_for_input_or_timeout(fd: i32, timeout_ms: i32) {
    #[cfg(unix)]
    unsafe {
        let mut pfd = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        let _ = poll(&mut pfd, 1, timeout_ms);
    }
}

fn wake_screen(
    display: &DisplayHardware,
    canvas: &mut Canvas,
    prev_cpu: &mut Option<CpuTimes>,
    cached_podman: &mut Option<usize>,
    screen: &mut ScreenState,
    last_refresh_ms: &mut Option<u64>,
    now_ms: u64,
) {
    *cached_podman = query_podman_running(Duration::from_secs(2));
    let snap = collect_snapshot(prev_cpu, *cached_podman);
    render_status_screen(canvas, &snap);
    if let Err(e) = display.write_frame(&canvas.buf) {
        eprintln!("screend: write_frame failed: {e}");
        *screen = ScreenState::Off;
        display.set_off();
        *last_refresh_ms = None;
    } else {
        display.set_awake();
        *last_refresh_ms = Some(now_ms);
    }
}

fn main() {
    install_signal_handlers();

    let fb_dev = std::env::var("SCREEND_FB_DEV").unwrap_or_else(|_| DEFAULT_FB_DEV.to_string());
    let fb_sysfs =
        std::env::var("SCREEND_FB_SYSFS").unwrap_or_else(|_| DEFAULT_FB_SYSFS.to_string());
    let bl_dir = std::env::var("SCREEND_BACKLIGHT_DIR")
        .unwrap_or_else(|_| DEFAULT_BACKLIGHT_DIR.to_string());

    let geom = FbGeometry::from_sysfs(&fb_sysfs).unwrap_or(FbGeometry {
        xres: 1080,
        yres: 2340,
        stride: 4352,
        bpp: 32,
    });
    let display = DisplayHardware::new(&fb_dev, &fb_sysfs, &bl_dir);
    display.set_off();

    let input_path = std::env::var("SCREEND_INPUT_DEV").ok().or_else(|| {
        let devices = fs::read_to_string("/proc/bus/input/devices").ok()?;
        find_power_key_event_device(&devices)
    }).unwrap_or_else(|| "/dev/input/event1".to_string());

    eprintln!(
        "screend: fb={} ({}x{} stride={}) backlight={} input={}",
        fb_dev, geom.xres, geom.yres, geom.stride, bl_dir, input_path
    );

    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(&input_path)
        .unwrap_or_else(|e| {
            eprintln!("screend: failed to open {input_path}: {e}");
            std::process::exit(1);
        });

    let mut canvas = Canvas::new(geom);
    let mut screen = ScreenState::Off;
    let mut button = PowerButtonTracker::default();
    let mut prev_cpu: Option<CpuTimes> = None;
    let mut cached_podman: Option<usize> = None;
    let mut last_refresh_ms: Option<u64> = None;
    let start = Instant::now();
    let mut ev_buf = [0u8; INPUT_EVENT_SIZE * 8];
    let input_fd = input.as_raw_fd();

    // Show the status screen briefly on startup (auto-off after AUTO_OFF_MS),
    // which also triggers mtkfb pan_display to replace the bootloader splash.
    if screen.on_short_press(0, AUTO_OFF_MS) == ScreenAction::Wake {
        wake_screen(
            &display,
            &mut canvas,
            &mut prev_cpu,
            &mut cached_podman,
            &mut screen,
            &mut last_refresh_ms,
            0,
        );
    }

    while RUNNING.load(Ordering::SeqCst) {
        let now_ms = Instant::now().duration_since(start).as_millis() as u64;
        let timeout_ms = screen.poll_timeout_ms(now_ms, last_refresh_ms, REFRESH_INTERVAL_MS);
        wait_for_input_or_timeout(input_fd, timeout_ms);
        if !RUNNING.load(Ordering::SeqCst) {
            break;
        }

        let now_ms = Instant::now().duration_since(start).as_millis() as u64;

        let mut short_pressed = false;
        while let Ok(n) = input.read(&mut ev_buf) {
            if n < INPUT_EVENT_SIZE {
                break;
            }
            for chunk in ev_buf[..n].chunks_exact(INPUT_EVENT_SIZE) {
                if let Some((ev_type, code, value)) = parse_input_event(chunk) {
                    if button.on_event(ev_type, code, value, now_ms, SHORT_PRESS_MAX_MS) {
                        short_pressed = true;
                    }
                }
            }
        }

        if short_pressed {
            match screen.on_short_press(now_ms, AUTO_OFF_MS) {
                ScreenAction::Wake => {
                    wake_screen(
                        &display,
                        &mut canvas,
                        &mut prev_cpu,
                        &mut cached_podman,
                        &mut screen,
                        &mut last_refresh_ms,
                        now_ms,
                    );
                }
                ScreenAction::Sleep => {
                    display.set_off();
                    canvas.clear(screend::fb::Color::BLACK);
                    let _ = display.write_frame(&canvas.buf);
                    last_refresh_ms = None;
                }
                ScreenAction::Noop => {}
            }
        } else if screen.on_tick(now_ms) == ScreenAction::Sleep {
            display.set_off();
            canvas.clear(screend::fb::Color::BLACK);
            let _ = display.write_frame(&canvas.buf);
            last_refresh_ms = None;
        }

        if screen.is_on() {
            let due = last_refresh_ms
                .map(|last| now_ms.saturating_sub(last) >= REFRESH_INTERVAL_MS)
                .unwrap_or(true);
            if due {
                let snap = collect_snapshot(&mut prev_cpu, cached_podman);
                render_status_screen(&mut canvas, &snap);
                if let Err(e) = display.write_frame(&canvas.buf) {
                    eprintln!("screend: refresh write_frame failed: {e}");
                    screen = ScreenState::Off;
                    display.set_off();
                    last_refresh_ms = None;
                } else {
                    last_refresh_ms = Some(now_ms);
                }
            }
        }
    }

    drop(display);
}
