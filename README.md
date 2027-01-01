# begoniar

`begoniar` is an immutable A/B Alpine Linux OS (`musl` + OpenRC) for a headless Xiaomi Redmi Note 8 Pro (`begonia`, MediaTek Helio G90T / MT6785) running Xiaomi's downstream kernel `4.14`.

## Requirements

- A Redmi Note 8 Pro (`begonia`) with an unlocked bootloader.
- A full off-device `mtkclient` backup before writing any partition.
- Docker running on `linux/arm64` to build the Rust daemons, rootfs image, and QEMU tests.
- `fastboot` on the host for initial installation and recovery.
- `just` (optional) to run the shortcuts in `Justfile`.

This repository contains no proprietary firmware blobs, stock `boot.img`, or partition dumps. The WiFi daemon reads firmware at runtime from the device's read-only `/vendor/firmware` partition.

## What is included

Verified on physical `begonia` hardware, in container builds, and in QEMU `aarch64` integration tests:

- Static `aarch64-unknown-linux-musl` binaries for `stage1`, `wmtd`, `chargerd`, and `screend` (built with `opt-level = "z"`, LTO, and stripped).
- Immutable `lz4`-HC-compressed Alpine SquashFS rootfs (`out/slot.sqsh`) with per-CPU kernel decompression.
- Android `boot.img` packing and header validation in `crates/bootimg`.
- A/B SquashFS boot switching with 3-boot automatic rollback, tracked in `/data/boot-state.json`.
- USB `configfs` gadget exposing CDC-NCM networking (`usb0`) and a serial console (`/dev/ttyGS0`).
- Runtime WiFi bring-up via `wmtd` without bionic vendor blobs (`wmt_loader`, `wmt_launcher`).
- Battery charge-limit hysteresis and local Prometheus metrics from `chargerd` (`127.0.0.1:9108`).
- Event-driven `screend` status screen on `/dev/fb0`, off at idle and woken briefly by a short `KEY_POWER` press.
- `tailscaled --no-logs-no-support` and an atomic `iptables-legacy-restore` / `ip6tables-legacy-restore` firewall (`begoniar-firewall`) that validates rules with `--test` before applying them and gates `begoniar-boot-ok`.
- OS defaults: parallel OpenRC boot (`rc_parallel="YES"`), TCP `bbr` + `fq`, `noop` UFS I/O scheduler, `noatime` + `commit=60` on `userdata`, and a 32 MiB `tmpfs` cap for `/var/log`.
- QEMU `aarch64` `stage1` integration tests: `slot-a-fresh`, `slot-b-pending`, `rollback-to-a`, `vol-up-override`, and `vol-down-rescue`.

## Quick start

### 1. Build the builder container

```sh
just build-container
```

Without `just`:

```sh
docker build --platform linux/arm64 -f Containerfile -t begoniar-builder:local .
```

### 2. Build the rootfs image and initrd

```sh
just build-image
just build-initrd
```

### 3. Pack `boot.img`

Supply your own kernel, DTB, and `recovery_dtbo` files (not included in this repository):

```sh
just pack-bootimg \
  kernel="out/Image.gz" \
  ramdisk="out/initrd.cpio.gz" \
  dtb="out/re-test/dtb" \
  out="out/boot.img" \
  recovery_dtbo="out/re-test/recovery_dtbo"
```

### 4. Run checks before flashing

```sh
WITH_QEMU=1 sh scripts/check.sh
```

Or run them separately:

```sh
just check
just qemu-test
```

### 5. Initial flash

Use `fastboot` only for initial installation and recovery, after confirming your off-device `mtkclient` backup.

1. Place the built rootfs image on `userdata` as `/data/slot-a.sqsh`.
2. Flash `out/boot.img` to `boot` (`sdc34`) with `fastboot`.
3. Reboot the device.

### 6. Connect over USB

`stage1` configures a USB gadget with networking and serial console access:

- Network: `usb0` at `172.16.42.1/24`
- Serial console: `/dev/ttyGS0` (`115200`, `vt100`)

### 7. First-time configuration

After connecting over USB serial or SSH:

1. Copy your SSH public key to `/data/secrets/authorized_keys`. At boot, the OS stages it to `/run/begoniar/ssh/authorized_keys` with mode `0600`. Host keys are generated under `/data/secrets/ssh/`.
2. Copy `/etc/wpa_supplicant/wpa_supplicant.conf.example` to `/data/etc/wpa_supplicant.conf`, set mode `0600`, and add your WiFi credentials. `begoniar-wpa` runs `wpa_supplicant -D nl80211 -i wlan0 -c /data/etc/wpa_supplicant.conf`.
3. Run `tailscale up` once networking is up. State persists in `/data/tailscale/tailscaled.state`.

