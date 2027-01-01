use std::collections::HashMap;

use chargerd::metrics::render_prometheus;
use chargerd::policy::{
    evaluate, needs_suspend_reassert, BatterySnapshot, ChargeDecision, ChargePolicy,
    DecisionReason, ACTIVE_CHARGING_CURRENT_UA,
};
use chargerd::sysfs::{
    normalize_battery_status, read_battery_snapshot, read_thermal_zones, ChargeActuator,
    SysfsReader,
};

struct FakeSysfs {
    files: HashMap<String, String>,
    dirs: HashMap<String, Vec<String>>,
}

impl FakeSysfs {
    fn begonia_fixture() -> Self {
        let mut files = HashMap::new();
        // Values modeled after sanitized begonia HIL / docs/re/power-thermal-sysfs.md
        files.insert("/sys/class/power_supply/battery/capacity".into(), "78\n".into());
        files.insert("/sys/class/power_supply/battery/voltage_now".into(), "4120000\n".into());
        files.insert("/sys/class/power_supply/battery/current_now".into(), "-663400\n".into());
        files.insert("/sys/class/power_supply/battery/temp".into(), "315\n".into());
        files.insert("/sys/class/power_supply/battery/status".into(), "Charging\n".into());
        files.insert("/sys/class/power_supply/battery/input_suspend".into(), "0\n".into());
        files.insert("/sys/class/power_supply/usb/online".into(), "1\n".into());

        // Active zones
        files.insert("/sys/class/thermal/thermal_zone0/type".into(), "mtktsbattery\n".into());
        files.insert("/sys/class/thermal/thermal_zone0/temp".into(), "31500\n".into());
        files.insert("/sys/class/thermal/thermal_zone4/type".into(), "mtktscpu\n".into());
        files.insert("/sys/class/thermal/thermal_zone4/temp".into(), "42100\n".into());
        files.insert("/sys/class/thermal/thermal_zone23/type".into(), "mtktscharger\n".into());
        files.insert("/sys/class/thermal/thermal_zone23/temp".into(), "35000\n".into());

        // Inactive headless/camera zones that must be filtered out
        files.insert("/sys/class/thermal/thermal_zone3/type".into(), "mtktsbacklight\n".into());
        files.insert("/sys/class/thermal/thermal_zone3/temp".into(), "125000\n".into());
        files.insert("/sys/class/thermal/thermal_zone8/type".into(), "tzimgs0\n".into());
        files.insert("/sys/class/thermal/thermal_zone8/temp".into(), "-127000\n".into());

        let mut dirs = HashMap::new();
        dirs.insert(
            "/sys/class/thermal".into(),
            vec![
                "cooling_device0".into(),
                "thermal_zone0".into(),
                "thermal_zone3".into(),
                "thermal_zone4".into(),
                "thermal_zone8".into(),
                "thermal_zone23".into(),
            ],
        );

        Self { files, dirs }
    }
}

impl SysfsReader for FakeSysfs {
    fn read_to_string(&self, path: &str) -> Result<String, String> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| format!("missing file: {path}"))
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, String> {
        self.dirs
            .get(path)
            .cloned()
            .ok_or_else(|| format!("missing dir: {path}"))
    }
}

fn snap(capacity: Option<u8>, temp_tenth_c: i32, suspended: bool) -> BatterySnapshot {
    BatterySnapshot {
        capacity,
        voltage_uv: 4_000_000,
        current_ua: 0,
        temp_tenth_c,
        status: if suspended {
            "Discharging".into()
        } else {
            "Charging".into()
        },
        input_suspended: suspended,
        usb_online: true,
        external_power_online: true,
    }
}

