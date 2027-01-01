#!/bin/sh
set -eu

STAGE1_BIN="target/aarch64-unknown-linux-musl/release/stage1"
WMTD_BIN="target/aarch64-unknown-linux-musl/release/wmtd"
CHARGERD_BIN="target/aarch64-unknown-linux-musl/release/chargerd"
SCREEND_BIN="target/aarch64-unknown-linux-musl/release/screend"
BOOTIMG_BIN="target/release/bootimg"
INITRD_IMG="out/initrd.cpio.gz"
BOOT_IMG="out/boot.img"
SLOT_SQSH="out/slot.sqsh"
IMAGE_GZ="out/Image.gz"

MAX_STAGE1_BYTES=1048576
MAX_DAEMON_BYTES=4194304
MAX_INITRD_BYTES=2097152
MAX_BOOTIMG_BYTES=67108864
MAX_SLOT_SQSH_BYTES=100663296 # 96 MiB; rootfs pruning deferred until OS stabilizes

check_size() {
    path="$1"
    max="$2"
    size=$(wc -c < "$path" | tr -d ' ')
    if [ "$size" -gt "$max" ]; then
        echo "FAIL: $path size $size bytes exceeds budget $max bytes" >&2
        exit 1
    fi
    echo "OK: $path size=$size (budget=$max)"
}

echo "== 1. Forbidden-file git scan =="
forbidden_re=$(git ls-files | grep -E '^docs/re/.*\.md$' | grep -v '^docs/re/README\.md$' || true)
forbidden_bin=$(git ls-files | grep -E '\.(img|bin|sqsh|strace|log)$|(^|/)age\.key$|(^|/)\.env$|^out/' || true)
if [ -n "$forbidden_re" ] || [ -n "$forbidden_bin" ]; then
    echo "FAIL: forbidden tracked files detected:" >&2
    [ -n "$forbidden_re" ] && echo "$forbidden_re" >&2
    [ -n "$forbidden_bin" ] && echo "$forbidden_bin" >&2
    exit 1
fi
echo "OK: no forbidden files tracked in git"

echo "== 2. Rust workspace tests =="
if [ "${SKIP_DOCKER:-0}" = "1" ]; then
    echo "SKIP: SKIP_DOCKER=1"
else
    docker run --rm --platform linux/arm64 -v "$(pwd)":/workspace -w /workspace begoniar-builder:local \
        sh -c 'cargo test --workspace && if cargo clippy --version >/dev/null 2>&1; then cargo clippy --workspace --all-targets -- -D warnings; else echo "WARN: cargo-clippy not installed in container image"; fi'
fi

echo "== 3. Binary linkage and size budgets =="
check_static_aarch64() {
    bin_path="$1"
    label="$2"
    max_bytes="$3"
    if [ -f "$bin_path" ]; then
        check_size "$bin_path" "$max_bytes"
        if command -v file >/dev/null 2>&1; then
            bin_file=$(file "$bin_path")
            echo "$bin_file"
            case "$bin_file" in
                *aarch64*statically\ linked*|*ARM\ aarch64*statically\ linked*)
                    echo "OK: $label is statically linked aarch64"
                    ;;
                *)
                    echo "FAIL: $label is not a statically linked aarch64 binary" >&2
                    exit 1
                    ;;
            esac
        fi
    else
        echo "SKIP: $bin_path not built"
    fi
}

check_static_aarch64 "$STAGE1_BIN" "stage1" "$MAX_STAGE1_BYTES"
check_static_aarch64 "$WMTD_BIN" "wmtd" "$MAX_DAEMON_BYTES"
check_static_aarch64 "$CHARGERD_BIN" "chargerd" "$MAX_DAEMON_BYTES"
check_static_aarch64 "$SCREEND_BIN" "screend" "$MAX_DAEMON_BYTES"

if [ -f "$INITRD_IMG" ]; then
    check_size "$INITRD_IMG" "$MAX_INITRD_BYTES"
else
    echo "SKIP: $INITRD_IMG not built"
fi

if [ -f "$BOOT_IMG" ]; then
    check_size "$BOOT_IMG" "$MAX_BOOTIMG_BYTES"
else
    echo "SKIP: $BOOT_IMG not built"
fi

