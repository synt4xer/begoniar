use bootimg::{
    sanitize_cmdline, sha256_hex, BootHeader, BootImage, BootImgError,
    BEGONIA_BOOT_PARTITION_SIZE, BEGONIA_DTB_ADDR, BEGONIA_HEADER_SIZE_V2, BEGONIA_HEADER_VERSION,
    BEGONIA_KERNEL_ADDR, BEGONIA_OS_VERSION, BEGONIA_PAGE_SIZE, BEGONIA_RAMDISK_ADDR,
    BEGONIA_TAGS_ADDR,
};
use std::fs;
use std::process::Command;

fn synthetic_image() -> BootImage {
    let mut header = BootHeader::begonia_default();
    header.cmdline = "bootopt=64S3,32N2,64N2 buildvariant=user".to_string();
    BootImage::new(
        header,
        b"\x1f\x8b\x08\x00kernel-payload".to_vec(),
        b"\x1f\x8b\x08\x00ramdisk-payload".to_vec(),
        Vec::new(),
        Vec::new(),
        b"\xd0\x0d\xfe\xeddtb-payload".to_vec(),
    )
}

#[test]
fn begonia_default_matches_stock_geometry() {
    let h = BootHeader::begonia_default();
    assert_eq!(h.header_version, BEGONIA_HEADER_VERSION);
    assert_eq!(h.header_size, BEGONIA_HEADER_SIZE_V2);
    assert_eq!(h.page_size, BEGONIA_PAGE_SIZE);
    assert_eq!(h.kernel_addr, BEGONIA_KERNEL_ADDR);
    assert_eq!(h.ramdisk_addr, BEGONIA_RAMDISK_ADDR);
    assert_eq!(h.second_addr, 0);
    assert_eq!(h.tags_addr, BEGONIA_TAGS_ADDR);
    assert_eq!(h.dtb_addr, BEGONIA_DTB_ADDR);
    assert_eq!(h.os_version, BEGONIA_OS_VERSION);
    assert_eq!(h.os_version_tuple(), (11, 0, 0));
    assert_eq!(h.os_patch_level(), (2022, 4));
}

#[test]
fn pack_parse_roundtrip_preserves_sections_and_header() {
    let img = synthetic_image();
    let packed = img.pack().expect("pack synthetic image");

    // Header (1 page) + kernel (1 page) + ramdisk (1 page) + dtb (1 page)
    assert_eq!(packed.len(), 4 * BEGONIA_PAGE_SIZE as usize);
    assert_eq!(&packed[0..8], b"ANDROID!");

    let parsed = BootImage::parse(&packed).expect("parse packed image");
    assert_eq!(parsed.header.header_version, 2);
    assert_eq!(parsed.header.header_size, 1660);
    assert_eq!(parsed.header.page_size, 2048);
    assert_eq!(parsed.header.kernel_addr, 0x4008_0000);
    assert_eq!(parsed.header.ramdisk_addr, 0x47c8_0000);
    assert_eq!(parsed.header.tags_addr, 0x4bc8_0000);
    assert_eq!(parsed.header.dtb_addr, 0x4bc8_0000);
    assert_eq!(parsed.header.cmdline, img.header.cmdline);
    assert_eq!(parsed.kernel, img.kernel);
    assert_eq!(parsed.ramdisk, img.ramdisk);
    assert!(parsed.second.is_empty());
    assert!(parsed.recovery_dtbo.is_empty());
    assert_eq!(parsed.dtb, img.dtb);
    assert!(parsed.verify_id());
}

#[test]
fn parse_rejects_bad_magic() {
    let mut buf = vec![0u8; 2048];
    buf[..8].copy_from_slice(b"BADMAGIC");
    assert_eq!(BootImage::parse(&buf).unwrap_err(), BootImgError::BadMagic);
}

#[test]
fn parse_rejects_truncated_header() {
    let buf = vec![0u8; 512];
    assert_eq!(BootImage::parse(&buf).unwrap_err(), BootImgError::Truncated);
}

#[test]
fn parse_rejects_unsupported_header_version() {
    let mut buf = vec![0u8; 2048];
    buf[..8].copy_from_slice(b"ANDROID!");
    buf[36..40].copy_from_slice(&2048u32.to_le_bytes()); // page_size
    buf[40..44].copy_from_slice(&3u32.to_le_bytes()); // header_version = 3
    assert_eq!(
        BootImage::parse(&buf).unwrap_err(),
        BootImgError::UnsupportedVersion(3)
    );
}