## Updating the OS

Run routine updates over SSH on `usb0` or `tailscale0`:

```sh
just deploy root@<device-host> out/slot.sqsh out/boot.img
```

Without `just`:

```sh
sh scripts/deploy.sh root@<device-host> out/slot.sqsh out/boot.img
```

Omit `out/boot.img` when updating only the rootfs slot. On every deploy, `scripts/deploy.sh`:

1. Streams and SHA256-verifies the new `slot.sqsh` into `/data/slot-<inactive>.sqsh.tmp`, calls `sync`, and renames it into place before changing `/data/boot-state.json`.
2. Compares the SHA256 hash of `out/boot.img` against the active `boot` partition (`sdc34`) and skips flashing when they match.
3. When `boot.img` changes, copies active `boot` (`sdc34`) to `recovery` (`sdc1`), SHA256-verifies the backup, and only then writes and verifies the new `boot.img`.

## Operation and recovery

| Feature | Behavior |
| --- | --- |
| Boot key window | During the first 3 seconds of `stage1`, hold Vol-Up to boot the alternate slot, or Vol-Down to enter USB Rescue Mode. |
| Auto-rollback | `/data/boot-state.json` tracks `healthy`, `pending`, and `attempts`. After 3 failed boots, `stage1` rolls back to the healthy slot. |
| Status screen | A short `KEY_POWER` press wakes `screend` on `/dev/fb0` briefly to show device status. It stays off at idle. |
| Charging and metrics | `chargerd` manages battery charge hysteresis and serves Prometheus metrics on `127.0.0.1:9108`. |
| WiFi metrics | `wmtd` serves Prometheus metrics on `127.0.0.1:9109`. |
| Firewall policy | `begoniar-firewall` (`iptables-legacy` / `ip6tables-legacy`) validates rules with `--test` before committing. It denies inbound traffic on `wlan0` by default (allowing DHCP renewal UDP `67 -> 68` and `ESTABLISHED,RELATED`) and allows ICMP and TCP port `22` on `tailscale0` and `usb0`. Outbound traffic is unrestricted. |

## Partition safety

- Rootfs slots (`slot-a.sqsh`, `slot-b.sqsh`) sit as read-only `lz4`-compressed SquashFS files on `userdata` and are loop-mounted by `stage1`.
- Boot state stays in `/data/boot-state.json` on `userdata`. Stock GPT and `misc` (`sdc2`) stay untouched.
- Stock partitions (`vendor`, `nvdata`, `nvram`, `persist`) mount read-only.
- `/run`, `/tmp`, and `/var/log` (32 MiB cap) mount as `tmpfs` to reduce UFS flash wear.

## Repository layout

| Path | Purpose |
| --- | --- |
| `crates/stage1/` | Static `musl` PID 1 initrd: USB `configfs` (CDC-NCM + ACM), 3-second volume-key window, A/B SquashFS switching, read-only vendor mounts, and `switch_root`. |
| `crates/wmtd/` | Rust replacement for `wmt_loader` and `wmt_launcher` driving `/dev/stpwmt` with runtime `/vendor/firmware` before handing off to `wpa_supplicant`. |
| `crates/chargerd/` | Battery charge-limit hysteresis, thermal monitoring, and Prometheus metrics on `127.0.0.1:9108`. |
| `crates/screend/` | Event-driven `/dev/fb0` status screen woken briefly by a short `KEY_POWER` press. |
| `crates/bootimg/` | CLI and library for packing, unpacking, and verifying Android `boot.img` headers, kernel, ramdisk, cmdline, and DTB. |
| `kernel/` | Kernel `4.14` `defconfig` and local `patches/`. |
| `rootfs/` | Alpine package list and `/etc`, OpenRC, and `iptables-legacy` overlay. |
| `scripts/` | Build, check, deploy, and shell mock test scripts. |
| `tests/qemu/` | QEMU `aarch64` integration tests for `stage1`. |
| `Containerfile` / `Justfile` | Pinned `linux/arm64` build environment and task runner. |

## Documentation

- [GLOSSARY.md](GLOSSARY.md) defines canonical project terms.
- [ARCHITECTURE.md](ARCHITECTURE.md) documents system planes, partition layout, and boot flow.
- [PRD.md](PRD.md) lists functional requirements and exit criteria.
- [PLAN.md](PLAN.md) tracks milestone status and deferred items.
- [docs/DESIGN-DECISIONS.md](docs/DESIGN-DECISIONS.md) and [docs/adr/](docs/adr/) record design rationale and ADRs.

## License

MIT. See [LICENSE](LICENSE).
