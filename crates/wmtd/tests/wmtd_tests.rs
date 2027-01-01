use std::collections::VecDeque;
use std::io;

use wmtd::ioctl::{
    ior, iow, COMBO_IOCTL_DO_MODULE_INIT, COMBO_IOCTL_GET_SOC_CHIP_ID, COMBO_IOCTL_SET_CHIP_ID,
    O_NOCTTY, O_RDWR, POLLERR, POLLHUP, POLLIN, POLLRDNORM, WMT_DETECT_IOC_MAGIC,
    WMT_IOCTL_LPBK_POWER_CTRL, WMT_IOCTL_SET_LAUNCHER_KILL, WMT_IOCTL_SET_PATCH_INFO,
    WMT_IOCTL_SET_PATCH_NUM, WMT_IOCTL_SET_ROM_PATCH_INFO, WMT_IOCTL_SET_STP_MODE, WMT_IOC_MAGIC,
};
use wmtd::metrics::{format_http_response, render_prometheus, WmtMetricsSnapshot};
use wmtd::protocol::{
    detect_and_init, parse_mcu_patch_header, parse_rom_patch_header, PollResult, WmtConfig,
    WmtDaemon, WmtDetectDevice, WmtDevice, WmtRomPatchInfo, WmtState,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Open { path: String, flags: i32 },
    Ioctl { request: u64, arg: u32 },
    Poll { events: i16, timeout_ms: i32 },
}

struct MockWmtDevice {
    calls: Vec<Call>,
    fail_on_call: Option<usize>,
    poll_results: VecDeque<PollResult>,
}

impl MockWmtDevice {
    fn new() -> Self {
        Self {
            calls: Vec::new(),
            fail_on_call: None,
            poll_results: VecDeque::new(),
        }
    }

    fn with_failure_at(call_index: usize) -> Self {
        Self {
            calls: Vec::new(),
            fail_on_call: Some(call_index),
            poll_results: VecDeque::new(),
        }
    }

    fn push_poll_result(&mut self, revents: i16) {
        self.poll_results.push_back(PollResult { revents });
    }

    fn check_fail(&self) -> io::Result<()> {
        if self.fail_on_call == Some(self.calls.len() - 1) {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "injected device failure",
            ));
        }
        Ok(())
    }
}

impl WmtDevice for MockWmtDevice {
    fn open(&mut self, path: &str, flags: i32) -> io::Result<()> {
        self.calls.push(Call::Open {
            path: path.to_string(),
            flags,
        });
        self.check_fail()
    }

    fn ioctl_u32(&mut self, request: u64, arg: u32) -> io::Result<()> {
        self.calls.push(Call::Ioctl { request, arg });
        self.check_fail()
    }

    fn poll(&mut self, events: i16, timeout_ms: i32) -> io::Result<PollResult> {
        self.calls.push(Call::Poll { events, timeout_ms });
        self.check_fail()?;
        Ok(self
            .poll_results
            .pop_front()
            .unwrap_or(PollResult { revents: 0 }))
    }
}

#[test]
fn iow_encoding_matches_linux_stpwmt_ioctls() {
    assert_eq!(WMT_IOC_MAGIC, 0xa0);
    assert_eq!(iow(0xa0, 0x5, 4), 0x4004_a005);
    assert_eq!(iow(0xa0, 0xd, 4), 0x4004_a00d);
    assert_eq!(iow(0xa0, 0x7, 4), 0x4004_a007);
    assert_eq!(WMT_IOCTL_SET_STP_MODE, 0x4004_a005);
    assert_eq!(WMT_IOCTL_SET_LAUNCHER_KILL, 0x4004_a00d);
    assert_eq!(WMT_IOCTL_LPBK_POWER_CTRL, 0x4004_a007);
}

#[test]
fn replays_begonia_coldboot_stpwmt_sequence() {
    let mut mock = MockWmtDevice::new();
    mock.push_poll_result(POLLIN);

    let mut daemon = WmtDaemon::new(WmtConfig::default(), mock).expect("valid config");
    assert_eq!(daemon.state(), WmtState::Uninitialized);

    daemon.bring_up().expect("bring_up should succeed");
    assert_eq!(daemon.state(), WmtState::Ready);

    daemon
        .run_loop(-1, Some(1))
        .expect("single poll should succeed");

    let calls = daemon.into_device().calls;
    assert_eq!(
        calls,
        vec![
            Call::Open {
                path: "/dev/stpwmt".to_string(),
                flags: O_RDWR | O_NOCTTY,
            },
            Call::Ioctl {
                request: WMT_IOCTL_SET_STP_MODE,
                arg: 0x23,
            },
            Call::Ioctl {
                request: WMT_IOCTL_SET_LAUNCHER_KILL,
                arg: 0,
            },
            Call::Ioctl {
                request: WMT_IOCTL_LPBK_POWER_CTRL,
                arg: 0x2,
            },
            Call::Poll {
                events: POLLIN | POLLRDNORM,
                timeout_ms: -1,
            },
        ]
    );
}

