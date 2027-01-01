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

echo "build-rootfs: building static wmtd, chargerd, and screend (aarch64-unknown-linux-musl)"
docker run --rm --platform linux/arm64 \
    -v "$(pwd)":/workspace -w /workspace \
    begoniar-builder:local \
    cargo build --release --target aarch64-unknown-linux-musl -p wmtd -p chargerd -p screend

WMTD_BIN="target/aarch64-unknown-linux-musl/release/wmtd"
CHARGERD_BIN="target/aarch64-unknown-linux-musl/release/chargerd"
SCREEND_BIN="target/aarch64-unknown-linux-musl/release/screend"

PKGS=$(grep -v -E '^[[:space:]]*(#|$)' rootfs/apk-packages | tr '\n' ' ')
echo "build-rootfs: installing packages from $ALPINE_IMAGE: $PKGS"

CID=$(docker create --platform linux/arm64 "$ALPINE_IMAGE" sh -c "
    set -eu
    apk add --no-cache $PKGS
    rc-update add devfs sysinit || true
    rc-update add sysfs sysinit || true
    rc-update add procfs sysinit || true
    rc-update add cgroups sysinit || true
    rc-update add dmesg sysinit || true
    rc-update add mdev sysinit || true
    rc-update add hostname boot || true
    rc-update add loopback boot || true
    rc-update add localmount boot || true
    rc-update add networking boot || true
    rc-update add sshd default || true
    rc-update add crond default || true
    mkdir -p /data /vendor /nvdata /nvram /persist /run /tmp /var/log
")

docker start -a "$CID" >/dev/null

MODULES_DIR="${MODULES_DIR:-out/modules}"
MODULES_MOUNT=""
if [ -d "$MODULES_DIR" ]; then
    MODULES_MOUNT="-v $(pwd)/$MODULES_DIR:/modules:ro"
fi

# Stream container filesystem directly into Linux builder container to preserve
# permissions/setuid bits and avoid host macOS extended attributes.
# shellcheck disable=SC2086
docker export "$CID" | docker run --rm -i --platform linux/arm64 \
    -v "$(pwd)/rootfs/overlay":/overlay:ro \
    -v "$(pwd)/$WMTD_BIN":/bins/wmtd:ro \
    -v "$(pwd)/$CHARGERD_BIN":/bins/chargerd:ro \
    -v "$(pwd)/$SCREEND_BIN":/bins/screend:ro \
    $MODULES_MOUNT \
    -v "$(pwd)/$OUT_DIR":/out \
    begoniar-builder:local \
    sh -c "
        set -eu
        rm -rf /tmp/rootfs
        mkdir -p /tmp/rootfs
        tar -xC /tmp/rootfs
        cp -a /overlay/. /tmp/rootfs/
        if [ -d /modules ]; then
            mkdir -p /tmp/rootfs/lib/modules
            cp -a /modules/. /tmp/rootfs/lib/modules/
            chmod -R a+rX /tmp/rootfs/lib/modules
        fi
        cp /bins/wmtd /tmp/rootfs/usr/local/bin/wmtd
        cp /bins/chargerd /tmp/rootfs/usr/local/bin/chargerd
        cp /bins/screend /tmp/rootfs/usr/local/bin/screend
        chmod 0755 \
            /tmp/rootfs/etc/init.d/begoniar-boot-ok \
            /tmp/rootfs/etc/init.d/begoniar-firewall \
            /tmp/rootfs/etc/init.d/begoniar-ssh-keys \
            /tmp/rootfs/etc/init.d/begoniar-wmtd \
            /tmp/rootfs/etc/init.d/begoniar-chargerd \
            /tmp/rootfs/etc/init.d/begoniar-screend \
            /tmp/rootfs/etc/init.d/begoniar-tailscaled \
            /tmp/rootfs/etc/init.d/begoniar-sysctl \
            /tmp/rootfs/etc/init.d/begoniar-zram \
            /tmp/rootfs/etc/init.d/wpa_supplicant \
            /tmp/rootfs/etc/init.d/begoniar-wlan-dhcp \
            /tmp/rootfs/usr/local/bin/begoniar-boot-ok \
            /tmp/rootfs/usr/local/bin/begoniar-early-init \
            /tmp/rootfs/usr/local/bin/begoniar-firewall \
            /tmp/rootfs/usr/local/bin/begoniar-ssh-keys \
            /tmp/rootfs/usr/local/bin/begoniar-wifi-modules \
            /tmp/rootfs/usr/local/bin/begoniar-tailscaled \
            /tmp/rootfs/usr/local/bin/begoniar-sysctl \
            /tmp/rootfs/usr/local/bin/begoniar-zram \
            /tmp/rootfs/usr/local/bin/begoniar-wpa \
            /tmp/rootfs/usr/local/bin/begoniar-wlan-dhcp \
            /tmp/rootfs/usr/local/bin/wmtd \
            /tmp/rootfs/usr/local/bin/chargerd \
            /tmp/rootfs/usr/local/bin/screend
        chmod 0644 \
            /tmp/rootfs/etc/conf.d/sshd \
            /tmp/rootfs/etc/sysctl.d/99-begoniar.conf \
            /tmp/rootfs/etc/ssh/sshd_config.d/10-begoniar.conf \
            /tmp/rootfs/etc/udhcpc/udhcpc.conf \
            /tmp/rootfs/etc/wpa_supplicant/wpa_supplicant.conf.example
        # Remove /.dockerenv leaked by docker export so OpenRC does not detect
        # rc_sys=DOCKER and skip sysinit/boot services (including cgroups).
        rm -f /tmp/rootfs/.dockerenv
        # Kernel 4.14 lacks BPF_PROG_TYPE_CGROUP_DEVICE (4.15+) for cgroup v2
        # and returns ENOMEM on mkdir under the cgroup v1 cpu and schedtune controllers.
        # Enable parallel OpenRC boot and disable unused virtual terminals (headless).
        if [ -f /tmp/rootfs/etc/rc.conf ]; then
            sed -i 's/^rc_tty_number=.*/rc_tty_number=0/' /tmp/rootfs/etc/rc.conf
            printf '\nrc_parallel=\"YES\"\nrc_cgroup_mode=\"legacy\"\nrc_cgroup_controllers=\"cpu schedtune\"\n' >> /tmp/rootfs/etc/rc.conf
        fi
        rm -f /tmp/rootfs/etc/resolv.conf
        ln -sf /run/resolv.conf /tmp/rootfs/etc/resolv.conf
        if [ -e /tmp/rootfs/usr/sbin/xtables-legacy-multi ]; then
            ln -sf xtables-legacy-multi /tmp/rootfs/usr/sbin/iptables
            ln -sf xtables-legacy-multi /tmp/rootfs/usr/sbin/iptables-save
            ln -sf xtables-legacy-multi /tmp/rootfs/usr/sbin/iptables-restore
            ln -sf xtables-legacy-multi /tmp/rootfs/usr/sbin/ip6tables
            ln -sf xtables-legacy-multi /tmp/rootfs/usr/sbin/ip6tables-save
            ln -sf xtables-legacy-multi /tmp/rootfs/usr/sbin/ip6tables-restore
        fi
        mkdir -p /tmp/rootfs/etc/runlevels/boot /tmp/rootfs/etc/runlevels/default
        ln -sf /etc/init.d/begoniar-sysctl /tmp/rootfs/etc/runlevels/boot/begoniar-sysctl
        ln -sf /etc/init.d/begoniar-zram /tmp/rootfs/etc/runlevels/boot/begoniar-zram
        ln -sf /etc/init.d/begoniar-firewall /tmp/rootfs/etc/runlevels/boot/begoniar-firewall
        ln -sf /etc/init.d/begoniar-ssh-keys /tmp/rootfs/etc/runlevels/default/begoniar-ssh-keys
        ln -sf /etc/init.d/begoniar-boot-ok /tmp/rootfs/etc/runlevels/default/begoniar-boot-ok
        ln -sf /etc/init.d/begoniar-wmtd /tmp/rootfs/etc/runlevels/default/begoniar-wmtd
        ln -sf /etc/init.d/wpa_supplicant /tmp/rootfs/etc/runlevels/default/wpa_supplicant
        ln -sf /etc/init.d/begoniar-wlan-dhcp /tmp/rootfs/etc/runlevels/default/begoniar-wlan-dhcp
        ln -sf /etc/init.d/begoniar-chargerd /tmp/rootfs/etc/runlevels/default/begoniar-chargerd
        ln -sf /etc/init.d/begoniar-screend /tmp/rootfs/etc/runlevels/default/begoniar-screend
        ln -sf /etc/init.d/begoniar-tailscaled /tmp/rootfs/etc/runlevels/default/begoniar-tailscaled
        # Strip documentation, manpages, and apk caches before SquashFS packing.
        rm -rf /tmp/rootfs/usr/share/doc /tmp/rootfs/usr/share/man /tmp/rootfs/usr/share/info /tmp/rootfs/var/cache/apk/*
        mksquashfs /tmp/rootfs /out/$OUT_FILE \
            -noappend -comp lz4 -Xhc -no-xattrs -all-root -no-progress
        rm -rf /tmp/rootfs
    "

echo "build-rootfs: wrote $OUT_SQSH"
