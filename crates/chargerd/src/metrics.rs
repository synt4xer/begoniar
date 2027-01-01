use std::fmt::Write as _;

use crate::policy::{BatterySnapshot, ChargeDecision, ChargePolicy, ThermalZone};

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

pub fn render_prometheus(
    snapshot: &BatterySnapshot,
    zones: &[ThermalZone],
    decision: &ChargeDecision,
    policy: &ChargePolicy,
) -> String {
    let mut out = String::with_capacity(1024);

    let _ = writeln!(
        out,
        "# HELP begoniar_battery_capacity_valid Whether battery capacity reading is valid (0-100)."
    );
    let _ = writeln!(out, "# TYPE begoniar_battery_capacity_valid gauge");
    let _ = writeln!(
        out,
        "begoniar_battery_capacity_valid {}",
        u8::from(snapshot.capacity.is_some())
    );

    if let Some(capacity) = snapshot.capacity {
        let _ = writeln!(
            out,
            "# HELP begoniar_battery_capacity_percent Battery state of charge (0-100)."
        );
        let _ = writeln!(out, "# TYPE begoniar_battery_capacity_percent gauge");
        let _ = writeln!(out, "begoniar_battery_capacity_percent {capacity}");
    }

    let _ = writeln!(out, "# HELP begoniar_battery_voltage_volts Battery voltage in volts.");
    let _ = writeln!(out, "# TYPE begoniar_battery_voltage_volts gauge");
    let _ = writeln!(
        out,
        "begoniar_battery_voltage_volts {:.4}",
        snapshot.voltage_uv as f64 / 1_000_000.0
    );

    let _ = writeln!(out, "# HELP begoniar_battery_current_amperes Battery current in amperes.");
    let _ = writeln!(out, "# TYPE begoniar_battery_current_amperes gauge");
    let _ = writeln!(
        out,
        "begoniar_battery_current_amperes {:.4}",
        snapshot.current_ua as f64 / 1_000_000.0
    );

    let _ = writeln!(out, "# HELP begoniar_battery_temp_celsius Battery temperature in Celsius.");
    let _ = writeln!(out, "# TYPE begoniar_battery_temp_celsius gauge");
    let _ = writeln!(
        out,
        "begoniar_battery_temp_celsius {:.2}",
        snapshot.temp_tenth_c as f64 / 10.0
    );

    let _ = writeln!(out, "# HELP begoniar_usb_online Whether USB power input is online.");
    let _ = writeln!(out, "# TYPE begoniar_usb_online gauge");
    let _ = writeln!(out, "begoniar_usb_online {}", u8::from(snapshot.usb_online));

    let _ = writeln!(
        out,
        "# HELP begoniar_external_power_online Whether any external power input (usb, ac, or charger) is online."
    );
    let _ = writeln!(out, "# TYPE begoniar_external_power_online gauge");
    let _ = writeln!(
        out,
        "begoniar_external_power_online {}",
        u8::from(snapshot.external_power_online)
    );

    let _ = writeln!(
        out,
        "# HELP begoniar_charge_input_suspended Whether input_suspend is enabled (1=suspended)."
    );
    let _ = writeln!(out, "# TYPE begoniar_charge_input_suspended gauge");
    let _ = writeln!(
        out,
        "begoniar_charge_input_suspended {}",
        u8::from(decision.suspend_input)
    );

    let _ = writeln!(
        out,
        "# HELP begoniar_charge_policy_stop_capacity Configured stop charge threshold."
    );
    let _ = writeln!(out, "# TYPE begoniar_charge_policy_stop_capacity gauge");
    let _ = writeln!(out, "begoniar_charge_policy_stop_capacity {}", policy.stop_capacity);

    let _ = writeln!(
        out,
        "# HELP begoniar_charge_policy_start_capacity Configured resume charge threshold."
    );
    let _ = writeln!(out, "# TYPE begoniar_charge_policy_start_capacity gauge");
    let _ = writeln!(out, "begoniar_charge_policy_start_capacity {}", policy.start_capacity);

    let _ = writeln!(
        out,
        "# HELP begoniar_charge_policy_stop_voltage_volts Configured fallback stop voltage threshold in volts."
    );
    let _ = writeln!(out, "# TYPE begoniar_charge_policy_stop_voltage_volts gauge");
    let _ = writeln!(
        out,
        "begoniar_charge_policy_stop_voltage_volts {:.3}",
        policy.stop_voltage_uv as f64 / 1_000_000.0
    );

    let _ = writeln!(
        out,
        "# HELP begoniar_charge_policy_start_voltage_volts Configured fallback resume voltage threshold in volts."
    );
    let _ = writeln!(out, "# TYPE begoniar_charge_policy_start_voltage_volts gauge");
    let _ = writeln!(
        out,
        "begoniar_charge_policy_start_voltage_volts {:.3}",
        policy.start_voltage_uv as f64 / 1_000_000.0
    );

    let _ = writeln!(
        out,
        "# HELP begoniar_charge_policy_safety_voltage_volts Configured hard over-voltage safety ceiling in volts."
    );
    let _ = writeln!(out, "# TYPE begoniar_charge_policy_safety_voltage_volts gauge");
    let _ = writeln!(
        out,
        "begoniar_charge_policy_safety_voltage_volts {:.3}",
        policy.safety_voltage_uv as f64 / 1_000_000.0
    );

    let _ = writeln!(
        out,
        "# HELP begoniar_charge_decision_info Current charge decision reason."
    );
    let _ = writeln!(out, "# TYPE begoniar_charge_decision_info gauge");
    let _ = writeln!(
        out,
        "begoniar_charge_decision_info{{reason=\"{}\",status=\"{}\"}} 1",
        escape_label_value(decision.as_str()),
        escape_label_value(&snapshot.status),
    );

    if !zones.is_empty() {
        let _ = writeln!(
            out,
            "# HELP begoniar_thermal_zone_temp_celsius Thermal zone temperature in Celsius."
        );
        let _ = writeln!(out, "# TYPE begoniar_thermal_zone_temp_celsius gauge");
        for z in zones {
            let _ = writeln!(
                out,
                "begoniar_thermal_zone_temp_celsius{{zone=\"{}\",type=\"{}\"}} {:.2}",
                escape_label_value(&z.zone),
                escape_label_value(&z.zone_type),
                z.temp_mc as f64 / 1000.0
            );
        }
    }

    out
}
