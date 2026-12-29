#!/bin/sh
set -eu

# QEMU aarch64 integration test suite for stage1 A/B boot, rollback,
# volume-key override, and USB Rescue Mode.

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
INITRD_SRC="${1:-$REPO_ROOT/out/initrd.cpio.gz}"
QEMU_CACHE="$REPO_ROOT/out/qemu"
VMLINUZ="$QEMU_CACHE/vmlinuz-virt"
KERNEL_IMAGE="$QEMU_CACHE/Image"
MOD_DIR="$QEMU_CACHE/modules"
BUILDER_IMG="${BUILDER_IMG:-begoniar-builder:local}"
ALPINE_IMG="${ALPINE_IMG:-alpine:3.21}"

if [ ! -f "$INITRD_SRC" ]; then
    echo "qemu-test: missing initrd at $INITRD_SRC (run 'just build-initrd' first)" >&2
    exit 1
fi

# 1. Cache Alpine linux-virt kernel + minimal virtio/fs modules once.
if [ ! -f "$KERNEL_IMAGE" ] || [ ! -f "$MOD_DIR/crc32c_generic.ko" ]; then
    echo "qemu-test: caching $ALPINE_IMG linux-virt kernel and modules into $QEMU_CACHE"
    mkdir -p "$MOD_DIR"
    docker run --rm --platform linux/arm64 \
        -v "$QEMU_CACHE":/out \
        "$ALPINE_IMG" sh -eu -c '
            apk add --no-cache linux-virt >/dev/null
            cp /boot/vmlinuz-virt /out/vmlinuz-virt
            KVER=$(ls /lib/modules)
            for mod in \
                kernel/drivers/virtio/virtio_mmio.ko.gz \
                kernel/drivers/block/virtio_blk.ko.gz \
                kernel/drivers/block/loop.ko.gz \
                kernel/lib/crc16.ko.gz \
                kernel/crypto/crc32c_generic.ko.gz \
                kernel/lib/libcrc32c.ko.gz \
                kernel/fs/mbcache.ko.gz \
                kernel/fs/jbd2/jbd2.ko.gz \
                kernel/fs/ext4/ext4.ko.gz \
                kernel/fs/squashfs/squashfs.ko.gz; do
                base=$(basename "$mod" .gz)
                gzip -dc "/lib/modules/$KVER/$mod" > "/out/modules/$base"
            done
            # Extract raw ARM64 Image from EFI_ZBOOT PE32+ container (offset at byte 8, size at byte 12).
            off=$(od -An -j8 -N4 -tu4 /out/vmlinuz-virt | tr -d " ")
            size=$(od -An -j12 -N4 -tu4 /out/vmlinuz-virt | tr -d " ")
            dd if=/out/vmlinuz-virt bs=1 skip="$off" count="$size" status=none | gzip -dc > /out/Image
        '
fi

WORK="$QEMU_CACHE/work.$$"
cleanup() {
    rm -rf "$WORK"
}
trap cleanup EXIT
mkdir -p "$WORK/userdata_root" "$WORK/slot_a" "$WORK/slot_b" "$WORK/out"

# 2. Build tiny stub SquashFS slot images inside builder container.
cat > "$WORK/init_stub.sh" <<'EOF'
#!/bin/sh
echo "=== SLOT_INIT_START ==="
echo "BOOTED_SLOT=@SLOT@"
if [ -f /data/boot-state.json ]; then
    echo "--- BOOT_STATE ---"
    cat /data/boot-state.json
    echo "--- END_BOOT_STATE ---"
else
    echo "BOOT_STATE=MISSING"
fi
echo "=== SLOT_INIT_DONE ==="
poweroff -f
EOF

build_stub_slot() {
    slot="$1"
    dir="$WORK/slot_$slot"
    mkdir -p "$dir/bin" "$dir/sbin" "$dir/data" "$dir/dev" "$dir/proc" "$dir/sys"
    sed "s/@SLOT@/$slot/g" "$WORK/init_stub.sh" > "$dir/sbin/init"
    chmod 0755 "$dir/sbin/init"
}
build_stub_slot a
build_stub_slot b

# 3. Wrap the real production initrd.cpio.gz with QEMU kernel modules + /qemu-preinit.
#    stage1 itself is completely unmodified.
REL_INITRD="${INITRD_SRC#"$REPO_ROOT"/}"
REL_WORK="${WORK#"$REPO_ROOT"/}"

