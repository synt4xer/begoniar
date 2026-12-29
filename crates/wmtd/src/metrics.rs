use std::fmt::Write as _;

use crate::protocol::WmtState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WmtMetricsSnapshot {
    pub device_path: String,
    pub state: WmtState,
    pub polls_total: u64,
    pub poll_errors_total: u64,
}

impl WmtMetricsSnapshot {
    pub fn new(device_path: String) -> Self {
        Self {
            device_path,
            state: WmtState::Uninitialized,
            polls_total: 0,
            poll_errors_total: 0,
        }
    }
}

pub fn state_label(state: WmtState) -> &'static str {
    match state {
        WmtState::Uninitialized => "uninitialized",
        WmtState::Opened => "opened",
        WmtState::StpModeConfigured => "stp_mode_configured",
        WmtState::LauncherRegistered => "launcher_registered",
        WmtState::Ready => "ready",
    }
}

fn escape_label_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn render_prometheus(snapshot: &WmtMetricsSnapshot) -> String {
    let mut out = String::with_capacity(512);
    let ready = u8::from(snapshot.state == WmtState::Ready);

    let _ = writeln!(
        out,
        "# HELP begoniar_wmtd_ready Whether /dev/stpwmt bring-up completed (1=ready)."
    );
    let _ = writeln!(out, "# TYPE begoniar_wmtd_ready gauge");
    let _ = writeln!(out, "begoniar_wmtd_ready {ready}");

    let _ = writeln!(
        out,
        "# HELP begoniar_wmtd_state_info Current wmtd state machine state."
    );
    let _ = writeln!(out, "# TYPE begoniar_wmtd_state_info gauge");
    let _ = writeln!(
        out,
        "begoniar_wmtd_state_info{{device=\"{}\",state=\"{}\"}} 1",
        escape_label_value(&snapshot.device_path),
        state_label(snapshot.state)
    );

    let _ = writeln!(
        out,
        "# HELP begoniar_wmtd_polls_total Total completed /dev/stpwmt poll iterations."
    );
    let _ = writeln!(out, "# TYPE begoniar_wmtd_polls_total counter");
    let _ = writeln!(out, "begoniar_wmtd_polls_total {}", snapshot.polls_total);

    let _ = writeln!(
        out,
        "# HELP begoniar_wmtd_poll_errors_total Total /dev/stpwmt poll error or hangup events."
    );
    let _ = writeln!(out, "# TYPE begoniar_wmtd_poll_errors_total counter");
    let _ = writeln!(
        out,
        "begoniar_wmtd_poll_errors_total {}",
        snapshot.poll_errors_total
    );

    out
}

pub fn is_metrics_request(first_line: &str) -> bool {
    first_line.starts_with("GET /metrics ") || first_line.starts_with("GET /metrics?")
}

pub fn format_http_response(first_line: &str, body: &str) -> String {
    if is_metrics_request(first_line) {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
    } else {
        "HTTP/1.1 404 Not Found\r\nContent-Length: 10\r\nConnection: close\r\n\r\nnot found\n"
            .to_string()
    }
}
