pub const MIN_VALID_VOLTAGE_UV: i64 = 2_500_000;
pub const MAX_VALID_VOLTAGE_UV: i64 = 5_000_000;
/// Negative current_now on begonia means current flowing into the battery (charging).
/// Threshold filters fuel-gauge zero-offset noise (observed -1.8mA to -3mA at rest).
pub const ACTIVE_CHARGING_CURRENT_UA: i64 = -50_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargePolicy {
    pub stop_capacity: u8,
    pub start_capacity: u8,
    pub stop_voltage_uv: i64,
    pub start_voltage_uv: i64,
    pub safety_voltage_uv: i64,
    pub max_battery_temp_mc: i32,
    pub resume_battery_temp_mc: i32,
}

impl Default for ChargePolicy {
    fn default() -> Self {
        Self {
            stop_capacity: 80,
            start_capacity: 60,
            stop_voltage_uv: 4_150_000,
            start_voltage_uv: 3_850_000,
            // Keep below mt6360 hardware CV (4.390V) so lagged ui_soc cannot silently top off to 100%.
            safety_voltage_uv: 4_350_000,
            max_battery_temp_mc: 45_000,
            resume_battery_temp_mc: 40_000,
        }
    }
}

fn is_valid_voltage(voltage_uv: i64) -> bool {
    (MIN_VALID_VOLTAGE_UV..=MAX_VALID_VOLTAGE_UV).contains(&voltage_uv)
}