docker run --rm --platform linux/arm64 \
    -v "$REPO_ROOT":/workspace -w /workspace \
    "$BUILDER_IMG" sh -eu -c "
        rm -rf $REL_WORK/initrd_root
        mkdir -p $REL_WORK/initrd_root/lib/modules
        (cd $REL_WORK/initrd_root && gzip -dc /workspace/$REL_INITRD | cpio -idm --quiet)
        cp /workspace/out/qemu/modules/*.ko $REL_WORK/initrd_root/lib/modules/
        cat > $REL_WORK/initrd_root/qemu-preinit <<'PREINIT'
#!/bin/sh
/bin/busybox mount -t proc proc /proc
/bin/busybox mount -t sysfs sysfs /sys
for m in virtio_mmio virtio_blk loop crc16 crc32c_generic libcrc32c mbcache jbd2 ext4 squashfs; do
    /bin/busybox insmod \"/lib/modules/\${m}.ko\" 2>/dev/null || true
done
/bin/busybox mdev -s 2>/dev/null || true
/bin/busybox umount /sys 2>/dev/null || true
/bin/busybox umount /proc 2>/dev/null || true
exec /init
PREINIT
        chmod 0755 $REL_WORK/initrd_root/qemu-preinit
        (cd $REL_WORK/initrd_root && find . -print0 | cpio --null -o -H newc --owner 0:0 | gzip -1 > /workspace/$REL_WORK/out/qemu-initrd.cpio.gz)

        for s in a b; do
            cp $REL_WORK/initrd_root/bin/busybox $REL_WORK/slot_\$s/bin/busybox
            for c in sh cat echo poweroff; do
                ln -sf /bin/busybox $REL_WORK/slot_\$s/bin/\$c
            done
            mksquashfs $REL_WORK/slot_\$s $REL_WORK/userdata_root/slot-\$s.sqsh \
                -noappend -comp xz -no-xattrs -all-root -no-progress >/dev/null
        done
    "

make_userdata_img() {
    name="$1"
    state_json="${2:-}"
    stage_dir="$WORK/ud_$name"
    mkdir -p "$stage_dir"
    cp "$WORK/userdata_root/slot-a.sqsh" "$stage_dir/slot-a.sqsh"
    cp "$WORK/userdata_root/slot-b.sqsh" "$stage_dir/slot-b.sqsh"
    if [ -n "$state_json" ]; then
        printf '%s\n' "$state_json" > "$stage_dir/boot-state.json"
    fi
    docker run --rm --platform linux/arm64 \
        -v "$REPO_ROOT":/workspace -w /workspace \
        "$ALPINE_IMG" sh -eu -c "
            apk add --no-cache e2fsprogs >/dev/null
            rm -f $REL_WORK/out/${name}.img
            mke2fs -q -t ext4 -d $REL_WORK/ud_${name} $REL_WORK/out/${name}.img 16M
        "
}

run_qemu_case() {
    name="$1"
    extra_cmdline="$2"
    state_json="$3"
    shift 3

    make_userdata_img "$name" "$state_json"
    log_file="$WORK/out/${name}.log"
    cmdline="console=ttyAMA0 rdinit=/qemu-preinit begoniar.userdata=/dev/vda begoniar.key_window_ms=0 begoniar.skip_vendor=1 ${extra_cmdline}"

    set +e
    docker run --rm --platform linux/arm64 \
        -v "$REPO_ROOT":/workspace -w /workspace \
        "$BUILDER_IMG" \
        timeout 25 qemu-system-aarch64 \
            -M virt \
            -cpu cortex-a53 \
            -m 256 \
            -nographic \
            -no-reboot \
            -net none \
            -kernel "/workspace/out/qemu/Image" \
            -initrd "/workspace/$REL_WORK/out/qemu-initrd.cpio.gz" \
            -append "$cmdline" \
            -drive "file=/workspace/$REL_WORK/out/${name}.img,if=none,format=raw,id=hd0" \
            -device virtio-blk-device,drive=hd0 \
        > "$log_file" 2>&1
    set -e

    for needle in "$@"; do
        if ! grep -Fq "$needle" "$log_file"; then
            echo "FAIL: qemu case '$name' missing expected output: $needle" >&2
            echo "--- tail $log_file ---" >&2
            tail -n 40 "$log_file" >&2
            exit 1
        fi
    done
    echo "OK: qemu case '$name'"
}

run_qemu_case "slot-a-fresh" "" "" \
    "stage1: initialized default boot-state.json at slot=a" \
    "BOOTED_SLOT=a"

run_qemu_case "slot-b-pending" "" \
    '{"active":"a","healthy":"a","pending":"b","attempts":0}' \
    "stage1: selected slot=b rolled_back=false overridden=false attempts=1" \
    "BOOTED_SLOT=b" \
    '"attempts": 1'

run_qemu_case "rollback-to-a" "" \
    '{"active":"b","healthy":"a","pending":"b","attempts":3}' \
    "stage1: selected slot=a rolled_back=true overridden=false attempts=0" \
    "BOOTED_SLOT=a" \
    '"pending": null' \
    '"attempts": 0'

run_qemu_case "vol-up-override" "begoniar.force_key=up" \
    '{"active":"a","healthy":"a","pending":null,"attempts":0}' \
    "stage1: selected slot=b rolled_back=false overridden=true attempts=0" \
    "BOOTED_SLOT=b"

run_qemu_case "vol-down-rescue" "begoniar.force_key=down" \
    '{"active":"a","healthy":"a","pending":null,"attempts":0}' \
    "stage1: ENTERING USB RESCUE MODE: volume-down rescue key held"

echo "ALL QEMU TESTS PASSED"
