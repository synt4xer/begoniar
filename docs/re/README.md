# Reverse-Engineering Notes (`docs/re/`)

This directory stores **sanitized** Milestone 0 reverse-engineering summaries for Xiaomi Redmi Note 8 Pro (`begonia` / MT6785).

## Rules

- Commit only sanitized technical summaries, ioctl/struct documentation, and anonymized protocol traces required for deterministic unit and replay tests.
- Never commit proprietary firmware blobs, partition dumps, stock `boot.img`, raw `strace` logs, `dmesg`/`logcat` dumps, or per-device NVRAM/MAC/calibration data.
- Keep raw captures and generic firmware out-of-tree in git-ignored paths or Nix `requireFile` / local-path references.

## Planned Sanitized Summaries

| File | Purpose | Downstream Consumer |
| --- | --- | --- |
| `kernel-config-audit.md` | Audit of stock `/proc/config.gz` (USB `configfs` CDC-NCM/ACM, `pstore`/`ramoops`, container flags, WireGuard, cgroup flags) | `nix/kernel/`, container runtime decision (Podman vs Docker) |
| `stpwmt-protocol.md` | Sanitized `/dev/stpwmt` ioctl sequence, handshake states, and anonymized trace summary | `crates/wmtd` trace replay tests |
| `power-thermal-sysfs.md` | Verified `/sys/class/power_supply/*` and `/sys/class/thermal/*` nodes and read/write knobs | `crates/chargerd`, `nix/kernel/patches/` decision |
| `lineageos-dt-ref.md` | Archived LineageOS device-tree/kernel commit hash and relevant node references | `nix/kernel/`, `ARCHITECTURE.md` |

## Capture Checklist

Refer to [PLAN.md](../../PLAN.md) (Milestone 0) for the full capture sequence, backup prerequisites (`mtkclient` full backup), and exit criteria.
