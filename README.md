# begoniar

begoniar is an immutable A/B Alpine Linux OS (`musl` + OpenRC) for a headless Xiaomi Redmi Note 8 Pro (`begonia`, MediaTek Helio G90T / MT6785) on Xiaomi's downstream kernel `4.14`.

## What works

Verified in container builds, automated checks, and QEMU `aarch64` integration tests:

- Static `aarch64-unknown-linux-musl` `stage1` release build and initrd packing (`out/initrd.cpio.gz`).
- Read-only `xz`-compressed Alpine SquashFS rootfs image (`out/slot.sqsh`).
- Android `boot.img` packing and header validation via `crates/bootimg`.
- Repository checks via `scripts/check.sh`.
- QEMU `aarch64` `stage1` tests: fresh slot A boot (`slot-a-fresh`), pending slot B boot (`slot-b-pending`), auto-rollback after 3 failed boots (`rollback-to-a`), Vol-Up alternate slot override (`vol-up-override`), and Vol-Down USB Rescue Mode (`vol-down-rescue`).

Not yet verified on physical `begonia` hardware:

- Physical boot, USB gadget (`usb0`), runtime WiFi bring-up via `wmtd`, `chargerd` charge-limit control (`input_suspend`), and Tailscale + `iptables-legacy` firewall soak tests.

## Architecture

- Rootfs slots (`slot-a.sqsh`, `slot-b.sqsh`) are read-only `xz`-compressed SquashFS images on `userdata`, loop-mounted by `stage1`.
- `boot-state.json` on `userdata` tracks the active and pending slot and rolls back after 3 failed boots. Stock GPT and `misc` (`sdc2`) stay untouched.
- `/run` and `/tmp` mount as `tmpfs`. `/var/log` is a persistent bind mount backed by `userdata`.
- Userspace daemons are written in Rust, so the image ships without proprietary bionic vendor blobs (`wmt_loader`, `wmt_launcher`).

## Repository layout

| Path | Purpose |
| --- | --- |
| `crates/stage1/` | Static `musl` PID 1 initrd: early USB `configfs` (CDC-NCM + ACM), 3-second volume-key window (Vol-Up selects the alternate slot, Vol-Down enters USB Rescue Mode), A/B SquashFS switching, read-only vendor mounts, and `switch_root`. |
| `crates/wmtd/` | Rust replacement for `wmt_loader` and `wmt_launcher` that drives `/dev/stpwmt` with runtime `/vendor/firmware` before handing off to `wpa_supplicant`. |
| `crates/chargerd/` | Battery charge-limit hysteresis, thermal monitoring, and local Prometheus metrics on `127.0.0.1:9108`. |
| `crates/bootimg/` | CLI and library for packing, unpacking, and verifying Android `boot.img` headers, kernel, ramdisk, cmdline, and DTB. |
| `kernel/` | Kernel `4.14` `defconfig` and local `patches/`. |
| `rootfs/` | Alpine package list (`apk-packages`) and `/etc` + OpenRC + `iptables-legacy` overlay (`begoniar-firewall`, `begoniar-zram`, `begoniar-boot-ok`, `begoniar-wmtd`, `begoniar-chargerd`, `begoniar-tailscaled`, `begoniar-wifi-modules`). |
| `scripts/` | Build, check, deploy, and shell mock test scripts. |
| `tests/qemu/` | QEMU `aarch64` integration tests for `stage1` (A/B slot switching, rollback, Vol-Up override, Vol-Down rescue). |
| `Containerfile` / `Justfile` | Pinned `linux/arm64` build environment and task runner. |

## Build and verify

Build the container image (requires Docker on `linux/arm64`):

```sh
docker build --platform linux/arm64 -f Containerfile -t begoniar-builder:local .
```

Build static `stage1`, the initrd, and the SquashFS slot image:

```sh
docker run --rm --platform linux/arm64 -v "$(pwd)":/workspace -w /workspace \
    begoniar-builder:local cargo build --release --target aarch64-unknown-linux-musl -p stage1
docker run --rm --platform linux/arm64 -v "$(pwd)":/workspace -w /workspace \
    begoniar-builder:local sh scripts/build-initrd.sh \
    target/aarch64-unknown-linux-musl/release/stage1 out/initrd.cpio.gz
sh scripts/build-rootfs.sh out/slot.sqsh
```

Run checks and QEMU `aarch64` integration tests:

```sh
sh scripts/check.sh
sh tests/qemu/run.sh out/initrd.cpio.gz
```

If `just` is installed, equivalent recipes are in `Justfile` (`build-container`, `build-stage1`, `build-initrd`, `build-image`, `pack-bootimg`, `check`, `qemu-test`, `deploy`).

## Deploy

Deploy over SSH (`usb0` or `tailscale0`):

```sh
sh scripts/deploy.sh <host> out/slot.sqsh [out/boot.img]
```

`deploy.sh` enforces three rules:
1. Stream and SHA256-verify the new `slot.sqsh` into the inactive slot on `userdata` before switching `boot-state.json`.
2. Skip writing `boot` (`sdc34`) when the `boot.img` hash matches the active partition.
3. Back up active `boot` to `recovery` (`sdc1`) before flashing a changed `boot.img`.

## Safety boundaries

- Firmware blobs, partition dumps, NVRAM/MAC data, and stock `boot.img` stay out of git and build-time images. WiFi firmware is loaded at runtime from read-only `/vendor/firmware`.
- `vendor`, `nvdata`, `nvram`, and `persist` are mounted read-only.
- `begoniar-firewall` sets `INPUT DROP` and drops inbound `wlan0` traffic on IPv4 and IPv6. Inbound SSH (`22`) is allowed only on `tailscale0` and `usb0`. Daemon metrics bind to `127.0.0.1` (`9108`, `9109`).
- Display, audio, camera, NFC, cellular, and GPU bring-up are out of scope.
