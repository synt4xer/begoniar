#!/bin/sh
set -eu

# Build an immutable Alpine Linux aarch64 SquashFS System Image (slot.sqsh)
# inside OrbStack (linux/arm64) using a pinned Alpine base image.

OUT_SQSH="${1:-out/slot.sqsh}"
ALPINE_IMAGE="${ALPINE_IMAGE:-alpine:3.21}"
OUT_DIR="$(dirname "$OUT_SQSH")"
OUT_FILE="$(basename "$OUT_SQSH")"
CID=""

cleanup() {
    if [ -n "$CID" ]; then
        docker rm -f "$CID" >/dev/null 2>&1 || true
    fi
}
trap cleanup EXIT

mkdir -p "$OUT_DIR"

echo "build-rootfs: building static wmtd and chargerd (aarch64-unknown-linux-musl)"
docker run --rm --platform linux/arm64 \
    -v "$(pwd)":/workspace -w /workspace \
    begoniar-builder:local \
    cargo build --release --target aarch64-unknown-linux-musl -p wmtd -p chargerd

WMTD_BIN="target/aarch64-unknown-linux-musl/release/wmtd"
CHARGERD_BIN="target/aarch64-unknown-linux-musl/release/chargerd"

PKGS=$(grep -v -E '^[[:space:]]*(#|$)' rootfs/apk-packages | tr '\n' ' ')
echo "build-rootfs: installing packages from $ALPINE_IMAGE: $PKGS"

CID=$(docker create --platform linux/arm64 "$ALPINE_IMAGE" sh -c "
    set -eu
    apk add --no-cache $PKGS
    rc-update add devfs sysinit || true
    rc-update add dmesg sysinit || true
    rc-update add mdev sysinit || true
    rc-update add hostname boot || true
    rc-update add localmount boot || true
    rc-update add networking boot || true
    rc-update add sshd default || true
    mkdir -p /data /vendor /nvdata /nvram /persist /run /tmp /var/log
    passwd -l root
")

docker start -a "$CID" >/dev/null

# Stream container filesystem directly into Linux builder container to preserve
# permissions/setuid bits and avoid host macOS extended attributes.
docker export "$CID" | docker run --rm -i --platform linux/arm64 \
    -v "$(pwd)/rootfs/overlay":/overlay:ro \
    -v "$(pwd)/$WMTD_BIN":/bins/wmtd:ro \
    -v "$(pwd)/$CHARGERD_BIN":/bins/chargerd:ro \
    -v "$(pwd)/$OUT_DIR":/out \
    begoniar-builder:local \
    sh -c "
        set -eu
        rm -rf /tmp/rootfs
        mkdir -p /tmp/rootfs
        tar -xC /tmp/rootfs
        cp -a /overlay/. /tmp/rootfs/
        cp /bins/wmtd /tmp/rootfs/usr/local/bin/wmtd
        cp /bins/chargerd /tmp/rootfs/usr/local/bin/chargerd
        chmod 0755 \
            /tmp/rootfs/etc/init.d/begoniar-boot-ok \
            /tmp/rootfs/etc/init.d/begoniar-firewall \
            /tmp/rootfs/etc/init.d/begoniar-wmtd \
            /tmp/rootfs/etc/init.d/begoniar-chargerd \
            /tmp/rootfs/etc/init.d/begoniar-tailscaled \
            /tmp/rootfs/etc/init.d/begoniar-zram \
            /tmp/rootfs/usr/local/bin/begoniar-boot-ok \
            /tmp/rootfs/usr/local/bin/begoniar-firewall \
            /tmp/rootfs/usr/local/bin/begoniar-wifi-modules \
            /tmp/rootfs/usr/local/bin/begoniar-tailscaled \
            /tmp/rootfs/usr/local/bin/begoniar-zram \
            /tmp/rootfs/usr/local/bin/wmtd \
            /tmp/rootfs/usr/local/bin/chargerd
        chmod 0644 /tmp/rootfs/etc/ssh/sshd_config.d/10-begoniar.conf
        mkdir -p /tmp/rootfs/etc/runlevels/boot /tmp/rootfs/etc/runlevels/default
        ln -sf /etc/init.d/begoniar-zram /tmp/rootfs/etc/runlevels/boot/begoniar-zram
        ln -sf /etc/init.d/begoniar-firewall /tmp/rootfs/etc/runlevels/boot/begoniar-firewall
        ln -sf /etc/init.d/begoniar-boot-ok /tmp/rootfs/etc/runlevels/default/begoniar-boot-ok
        ln -sf /etc/init.d/begoniar-wmtd /tmp/rootfs/etc/runlevels/default/begoniar-wmtd
        ln -sf /etc/init.d/begoniar-chargerd /tmp/rootfs/etc/runlevels/default/begoniar-chargerd
        ln -sf /etc/init.d/begoniar-tailscaled /tmp/rootfs/etc/runlevels/default/begoniar-tailscaled
        mksquashfs /tmp/rootfs /out/$OUT_FILE \
            -noappend -comp xz -no-xattrs -all-root -no-progress
        rm -rf /tmp/rootfs
    "

echo "build-rootfs: wrote $OUT_SQSH"