impl ChargePolicy {
    pub fn validate(&self) -> Result<(), String> {
        if self.stop_capacity == 0 || self.stop_capacity > 100 {
            return Err(format!(
                "stop_capacity must be in 1..=100, got {}",
                self.stop_capacity
            ));
        }
        if self.start_capacity >= self.stop_capacity {
            return Err(format!(
                "start_capacity ({}) must be less than stop_capacity ({})",
                self.start_capacity, self.stop_capacity
            ));
        }
        if !is_valid_voltage(self.stop_voltage_uv) {
            return Err(format!(
                "stop_voltage_uv must be in {MIN_VALID_VOLTAGE_UV}..={MAX_VALID_VOLTAGE_UV}, got {}",
                self.stop_voltage_uv
            ));
        }
        if !is_valid_voltage(self.start_voltage_uv) {
            return Err(format!(
                "start_voltage_uv must be in {MIN_VALID_VOLTAGE_UV}..={MAX_VALID_VOLTAGE_UV}, got {}",
                self.start_voltage_uv
            ));
        }
        if self.start_voltage_uv >= self.stop_voltage_uv {
            return Err(format!(
                "start_voltage_uv ({}) must be less than stop_voltage_uv ({})",
                self.start_voltage_uv, self.stop_voltage_uv
            ));
        }
        if !is_valid_voltage(self.safety_voltage_uv) {
            return Err(format!(
                "safety_voltage_uv must be in {MIN_VALID_VOLTAGE_UV}..={MAX_VALID_VOLTAGE_UV}, got {}",
                self.safety_voltage_uv
            ));
        }
        if self.safety_voltage_uv < self.stop_voltage_uv {
            return Err(format!(
                "safety_voltage_uv ({}) must be greater than or equal to stop_voltage_uv ({})",
                self.safety_voltage_uv, self.stop_voltage_uv
            ));
        }
        if self.resume_battery_temp_mc >= self.max_battery_temp_mc {
            return Err(format!(
                "resume_battery_temp_mc ({}) must be less than max_battery_temp_mc ({})",
                self.resume_battery_temp_mc, self.max_battery_temp_mc
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatterySnapshot {
    pub capacity: Option<u8>,
    pub voltage_uv: i64,
    pub current_ua: i64,
    /// Battery temperature in tenths of degrees Celsius (Android `power_supply/battery/temp`).
    pub temp_tenth_c: i32,
    pub status: String,
    pub input_suspended: bool,
    pub usb_online: bool,
    pub external_power_online: bool,
}

impl BatterySnapshot {
    pub fn temp_mc(&self) -> i32 {
        self.temp_tenth_c.saturating_mul(100)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThermalZone {
    pub zone: String,
    pub zone_type: String,
    pub temp_mc: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionReason {
    Hold,
    CapacityHigh,
    CapacityLow,
    VoltageHigh,
    VoltageLow,
    TempHigh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChargeDecision {
    pub suspend_input: bool,
    pub reason: DecisionReason,
}

impl ChargeDecision {
    pub fn as_str(&self) -> &'static str {
        match self.reason {
            DecisionReason::Hold => "hold",
            DecisionReason::CapacityHigh => "capacity_high",
            DecisionReason::CapacityLow => "capacity_low",
            DecisionReason::VoltageHigh => "voltage_high",
            DecisionReason::VoltageLow => "voltage_low",
            DecisionReason::TempHigh => "temp_high",
        }
    }
}

pub fn evaluate(
    policy: &ChargePolicy,
    snapshot: &BatterySnapshot,
    currently_suspended: bool,
) -> ChargeDecision {
    let temp_mc = snapshot.temp_mc();
    let voltage_valid = is_valid_voltage(snapshot.voltage_uv);
    let safety_voltage_high = voltage_valid && snapshot.voltage_uv >= policy.safety_voltage_uv;
    let fallback_voltage_high = voltage_valid && snapshot.voltage_uv >= policy.stop_voltage_uv;

    if temp_mc >= policy.max_battery_temp_mc {
        return ChargeDecision {
            suspend_input: true,
            reason: if currently_suspended {
                DecisionReason::Hold
            } else {
                DecisionReason::TempHigh
            },
        };
    }

    if currently_suspended {
        if temp_mc > policy.resume_battery_temp_mc {
            return ChargeDecision {
                suspend_input: true,
                reason: DecisionReason::Hold,
            };
        }
        return match snapshot.capacity {
            // While suspended (no charging current / IR drop), keep charging paused if resting
            // voltage is still >= stop_voltage_uv even when ui_soc lags behind real SoC.
            Some(cap) if fallback_voltage_high || cap > policy.start_capacity => ChargeDecision {
                suspend_input: true,
                reason: DecisionReason::Hold,
            },
            Some(_) => ChargeDecision {
                suspend_input: false,
                reason: DecisionReason::CapacityLow,
            },
            // Capacity unknown (e.g. GM3 fuel-gauge fault): fall back to voltage hysteresis.
            None if fallback_voltage_high => ChargeDecision {
                suspend_input: true,
                reason: DecisionReason::Hold,
            },
            None if voltage_valid && snapshot.voltage_uv <= policy.start_voltage_uv => {
                ChargeDecision {
                    suspend_input: false,
                    reason: DecisionReason::VoltageLow,
                }
            }
            None => ChargeDecision {
                suspend_input: true,
                reason: DecisionReason::Hold,
            },
        };
    }

    match snapshot.capacity {
        Some(cap) if cap >= policy.stop_capacity => ChargeDecision {
            suspend_input: true,
            reason: DecisionReason::CapacityHigh,
        },
        Some(_) if safety_voltage_high => ChargeDecision {
            suspend_input: true,
            reason: DecisionReason::VoltageHigh,
        },
        None if fallback_voltage_high => ChargeDecision {
            suspend_input: true,
            reason: DecisionReason::VoltageHigh,
        },
        _ => ChargeDecision {
            suspend_input: false,
            reason: DecisionReason::Hold,
        },
    }
}

/// Detects hot-plug desync where sysfs reports input_suspend=1 while the charger IC
/// (e.g. mt6360 CHG_EN=1) still pushes charging current into the battery.
pub fn needs_suspend_reassert(decision: &ChargeDecision, snapshot: &BatterySnapshot) -> bool {
    decision.suspend_input
        && snapshot.input_suspended
        && snapshot.current_ua < ACTIVE_CHARGING_CURRENT_UA
}