echo "== 4. Shell syntax and mock tests =="
for sh_file in \
    scripts/*.sh \
    rootfs/overlay/etc/init.d/begoniar-boot-ok \
    rootfs/overlay/etc/init.d/begoniar-firewall \
    rootfs/overlay/etc/init.d/begoniar-ssh-keys \
    rootfs/overlay/etc/init.d/begoniar-wmtd \
    rootfs/overlay/etc/init.d/begoniar-chargerd \
    rootfs/overlay/etc/init.d/begoniar-screend \
    rootfs/overlay/etc/init.d/begoniar-tailscaled \
    rootfs/overlay/etc/init.d/begoniar-sysctl \
    rootfs/overlay/etc/init.d/begoniar-zram \
    rootfs/overlay/etc/init.d/wpa_supplicant \
    rootfs/overlay/etc/init.d/begoniar-wlan-dhcp \
    rootfs/overlay/usr/local/bin/begoniar-boot-ok \
    rootfs/overlay/usr/local/bin/begoniar-firewall \
    rootfs/overlay/usr/local/bin/begoniar-ssh-keys \
    rootfs/overlay/usr/local/bin/begoniar-wifi-modules \
    rootfs/overlay/usr/local/bin/begoniar-tailscaled \
    rootfs/overlay/usr/local/bin/begoniar-sysctl \
    rootfs/overlay/usr/local/bin/begoniar-zram \
    rootfs/overlay/usr/local/bin/begoniar-wpa \
    rootfs/overlay/usr/local/bin/begoniar-wlan-dhcp \
    rootfs/overlay/usr/local/bin/begoniar-early-init
do
    if [ -f "$sh_file" ]; then
        sh -n "$sh_file"
    fi
done
echo "OK: sh -n passed for all shell scripts"
if [ -f scripts/test-shell.sh ]; then
    sh scripts/test-shell.sh
fi

echo "== 5. SquashFS slot budget, compression, and content check =="
if [ -f "$SLOT_SQSH" ]; then
    check_size "$SLOT_SQSH" "$MAX_SLOT_SQSH_BYTES"
    if [ "${SKIP_DOCKER:-0}" = "1" ]; then
        echo "SKIP: SKIP_DOCKER=1 (unsquashfs -s/-l)"
    else
        sqsh_info=$(docker run --rm --platform linux/arm64 -v "$(pwd)":/workspace -w /workspace begoniar-builder:local \
            unsquashfs -s "$SLOT_SQSH")
        echo "$sqsh_info" | grep -q '^Compression lz4$' || {
            echo "FAIL: $SLOT_SQSH is not compressed with lz4" >&2
            echo "$sqsh_info" >&2
            exit 1
        }
        echo "OK: $SLOT_SQSH uses lz4 compression"

        sqsh_list=$(docker run --rm --platform linux/arm64 -v "$(pwd)":/workspace -w /workspace begoniar-builder:local \
            unsquashfs -l "$SLOT_SQSH")
        for req in \
            squashfs-root/usr/local/bin/wmtd \
            squashfs-root/usr/local/bin/chargerd \
            squashfs-root/usr/local/bin/screend \
            squashfs-root/usr/local/bin/begoniar-sysctl \
            squashfs-root/usr/local/bin/begoniar-wlan-dhcp \
            squashfs-root/usr/local/bin/begoniar-wpa \
            squashfs-root/usr/local/bin/begoniar-ssh-keys \
            squashfs-root/etc/conf.d/sshd \
            squashfs-root/etc/sysctl.d/99-begoniar.conf \
            squashfs-root/etc/resolv.conf \
            squashfs-root/etc/udhcpc/udhcpc.conf \
            squashfs-root/etc/init.d/begoniar-sysctl \
            squashfs-root/etc/init.d/begoniar-ssh-keys \
            squashfs-root/etc/init.d/begoniar-screend \
            squashfs-root/etc/init.d/wpa_supplicant \
            squashfs-root/etc/init.d/begoniar-wlan-dhcp \
            squashfs-root/etc/runlevels/boot/begoniar-sysctl \
            squashfs-root/etc/runlevels/default/wpa_supplicant \
            squashfs-root/etc/runlevels/default/begoniar-wlan-dhcp
        do
            echo "$sqsh_list" | grep -qx "$req" || {
                echo "FAIL: $SLOT_SQSH missing required entry: $req" >&2
                exit 1
            }
        done
        forbidden_bloat=$(echo "$sqsh_list" | grep -E 'squashfs-root/usr/bin/(python3|sops)$' || true)
        if [ -n "$forbidden_bloat" ]; then
            echo "FAIL: $SLOT_SQSH contains pruned bloat binaries:" >&2
            echo "$forbidden_bloat" >&2
            exit 1
        fi
        forbidden_sqsh=$(echo "$sqsh_list" | grep -E '(^|/)\.env$|(^|/)age\.key$' || true)
        if [ -n "$forbidden_sqsh" ]; then
            echo "FAIL: $SLOT_SQSH contains forbidden secret files:" >&2
            echo "$forbidden_sqsh" >&2
            exit 1
        fi
        echo "OK: $SLOT_SQSH contains required entries and no forbidden secrets"
    fi
else
    echo "SKIP: $SLOT_SQSH not built"
fi

echo "== 6. Artifact staleness check =="
stale_fail() {
    if [ "${ALLOW_STALE:-0}" = "1" ]; then
        echo "WARN: $1 (ALLOW_STALE=1)"
    else
        echo "FAIL: $1 (rebuild or set ALLOW_STALE=1)" >&2
        exit 1
    fi
}

check_bin_fresh() {
    bin_path="$1"
    src_dir="$2"
    if [ -f "$bin_path" ]; then
        stale_src=$(find "$src_dir" -name '*.rs' -newer "$bin_path" 2>/dev/null || true)
        if [ -n "$stale_src" ]; then
            echo "$stale_src" | sed 's/^/  - /' >&2
            stale_fail "$bin_path is older than $src_dir"
        else
            echo "OK: $bin_path is up to date with $src_dir"
        fi
    fi
}

check_bin_fresh "$STAGE1_BIN" "crates/stage1/src"
check_bin_fresh "$WMTD_BIN" "crates/wmtd/src"
check_bin_fresh "$CHARGERD_BIN" "crates/chargerd/src"
check_bin_fresh "$SCREEND_BIN" "crates/screend/src"

if [ -f "$BOOT_IMG" ]; then
    stale_inputs=""
    if [ -f "$IMAGE_GZ" ] && [ "$IMAGE_GZ" -nt "$BOOT_IMG" ]; then
        stale_inputs="${stale_inputs} $IMAGE_GZ"
    fi
    if [ -f "$INITRD_IMG" ] && [ "$INITRD_IMG" -nt "$BOOT_IMG" ]; then
        stale_inputs="${stale_inputs} $INITRD_IMG"
    fi
    if [ -n "$stale_inputs" ]; then
        stale_fail "$BOOT_IMG is older than:$stale_inputs"
    else
        echo "OK: $BOOT_IMG is up to date with kernel/initrd inputs"
    fi
fi

if [ -f "$SLOT_SQSH" ]; then
    stale_sqsh=$(find rootfs crates/wmtd/src crates/chargerd/src crates/screend/src scripts/build-rootfs.sh -type f -newer "$SLOT_SQSH" 2>/dev/null || true)
    if [ -n "$stale_sqsh" ]; then
        echo "$stale_sqsh" | sed 's/^/  - /' >&2
        stale_fail "$SLOT_SQSH is older than its inputs"
    else
        echo "OK: $SLOT_SQSH is up to date with rootfs/daemon sources"
    fi
fi

echo "== 7. boot.img integrity check =="
if [ -f "$BOOT_IMG" ] && [ -f "$BOOTIMG_BIN" ]; then
    if [ "${SKIP_DOCKER:-0}" = "1" ]; then
        echo "SKIP: SKIP_DOCKER=1"
    else
        inspect_out=$(docker run --rm --platform linux/arm64 -v "$(pwd)":/workspace -w /workspace begoniar-builder:local \
            "$BOOTIMG_BIN" inspect "$BOOT_IMG")
        echo "$inspect_out"
        echo "$inspect_out" | grep -q '^id_valid=true$' || {
            echo "FAIL: boot.img id_valid is not true" >&2
            exit 1
        }
        echo "OK: boot.img header and SHA-1 ID verified"
    fi
else
    echo "SKIP: $BOOT_IMG or $BOOTIMG_BIN not built"
fi

echo "== 8. QEMU aarch64 integration tests =="
if [ "${WITH_QEMU:-0}" = "1" ]; then
    if [ "${SKIP_DOCKER:-0}" = "1" ]; then
        echo "SKIP: SKIP_DOCKER=1"
    elif [ -f "$INITRD_IMG" ]; then
        sh tests/qemu/run.sh "$INITRD_IMG"
    else
        echo "FAIL: WITH_QEMU=1 but $INITRD_IMG is missing" >&2
        exit 1
    fi
else
    echo "SKIP: set WITH_QEMU=1 to run QEMU aarch64 integration tests"
fi

echo "ALL CHECKS PASSED"