#[test]
fn policy_validation_rejects_invalid_bounds() {
    let ok = ChargePolicy::default();
    assert!(ok.validate().is_ok());

    let bad_stop = ChargePolicy {
        stop_capacity: 101,
        ..ok.clone()
    };
    assert!(bad_stop.validate().is_err());

    let bad_band = ChargePolicy {
        start_capacity: 80,
        stop_capacity: 80,
        ..ok.clone()
    };
    assert!(bad_band.validate().is_err());

    let bad_temp = ChargePolicy {
        resume_battery_temp_mc: 45_000,
        max_battery_temp_mc: 45_000,
        ..ok.clone()
    };
    assert!(bad_temp.validate().is_err());

    let bad_voltage_band = ChargePolicy {
        start_voltage_uv: 4_150_000,
        stop_voltage_uv: 4_150_000,
        ..ok.clone()
    };
    assert!(bad_voltage_band.validate().is_err());

    let bad_voltage_range = ChargePolicy {
        stop_voltage_uv: 5_500_000,
        ..ok.clone()
    };
    assert!(bad_voltage_range.validate().is_err());

    let bad_start_voltage = ChargePolicy {
        start_voltage_uv: 2_000_000,
        ..ok.clone()
    };
    assert!(bad_start_voltage.validate().is_err());

    let bad_safety_below_stop = ChargePolicy {
        safety_voltage_uv: 4_149_999,
        ..ok.clone()
    };
    assert!(bad_safety_below_stop.validate().is_err());

    let bad_safety_range = ChargePolicy {
        safety_voltage_uv: 5_000_001,
        ..ok
    };
    assert!(bad_safety_range.validate().is_err());
}

#[test]
fn hysteresis_capacity_transitions() {
    let p = ChargePolicy::default(); // stop 80, start 60

    // Charging below 80 stays unsuspended.
    let d = evaluate(&p, &snap(Some(78), 315, false), false);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);

    // Reaching 80 suspends input.
    let d = evaluate(&p, &snap(Some(80), 315, false), false);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::CapacityHigh);

    // Discharging inside hysteresis band stays suspended.
    let d = evaluate(&p, &snap(Some(65), 315, true), true);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);

    // Reaching 60 resumes charging.
    let d = evaluate(&p, &snap(Some(60), 315, true), true);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::CapacityLow);
}

#[test]
fn thermal_cutoff_overrides_capacity_and_waits_for_cooldown() {
    let p = ChargePolicy::default(); // max 45C, resume 40C

    // Over-temp at 50% must suspend immediately.
    let d = evaluate(&p, &snap(Some(50), 450, false), false);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::TempHigh);

    // Still above 40C resume threshold stays suspended even at 50%.
    let d = evaluate(&p, &snap(Some(50), 415, true), true);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);

    // Cooled down to 40C and capacity <= 60 resumes.
    let d = evaluate(&p, &snap(Some(50), 400, true), true);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::CapacityLow);
}

#[test]
fn invalid_capacity_keeps_thermal_cutoff_and_metrics() {
    let mut fs = FakeSysfs::begonia_fixture();
    fs.files
        .insert("/sys/class/power_supply/battery/capacity".into(), "-1\n".into());
    fs.files
        .insert("/sys/class/power_supply/battery/voltage_now".into(), "3791000\n".into());
    fs.files
        .insert("/sys/class/power_supply/battery/temp".into(), "376\n".into());
    fs.files
        .insert("/sys/class/power_supply/battery/status".into(), "Discharging\n".into());

    let battery = read_battery_snapshot(&fs).expect("snapshot with invalid capacity");
    assert_eq!(battery.capacity, None);
    assert_eq!(battery.voltage_uv, 3_791_000);
    assert_eq!(battery.temp_tenth_c, 376);

    let policy = ChargePolicy::default();
    // Normal temp and low voltage (3.791V <= 3.850V) resumes when capacity is unavailable.
    let d = evaluate(&policy, &battery, false);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);
    let d = evaluate(&policy, &battery, true);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::VoltageLow);

    // Over-temp still triggers cutoff even when capacity is unavailable.
    let d = evaluate(&policy, &snap(None, 450, false), false);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::TempHigh);

    let zones = read_thermal_zones(&fs).unwrap();
    let body = render_prometheus(&battery, &zones, &evaluate(&policy, &battery, false), &policy);
    assert!(body.contains("begoniar_battery_capacity_valid 0\n"));
    assert!(!body.contains("begoniar_battery_capacity_percent"));
    assert!(body.contains("begoniar_battery_voltage_volts 3.7910\n"));
    assert!(body.contains("begoniar_battery_temp_celsius 37.60\n"));
    assert!(body.contains("begoniar_charge_policy_stop_voltage_volts 4.150\n"));
    assert!(body.contains("begoniar_charge_policy_start_voltage_volts 3.850\n"));
    assert!(body.contains("begoniar_charge_policy_safety_voltage_volts 4.350\n"));
    assert!(body.contains("begoniar_thermal_zone_temp_celsius{zone=\"thermal_zone4\",type=\"mtktscpu\"} 42.10\n"));
}

