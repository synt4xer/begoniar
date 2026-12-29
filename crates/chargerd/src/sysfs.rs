use std::fs;
use std::path::Path;

use crate::policy::{BatterySnapshot, ThermalZone};

pub const BATTERY_PATH: &str = "/sys/class/power_supply/battery";
pub const USB_PATH: &str = "/sys/class/power_supply/usb";
pub const THERMAL_PATH: &str = "/sys/class/thermal";

pub trait SysfsReader {
    fn read_to_string(&self, path: &str) -> Result<String, String>;
    fn list_dir(&self, path: &str) -> Result<Vec<String>, String>;
}

pub trait ChargeActuator {
    fn set_input_suspend(&mut self, suspend: bool) -> Result<(), String>;
}

pub struct RealSysfs;

impl SysfsReader for RealSysfs {
    fn read_to_string(&self, path: &str) -> Result<String, String> {
        fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        for entry in fs::read_dir(path).map_err(|e| format!("readdir {path}: {e}"))? {
            let entry = entry.map_err(|e| format!("dirent {path}: {e}"))?;
            if let Some(name) = entry.file_name().to_str() {
                names.push(name.to_string());
            }
        }
        names.sort();
        Ok(names)
    }
}

impl ChargeActuator for RealSysfs {
    fn set_input_suspend(&mut self, suspend: bool) -> Result<(), String> {
        let path = format!("{BATTERY_PATH}/input_suspend");
        let val = if suspend { "1\n" } else { "0\n" };
        fs::write(&path, val).map_err(|e| format!("write {path}: {e}"))
    }
}

fn read_trimmed(reader: &dyn SysfsReader, path: &str) -> Result<String, String> {
    Ok(reader.read_to_string(path)?.trim().to_string())
}

fn read_i64(reader: &dyn SysfsReader, path: &str) -> Result<i64, String> {
    let raw = read_trimmed(reader, path)?;
    raw.parse::<i64>()
        .map_err(|e| format!("parse integer from {path} ({raw:?}): {e}"))
}

fn read_i32(reader: &dyn SysfsReader, path: &str) -> Result<i32, String> {
    let raw = read_trimmed(reader, path)?;
    raw.parse::<i32>()
        .map_err(|e| format!("parse i32 from {path} ({raw:?}): {e}"))
}

pub fn read_battery_snapshot(reader: &dyn SysfsReader) -> Result<BatterySnapshot, String> {
    let capacity_raw = read_i64(reader, &format!("{BATTERY_PATH}/capacity"))?;
    if !(0..=100).contains(&capacity_raw) {
        return Err(format!("battery capacity out of range: {capacity_raw}"));
    }

    let voltage_uv = read_i64(reader, &format!("{BATTERY_PATH}/voltage_now"))?;
    let current_ua = read_i64(reader, &format!("{BATTERY_PATH}/current_now"))?;
    let temp_tenth_c = read_i32(reader, &format!("{BATTERY_PATH}/temp"))?;
    let status = read_trimmed(reader, &format!("{BATTERY_PATH}/status"))?;
    let input_suspended = read_i64(reader, &format!("{BATTERY_PATH}/input_suspend"))? != 0;
    let usb_online = read_i64(reader, &format!("{USB_PATH}/online")).unwrap_or(0) != 0;

    Ok(BatterySnapshot {
        capacity: capacity_raw as u8,
        voltage_uv,
        current_ua,
        temp_tenth_c,
        status,
        input_suspended,
        usb_online,
    })
}

pub fn is_valid_thermal_zone(zone_type: &str, temp_mc: i32) -> bool {
    if temp_mc <= -100_000 {
        return false;
    }
    if zone_type == "mtktsbacklight" && temp_mc >= 120_000 {
        return false;
    }
    true
}

pub fn read_thermal_zones(reader: &dyn SysfsReader) -> Result<Vec<ThermalZone>, String> {
    let entries = reader.list_dir(THERMAL_PATH)?;
    let mut zones = Vec::new();
    for name in entries {
        if !name.starts_with("thermal_zone") {
            continue;
        }
        let dir = Path::new(THERMAL_PATH).join(&name);
        let type_path = format!("{}/type", dir.display());
        let temp_path = format!("{}/temp", dir.display());
        let Ok(zone_type) = read_trimmed(reader, &type_path) else {
            continue;
        };
        let Ok(temp_mc) = read_i32(reader, &temp_path) else {
            continue;
        };
        if !is_valid_thermal_zone(&zone_type, temp_mc) {
            continue;
        }
        zones.push(ThermalZone {
            zone: name,
            zone_type,
            temp_mc,
        });
    }
    Ok(zones)
}
