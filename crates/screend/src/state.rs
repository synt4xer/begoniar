pub const KEY_POWER: u16 = 116;
pub const EV_KEY: u16 = 1;
pub const SHORT_PRESS_MAX_MS: u64 = 800;
pub const AUTO_OFF_MS: u64 = 15_000;
pub const REFRESH_INTERVAL_MS: u64 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenState {
    Off,
    On { expires_at_ms: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenAction {
    Noop,
    Wake,
    Sleep,
}

impl Default for ScreenState {
    fn default() -> Self {
        Self::Off
    }
}

impl ScreenState {
    pub fn is_on(&self) -> bool {
        matches!(self, Self::On { .. })
    }

    pub fn on_short_press(&mut self, now_ms: u64, auto_off_ms: u64) -> ScreenAction {
        match *self {
            Self::Off => {
                *self = Self::On {
                    expires_at_ms: now_ms.saturating_add(auto_off_ms),
                };
                ScreenAction::Wake
            }
            Self::On { .. } => {
                *self = Self::Off;
                ScreenAction::Sleep
            }
        }
    }

    pub fn on_tick(&mut self, now_ms: u64) -> ScreenAction {
        match *self {
            Self::On { expires_at_ms } if now_ms >= expires_at_ms => {
                *self = Self::Off;
                ScreenAction::Sleep
            }
            _ => ScreenAction::Noop,
        }
    }

    /// Computes the `poll(2)` timeout in milliseconds for an event-driven main loop.
    /// Returns `-1` (block indefinitely with zero CPU wakeups) while the screen is `Off`.
    pub fn poll_timeout_ms(
        &self,
        now_ms: u64,
        last_refresh_ms: Option<u64>,
        refresh_interval_ms: u64,
    ) -> i32 {
        match *self {
            Self::Off => -1,
            Self::On { expires_at_ms } => {
                let until_sleep = expires_at_ms.saturating_sub(now_ms);
                let until_refresh = match last_refresh_ms {
                    Some(last) => last.saturating_add(refresh_interval_ms).saturating_sub(now_ms),
                    None => 0,
                };
                until_sleep.min(until_refresh).min(i32::MAX as u64) as i32
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct PowerButtonTracker {
    pressed_at_ms: Option<u64>,
}

impl PowerButtonTracker {
    /// Processes a single Linux input event (`ev_type`, `code`, `value`).
    /// Returns `true` when a short power-button press (< `max_hold_ms`) is released.
    pub fn on_event(&mut self, ev_type: u16, code: u16, value: i32, now_ms: u64, max_hold_ms: u64) -> bool {
        if ev_type != EV_KEY || code != KEY_POWER {
            return false;
        }
        match value {
            1 => {
                self.pressed_at_ms = Some(now_ms);
                false
            }
            0 => self
                .pressed_at_ms
                .take()
                .map(|start| now_ms.saturating_sub(start) < max_hold_ms)
                .unwrap_or(false),
            _ => false, // Ignore autorepeat (2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_wakes_toggles_and_auto_sleeps() {
        let mut s = ScreenState::Off;
        assert!(!s.is_on());

        assert_eq!(s.on_short_press(1_000, AUTO_OFF_MS), ScreenAction::Wake);
        assert!(s.is_on());
        assert_eq!(s.on_tick(15_999), ScreenAction::Noop);
        assert_eq!(s.on_tick(16_000), ScreenAction::Sleep);
        assert!(!s.is_on());

        // Toggle off manually before timeout
        assert_eq!(s.on_short_press(20_000, AUTO_OFF_MS), ScreenAction::Wake);
        assert_eq!(s.on_short_press(22_000, AUTO_OFF_MS), ScreenAction::Sleep);
        assert!(!s.is_on());
    }

    #[test]
    fn short_press_triggers_only_on_release_under_threshold() {
        let mut t = PowerButtonTracker::default();

        // Short press: 250ms
        assert!(!t.on_event(EV_KEY, KEY_POWER, 1, 100, SHORT_PRESS_MAX_MS));
        assert!(!t.on_event(EV_KEY, KEY_POWER, 2, 200, SHORT_PRESS_MAX_MS));
        assert!(t.on_event(EV_KEY, KEY_POWER, 0, 350, SHORT_PRESS_MAX_MS));

        // Long press: 800ms (boundary) and 1500ms
        assert!(!t.on_event(EV_KEY, KEY_POWER, 1, 1_000, SHORT_PRESS_MAX_MS));
        assert!(!t.on_event(EV_KEY, KEY_POWER, 0, 1_800, SHORT_PRESS_MAX_MS));
        assert!(!t.on_event(EV_KEY, KEY_POWER, 1, 2_000, SHORT_PRESS_MAX_MS));
        assert!(!t.on_event(EV_KEY, KEY_POWER, 0, 3_500, SHORT_PRESS_MAX_MS));

        // Orphan release does not trigger
        assert!(!t.on_event(EV_KEY, KEY_POWER, 0, 4_000, SHORT_PRESS_MAX_MS));

        // Non-power key ignored
        assert!(!t.on_event(EV_KEY, 114, 1, 5_000, SHORT_PRESS_MAX_MS));
        assert!(!t.on_event(EV_KEY, 114, 0, 5_100, SHORT_PRESS_MAX_MS));
    }

    #[test]
    fn screen_state_saturates_at_u64_max() {
        let mut s = ScreenState::Off;
        assert_eq!(
            s.on_short_press(u64::MAX - 10, AUTO_OFF_MS),
            ScreenAction::Wake
        );
        assert_eq!(
            s,
            ScreenState::On {
                expires_at_ms: u64::MAX
            }
        );
        assert_eq!(s.on_tick(u64::MAX - 1), ScreenAction::Noop);
        assert_eq!(s.on_tick(u64::MAX), ScreenAction::Sleep);
        assert!(!s.is_on());
    }

    #[test]
    fn power_button_handles_u64_max_and_clock_backwards() {
        let mut t = PowerButtonTracker::default();
        assert!(!t.on_event(EV_KEY, KEY_POWER, 1, u64::MAX - 100, SHORT_PRESS_MAX_MS));
        assert!(t.on_event(EV_KEY, KEY_POWER, 0, u64::MAX, SHORT_PRESS_MAX_MS));

        // Duplicate press overwrites start timestamp cleanly.
        assert!(!t.on_event(EV_KEY, KEY_POWER, 1, 100, SHORT_PRESS_MAX_MS));
        assert!(!t.on_event(EV_KEY, KEY_POWER, 1, 1_500, SHORT_PRESS_MAX_MS));
        assert!(t.on_event(EV_KEY, KEY_POWER, 0, 1_700, SHORT_PRESS_MAX_MS));

        // Clock moving backwards saturates diff to 0 (no underflow panic).
        assert!(!t.on_event(EV_KEY, KEY_POWER, 1, 5_000, SHORT_PRESS_MAX_MS));
        assert!(t.on_event(EV_KEY, KEY_POWER, 0, 4_000, SHORT_PRESS_MAX_MS));
    }

    #[test]
    fn poll_timeout_blocks_forever_when_off_and_tracks_deadlines_when_on() {
        assert_eq!(ScreenState::Off.poll_timeout_ms(1_000, None, REFRESH_INTERVAL_MS), -1);
        assert_eq!(ScreenState::Off.poll_timeout_ms(1_000, Some(500), REFRESH_INTERVAL_MS), -1);

        let on = ScreenState::On { expires_at_ms: 16_000 };
        // Needs immediate refresh when last_refresh_ms is None.
        assert_eq!(on.poll_timeout_ms(1_000, None, REFRESH_INTERVAL_MS), 0);
        // Next wake is refresh (2000ms) rather than auto-off (15000ms).
        assert_eq!(on.poll_timeout_ms(1_500, Some(1_000), REFRESH_INTERVAL_MS), 1_500);
        // Near expiry, wake at auto-off deadline (400ms) instead of refresh (1500ms).
        assert_eq!(on.poll_timeout_ms(15_600, Some(15_100), REFRESH_INTERVAL_MS), 400);
        // Past expiry -> 0ms immediate wake.
        assert_eq!(on.poll_timeout_ms(16_500, Some(15_000), REFRESH_INTERVAL_MS), 0);
    }
}
