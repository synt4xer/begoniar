#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargePolicy {
    pub stop_capacity: u8,
    pub start_capacity: u8,
    pub max_battery_temp_mc: i32,
    pub resume_battery_temp_mc: i32,
}

impl Default for ChargePolicy {
    fn default() -> Self {
        Self {
            stop_capacity: 80,
            start_capacity: 60,
            max_battery_temp_mc: 45_000,
            resume_battery_temp_mc: 40_000,
        }
    }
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
    pub capacity: u8,
    pub voltage_uv: i64,
    pub current_ua: i64,
    /// Battery temperature in tenths of degrees Celsius (Android `power_supply/battery/temp`).
    pub temp_tenth_c: i32,
    pub status: String,
    pub input_suspended: bool,
    pub usb_online: bool,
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
    TempHigh,
    TempRecovered,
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
            DecisionReason::TempHigh => "temp_high",
            DecisionReason::TempRecovered => "temp_recovered",
        }
    }
}

pub fn evaluate(
    policy: &ChargePolicy,
    snapshot: &BatterySnapshot,
    currently_suspended: bool,
) -> ChargeDecision {
    let temp_mc = snapshot.temp_mc();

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
        if temp_mc > policy.resume_battery_temp_mc || snapshot.capacity > policy.start_capacity {
            return ChargeDecision {
                suspend_input: true,
                reason: DecisionReason::Hold,
            };
        }
        let reason = if snapshot.capacity <= policy.start_capacity {
            DecisionReason::CapacityLow
        } else {
            DecisionReason::TempRecovered
        };
        return ChargeDecision {
            suspend_input: false,
            reason,
        };
    }

    if snapshot.capacity >= policy.stop_capacity {
        return ChargeDecision {
            suspend_input: true,
            reason: DecisionReason::CapacityHigh,
        };
    }

    ChargeDecision {
        suspend_input: false,
        reason: DecisionReason::Hold,
    }
}
