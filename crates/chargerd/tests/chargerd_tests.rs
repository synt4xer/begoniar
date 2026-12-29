use std::collections::HashMap;

use chargerd::metrics::render_prometheus;
use chargerd::policy::{evaluate, BatterySnapshot, ChargePolicy, DecisionReason};
use chargerd::sysfs::{read_battery_snapshot, read_thermal_zones, SysfsReader};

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

fn snap(capacity: u8, temp_tenth_c: i32, suspended: bool) -> BatterySnapshot {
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
        ..ok
    };
    assert!(bad_temp.validate().is_err());
}

#[test]
fn hysteresis_capacity_transitions() {
    let p = ChargePolicy::default(); // stop 80, start 60

    // Charging below 80 stays unsuspended.
    let d = evaluate(&p, &snap(78, 315, false), false);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);

    // Reaching 80 suspends input.
    let d = evaluate(&p, &snap(80, 315, false), false);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::CapacityHigh);

    // Discharging inside hysteresis band stays suspended.
    let d = evaluate(&p, &snap(65, 315, true), true);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);

    // Reaching 60 resumes charging.
    let d = evaluate(&p, &snap(60, 315, true), true);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::CapacityLow);
}

#[test]
fn thermal_cutoff_overrides_capacity_and_waits_for_cooldown() {
    let p = ChargePolicy::default(); // max 45C, resume 40C

    // Over-temp at 50% must suspend immediately.
    let d = evaluate(&p, &snap(50, 450, false), false);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::TempHigh);

    // Still above 40C resume threshold stays suspended even at 50%.
    let d = evaluate(&p, &snap(50, 415, true), true);
    assert!(d.suspend_input);
    assert_eq!(d.reason, DecisionReason::Hold);

    // Cooled down to 40C and capacity <= 60 resumes.
    let d = evaluate(&p, &snap(50, 400, true), true);
    assert!(!d.suspend_input);
    assert_eq!(d.reason, DecisionReason::CapacityLow);
}

#[test]
fn begonia_sysfs_replay_and_thermal_filtering() {
    let fs = FakeSysfs::begonia_fixture();
    let battery = read_battery_snapshot(&fs).expect("battery snapshot");
    assert_eq!(battery.capacity, 78);
    assert_eq!(battery.voltage_uv, 4_120_000);
    assert_eq!(battery.current_ua, -663_400);
    assert_eq!(battery.temp_tenth_c, 315);
    assert_eq!(battery.status, "Charging");
    assert!(!battery.input_suspended);
    assert!(battery.usb_online);

    let zones = read_thermal_zones(&fs).expect("thermal zones");
    let zone_names: Vec<&str> = zones.iter().map(|z| z.zone.as_str()).collect();
    assert_eq!(
        zone_names,
        vec!["thermal_zone0", "thermal_zone4", "thermal_zone23"]
    );
}

#[test]
fn prometheus_output_contains_expected_metrics() {
    let fs = FakeSysfs::begonia_fixture();
    let battery = read_battery_snapshot(&fs).unwrap();
    let zones = read_thermal_zones(&fs).unwrap();
    let policy = ChargePolicy::default();
    let decision = evaluate(&policy, &battery, battery.input_suspended);

    let body = render_prometheus(&battery, &zones, &decision, &policy);
    assert!(body.contains("begoniar_battery_capacity_percent 78\n"));
    assert!(body.contains("begoniar_battery_voltage_volts 4.1200\n"));
    assert!(body.contains("begoniar_battery_current_amperes -0.6634\n"));
    assert!(body.contains("begoniar_battery_temp_celsius 31.50\n"));
    assert!(body.contains("begoniar_usb_online 1\n"));
    assert!(body.contains("begoniar_charge_input_suspended 0\n"));
    assert!(body.contains(
        "begoniar_thermal_zone_temp_celsius{zone=\"thermal_zone4\",type=\"mtktscpu\"} 42.10\n"
    ));
    assert!(!body.contains("tzimgs0"));
    assert!(!body.contains("mtktsbacklight"));
}
