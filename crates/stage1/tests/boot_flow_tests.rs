use stage1::boot_flow::{
    key_override_from_events, parse_input_event, BootConfig, EV_KEY, INPUT_EVENT_SIZE,
};
use stage1::boot_state::{KeyOverride, KEY_VOLUMEDOWN, KEY_VOLUMEUP};

fn encode_input_event(ev_type: u16, code: u16, value: i32) -> [u8; INPUT_EVENT_SIZE] {
    let mut buf = [0u8; INPUT_EVENT_SIZE];
    buf[16..18].copy_from_slice(&ev_type.to_le_bytes());
    buf[18..20].copy_from_slice(&code.to_le_bytes());
    buf[20..24].copy_from_slice(&value.to_le_bytes());
    buf
}

#[test]
fn boot_config_defaults_and_stock_mounts_are_begonia_safe() {
    let cfg = BootConfig::default();
    assert_eq!(cfg.userdata_dev, "/dev/block/by-name/userdata");
    assert_eq!(cfg.key_window_ms, 3000);
    assert!(!cfg.skip_vendor);
    assert!(!cfg.force_rescue);
    assert_eq!(cfg.force_key, KeyOverride::None);
    assert_eq!(cfg.boot_state_path(), "/mnt/userdata/boot-state.json");

    let mounts = cfg.stock_mounts();
    let names: Vec<&str> = mounts.iter().map(|m| m.name).collect();
    assert_eq!(names, vec!["vendor", "nvdata", "nvram", "persist"]);
    for m in mounts {
        assert_eq!(m.source, format!("/dev/block/by-name/{}", m.name));
        assert_eq!(m.target, format!("/newroot/{}", m.name));
    }
}

#[test]
fn boot_config_parses_cmdline_overrides_and_rejects_relative_paths() {
    let cfg = BootConfig::from_cmdline(
        "console=ttyAMA0 begoniar.userdata=/dev/vda begoniar.key_window_ms=0 begoniar.skip_vendor=1 begoniar.force_key=up begoniar.init=/bin/sh",
    );
    assert_eq!(cfg.userdata_dev, "/dev/vda");
    assert_eq!(cfg.key_window_ms, 0);
    assert!(cfg.skip_vendor);
    assert_eq!(cfg.force_key, KeyOverride::ForceAlternateSlot);
    assert_eq!(cfg.switch_root_init, "/bin/sh");

    let bad = BootConfig::from_cmdline("begoniar.userdata=relative begoniar.init=sh");
    assert_eq!(bad.userdata_dev, "/dev/block/by-name/userdata");
    assert_eq!(bad.switch_root_init, "/sbin/init");
}

#[test]
fn input_event_parsing_and_rescue_priority() {
    let up_press = encode_input_event(EV_KEY, KEY_VOLUMEUP, 1);
    assert_eq!(parse_input_event(&up_press), Some((EV_KEY, KEY_VOLUMEUP, 1)));
    assert_eq!(parse_input_event(&up_press[..10]), None);

    let down_release = encode_input_event(EV_KEY, KEY_VOLUMEDOWN, 0);
    assert_eq!(key_override_from_events(&down_release), KeyOverride::None);

    let mut combined = Vec::new();
    combined.extend_from_slice(&up_press);
    combined.extend_from_slice(&encode_input_event(EV_KEY, KEY_VOLUMEDOWN, 1));
    assert_eq!(key_override_from_events(&combined), KeyOverride::UsbRescueMode);
}

#[test]
fn uevent_partname_resolution_matches_gpt_partitions() {
    use stage1::boot_flow::{parse_uevent_partname, resolve_partname_in_uevents};

    assert_eq!(
        parse_uevent_partname("MAJOR=259\nMINOR=30\nDEVNAME=sdc46\nPARTNAME=userdata\n"),
        Some("userdata")
    );
    assert_eq!(parse_uevent_partname("DEVNAME=loop0\nPARTNAME=\n"), None);
    assert_eq!(parse_uevent_partname("DEVNAME=sda\n"), None);

    let entries = [
        ("sdc34", "PARTNAME=boot\n"),
        ("sdc39", "PARTNAME=vendor\n"),
        ("sdc46", "PARTNAME=userdata\n"),
        ("bad/name", "PARTNAME=persist\n"),
    ];
    assert_eq!(
        resolve_partname_in_uevents("userdata", entries),
        Some("/dev/sdc46".to_string())
    );
    assert_eq!(
        resolve_partname_in_uevents("vendor", entries),
        Some("/dev/sdc39".to_string())
    );
    assert_eq!(resolve_partname_in_uevents("persist", entries), None);
    assert_eq!(resolve_partname_in_uevents("missing", entries), None);
}
