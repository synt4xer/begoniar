use stage1::{
    select_udc, shell_tty_path, usb_gadget_dirs, usb_gadget_links, usb_gadget_writes,
    EARLY_MOUNTS, GADGET_ROOT,
};

#[test]
fn early_mounts_include_dev_proc_sys_configfs() {
    let targets: Vec<&str> = EARLY_MOUNTS.iter().map(|m| m.target).collect();
    assert_eq!(targets, vec!["/dev", "/proc", "/sys", "/sys/kernel/config"]);
}

#[test]
fn usb_gadget_plan_creates_ncm_and_acm_before_binding_udc() {
    let dirs = usb_gadget_dirs(GADGET_ROOT);
    assert!(dirs.iter().any(|d| d.ends_with("/functions/ncm.usb0")));
    assert!(dirs.iter().any(|d| d.ends_with("/functions/acm.usb0")));

    let links = usb_gadget_links(GADGET_ROOT);
    assert_eq!(links.len(), 2);

    let writes = usb_gadget_writes(GADGET_ROOT, "11201000.usb");
    assert!(writes
        .iter()
        .any(|(p, v)| p.ends_with("/bDeviceClass") && v == "0xef"));
    assert!(writes
        .iter()
        .any(|(p, v)| p.ends_with("/bDeviceSubClass") && v == "0x02"));
    assert!(writes
        .iter()
        .any(|(p, v)| p.ends_with("/bDeviceProtocol") && v == "0x01"));
    assert!(writes
        .iter()
        .any(|(p, v)| p.ends_with("/strings/0x409/serialnumber") && !v.is_empty()));
    let (last_path, last_val) = writes.last().expect("udc write");
    assert_eq!(last_path, &format!("{GADGET_ROOT}/UDC"));
    assert_eq!(last_val, "11201000.usb");
}

#[test]
fn select_udc_sorts_deterministically() {
    let picked = select_udc(["dummy_udc.0", "11201000.usb", "musb-hdrc"].map(String::from));
    assert_eq!(picked.as_deref(), Some("11201000.usb"));
    assert_eq!(select_udc(Vec::<String>::new()), None);
}

#[test]
fn shell_tty_path_prefers_ttygs0_when_present() {
    assert_eq!(shell_tty_path(true), Some("/dev/ttyGS0"));
    assert_eq!(shell_tty_path(false), None);
}
