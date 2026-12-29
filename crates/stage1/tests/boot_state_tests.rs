use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use stage1::boot_state::{
    classify_key_code, decide_boot, write_boot_state_atomic, BootDecision, BootState, KeyOverride,
    Slot, KEY_VOLUMEDOWN, KEY_VOLUMEUP, MAX_BOOT_ATTEMPTS,
};

#[test]
fn slot_helpers_roundtrip_and_filenames() {
    assert_eq!(Slot::A.other(), Slot::B);
    assert_eq!(Slot::B.other(), Slot::A);
    assert_eq!(Slot::A.sqsh_filename(), "slot-a.sqsh");
    assert_eq!(Slot::B.sqsh_filename(), "slot-b.sqsh");
    assert_eq!(Slot::parse_str("a"), Some(Slot::A));
    assert_eq!(Slot::parse_str("b"), Some(Slot::B));
    assert_eq!(Slot::parse_str("c"), None);
}

#[test]
fn boot_state_json_roundtrip_with_pending_and_null() {
    let s1 = BootState {
        active: Slot::A,
        healthy: Slot::A,
        pending: Some(Slot::B),
        attempts: 2,
    };
    let parsed1 = BootState::from_json(&s1.to_json()).expect("parse pending state");
    assert_eq!(parsed1, s1);

    let s2 = BootState {
        active: Slot::B,
        healthy: Slot::B,
        pending: None,
        attempts: 0,
    };
    let parsed2 = BootState::from_json(&s2.to_json()).expect("parse clean state");
    assert_eq!(parsed2, s2);
}

#[test]
fn boot_state_json_rejects_invalid_input() {
    let invalid_cases = [
        "{}",
        "",
        "not json",
        // invalid values
        r#"{"active":"x","healthy":"a","pending":null,"attempts":0}"#,
        r#"{"active":"a","healthy":"a","pending":"c","attempts":0}"#,
        r#"{"active":" a","healthy":"a","pending":null,"attempts":0}"#,
        r#"{"active":"a","healthy":"a","pending":null,"attempts":999}"#,
        r#"{"active":"a","healthy":"a","pending":null,"attempts":-1}"#,
        r#"{"active":"a","healthy":"a","pending":null,"attempts":01}"#,
        r#"{"active":"a","healthy":"a","pending":null,"attempts":"0"}"#,
        // missing required fields
        r#"{"active":"a","healthy":"a","pending":null}"#,
        // duplicate keys
        r#"{"active":"a","active":"b","healthy":"a","pending":null,"attempts":0}"#,
        r#"{"active":"a","healthy":"a","pending":null,"attempts":0,"attempts":1}"#,
        // unknown keys / substring traps
        r#"{"note":"\"active\":\"b\"","active":"a","healthy":"a","pending":null,"attempts":0}"#,
        r#"{"active":"a","healthy":"a","pending":null,"attempts":0,"extra":true}"#,
        // trailing comma / trailing garbage / missing braces
        r#"{"active":"a","healthy":"a","pending":null,"attempts":0,}"#,
        r#"{"active":"a","healthy":"a","pending":null,"attempts":0} garbage"#,
        r#""active":"a","healthy":"a","pending":null,"attempts":0"#,
    ];

    for case in invalid_cases {
        assert!(
            BootState::from_json(case).is_err(),
            "expected error for invalid JSON: {case}"
        );
    }
}

#[test]
fn boot_state_json_accepts_compact_and_reordered_fields() {
    let compact = r#"{"attempts":1,"pending":"b","healthy":"a","active":"a"}"#;
    let parsed = BootState::from_json(compact).expect("parse compact reordered JSON");
    assert_eq!(
        parsed,
        BootState {
            active: Slot::A,
            healthy: Slot::A,
            pending: Some(Slot::B),
            attempts: 1,
        }
    );
}

#[test]
fn normal_boot_on_healthy_slot_does_not_increment_attempts() {
    let state = BootState {
        active: Slot::A,
        healthy: Slot::A,
        pending: None,
        attempts: 0,
    };
    match decide_boot(&state, KeyOverride::None) {
        BootDecision::BootSlot {
            slot,
            next_state,
            rolled_back,
            overridden,
        } => {
            assert_eq!(slot, Slot::A);
            assert_eq!(next_state.attempts, 0);
            assert!(!rolled_back);
            assert!(!overridden);
        }
        other => panic!("unexpected decision: {other:?}"),
    }
}

