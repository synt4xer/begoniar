# begoniar

Declarative, headless **Alpine Linux** (`musl` + OpenRC) immutable A/B operating system for the Xiaomi Redmi Note 8 Pro (`begonia`, MediaTek Helio G90T / MT6785) on downstream kernel **4.14**.

Built on Apple Silicon (`arm64`) using **OrbStack** (`linux/arm64`) containers.

## Architecture

- **Immutable A/B rootfs:** SquashFS (`xz`) slot images (`slot-a.sqsh`, `slot-b.sqsh`) stored on `userdata` and loop-mounted read-only by `stage1`.
- **Safe boot & rollback:** `boot-state.json` on `userdata` tracks active/pending slots and automatically rolls back after 3 failed boots. Stock GPT and `misc` (`sdc2`) are left untouched.
- **Writable runtime paths:** `tmpfs` mounts on `/run` and `/tmp`, plus persistent bind mount for `/var/log` backed by `userdata`.
- **Open-source userspace daemons (Rust):** No proprietary bionic vendor blobs (`wmt_loader` / `wmt_launcher`).

## Repository Layout

| Path | Description |
| --- | --- |
| `crates/stage1/` | Static `musl` PID 1 initrd: early USB `configfs` (CDC-NCM + ACM), 3s volume-key window (Vol-Up alternate slot, Vol-Down USB Rescue Mode), A/B SquashFS switching, read-only vendor mounts, and `switch_root`. |
| `crates/wmtd/` | Rust replacement for `wmt_loader`/`wmt_launcher` driving `/dev/stpwmt` with runtime `/vendor/firmware` before handing off to `wpa_supplicant`. |
| `crates/chargerd/` | Battery charge-limit hysteresis, thermal monitoring, and local Prometheus metrics (`127.0.0.1:9108`). |
| `crates/bootimg/` | CLI/library for packing, unpacking, and verifying Android `boot.img` headers, kernel, ramdisk, cmdline, and DTB. |
| `kernel/` | Kernel `4.14` `defconfig` and local `patches/`. |
| `rootfs/` | Declarative Alpine package list (`apk-packages`) and `/etc` + OpenRC + `iptables-legacy` overlay (`begoniar-firewall`, `begoniar-zram`, `begoniar-boot-ok`, `begoniar-wmtd`, `begoniar-chargerd`, `begoniar-tailscaled`, `begoniar-wifi-modules`). |
| `scripts/` | Build, verification, deploy, and shell mock test scripts. |
| `tests/qemu/` | QEMU `aarch64` integration tests for `stage1` (A/B slot switching, rollback, Vol-Up override, Vol-Down rescue). |
| `Containerfile` / `Justfile` | Pinned `linux/arm64` build environment and task runner. |

## Build & Verify

Build the pinned container image (requires Docker / OrbStack on `linux/arm64`):

```sh
docker build --platform linux/arm64 -f Containerfile -t begoniar-builder:local .
```

Build static `stage1`, initrd, and SquashFS slot image:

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

If `just` is installed, the equivalent recipes live in `Justfile` (`build-container`, `build-stage1`, `build-initrd`, `build-image`, `pack-bootimg`, `check`, `qemu-test`, `deploy`).

## Deploy

Updates are deployed over SSH (`usb0` or `tailscale0`) via `scripts/deploy.sh`:

```sh
sh scripts/deploy.sh <host> out/slot.sqsh [out/boot.img]
```

Deploy invariants:
1. Stream and SHA256-verify the new `slot.sqsh` into the inactive slot on `userdata` before switching `boot-state.json`.
2. Skip writing `boot` (`sdc34`) when the `boot.img` hash matches the active partition.
3. Back up active `boot` to `recovery` (`sdc1`) before flashing a changed `boot.img`.

## Hard Safety Boundaries

- **No proprietary artifacts in git or build-time images:** Do not commit firmware blobs, partition dumps, NVRAM/MAC data, or stock `boot.img`. WiFi firmware is loaded strictly at runtime from read-only `/vendor/firmware`.
- **Read-only stock partitions:** `vendor`, `nvdata`, `nvram`, and `persist` are mounted read-only.
- **Network default-deny:** `begoniar-firewall` sets `INPUT DROP` and explicitly drops inbound `wlan0` (IPv4 and IPv6). Inbound SSH (`22`) is permitted strictly on `tailscale0` and `usb0`. Daemon metrics bind to `127.0.0.1` (`9108`, `9109`).
- **Headless scope:** Display, audio, camera, NFC, cellular, and GPU bring-up are out of scope.