#[test]
fn verify_id_detects_tampered_kernel_bytes() {
    let img = synthetic_image();
    let mut packed = img.pack().expect("pack");
    // Flip a byte inside kernel payload (page 1).
    packed[BEGONIA_PAGE_SIZE as usize + 5] ^= 0xff;
    let parsed = BootImage::parse(&packed).expect("parse tampered");
    assert!(!parsed.verify_id());
}

#[test]
fn pack_rejects_oversized_cmdline() {
    let mut img = synthetic_image();
    img.header.cmdline = "a".repeat(512);
    assert_eq!(
        img.pack().unwrap_err(),
        BootImgError::CmdlineTooLong { len: 512, max: 511 }
    );
}

#[test]
fn sanitize_cmdline_strips_debug_flags_and_preserves_rest() {
    let stock = "console=tty0 slub_debug=OFZPU cgroup.memory=nosocket,nokmem page_owner=on firmware_class.path=/vendor/firmware loop.max_part=7";
    assert_eq!(
        sanitize_cmdline(stock),
        "console=tty0 cgroup.memory=nosocket,nokmem firmware_class.path=/vendor/firmware loop.max_part=7"
    );
}

#[test]
fn sha256_hex_matches_known_vector() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn parse_rejects_invalid_header_size() {
    let mut packed = synthetic_image().pack().expect("pack");
    packed[1644..1648].copy_from_slice(&1648u32.to_le_bytes());
    assert_eq!(
        BootImage::parse(&packed).unwrap_err(),
        BootImgError::InvalidHeaderSize(1648)
    );
}

#[test]
fn parse_rejects_nonzero_recovery_dtbo_offset_when_empty() {
    let mut packed = synthetic_image().pack().expect("pack");
    packed[1636..1644].copy_from_slice(&0x2000u64.to_le_bytes());
    assert_eq!(
        BootImage::parse(&packed).unwrap_err(),
        BootImgError::InvalidRecoveryDtboOffset {
            got: 0x2000,
            expected: 0,
        }
    );
}

#[test]
fn parse_rejects_mismatched_recovery_dtbo_offset_when_present() {
    let mut header = BootHeader::begonia_default();
    header.cmdline = "console=tty0".to_string();
    let img = BootImage::new(
        header,
        vec![1u8; 64],
        vec![2u8; 64],
        Vec::new(),
        vec![3u8; 64],
        vec![4u8; 64],
    );
    let mut packed = img.pack().expect("pack");
    // Expected offset is header(2048) + kernel(2048) + ramdisk(2048) = 6144
    packed[1636..1644].copy_from_slice(&4096u64.to_le_bytes());
    assert_eq!(
        BootImage::parse(&packed).unwrap_err(),
        BootImgError::InvalidRecoveryDtboOffset {
            got: 4096,
            expected: 6144,
        }
    );
}

#[test]
fn pack_rejects_invalid_header_size() {
    let mut img = synthetic_image();
    img.header.header_size = 1648;
    assert_eq!(
        img.pack().unwrap_err(),
        BootImgError::InvalidHeaderSize(1648)
    );
}

#[test]
fn pack_rejects_image_exceeding_partition_limit() {
    let mut img = synthetic_image();
    img.kernel = vec![0u8; BEGONIA_BOOT_PARTITION_SIZE];
    assert!(matches!(
        img.pack().unwrap_err(),
        BootImgError::ImageTooLarge { max, .. } if max == BEGONIA_BOOT_PARTITION_SIZE
    ));
}

struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = if max_len == 0 {
            0
        } else {
            (self.next_u64() as usize) % (max_len + 1)
        };
        (0..len).map(|_| (self.next_u64() & 0xff) as u8).collect()
    }
}

