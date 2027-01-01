# Task runner for begoniar (OrbStack linux/arm64 containers).

image_tag := "begoniar-builder:local"
container_run := "docker run --rm --platform linux/arm64 -v \"$(pwd)\":/workspace -w /workspace " + image_tag
begonia_cmdline := "bootopt=64S3,32N2,64N2 buildvariant=user console=tty0 console=ttyS0,921600n1 cgroup.memory=nosocket,nokmem ramoops.mem_address=0x4d010000 ramoops.mem_size=0xe0000 ramoops.pmsg_size=0x10000 ramoops.console_size=0x40000 begoniar.userdata=/dev/block/by-name/userdata"

# Build the pinned linux/arm64 builder container image.
build-container:
    docker build --platform linux/arm64 -f Containerfile -t {{image_tag}} .

# Run Rust unit tests inside the OrbStack container.
test:
    {{container_run}} cargo test --workspace

# Run repository fitness checks (forbidden files, tests, linkage, size budgets, boot.img verify).
check:
    sh scripts/check.sh

# Build the host/container bootimg CLI.
build-bootimg:
    {{container_run}} cargo build --release -p bootimg

# Build static aarch64-unknown-linux-musl stage1 initrd binary.
build-stage1:
    {{container_run}} cargo build --release --target aarch64-unknown-linux-musl -p stage1

# Build all Rust crates.
build-rust: build-bootimg build-stage1

# Build minimal initrd (static Alpine busybox + stage1 as /init).
build-initrd: build-stage1
    {{container_run}} sh scripts/build-initrd.sh target/aarch64-unknown-linux-musl/release/stage1 out/initrd.cpio.gz

# Pack custom recovery/boot.img using a built kernel, stage1 initrd, DTB, and recovery_dtbo.
pack-bootimg kernel="out/Image.gz" ramdisk="out/initrd.cpio.gz" dtb="out/re-test/dtb" out="out/boot.img" cmdline=begonia_cmdline recovery_dtbo="out/re-test/recovery_dtbo" os_version="0x16000164":
    @mkdir -p "$(dirname "{{out}}")"
    {{container_run}} target/release/bootimg pack \
        --kernel "{{kernel}}" \
        --ramdisk "{{ramdisk}}" \
        --dtb "{{dtb}}" \
        {{ if recovery_dtbo != "" { "--recovery-dtbo \"" + recovery_dtbo + "\"" } else { "" } }} \
        {{ if os_version != "" { "--os-version \"" + os_version + "\"" } else { "" } }} \
        --cmdline "{{cmdline}}" \
        --sanitize-cmdline \
        --out "{{out}}"

# Build immutable Alpine Linux aarch64 SquashFS System Image (slot.sqsh).
build-image out="out/slot.sqsh":
    sh scripts/build-rootfs.sh "{{out}}"

# Run QEMU aarch64 integration tests against stage1 initrd (A/B, rollback, rescue).
qemu-test initrd="out/initrd.cpio.gz":
    sh tests/qemu/run.sh "{{initrd}}"

# Deploy slot.sqsh (and optionally boot.img) over SSH with A/B and boot/recovery invariants.
deploy host sqsh="out/slot.sqsh" bootimg="":
    sh scripts/deploy.sh "{{host}}" "{{sqsh}}" "{{bootimg}}"
