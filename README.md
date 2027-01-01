# begoniar

begoniar is an immutable A/B Alpine Linux OS (`musl` + OpenRC) for a headless Xiaomi Redmi Note 8 Pro (`begonia`, MediaTek Helio G90T / MT6785) running Xiaomi's downstream kernel `4.14`.

This branch contains the standalone OS only. Personal container stacks live on a separate local branch.

## Before you start

You need:

- A Redmi Note 8 Pro (`begonia`) with an unlocked bootloader.
- A full off-device `mtkclient` backup before any destructive partition write.
- Docker running on `linux/arm64` (used to build the container environment, Rust daemons, rootfs, and QEMU tests).
- `fastboot` on the host for initial installation and recovery.
- `just` (optional, wraps the commands in `Justfile`).

No proprietary firmware blobs, stock `boot.img`, or partition dumps are committed to this repository. WiFi firmware is read at runtime from the device's read-only `/vendor/firmware` partition.

## What works

Verified on physical `begonia` hardware, container builds, and QEMU `aarch64` integration tests:

- Static `aarch64-unknown-linux-musl` release binaries for `stage1`, `wmtd`, `chargerd`, and `screend` (`opt-level = "z"`, LTO, stripped).
- Immutable `lz4`-HC-compressed Alpine SquashFS rootfs (`out/slot.sqsh`) with per-CPU kernel SquashFS decompression.
- Android `boot.img` packing and header validation via `crates/bootimg`.
- Physical boot on `begonia` with A/B SquashFS switching, 3-boot auto-rollback, USB gadget (`usb0` and `/dev/ttyGS0`), runtime WiFi bring-up via `wmtd`, `chargerd` hysteresis charging with local Prometheus metrics (`127.0.0.1:9108`), event-driven `screend` status screen on `/dev/fb0` (woken briefly by a short `KEY_POWER` press), `tailscaled --no-logs-no-support`, and default-deny `iptables-legacy` firewall on `wlan0`.
- Kernel and OS defaults: parallel OpenRC boot (`rc_parallel="YES"`), TCP `bbr` + `fq`, `noop` UFS I/O scheduler, `noatime` + `commit=60` on `userdata`, and a 32 MiB `tmpfs` cap for `/var/log`.
- QEMU `aarch64` `stage1` integration tests (`slot-a-fresh`, `slot-b-pending`, `rollback-to-a`, `vol-up-override`, `vol-down-rescue`).

## Quick start

### 1. Build the builder container

```sh
just build-container
```

Without `just`:

```sh
docker build --platform linux/arm64 -f Containerfile -t begoniar-builder:local .
```

### 2. Build the rootfs image and `boot.img`

Build the SquashFS rootfs and initrd:

```sh
just build-image
just build-initrd
```

Pack `boot.img` using your local kernel, DTB, and `recovery_dtbo` files (not included in this repository):

```sh
just pack-bootimg kernel="out/Image.gz" ramdisk="out/initrd.cpio.gz" dtb="out/re-test/dtb" out="out/boot.img" recovery_dtbo="out/re-test/recovery_dtbo"
```

### 3. Verify before flashing

Run repository checks and QEMU `aarch64` integration tests:

```sh
WITH_QEMU=1 sh scripts/check.sh
```

Or run them separately with `just`:

```sh
just check
just qemu-test
```

### 4. Initial flash and slot setup

Reserve `fastboot` for initial installation and recovery. Confirm you have an off-device `mtkclient` backup before writing partitions.

Place the built rootfs image on `userdata` as `/data/slot-a.sqsh`, flash `out/boot.img` to the device's `boot` partition (`sdc34`) via `fastboot`, and reboot.

### 5. Connect over USB

`stage1` brings up a USB `configfs` gadget with both CDC-NCM networking and a serial console:

- Network: `usb0` at `172.16.42.1/24`
- Serial console: `/dev/ttyGS0` (`115200`, `vt100`)

### 6. First-time configuration

Run these on the device after connecting over USB serial or SSH:

1. **SSH keys:** place your public key in `/data/secrets/authorized_keys` (staged at boot to `/run/begoniar/ssh/authorized_keys` with mode `0600`). Host keys are generated under `/data/secrets/ssh/`.
2. **WiFi:** copy `/etc/wpa_supplicant/wpa_supplicant.conf.example` to `/data/etc/wpa_supplicant.conf`, set mode `0600`, and fill in your network credentials. `begoniar-wpa` starts `wpa_supplicant` with `-D nl80211 -i wlan0 -c /data/etc/wpa_supplicant.conf`.
3. **Tailscale:** run `tailscale up` after networking is online. State persists in `/data/tailscale/tailscaled.state`.