#[test]
fn deterministic_roundtrip_and_mutation_fuzz() {
    let mut rng = XorShift64(0x00be_90a1_a414_1940);

    for _ in 0..128 {
        let mut header = BootHeader::begonia_default();
        header.cmdline = format!("console=tty0 seed={}", rng.next_u64() & 0xffff);
        let img = BootImage::new(
            header,
            rng.next_bytes(5000),
            rng.next_bytes(5000),
            rng.next_bytes(2500),
            rng.next_bytes(2500),
            rng.next_bytes(4096),
        );
        let packed = img.pack().expect("pack random valid image");
        let parsed = BootImage::parse(&packed).expect("parse random valid image");
        assert!(parsed.verify_id());
        assert_eq!(parsed.kernel, img.kernel);
        assert_eq!(parsed.ramdisk, img.ramdisk);
        assert_eq!(parsed.second, img.second);
        assert_eq!(parsed.recovery_dtbo, img.recovery_dtbo);
        assert_eq!(parsed.dtb, img.dtb);
        assert_eq!(parsed.header.cmdline, img.header.cmdline);

        // Mutate a copy and ensure parse never panics.
        let mut mutated = packed.clone();
        let flips = (rng.next_u64() % 4) + 1;
        for _ in 0..flips {
            let idx = (rng.next_u64() as usize) % mutated.len();
            mutated[idx] ^= 0x55;
        }
        let _ = BootImage::parse(&mutated);

        // Truncated slice must never panic.
        let cut = (rng.next_u64() as usize) % packed.len();
        let _ = BootImage::parse(&packed[..cut]);
    }
}

#[test]
fn cli_inspect_exits_nonzero_on_tampered_id() {
    let img = synthetic_image();
    let mut packed = img.pack().expect("pack");
    packed[BEGONIA_PAGE_SIZE as usize] ^= 0xff;

    let path = std::env::temp_dir().join(format!("begoniar-tampered-{}.img", std::process::id()));
    fs::write(&path, &packed).expect("write temp boot.img");

    let output = Command::new(env!("CARGO_BIN_EXE_bootimg"))
        .args(["inspect", path.to_str().unwrap()])
        .output()
        .expect("run bootimg inspect");

    let _ = fs::remove_file(&path);

    assert!(!output.status.success(), "expected non-zero exit on bad id");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("id_valid=false"), "stdout was: {stdout}");
}

#[test]
fn cli_pack_rejects_flag_used_as_value() {
    let output = Command::new(env!("CARGO_BIN_EXE_bootimg"))
        .args(["pack", "--kernel", "--ramdisk", "foo"])
        .output()
        .expect("run bootimg pack");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("missing value for --kernel"), "stderr was: {stderr}");
}

#[test]
fn ensure_dt_table_wraps_raw_fdt_and_is_idempotent() {
    use bootimg::{ensure_dt_table, DT_TABLE_MAGIC, FDT_MAGIC};

    let mut fdt = FDT_MAGIC.to_vec();
    fdt.extend_from_slice(&[0x00, 0x01, 0x02, 0x03, 0xde, 0xad, 0xbe, 0xef]);

    let wrapped = ensure_dt_table(&fdt, BEGONIA_PAGE_SIZE).expect("wrap raw fdt");
    assert_eq!(&wrapped[0..4], &DT_TABLE_MAGIC);
    let total_size = u32::from_be_bytes(wrapped[4..8].try_into().unwrap());
    let header_size = u32::from_be_bytes(wrapped[8..12].try_into().unwrap());
    let entry_size = u32::from_be_bytes(wrapped[12..16].try_into().unwrap());
    let entry_count = u32::from_be_bytes(wrapped[16..20].try_into().unwrap());
    let entries_offset = u32::from_be_bytes(wrapped[20..24].try_into().unwrap());
    let page_size = u32::from_be_bytes(wrapped[24..28].try_into().unwrap());
    let dt_size = u32::from_be_bytes(wrapped[32..36].try_into().unwrap());
    let dt_offset = u32::from_be_bytes(wrapped[36..40].try_into().unwrap());

    assert_eq!(total_size as usize, wrapped.len());
    assert_eq!(header_size, 32);
    assert_eq!(entry_size, 32);
    assert_eq!(entry_count, 1);
    assert_eq!(entries_offset, 32);
    assert_eq!(page_size, BEGONIA_PAGE_SIZE);
    assert_eq!(dt_size as usize, fdt.len());
    assert_eq!(dt_offset, 64);
    assert_eq!(&wrapped[64..], fdt.as_slice());

    // Idempotent when already wrapped.
    let rewrapped = ensure_dt_table(&wrapped, BEGONIA_PAGE_SIZE).expect("rewrap dt table");
    assert_eq!(rewrapped, wrapped);

    // Non-FDT payloads pass through untouched.
    let raw = b"synthetic-dtb-payload";
    assert_eq!(
        ensure_dt_table(raw, BEGONIA_PAGE_SIZE).expect("passthrough"),
        raw
    );
}