#[test]
fn voltage_fallback_hysteresis_and_precedence() {
    let policy = ChargePolicy::default(); // stop 4.15V, start 3.85V

    let snap_v = |capacity: Option<u8>, voltage_uv: i64, temp_tenth_c: i32, suspended: bool| {
        BatterySnapshot {
            voltage_uv,
            ..snap(capacity, temp_tenth_c, suspended)
        }
    };

    // High voltage suspends charging when capacity is unavailable.
    let d = evaluate(&policy, &snap_v(None, 4_150_000, 315, false), false);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::VoltageHigh);

    // Hysteresis band holds both suspended and unsuspended states.
    let d = evaluate(&policy, &snap_v(None, 4_000_000, 315, false), false);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);
    let d = evaluate(&policy, &snap_v(None, 4_000_000, 315, true), true);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);

    // Low voltage resumes charging once temperature is safe.
    let d = evaluate(&policy, &snap_v(None, 3_850_000, 400, true), true);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::VoltageLow);

    // Thermal cutoff overrides low voltage and waits for cooldown.
    let d = evaluate(&policy, &snap_v(None, 3_700_000, 450, false), false);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::TempHigh);
    let d = evaluate(&policy, &snap_v(None, 3_700_000, 410, true), true);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);

    // Out-of-range voltage readings hold current state safely.
    for bad_uv in [-1, 0, 2_499_999, 5_000_001] {
        let d = evaluate(&policy, &snap_v(None, bad_uv, 315, false), false);
        assert!(!d.suspend_input);
        assert_eq!(d.reason, DecisionReason::Hold);
        let d = evaluate(&policy, &snap_v(None, bad_uv, 315, true), true);
        assert!(d.suspend_input);
        assert_eq!(d.reason, DecisionReason::Hold);
    }

    // Active AC charging voltage (4.340V) below hard safety ceiling (4.350V) does not oscillate
    // when capacity is valid.
    let d = evaluate(&policy, &snap_v(Some(48), 4_340_000, 353, false), false);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);
    // Hard safety ceiling (below mt6360 CV=4.390V) overrides valid capacity.
    let d = evaluate(&policy, &snap_v(Some(70), 4_350_000, 315, false), false);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::VoltageHigh);
    // Low voltage does not override valid capacity hysteresis while suspended.
    let d = evaluate(&policy, &snap_v(Some(65), 3_700_000, 315, true), true);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);
    // High resting voltage while suspended (>= stop_voltage_uv) prevents premature resume even
    // when lagged ui_soc drops to <= start_capacity (e.g. GM3 Soc=93:62 at 4.244V).
    let d = evaluate(&policy, &snap_v(Some(60), 4_150_000, 315, true), true);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);
    let d = evaluate(&policy, &snap_v(Some(60), 4_244_000, 315, true), true);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);
    // Once resting voltage drops strictly below stop_voltage_uv, capacity <= start_capacity resumes.
    let d = evaluate(&policy, &snap_v(Some(60), 4_149_999, 315, true), true);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::CapacityLow);
    // Out-of-range voltage readings do not trigger a false safety cutoff with valid capacity.
    for bad_uv in [-1, 0, 2_499_999, 5_000_001] {
        let d = evaluate(&policy, &snap_v(Some(70), bad_uv, 315, false), false);
        assert!(!d.suspend_input);
        assert_eq!(d.reason, DecisionReason::Hold);
    }
}

