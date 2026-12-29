use std::collections::VecDeque;
use std::io;

use wmtd::ioctl::{
    iow, O_NOCTTY, O_RDWR, POLLERR, POLLHUP, POLLIN, POLLRDNORM, WMT_IOCTL_LPBK_POWER_CTRL,
    WMT_IOCTL_SET_LAUNCHER_KILL, WMT_IOCTL_SET_STP_MODE, WMT_IOC_MAGIC,
};
use wmtd::metrics::{format_http_response, render_prometheus, WmtMetricsSnapshot};
use wmtd::protocol::{PollResult, WmtConfig, WmtDaemon, WmtDevice, WmtState};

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