#[test]
fn pending_slot_increments_attempts_then_rolls_back_at_max() {
    let mut state = BootState {
        active: Slot::A,
        healthy: Slot::A,
        pending: Some(Slot::B),
        attempts: 0,
    };

    for expected_attempt in 1..=MAX_BOOT_ATTEMPTS {
        match decide_boot(&state, KeyOverride::None) {
            BootDecision::BootSlot {
                slot,
                next_state,
                rolled_back,
                overridden,
            } => {
                assert_eq!(slot, Slot::B);
                assert_eq!(next_state.attempts, expected_attempt);
                assert!(!rolled_back);
                assert!(!overridden);
                state = next_state;
            }
            other => panic!("unexpected decision on attempt {expected_attempt}: {other:?}"),
        }
    }

    // 4th boot after 3 unconfirmed attempts must roll back to healthy slot A.
    match decide_boot(&state, KeyOverride::None) {
        BootDecision::BootSlot {
            slot,
            next_state,
            rolled_back,
            overridden,
        } => {
            assert_eq!(slot, Slot::A);
            assert_eq!(next_state.active, Slot::A);
            assert_eq!(next_state.healthy, Slot::A);
            assert_eq!(next_state.pending, None);
            assert_eq!(next_state.attempts, 0);
            assert!(rolled_back);
            assert!(!overridden);
        }
        other => panic!("expected rollback, got: {other:?}"),
    }
}

#[test]
fn vol_up_forces_alternate_slot_and_vol_down_enters_rescue() {
    let state = BootState {
        active: Slot::A,
        healthy: Slot::A,
        pending: None,
        attempts: 0,
    };

    assert_eq!(classify_key_code(KEY_VOLUMEUP), KeyOverride::ForceAlternateSlot);
    assert_eq!(classify_key_code(KEY_VOLUMEDOWN), KeyOverride::UsbRescueMode);
    assert_eq!(classify_key_code(116), KeyOverride::None); // KEY_POWER

    match decide_boot(&state, KeyOverride::ForceAlternateSlot) {
        BootDecision::BootSlot {
            slot,
            overridden,
            rolled_back,
            ..
        } => {
            assert_eq!(slot, Slot::B);
            assert!(overridden);
            assert!(!rolled_back);
        }
        other => panic!("expected alternate slot, got: {other:?}"),
    }

    match decide_boot(&state, KeyOverride::UsbRescueMode) {
        BootDecision::Rescue { .. } => {}
        other => panic!("expected rescue mode, got: {other:?}"),
    }
}

#[test]
fn unconfirmed_active_mismatch_without_pending_increments_and_rolls_back() {
    let mut state = BootState {
        active: Slot::B,
        healthy: Slot::A,
        pending: None,
        attempts: 0,
    };

    for expected_attempt in 1..=MAX_BOOT_ATTEMPTS {
        match decide_boot(&state, KeyOverride::None) {
            BootDecision::BootSlot {
                slot,
                next_state,
                rolled_back,
                overridden,
            } => {
                assert_eq!(slot, Slot::B);
                assert_eq!(next_state.active, Slot::B);
                assert_eq!(next_state.healthy, Slot::A);
                assert_eq!(next_state.pending, None);
                assert_eq!(next_state.attempts, expected_attempt);
                assert!(!rolled_back);
                assert!(!overridden);
                state = next_state;
            }
            other => panic!("unexpected decision on attempt {expected_attempt}: {other:?}"),
        }
    }

    match decide_boot(&state, KeyOverride::None) {
        BootDecision::BootSlot {
            slot,
            next_state,
            rolled_back,
            overridden,
        } => {
            assert_eq!(slot, Slot::A);
            assert_eq!(next_state.active, Slot::A);
            assert_eq!(next_state.healthy, Slot::A);
            assert_eq!(next_state.pending, None);
            assert_eq!(next_state.attempts, 0);
            assert!(rolled_back);
            assert!(!overridden);
        }
        other => panic!("expected rollback, got: {other:?}"),
    }
}