#[test]
fn active_ac_charging_voltage_does_not_oscillate_with_valid_capacity() {
    let policy = ChargePolicy::default(); // stop 80%, start 60%, fallback_stop 4.150V, safety_max 4.350V
    let observed_charging = BatterySnapshot {
        capacity: Some(48),
        voltage_uv: 4_340_000,
        current_ua: -1_159_600,
        temp_tenth_c: 353,
        status: "Charging".into(),
        input_suspended: false,
        usb_online: false,
        external_power_online: true,
    };
    let d = evaluate(&policy, &observed_charging, false);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);

    let over_voltage = BatterySnapshot {
        voltage_uv: 4_350_000,
        ..observed_charging
    };
    let d = evaluate(&policy, &over_voltage, false);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::VoltageHigh);
}

struct RecordingActuator {
    calls: Vec<bool>,
}

impl ChargeActuator for RecordingActuator {
    fn set_input_suspend(&mut self, suspend: bool) -> Result<(), String> {
        self.calls.push(suspend);
        Ok(())
    }
}

#[test]
fn reasserts_input_suspend_when_still_charging_after_hotplug() {
    let hold_suspended = ChargeDecision {
        suspend_input: true,
        reason: DecisionReason::Hold,
    };
    let resume = ChargeDecision {
        suspend_input: false,
        reason: DecisionReason::CapacityLow,
    };

    // Hot-plug desync: sysfs reports input_suspend=1 while mt6360 actively charges.
    let desynced = BatterySnapshot {
        current_ua: -315_500,
        ..snap(Some(62), 380, true)
    };
    assert!(needs_suspend_reassert(&hold_suspended, &desynced));

    // At threshold boundary (-50mA) and above (noise or discharging): do not re-assert.
    for calm_ua in [ACTIVE_CHARGING_CURRENT_UA, -10_000, -1_800, 0, 5_400] {
        let calm = BatterySnapshot {
            current_ua: calm_ua,
            ..desynced.clone()
        };
        assert!(
            !needs_suspend_reassert(&hold_suspended, &calm),
            "current_ua={calm_ua} should not trigger re-assert"
        );
    }

    // Never re-assert if decision is to resume or sysfs is not yet suspended.
    assert!(!needs_suspend_reassert(&resume, &desynced));
    let not_suspended = BatterySnapshot {
        input_suspended: false,
        ..desynced
    };
    assert!(!needs_suspend_reassert(&hold_suspended, &not_suspended));

    // Default trait re-assert toggles false -> true.
    let mut act = RecordingActuator { calls: Vec::new() };
    act.reassert_input_suspend().expect("reassert ok");
    assert_eq!(act.calls, vec![false, true]);
}

#[test]
fn uses_higher_valid_bms_voltage_ocv_over_stale_voltage_now() {
    let mut fs = FakeSysfs::begonia_fixture();
    fs.files
        .insert("/sys/class/power_supply/battery/voltage_now".into(), "4319000\n".into());
    fs.files
        .insert("/sys/class/power_supply/bms/voltage_ocv".into(), "4466\n".into());

    let snap = read_battery_snapshot(&fs).expect("snapshot");
    assert_eq!(snap.voltage_uv, 4_466_000);

    // Lower valid bms/voltage_ocv does not lower battery/voltage_now.
    fs.files
        .insert("/sys/class/power_supply/bms/voltage_ocv".into(), "4307\n".into());
    assert_eq!(read_battery_snapshot(&fs).unwrap().voltage_uv, 4_319_000);

    // Missing, malformed, or out-of-range bms/voltage_ocv falls back to battery/voltage_now.
    for bad in ["", "nan", "0", "-100", "2499", "5001", "9999999999999999"] {
        fs.files
            .insert("/sys/class/power_supply/bms/voltage_ocv".into(), bad.into());
        assert_eq!(
            read_battery_snapshot(&fs).unwrap().voltage_uv,
            4_319_000,
            "bad bms/voltage_ocv {bad:?} should be ignored"
        );
    }
}

