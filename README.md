# begoniar

begoniar is an immutable A/B Alpine Linux OS (`musl` + OpenRC) for a headless Xiaomi Redmi Note 8 Pro (`begonia`, MediaTek Helio G90T / MT6785) on Xiaomi's downstream kernel `4.14`.

This branch contains the standalone OS only. Personal container stacks live on a separate local branch.

## What works

Verified on physical `begonia` hardware, container builds, and QEMU `aarch64` integration tests:

- Static `aarch64-unknown-linux-musl` `stage1`, `wmtd`, `chargerd`, and `screend` release builds (`opt-level = "z"`, LTO, stripped).
- Immutable `lz4`-HC-compressed Alpine SquashFS rootfs (`out/slot.sqsh`) with per-CPU kernel SquashFS decompression.
- Android `boot.img` packing and header validation via `crates/bootimg`.
- Physical boot on `begonia` with A/B SquashFS switching, 3-boot auto-rollback, USB gadget (`usb0`), runtime WiFi bring-up via `wmtd`, `chargerd` hysteresis charging + Prometheus metrics (`127.0.0.1:9108`), event-driven `screend` status screen (zero idle wakeups, woken briefly by short `KEY_POWER` press), `tailscaled --no-logs-no-support`, and default-deny `iptables-legacy` firewall on `wlan0`.
- Kernel and OS tuning: parallel OpenRC boot (`rc_parallel="YES"`), TCP `bbr` + `fq`, `noop` UFS I/O scheduler, `noatime` + `commit=60` on `userdata`, and bounded 32 MiB `tmpfs` `/var/log`.
- QEMU `aarch64` `stage1` integration tests (`slot-a-fresh`, `slot-b-pending`, `rollback-to-a`, `vol-up-override`, `vol-down-rescue`).

## Architecture

- Rootfs slots (`slot-a.sqsh`, `slot-b.sqsh`) are read-only `lz4`-compressed SquashFS images on `userdata`, loop-mounted by `stage1`.
- `boot-state.json` on `userdata` tracks the active and pending slot and rolls back after 3 failed boots. Stock GPT and `misc` (`sdc2`) stay untouched.
- Stock partitions (`vendor`, `nvdata`, `nvram`, `persist`) mount read-only. WiFi firmware is loaded strictly at runtime from `/vendor/firmware`.
- `/run`, `/tmp`, and `/var/log` (32 MiB cap) mount as `tmpfs` to reduce UFS flash wear.
- Userspace daemons are written in Rust, so the image ships without proprietary bionic vendor blobs (`wmt_loader`, `wmt_launcher`).

## Repository layout

| Path | Purpose |
| --- | --- |
| `crates/stage1/` | Static `musl` PID 1 initrd: early USB `configfs` (CDC-NCM + ACM), 3-second volume-key window (Vol-Up selects the alternate slot, Vol-Down enters USB Rescue Mode), A/B SquashFS switching, read-only vendor mounts, and `switch_root`. |
| `crates/wmtd/` | Rust replacement for `wmt_loader` and `wmt_launcher` that drives `/dev/stpwmt` with runtime `/vendor/firmware` before handing off to `wpa_supplicant`. |
| `crates/chargerd/` | Battery charge-limit hysteresis, thermal monitoring, and local Prometheus metrics on `127.0.0.1:9108`. |
| `crates/screend/` | Event-driven `/dev/fb0` status screen daemon woken briefly by a short `KEY_POWER` press. |
| `crates/bootimg/` | CLI and library for packing, unpacking, and verifying Android `boot.img` headers, kernel, ramdisk, cmdline, and DTB. |
| `kernel/` | Kernel `4.14` `defconfig` and local `patches/`. |
| `rootfs/` | Alpine package list (`apk-packages`) and `/etc` + OpenRC + `iptables-legacy` overlay. |
| `scripts/` | Build, check, deploy, and shell mock test scripts. |
| `tests/qemu/` | QEMU `aarch64` integration tests for `stage1`. |
| `Containerfile` / `Justfile` | Pinned `linux/arm64` build environment and task runner. |

## Build and verify

Build the container image (requires Docker on `linux/arm64`):

```sh
docker build --platform linux/arm64 -f Containerfile -t begoniar-builder:local .
```

Run checks and QEMU `aarch64` integration tests:

```sh
WITH_QEMU=1 sh scripts/check.sh
```

Build the rootfs SquashFS image:

```sh
sh scripts/build-rootfs.sh out/slot.sqsh
```

## Deploy

Reserve `fastboot` for initial flashing and recovery. Routine updates run over SSH (`usb0` or `tailscale0`), stream and SHA256-verify the new `slot.sqsh` into the inactive slot, skip flashing `boot` when unchanged, and back up active `boot` (`sdc34`) to `recovery` (`sdc1`) before writing a new `boot.img`:

```sh
just deploy root@<device-host> out/slot.sqsh out/boot.img
```

## License

MIT — see [LICENSE](LICENSE).