## Updating the OS

Routine updates run over SSH (`usb0` or `tailscale0`):

```sh
just deploy root@<device-host> out/slot.sqsh out/boot.img
```

Without `just`:

```sh
sh scripts/deploy.sh root@<device-host> out/slot.sqsh out/boot.img
```

Omit `out/boot.img` when updating only the rootfs slot. `scripts/deploy.sh` enforces three checks on every deploy:

1. Streams and SHA256-verifies the new `slot.sqsh` into `/data/slot-<inactive>.sqsh.tmp`, syncs, and moves it atomically into place before updating `/data/boot-state.json`.
2. Compares the SHA256 hash of the new `boot.img` against active `boot` (`sdc34`) and skips flashing when unchanged.
3. When `boot.img` changes, backs up active `boot` (`sdc34`) to `recovery` (`sdc1`) and SHA256-verifies the backup before writing and verifying the new `boot.img`.

## Operation and recovery

| Feature | Behavior |
| --- | --- |
| Boot key window | During the first 3 seconds of `stage1`, hold **Vol-Up** to boot the alternate slot, or **Vol-Down** to enter USB Rescue Mode. |
| Auto-rollback | `/data/boot-state.json` tracks `healthy`, `pending`, and `attempts`. After 3 failed boots, `stage1` rolls back to the healthy slot. |
| Status screen | A short `KEY_POWER` press wakes `screend` on `/dev/fb0` briefly to display device status. It stays off at idle. |
| Charging and metrics | `chargerd` manages battery charge hysteresis and serves Prometheus metrics on `127.0.0.1:9108`. |
| Firewall policy | `begoniar-firewall` (`iptables-legacy` / `ip6tables-legacy`) denies inbound traffic on `wlan0` by default (allowing DHCP renewal UDP `67 -> 68` and `ESTABLISHED,RELATED`). It allows ICMP and TCP port `22` on `tailscale0` and `usb0`. Outbound traffic is unrestricted. |

## Architecture and partition safety

- Rootfs slots (`slot-a.sqsh`, `slot-b.sqsh`) are read-only `lz4`-compressed SquashFS images on `userdata`, loop-mounted by `stage1`.
- Boot state lives strictly in `/data/boot-state.json` on `userdata`. Stock GPT and `misc` (`sdc2`) stay untouched.
- Stock partitions (`vendor`, `nvdata`, `nvram`, `persist`) mount read-only.
- `/run`, `/tmp`, and `/var/log` (32 MiB cap) mount as `tmpfs` to limit UFS flash wear.
- Userspace daemons are written in Rust, so the image ships without proprietary bionic vendor blobs (`wmt_loader`, `wmt_launcher`).

## Repository layout

| Path | Purpose |
| --- | --- |
| `crates/stage1/` | Static `musl` PID 1 initrd: USB `configfs` (CDC-NCM + ACM), 3-second volume-key window, A/B SquashFS switching, read-only vendor mounts, and `switch_root`. |
| `crates/wmtd/` | Rust replacement for `wmt_loader` and `wmt_launcher` driving `/dev/stpwmt` with runtime `/vendor/firmware` before handing off to `wpa_supplicant`. |
| `crates/chargerd/` | Battery charge-limit hysteresis, thermal monitoring, and local Prometheus metrics on `127.0.0.1:9108`. |
| `crates/screend/` | Event-driven `/dev/fb0` status screen daemon woken briefly by a short `KEY_POWER` press. |
| `crates/bootimg/` | CLI and library for packing, unpacking, and verifying Android `boot.img` headers, kernel, ramdisk, cmdline, and DTB. |
| `kernel/` | Kernel `4.14` `defconfig` and local `patches/`. |
| `rootfs/` | Alpine package list and `/etc`, OpenRC, and `iptables-legacy` overlay. |
| `scripts/` | Build, check, deploy, and shell mock test scripts. |
| `tests/qemu/` | QEMU `aarch64` integration tests for `stage1`. |
| `Containerfile` / `Justfile` | Pinned `linux/arm64` build environment and task runner. |

## Further reading

- [GLOSSARY.md](GLOSSARY.md) for canonical project terminology.
- [ARCHITECTURE.md](ARCHITECTURE.md) for system planes, partition layout, and boot flow.
- [PRD.md](PRD.md) for functional requirements and exit criteria.
- [PLAN.md](PLAN.md) for milestone status and deferred items.
- [docs/DESIGN-DECISIONS.md](docs/DESIGN-DECISIONS.md) and [docs/adr/](docs/adr/) for design rationale and ADRs.

## License

MIT. See [LICENSE](LICENSE).
