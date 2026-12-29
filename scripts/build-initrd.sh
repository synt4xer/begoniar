#!/usr/bin/env sh
set -eu

ALPINE_VERSION="${ALPINE_VERSION:-v3.21}"
BUSYBOX_APK="${BUSYBOX_APK:-busybox-static-1.37.0-r15.apk}"
BUSYBOX_SHA256="${BUSYBOX_SHA256:-47e3f057ab7742f95245a61d9bd0908f67bcb5660777b9dbab03de1c8eb51b76}"
BUSYBOX_URL="https://dl-cdn.alpinelinux.org/alpine/${ALPINE_VERSION}/main/aarch64/${BUSYBOX_APK}"
STAGE1_BIN="${1:-target/aarch64-unknown-linux-musl/release/stage1}"
OUT_PATH="${2:-out/initrd.cpio.gz}"

if [ ! -f "$STAGE1_BIN" ]; then
    echo "build-initrd: missing stage1 binary at $STAGE1_BIN" >&2
    exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

root="$work/root"
mkdir -p "$root/bin" "$root/sbin" "$root/usr/bin" "$root/usr/sbin" \
    "$root/dev" "$root/proc" "$root/sys/kernel/config" \
    "$root/tmp" "$root/mnt" "$root/etc"

apk_file="$work/$BUSYBOX_APK"
curl -fsSL "$BUSYBOX_URL" -o "$apk_file"
echo "${BUSYBOX_SHA256}  ${apk_file}" | sha256sum -c -
echo "build-initrd: verified $BUSYBOX_APK sha256=${BUSYBOX_SHA256}"

# Alpine APKs are concatenated gzip-compressed tar streams; extract bin/busybox.static.
tar -xzf "$apk_file" -C "$work" bin/busybox.static
install -m 0755 "$work/bin/busybox.static" "$root/bin/busybox"

for cmd in \
    sh ash mount umount ls cat echo mkdir ln rm cp mv dmesg \
    ip ifconfig ps sleep grep id whoami uname pwd env stat \
    readlink find head tail sed awk tar gzip poweroff reboot \
    sync losetup switch_root chroot mdev; do
    ln -sf /bin/busybox "$root/bin/$cmd"
done

install -m 0755 "$STAGE1_BIN" "$root/init"

mkdir -p "$(dirname "$OUT_PATH")"
abs_out="$(cd "$(dirname "$OUT_PATH")" && pwd)/$(basename "$OUT_PATH")"
(cd "$root" && find . -print0 | cpio --null -o -H newc --owner 0:0 | gzip -9 > "$abs_out")
echo "build-initrd: wrote $abs_out ($(stat -c%s "$abs_out") bytes)"
