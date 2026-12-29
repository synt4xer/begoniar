pub mod boot_flow;
pub mod boot_state;

pub const GADGET_ROOT: &str = "/sys/kernel/config/usb_gadget/begoniar";
pub const USB_VENDOR_ID: &str = "0x1d6b"; // Linux Foundation composite gadget
pub const USB_PRODUCT_ID: &str = "0x0104"; // Multifunction Composite Gadget
pub const USB_DEVICE_CLASS: &str = "0xef"; // Miscellaneous / IAD composite
pub const USB_DEVICE_SUBCLASS: &str = "0x02"; // Common Class
pub const USB_DEVICE_PROTOCOL: &str = "0x01"; // Interface Association Descriptor
pub const USB_SERIAL: &str = "begoniar-0001";
pub const USB_MANUFACTURER: &str = "begoniar";
pub const USB_PRODUCT: &str = "begoniar USB Shell";
pub const USB0_CIDR: &str = "172.16.42.1/24";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountSpec {
    pub fstype: &'static str,
    pub source: &'static str,
    pub target: &'static str,
}

pub const EARLY_MOUNTS: &[MountSpec] = &[
    MountSpec {
        fstype: "devtmpfs",
        source: "devtmpfs",
        target: "/dev",
    },
    MountSpec {
        fstype: "proc",
        source: "proc",
        target: "/proc",
    },
    MountSpec {
        fstype: "sysfs",
        source: "sysfs",
        target: "/sys",
    },
    MountSpec {
        fstype: "configfs",
        source: "configfs",
        target: "/sys/kernel/config",
    },
];

/// Writable tmpfs mountpoints mounted over the read-only SquashFS rootfs before switch_root.
pub const WRITABLE_TMPFS_MOUNTS: &[&str] = &["/run", "/tmp"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersistentBindSpec {
    pub userdata_subdir: &'static str,
    pub target: &'static str,
}

/// Persistent writable directories backed by userdata and bind-mounted into the read-only slot.
pub const PERSISTENT_BIND_MOUNTS: &[PersistentBindSpec] = &[PersistentBindSpec {
    userdata_subdir: "var/log",
    target: "/var/log",
}];

/// Returns ordered (path, content) writes to configure a CDC-NCM + ACM USB gadget via configfs.
pub fn usb_gadget_writes(gadget_root: &str, udc_name: &str) -> Vec<(String, String)> {
    vec![
        (format!("{gadget_root}/idVendor"), USB_VENDOR_ID.to_string()),
        (format!("{gadget_root}/idProduct"), USB_PRODUCT_ID.to_string()),
        (
            format!("{gadget_root}/bDeviceClass"),
            USB_DEVICE_CLASS.to_string(),
        ),
        (
            format!("{gadget_root}/bDeviceSubClass"),
            USB_DEVICE_SUBCLASS.to_string(),
        ),
        (
            format!("{gadget_root}/bDeviceProtocol"),
            USB_DEVICE_PROTOCOL.to_string(),
        ),
        (
            format!("{gadget_root}/strings/0x409/serialnumber"),
            USB_SERIAL.to_string(),
        ),
        (
            format!("{gadget_root}/strings/0x409/manufacturer"),
            USB_MANUFACTURER.to_string(),
        ),
        (
            format!("{gadget_root}/strings/0x409/product"),
            USB_PRODUCT.to_string(),
        ),
        (
            format!("{gadget_root}/configs/c.1/strings/0x409/configuration"),
            "ncm+acm".to_string(),
        ),
        (format!("{gadget_root}/configs/c.1/MaxPower"), "250".to_string()),
        (format!("{gadget_root}/UDC"), udc_name.to_string()),
    ]
}

/// Returns ordered directories to create for a CDC-NCM + ACM USB gadget via configfs.
pub fn usb_gadget_dirs(gadget_root: &str) -> Vec<String> {
    vec![
        gadget_root.to_string(),
        format!("{gadget_root}/strings/0x409"),
        format!("{gadget_root}/configs/c.1/strings/0x409"),
        format!("{gadget_root}/functions/ncm.usb0"),
        format!("{gadget_root}/functions/acm.usb0"),
    ]
}

/// Returns ordered (target, link_path) symlinks binding functions into config c.1.
pub fn usb_gadget_links(gadget_root: &str) -> Vec<(String, String)> {
    vec![
        (
            format!("{gadget_root}/functions/ncm.usb0"),
            format!("{gadget_root}/configs/c.1/ncm.usb0"),
        ),
        (
            format!("{gadget_root}/functions/acm.usb0"),
            format!("{gadget_root}/configs/c.1/acm.usb0"),
        ),
    ]
}

/// Selects a UDC name deterministically by sorting available entries.
pub fn select_udc(names: impl IntoIterator<Item = String>) -> Option<String> {
    let mut list: Vec<String> = names.into_iter().collect();
    list.sort();
    list.into_iter().next()
}

/// Returns the USB ACM TTY device path when available for the interactive shell.
pub fn shell_tty_path(ttygs0_exists: bool) -> Option<&'static str> {
    if ttygs0_exists {
        Some("/dev/ttyGS0")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writable_mount_specs_cover_openrc_and_log_paths() {
        assert_eq!(WRITABLE_TMPFS_MOUNTS, &["/run", "/tmp"]);
        assert_eq!(
            PERSISTENT_BIND_MOUNTS,
            &[PersistentBindSpec {
                userdata_subdir: "var/log",
                target: "/var/log",
            }]
        );
    }
}