#[test]
fn bring_up_stops_on_first_failure_and_keeps_last_state() {
    let mock = MockWmtDevice::with_failure_at(2);
    let mut daemon = WmtDaemon::new(WmtConfig::default(), mock).expect("valid config");

    let err = daemon.bring_up().expect_err("must fail on step 2");
    assert_eq!(err.kind(), io::ErrorKind::Other);
    assert_eq!(daemon.state(), WmtState::StpModeConfigured);
    assert_eq!(daemon.into_device().calls.len(), 3);
}

#[test]
fn poll_before_bring_up_is_rejected() {
    let mut daemon = WmtDaemon::new(WmtConfig::default(), MockWmtDevice::new()).unwrap();
    let err = daemon.poll_once(100).expect_err("must reject poll");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn run_loop_fails_loudly_on_pollerr_or_pollhup() {
    for revents in [POLLERR, POLLHUP] {
        let mut mock = MockWmtDevice::new();
        mock.push_poll_result(revents);
        let mut daemon = WmtDaemon::new(WmtConfig::default(), mock).unwrap();
        daemon.bring_up().unwrap();

        let err = daemon
            .run_loop(100, Some(3))
            .expect_err("error revents must abort loop");
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    }
}

#[test]
fn config_rejects_empty_device_path() {
    let config = WmtConfig {
        device_path: "   ".to_string(),
        ..WmtConfig::default()
    };
    let err = WmtDaemon::new(config, MockWmtDevice::new())
        .err()
        .expect("empty path must fail");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn render_prometheus_includes_state_and_counters() {
    let mut snapshot = WmtMetricsSnapshot::new("/dev/stpwmt".to_string());
    snapshot.state = wmtd::protocol::WmtState::Ready;
    snapshot.polls_total = 42;
    snapshot.poll_errors_total = 1;

    let rendered = render_prometheus(&snapshot);
    assert!(rendered.contains("begoniar_wmtd_ready 1\n"));
    assert!(rendered.contains("begoniar_wmtd_state_info{device=\"/dev/stpwmt\",state=\"ready\"} 1\n"));
    assert!(rendered.contains("begoniar_wmtd_polls_total 42\n"));
    assert!(rendered.contains("begoniar_wmtd_poll_errors_total 1\n"));
}

#[test]
fn render_prometheus_escapes_device_label_and_reports_not_ready() {
    let mut snapshot = WmtMetricsSnapshot::new("/dev/\"wmt\"\n\\x".to_string());
    snapshot.state = wmtd::protocol::WmtState::StpModeConfigured;

    let rendered = render_prometheus(&snapshot);
    assert!(rendered.contains("begoniar_wmtd_ready 0\n"));
    assert!(rendered.contains(
        "begoniar_wmtd_state_info{device=\"/dev/\\\"wmt\\\"\\n\\\\x\",state=\"stp_mode_configured\"} 1\n"
    ));
}

#[test]
fn format_http_response_routes_metrics_and_404() {
    let ok = format_http_response("GET /metrics HTTP/1.1", "begoniar_wmtd_ready 1\n");
    assert!(ok.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(ok.contains("Content-Type: text/plain; version=0.0.4\r\n"));
    assert!(ok.ends_with("begoniar_wmtd_ready 1\n"));

    let ok_query = format_http_response("GET /metrics?foo=1 HTTP/1.1", "x\n");
    assert!(ok_query.starts_with("HTTP/1.1 200 OK\r\n"));

    let not_found = format_http_response("GET /health HTTP/1.1", "ignored");
    assert!(not_found.starts_with("HTTP/1.1 404 Not Found\r\n"));
}

#[test]
fn run_loop_with_hook_counts_successful_polls() {
    let mut mock = MockWmtDevice::new();
    mock.push_poll_result(POLLIN);
    mock.push_poll_result(POLLIN);

    let mut daemon = WmtDaemon::new(WmtConfig::default(), mock).unwrap();
    daemon.bring_up().unwrap();

    let mut count = 0u64;
    daemon
        .run_loop_with_hook(100, Some(2), |_| count += 1)
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn exhaustive_bring_up_failure_states_reject_subsequent_calls() {
    let expected = [
        (0usize, WmtState::Uninitialized),
        (1usize, WmtState::Opened),
        (2usize, WmtState::StpModeConfigured),
        (3usize, WmtState::LauncherRegistered),
    ];

    for (fail_at, expected_state) in expected {
        let mut daemon =
            WmtDaemon::new(WmtConfig::default(), MockWmtDevice::with_failure_at(fail_at)).unwrap();
        let err = daemon
            .bring_up()
            .expect_err("injected failure must abort bring_up");
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert_eq!(daemon.state(), expected_state);

        let poll_err = daemon
            .poll_once(10)
            .expect_err("poll_once must be rejected when not Ready");
        assert_eq!(poll_err.kind(), io::ErrorKind::InvalidInput);

        if expected_state != WmtState::Uninitialized {
            let retry_err = daemon
                .bring_up()
                .expect_err("bring_up must be rejected after partial transition");
            assert_eq!(retry_err.kind(), io::ErrorKind::InvalidInput);
        }
    }

    // Calling bring_up again once Ready must also be rejected.
    let mut ready = WmtDaemon::new(WmtConfig::default(), MockWmtDevice::new()).unwrap();
    ready.bring_up().unwrap();
    assert_eq!(ready.state(), WmtState::Ready);
    let err = ready.bring_up().expect_err("second bring_up must fail");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn metrics_and_http_response_fuzz_invariants() {
    let states = [
        WmtState::Uninitialized,
        WmtState::Opened,
        WmtState::StpModeConfigured,
        WmtState::LauncherRegistered,
        WmtState::Ready,
    ];
    let alphabet = ['/', 'a', '"', '\\', '\n', ' ', '{', '}', '0'];
    let mut seed: u64 = 0x517c_c1b7_2722_0a95;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for i in 0..256usize {
        let len = (next_u64() as usize) % 32;
        let mut device = String::with_capacity(len);
        for _ in 0..len {
            let idx = (next_u64() as usize) % alphabet.len();
            device.push(alphabet[idx]);
        }

        let mut snap = WmtMetricsSnapshot::new(device);
        snap.state = states[i % states.len()];
        snap.polls_total = next_u64();
        snap.poll_errors_total = next_u64();

        let body = render_prometheus(&snap);
        let ready_line = if snap.state == WmtState::Ready {
            "begoniar_wmtd_ready 1\n"
        } else {
            "begoniar_wmtd_ready 0\n"
        };
        assert!(body.contains(ready_line));

        // The state_info metric line must stay single-line despite newlines in device path.
        let info_lines: Vec<&str> = body
            .lines()
            .filter(|l| l.starts_with("begoniar_wmtd_state_info{"))
            .collect();
        assert_eq!(info_lines.len(), 1);
        assert!(info_lines[0].ends_with("} 1"));

        let resp_ok = format_http_response("GET /metrics HTTP/1.1", &body);
        assert!(resp_ok.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(resp_ok.contains(&format!("Content-Length: {}\r\n", body.len())));
        assert!(resp_ok.ends_with(&body));

        let resp_404 = format_http_response(&format!("GET /{} HTTP/1.1", snap.polls_total), &body);
        assert!(resp_404.starts_with("HTTP/1.1 404 Not Found\r\n"));
    }
}

struct MockWmtDetectDevice {
    calls: Vec<Call>,
    responses: VecDeque<io::Result<i32>>,
}

impl MockWmtDetectDevice {
    fn new(responses: Vec<io::Result<i32>>) -> Self {
        Self {
            calls: Vec::new(),
            responses: responses.into(),
        }
    }
}

impl WmtDetectDevice for MockWmtDetectDevice {
    fn open(&mut self, path: &str, flags: i32) -> io::Result<()> {
        self.calls.push(Call::Open {
            path: path.to_string(),
            flags,
        });
        Ok(())
    }

    fn ioctl_ret(&mut self, request: u64, arg: u32) -> io::Result<i32> {
        self.calls.push(Call::Ioctl { request, arg });
        self.responses.pop_front().unwrap_or(Ok(0))
    }
}

#[test]
fn wmtdetect_ioctl_encoding_matches_linux_headers() {
    assert_eq!(WMT_DETECT_IOC_MAGIC, b'w');
    assert_eq!(iow(b'w', 1, 4), 0x4004_7701);
    assert_eq!(ior(b'w', 3, 4), 0x8004_7703);
    assert_eq!(ior(b'w', 4, 4), 0x8004_7704);
    assert_eq!(COMBO_IOCTL_SET_CHIP_ID, 0x4004_7701);
    assert_eq!(COMBO_IOCTL_GET_SOC_CHIP_ID, 0x8004_7703);
    assert_eq!(COMBO_IOCTL_DO_MODULE_INIT, 0x8004_7704);
}

#[test]
fn detect_and_init_runs_chip_probe_and_module_init_sequence() {
    let mut mock = MockWmtDetectDevice::new(vec![Ok(0x6785), Ok(0), Ok(0)]);
    let chip_id = detect_and_init(&mut mock, "/dev/wmtdetect").expect("detect_and_init succeeds");
    assert_eq!(chip_id, 0x6785);
    assert_eq!(
        mock.calls,
        vec![
            Call::Open {
                path: "/dev/wmtdetect".to_string(),
                flags: O_RDWR | O_NOCTTY,
            },
            Call::Ioctl {
                request: COMBO_IOCTL_GET_SOC_CHIP_ID,
                arg: 0,
            },
            Call::Ioctl {
                request: COMBO_IOCTL_SET_CHIP_ID,
                arg: 0x6785,
            },
            Call::Ioctl {
                request: COMBO_IOCTL_DO_MODULE_INIT,
                arg: 0x6785,
            },
        ]
    );
}

#[test]
fn detect_and_init_rejects_empty_path_and_invalid_chip_id() {
    let mut mock = MockWmtDetectDevice::new(vec![]);
    let err = detect_and_init(&mut mock, "   ").expect_err("empty path must fail");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

    let mut bad_chip = MockWmtDetectDevice::new(vec![Ok(0)]);
    let err = detect_and_init(&mut bad_chip, "/dev/wmtdetect").expect_err("0 chip id must fail");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(bad_chip.calls.len(), 2);
}

#[test]
fn rom_patch_info_layout_and_header_parser() {
    assert_eq!(std::mem::size_of::<WmtRomPatchInfo>(), 264);
    assert_eq!(WMT_IOCTL_SET_ROM_PATCH_INFO, iow(0xa0, 31, 8));

    let mut hdr = [0u8; 32];
    hdr[24..28].copy_from_slice(&[0x11, 0x00, 0x14, 0xf0]);
    hdr[28..32].copy_from_slice(&[0x00, 0x00, 0x00, 0x03]); // WMTDRV_TYPE_WIFI

    let info = parse_rom_patch_header("soc1_0_ram_wifi_2a_1_hdr.bin", &hdr)
        .expect("valid header")
        .expect("ram patch entry");
    assert_eq!(info.patch_type, 3);
    assert_eq!(info.address, [0x00, 0x00, 0x14, 0x00]);
    assert_eq!(
        &info.patch_name[.."soc1_0_ram_wifi_2a_1_hdr.bin".len()],
        b"soc1_0_ram_wifi_2a_1_hdr.bin"
    );

    // Non-RAM patch type >= WMTDRV_TYPE_ANT (5) is skipped.
    hdr[28..32].copy_from_slice(&[0x57, 0xd6, 0xff, 0xff]);
    assert_eq!(
        parse_rom_patch_header("soc1_0_patch_mcu_2a_1_hdr.bin", &hdr).expect("parse ok"),
        None
    );

    // Short headers fail loudly.
    assert_eq!(
        parse_rom_patch_header("bad.bin", &[0u8; 16])
            .expect_err("short header must fail")
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn mcu_patch_header_parser_and_ioctls() {
    assert_eq!(WMT_IOCTL_SET_PATCH_NUM, iow(0xa0, 14, 4));
    assert_eq!(WMT_IOCTL_SET_PATCH_INFO, iow(0xa0, 15, 8));

    let mut hdr = [0u8; 32];
    hdr[24..28].copy_from_slice(&[0x11, 0xc0, 0x01, 0x00]);
    let info = parse_mcu_patch_header(1, "soc1_0_patch_mcu_2a_1_hdr.bin", &hdr)
        .expect("valid mcu patch header");
    assert_eq!(info.patch_type, 1);
    assert_eq!(info.address, [0x00, 0xc0, 0x01, 0x00]);
    assert_eq!(
        &info.patch_name[.."soc1_0_patch_mcu_2a_1_hdr.bin".len()],
        b"soc1_0_patch_mcu_2a_1_hdr.bin"
    );
}