#[test]
fn begonia_sysfs_replay_and_thermal_filtering() {
    let fs = FakeSysfs::begonia_fixture();
    let battery = read_battery_snapshot(&fs).expect("battery snapshot");
    assert_eq!(battery.capacity, Some(78));
    assert_eq!(battery.voltage_uv, 4_120_000);
    assert_eq!(battery.current_ua, -663_400);
    assert_eq!(battery.temp_tenth_c, 315);
    assert_eq!(battery.status, "Charging");
    assert!(!battery.input_suspended);
    assert!(battery.usb_online);
    assert!(battery.external_power_online);

    let zones = read_thermal_zones(&fs).expect("thermal zones");
    let zone_names: Vec<&str> = zones.iter().map(|z| z.zone.as_str()).collect();
    assert_eq!(
        zone_names,
        vec!["thermal_zone0", "thermal_zone4", "thermal_zone23"]
    );
}

#[test]
fn normalizes_stuck_charging_status_when_all_external_supplies_offline() {
    assert_eq!(normalize_battery_status("Charging", false), "Discharging");
    assert_eq!(normalize_battery_status("charging", false), "Discharging");
    assert_eq!(normalize_battery_status("Charging", true), "Charging");
    for status in ["Discharging", "Full", "Not charging", "Unknown"] {
        assert_eq!(normalize_battery_status(status, false), status);
        assert_eq!(normalize_battery_status(status, true), status);
    }

    // Offline across usb, ac, and charger (with ac/charger missing or 0) -> Discharging.
    let mut fs = FakeSysfs::begonia_fixture();
    fs.files
        .insert("/sys/class/power_supply/battery/status".into(), "Charging\n".into());
    fs.files
        .insert("/sys/class/power_supply/usb/online".into(), "0\n".into());
    let offline = read_battery_snapshot(&fs).unwrap();
    assert_eq!(offline.status, "Discharging");
    assert!(!offline.usb_online);
    assert!(!offline.external_power_online);

    fs.files
        .insert("/sys/class/power_supply/ac/online".into(), "0\n".into());
    fs.files
        .insert("/sys/class/power_supply/charger/online".into(), "0\n".into());
    let all_offline = read_battery_snapshot(&fs).unwrap();
    assert_eq!(all_offline.status, "Discharging");
    assert!(!all_offline.external_power_online);

    // Any single external supply online keeps Charging and marks external_power_online true.
    for online_path in [
        "/sys/class/power_supply/usb/online",
        "/sys/class/power_supply/ac/online",
        "/sys/class/power_supply/charger/online",
    ] {
        let mut s = FakeSysfs::begonia_fixture();
        s.files
            .insert("/sys/class/power_supply/battery/status".into(), "Charging\n".into());
        s.files
            .insert("/sys/class/power_supply/usb/online".into(), "0\n".into());
        s.files
            .insert("/sys/class/power_supply/ac/online".into(), "0\n".into());
        s.files
            .insert("/sys/class/power_supply/charger/online".into(), "0\n".into());
        s.files.insert(online_path.into(), "1\n".into());
        let snap = read_battery_snapshot(&s).unwrap();
        assert_eq!(
            snap.status,
            "Charging",
            "{online_path}=1 should preserve Charging"
        );
        assert!(
            snap.external_power_online,
            "{online_path}=1 should set external_power_online=true"
        );
        let expected_usb = online_path.ends_with("/usb/online");
        assert_eq!(snap.usb_online, expected_usb);
    }
}

#[test]
fn prometheus_output_contains_expected_metrics() {
    let fs = FakeSysfs::begonia_fixture();
    let battery = read_battery_snapshot(&fs).unwrap();
    let zones = read_thermal_zones(&fs).unwrap();
    let policy = ChargePolicy::default();
    let decision = evaluate(&policy, &battery, battery.input_suspended);

    let body = render_prometheus(&battery, &zones, &decision, &policy);
    assert!(body.contains("begoniar_battery_capacity_valid 1\n"));
    assert!(body.contains("begoniar_battery_capacity_percent 78\n"));
    assert!(body.contains("begoniar_battery_voltage_volts 4.1200\n"));
    assert!(body.contains("begoniar_battery_current_amperes -0.6634\n"));
    assert!(body.contains("begoniar_battery_temp_celsius 31.50\n"));
    assert!(body.contains("begoniar_usb_online 1\n"));
    assert!(body.contains("begoniar_external_power_online 1\n"));
    assert!(body.contains("begoniar_charge_input_suspended 0\n"));
    assert!(body.contains(
        "begoniar_thermal_zone_temp_celsius{zone=\"thermal_zone4\",type=\"mtktscpu\"} 42.10\n"
    ));
    assert!(!body.contains("tzimgs0"));
    assert!(!body.contains("mtktsbacklight"));
}