#[test]
fn exhaustive_state_space_invariants() {
    let slots = [Slot::A, Slot::B];
    let pendings = [None, Some(Slot::A), Some(Slot::B)];
    let keys = [
        KeyOverride::None,
        KeyOverride::ForceAlternateSlot,
        KeyOverride::UsbRescueMode,
    ];

    let mut checked = 0usize;
    for &active in &slots {
        for &healthy in &slots {
            for &pending in &pendings {
                for attempts in 0..=(MAX_BOOT_ATTEMPTS + 1) {
                    let state = BootState {
                        active,
                        healthy,
                        pending,
                        attempts,
                    };
                    for &key in &keys {
                        checked += 1;
                        let decision = decide_boot(&state, key);
                        match key {
                            KeyOverride::UsbRescueMode => {
                                assert!(matches!(decision, BootDecision::Rescue { .. }));
                            }
                            KeyOverride::ForceAlternateSlot => match decision {
                                BootDecision::BootSlot {
                                    slot,
                                    next_state,
                                    rolled_back,
                                    overridden,
                                } => {
                                    assert_eq!(slot, pending.unwrap_or(active).other());
                                    assert_eq!(next_state, state);
                                    assert!(!rolled_back);
                                    assert!(overridden);
                                }
                                other => panic!("expected BootSlot for VolUp: {other:?}"),
                            },
                            KeyOverride::None => match decision {
                                BootDecision::BootSlot {
                                    slot,
                                    next_state,
                                    rolled_back,
                                    overridden,
                                } => {
                                    assert!(!overridden);
                                    if rolled_back {
                                        assert_eq!(slot, healthy);
                                        assert_eq!(next_state.active, healthy);
                                        assert_eq!(next_state.healthy, healthy);
                                        assert_eq!(next_state.pending, None);
                                        assert_eq!(next_state.attempts, 0);
                                    } else {
                                        assert_eq!(next_state.healthy, healthy);
                                    }
                                }
                                other => panic!("expected BootSlot for None: {other:?}"),
                            },
                        }
                    }

                    // Termination invariant under repeated unconfirmed KeyOverride::None boots:
                    // every state must stabilize to a fixed point within MAX_BOOT_ATTEMPTS + 1 steps.
                    let mut cur = state;
                    let mut stabilized = false;
                    for _ in 0..=(MAX_BOOT_ATTEMPTS + 1) {
                        match decide_boot(&cur, KeyOverride::None) {
                            BootDecision::BootSlot {
                                slot,
                                next_state,
                                rolled_back,
                                ..
                            } => {
                                if next_state == cur && !rolled_back {
                                    assert_eq!(slot, cur.healthy);
                                    assert_eq!(cur.active, cur.healthy);
                                    assert_eq!(cur.pending, None);
                                    stabilized = true;
                                    break;
                                }
                                cur = next_state;
                            }
                            other => panic!("unexpected Rescue during None termination check: {other:?}"),
                        }
                    }
                    assert!(stabilized, "state failed to terminate: {state:?}");
                }
            }
        }
    }

    assert_eq!(checked, 2 * 2 * 3 * 5 * 3);
}

#[test]
fn write_boot_state_atomic_roundtrip_and_cleanup() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "begoniar-boot-state-test-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("boot-state.json");

    let state = BootState {
        active: Slot::A,
        healthy: Slot::A,
        pending: Some(Slot::B),
        attempts: 1,
    };
    write_boot_state_atomic(&path, &state).expect("atomic write");
    let content = fs::read_to_string(&path).expect("read back");
    let parsed = BootState::from_json(&content).expect("parse back");
    assert_eq!(parsed, state);

    let entries: Vec<String> = fs::read_dir(&dir)
        .expect("read_dir")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["boot-state.json".to_string()]);

    let _ = fs::remove_dir_all(&dir);
}

fn xorshift64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

#[test]
fn boot_state_from_json_deterministic_mutation_fuzz() {
    let seeds = [
        BootState {
            active: Slot::A,
            healthy: Slot::A,
            pending: None,
            attempts: 0,
        }
        .to_json(),
        BootState {
            active: Slot::B,
            healthy: Slot::A,
            pending: Some(Slot::B),
            attempts: 3,
        }
        .to_json(),
        r#"{"active":"a","healthy":"b","pending":"a","attempts":255}"#.to_string(),
    ];

    let mut rng: u64 = 0x5EED_CAFE_BEEF_1234;
    for i in 0..2_000usize {
        let base = &seeds[i % seeds.len()];
        let mut bytes = base.as_bytes().to_vec();
        let op = xorshift64(&mut rng) % 5;

        match op {
            0 if !bytes.is_empty() => {
                // Single-byte mutation
                let idx = (xorshift64(&mut rng) as usize) % bytes.len();
                bytes[idx] ^= (xorshift64(&mut rng) as u8).max(1);
            }
            1 if !bytes.is_empty() => {
                // Truncation
                let new_len = (xorshift64(&mut rng) as usize) % bytes.len();
                bytes.truncate(new_len);
            }
            2 => {
                // Byte insertion
                let idx = if bytes.is_empty() {
                    0
                } else {
                    (xorshift64(&mut rng) as usize) % bytes.len()
                };
                let b = (xorshift64(&mut rng) & 0xff) as u8;
                bytes.insert(idx, b);
            }
            3 => {
                // Duplicate tail / trailing garbage
                let extra = [b',', b'"', b'a', b'"', b':', b'1', b'}', b' ', b'x'];
                let n = ((xorshift64(&mut rng) as usize) % 4) + 1;
                for _ in 0..n {
                    bytes.push(extra[(xorshift64(&mut rng) as usize) % extra.len()]);
                }
            }
            _ => {
                // Swap two bytes
                if bytes.len() >= 2 {
                    let a = (xorshift64(&mut rng) as usize) % bytes.len();
                    let b = (xorshift64(&mut rng) as usize) % bytes.len();
                    bytes.swap(a, b);
                }
            }
        }

        if let Ok(text) = std::str::from_utf8(&bytes) {
            if let Ok(parsed) = BootState::from_json(text) {
                let re = BootState::from_json(&parsed.to_json())
                    .expect("accepted fuzz output must roundtrip cleanly");
                assert_eq!(re, parsed);
            }
        }
    }
}