#[test]
fn exhaustive_policy_state_invariants() {
    use chargerd::policy::{MAX_VALID_VOLTAGE_UV, MIN_VALID_VOLTAGE_UV};

    let policy = ChargePolicy::default();
    let temps = [-100, 0, 250, 399, 400, 401, 449, 450, 451, 800];
    let voltages = [
        -1,
        MIN_VALID_VOLTAGE_UV - 1,
        policy.start_voltage_uv,
        policy.stop_voltage_uv,
        4_400_000,
        policy.safety_voltage_uv - 1,
        policy.safety_voltage_uv,
        policy.safety_voltage_uv + 1,
        MAX_VALID_VOLTAGE_UV + 1,
    ];

    for capacity in 0u8..=100 {
        for &voltage_uv in &voltages {
        let valid_voltage = (MIN_VALID_VOLTAGE_UV..=MAX_VALID_VOLTAGE_UV).contains(&voltage_uv);
        let safety_voltage_high = valid_voltage && voltage_uv >= policy.safety_voltage_uv;
        let fallback_voltage_high = valid_voltage && voltage_uv >= policy.stop_voltage_uv;
        for &temp_tenth_c in &temps {
            for currently_suspended in [false, true] {
                let s = BatterySnapshot {
                    voltage_uv,
                    ..snap(Some(capacity), temp_tenth_c, currently_suspended)
                };
                let d = evaluate(&policy, &s, currently_suspended);
                let temp_mc = s.temp_mc();

                if temp_mc >= policy.max_battery_temp_mc {
                    assert!(d.suspend_input, "over-temp must suspend");
                    let expected = if currently_suspended {
                        DecisionReason::Hold
                    } else {
                        DecisionReason::TempHigh
                    };
                    assert_eq!(d.reason, expected);
                } else if currently_suspended {
                    if temp_mc > policy.resume_battery_temp_mc
                        || fallback_voltage_high
                        || capacity > policy.start_capacity
                    {
                        assert!(d.suspend_input);
                        assert_eq!(d.reason, DecisionReason::Hold);
                    } else {
                        assert!(!d.suspend_input);
                        assert_eq!(d.reason, DecisionReason::CapacityLow);
                    }
                } else if capacity >= policy.stop_capacity {
                    assert!(d.suspend_input);
                    assert_eq!(d.reason, DecisionReason::CapacityHigh);
                } else if safety_voltage_high {
                    assert!(d.suspend_input);
                    assert_eq!(d.reason, DecisionReason::VoltageHigh);
                } else {
                    assert!(!d.suspend_input);
                    assert_eq!(d.reason, DecisionReason::Hold);
                }

                assert!(!d.as_str().is_empty());
            }
        }
        }
    }
}

#[test]
fn sysfs_parser_fuzz_handles_malformed_and_extreme_values() {
    let bad_capacities = [
        "",
        " ",
        "-1",
        "101",
        "999999999999999999999999",
        "abc",
        "50%",
        "0x10",
    ];
    for raw in bad_capacities {
        let mut fs = FakeSysfs::begonia_fixture();
        fs.files
            .insert("/sys/class/power_supply/battery/capacity".into(), raw.into());
        let snapshot = read_battery_snapshot(&fs)
            .unwrap_or_else(|e| panic!("capacity {raw:?} should yield None, got error: {e}"));
        assert_eq!(
            snapshot.capacity, None,
            "capacity {raw:?} must yield None"
        );
    }

    let bad_ints = ["", "nan", "99999999999999999999999999", "12.3"];
    for key in [
        "/sys/class/power_supply/battery/voltage_now",
        "/sys/class/power_supply/battery/current_now",
        "/sys/class/power_supply/battery/temp",
        "/sys/class/power_supply/battery/input_suspend",
    ] {
        for raw in bad_ints {
            let mut fs = FakeSysfs::begonia_fixture();
            fs.files.insert(key.into(), raw.into());
            assert!(
                read_battery_snapshot(&fs).is_err(),
                "{key} with {raw:?} must fail"
            );
        }
    }

    // Malformed thermal zones must be skipped without panicking.
    let mut fs = FakeSysfs::begonia_fixture();
    fs.dirs.insert(
        "/sys/class/thermal".into(),
        vec![
            "thermal_zone0".into(),
            "thermal_zone90".into(),
            "thermal_zone91".into(),
            "thermal_zone92".into(),
            "thermal_zone93".into(),
        ],
    );
    fs.files
        .insert("/sys/class/thermal/thermal_zone90/type".into(), "bad_temp\n".into());
    fs.files
        .insert("/sys/class/thermal/thermal_zone90/temp".into(), "not_an_int\n".into());
    fs.files
        .insert("/sys/class/thermal/thermal_zone91/type".into(), "missing_temp\n".into());
    fs.files
        .insert("/sys/class/thermal/thermal_zone92/type".into(), "sentinel\n".into());
    fs.files
        .insert("/sys/class/thermal/thermal_zone92/temp".into(), "-100000\n".into());
    fs.files
        .insert("/sys/class/thermal/thermal_zone93/type".into(), "overflow\n".into());
    fs.files
        .insert("/sys/class/thermal/thermal_zone93/temp".into(), "99999999999999\n".into());

    let zones = read_thermal_zones(&fs).expect("thermal scan must skip malformed zones");
    assert_eq!(zones.len(), 1);
    assert_eq!(zones[0].zone, "thermal_zone0");
}

#[test]
fn exhaustive_voltage_fallback_invariants() {
    use chargerd::policy::{MAX_VALID_VOLTAGE_UV, MIN_VALID_VOLTAGE_UV};

    let policy = ChargePolicy::default();
    let voltages = [
        i64::MIN,
        -1,
        0,
        MIN_VALID_VOLTAGE_UV - 1,
        MIN_VALID_VOLTAGE_UV,
        policy.start_voltage_uv - 1,
        policy.start_voltage_uv,
        policy.start_voltage_uv + 1,
        policy.stop_voltage_uv - 1,
        policy.stop_voltage_uv,
        policy.stop_voltage_uv + 1,
        MAX_VALID_VOLTAGE_UV,
        MAX_VALID_VOLTAGE_UV + 1,
        i64::MAX,
    ];
    let temps = [-100, 399, 400, 401, 449, 450, 451];

    for &voltage_uv in &voltages {
        let valid_v = (MIN_VALID_VOLTAGE_UV..=MAX_VALID_VOLTAGE_UV).contains(&voltage_uv);
        for &temp_tenth_c in &temps {
            for currently_suspended in [false, true] {
                let s = BatterySnapshot {
                    voltage_uv,
                    ..snap(None, temp_tenth_c, currently_suspended)
                };
                let d = evaluate(&policy, &s, currently_suspended);
                let temp_mc = s.temp_mc();

                if temp_mc >= policy.max_battery_temp_mc {
                    assert!(d.suspend_input, "over-temp must suspend even without capacity");
                    let expected = if currently_suspended {
                        DecisionReason::Hold
                    } else {
                        DecisionReason::TempHigh
                    };
                    assert_eq!(d.reason, expected);
                } else if currently_suspended {
                    if temp_mc > policy.resume_battery_temp_mc {
                        assert!(d.suspend_input);
                        assert_eq!(d.reason, DecisionReason::Hold);
                    } else if valid_v && voltage_uv <= policy.start_voltage_uv {
                        assert!(!d.suspend_input);
                        assert_eq!(d.reason, DecisionReason::VoltageLow);
                    } else {
                        assert!(d.suspend_input);
                        assert_eq!(d.reason, DecisionReason::Hold);
                    }
                } else if valid_v && voltage_uv >= policy.stop_voltage_uv {
                    assert!(d.suspend_input);
                    assert_eq!(d.reason, DecisionReason::VoltageHigh);
                } else {
                    assert!(!d.suspend_input);
                    assert_eq!(d.reason, DecisionReason::Hold);
                }
            }
        }
    }
}
