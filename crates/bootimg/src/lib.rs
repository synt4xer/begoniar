use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use std::fmt;

pub const BOOT_MAGIC: &[u8; 8] = b"ANDROID!";
pub const BOOT_NAME_SIZE: usize = 16;
pub const BOOT_ARGS_SIZE: usize = 512;
pub const BOOT_EXTRA_ARGS_SIZE: usize = 1024;
pub const BOOT_ID_SIZE: usize = 32;

// Verified from Xiaomi Redmi Note 8 Pro (begonia / MT6785) stock boot.img header.
pub const BEGONIA_HEADER_VERSION: u32 = 2;
pub const BEGONIA_HEADER_SIZE_V2: u32 = 1660;
pub const BEGONIA_PAGE_SIZE: u32 = 2048;
pub const BEGONIA_KERNEL_ADDR: u32 = 0x4008_0000;
pub const BEGONIA_RAMDISK_ADDR: u32 = 0x47c8_0000;
pub const BEGONIA_TAGS_ADDR: u32 = 0x4bc8_0000;
pub const BEGONIA_DTB_ADDR: u64 = 0x0000_0000_4bc8_0000;
pub const BEGONIA_OS_VERSION: u32 = 0x1600_0164; // Android 11.0.0, patch 2022-04
pub const BEGONIA_BOOT_PARTITION_SIZE: usize = 64 * 1024 * 1024; // 64 MiB

// Android DT table header layout required by begonia's LK bootloader in boot.img v2.
pub const FDT_MAGIC: [u8; 4] = [0xd0, 0x0d, 0xfe, 0xed];
pub const DT_TABLE_MAGIC: [u8; 4] = [0xd7, 0xb7, 0xab, 0x1e];
pub const DT_TABLE_HEADER_SIZE: u32 = 32;
pub const DT_TABLE_ENTRY_SIZE: u32 = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootImgError {
    BadMagic,
    Truncated,
    UnsupportedVersion(u32),
    InvalidHeaderSize(u32),
    InvalidPageSize(u32),
    InvalidRecoveryDtboOffset { got: u64, expected: u64 },
    ImageTooLarge { len: usize, max: usize },
    CmdlineTooLong { len: usize, max: usize },
    ExtraCmdlineTooLong { len: usize, max: usize },
    NameTooLong { len: usize, max: usize },
    SectionOverflow,
}

impl fmt::Display for BootImgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => write!(f, "invalid boot image magic (expected ANDROID!)"),
            Self::Truncated => write!(f, "boot image data is truncated"),
            Self::UnsupportedVersion(v) => {
                write!(f, "unsupported boot image header version: {v} (expected 2)")
            }
            Self::InvalidHeaderSize(s) => write!(
                f,
                "invalid boot image header size: {s} (expected {BEGONIA_HEADER_SIZE_V2})"
            ),
            Self::InvalidPageSize(p) => write!(f, "invalid page size: {p}"),
            Self::InvalidRecoveryDtboOffset { got, expected } => write!(
                f,
                "invalid recovery_dtbo_offset: 0x{got:x} (expected 0x{expected:x})"
            ),
            Self::ImageTooLarge { len, max } => {
                write!(f, "boot image too large: {len} bytes (max {max})")
            }
            Self::CmdlineTooLong { len, max } => {
                write!(f, "cmdline too long: {len} bytes (max {max})")
            }
            Self::ExtraCmdlineTooLong { len, max } => {
                write!(f, "extra cmdline too long: {len} bytes (max {max})")
            }
            Self::NameTooLong { len, max } => write!(f, "name too long: {len} bytes (max {max})"),
            Self::SectionOverflow => write!(f, "section offset or size overflow"),
        }
    }
}

impl std::error::Error for BootImgError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootHeader {
    pub kernel_size: u32,
    pub kernel_addr: u32,
    pub ramdisk_size: u32,
    pub ramdisk_addr: u32,
    pub second_size: u32,
    pub second_addr: u32,
    pub tags_addr: u32,
    pub page_size: u32,
    pub header_version: u32,
    pub os_version: u32,
    pub name: String,
    pub cmdline: String,
    pub id: [u8; BOOT_ID_SIZE],
    pub extra_cmdline: String,
    pub recovery_dtbo_size: u32,
    pub recovery_dtbo_offset: u64,
    pub header_size: u32,
    pub dtb_size: u32,
    pub dtb_addr: u64,
}

impl BootHeader {
    pub fn begonia_default() -> Self {
        Self {
            kernel_size: 0,
            kernel_addr: BEGONIA_KERNEL_ADDR,
            ramdisk_size: 0,
            ramdisk_addr: BEGONIA_RAMDISK_ADDR,
            second_size: 0,
            second_addr: 0,
            tags_addr: BEGONIA_TAGS_ADDR,
            page_size: BEGONIA_PAGE_SIZE,
            header_version: BEGONIA_HEADER_VERSION,
            os_version: BEGONIA_OS_VERSION,
            name: String::new(),
            cmdline: String::new(),
            id: [0u8; BOOT_ID_SIZE],
            extra_cmdline: String::new(),
            recovery_dtbo_size: 0,
            recovery_dtbo_offset: 0,
            header_size: BEGONIA_HEADER_SIZE_V2,
            dtb_size: 0,
            dtb_addr: BEGONIA_DTB_ADDR,
        }
    }

    pub fn os_version_tuple(&self) -> (u32, u32, u32) {
        let major = (self.os_version >> 25) & 0x7f;
        let minor = (self.os_version >> 18) & 0x7f;
        let patch = (self.os_version >> 11) & 0x7f;
        (major, minor, patch)
    }

    pub fn os_patch_level(&self) -> (u32, u32) {
        let year = 2000 + ((self.os_version >> 4) & 0x7f);
        let month = self.os_version & 0x0f;
        (year, month)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootImage {
    pub header: BootHeader,
    pub kernel: Vec<u8>,
    pub ramdisk: Vec<u8>,
    pub second: Vec<u8>,
    pub recovery_dtbo: Vec<u8>,
    pub dtb: Vec<u8>,
}

impl BootImage {
    pub fn new(
        header: BootHeader,
        kernel: Vec<u8>,
        ramdisk: Vec<u8>,
        second: Vec<u8>,
        recovery_dtbo: Vec<u8>,
        dtb: Vec<u8>,
    ) -> Self {
        Self {
            header,
            kernel,
            ramdisk,
            second,
            recovery_dtbo,
            dtb,
        }
    }

    pub fn compute_id(&self) -> [u8; BOOT_ID_SIZE] {
        let mut hasher = Sha1::new();
        for part in [
            self.kernel.as_slice(),
            self.ramdisk.as_slice(),
            self.second.as_slice(),
            self.recovery_dtbo.as_slice(),
            self.dtb.as_slice(),
        ] {
            hasher.update(part);
            let len = u32::try_from(part.len()).expect("bootimg section exceeds u32::MAX");
            hasher.update(len.to_le_bytes());
        }
        let digest = hasher.finalize();
        let mut id = [0u8; BOOT_ID_SIZE];
        id[..20].copy_from_slice(&digest);
        id
    }

    pub fn verify_id(&self) -> bool {
        self.header.id == self.compute_id()
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, BootImgError> {
        if bytes.len() > BEGONIA_BOOT_PARTITION_SIZE {
            return Err(BootImgError::ImageTooLarge {
                len: bytes.len(),
                max: BEGONIA_BOOT_PARTITION_SIZE,
            });
        }
        if bytes.len() < BEGONIA_HEADER_SIZE_V2 as usize {
            return Err(BootImgError::Truncated);
        }
        if &bytes[..8] != BOOT_MAGIC {
            return Err(BootImgError::BadMagic);
        }

        let kernel_size = read_u32_le(bytes, 8)?;
        let kernel_addr = read_u32_le(bytes, 12)?;
        let ramdisk_size = read_u32_le(bytes, 16)?;
        let ramdisk_addr = read_u32_le(bytes, 20)?;
        let second_size = read_u32_le(bytes, 24)?;
        let second_addr = read_u32_le(bytes, 28)?;
        let tags_addr = read_u32_le(bytes, 32)?;
        let page_size = read_u32_le(bytes, 36)?;
        let header_version = read_u32_le(bytes, 40)?;
        let os_version = read_u32_le(bytes, 44)?;

        if page_size == 0 || !page_size.is_power_of_two() || page_size < BEGONIA_HEADER_SIZE_V2 {
            return Err(BootImgError::InvalidPageSize(page_size));
        }
        if header_version != 2 {
            return Err(BootImgError::UnsupportedVersion(header_version));
        }
        if bytes.len() < page_size as usize {
            return Err(BootImgError::Truncated);
        }

        let name = read_cstr(&bytes[48..48 + BOOT_NAME_SIZE]);
        let cmdline = read_cstr(&bytes[64..64 + BOOT_ARGS_SIZE]);
        let mut id = [0u8; BOOT_ID_SIZE];
        id.copy_from_slice(&bytes[576..576 + BOOT_ID_SIZE]);
        let extra_cmdline = read_cstr(&bytes[608..608 + BOOT_EXTRA_ARGS_SIZE]);

        let recovery_dtbo_size = read_u32_le(bytes, 1632)?;
        let recovery_dtbo_offset = read_u64_le(bytes, 1636)?;
        let header_size = read_u32_le(bytes, 1644)?;
        let dtb_size = read_u32_le(bytes, 1648)?;
        let dtb_addr = read_u64_le(bytes, 1652)?;

        if header_size != BEGONIA_HEADER_SIZE_V2 {
            return Err(BootImgError::InvalidHeaderSize(header_size));
        }

        let p = page_size as usize;
        let off_kernel = p;
        let off_ramdisk = off_kernel
            .checked_add(page_align(kernel_size as usize, p)?)
            .ok_or(BootImgError::SectionOverflow)?;
        let off_second = off_ramdisk
            .checked_add(page_align(ramdisk_size as usize, p)?)
            .ok_or(BootImgError::SectionOverflow)?;
        let off_rec_dtbo = off_second
            .checked_add(page_align(second_size as usize, p)?)
            .ok_or(BootImgError::SectionOverflow)?;
        let expected_rec_dtbo_offset = if recovery_dtbo_size == 0 {
            0u64
        } else {
            off_rec_dtbo as u64
        };
        if recovery_dtbo_offset != expected_rec_dtbo_offset {
            return Err(BootImgError::InvalidRecoveryDtboOffset {
                got: recovery_dtbo_offset,
                expected: expected_rec_dtbo_offset,
            });
        }
        let off_dtb = off_rec_dtbo
            .checked_add(page_align(recovery_dtbo_size as usize, p)?)
            .ok_or(BootImgError::SectionOverflow)?;

        let kernel = read_section(bytes, off_kernel, kernel_size as usize)?;
        let ramdisk = read_section(bytes, off_ramdisk, ramdisk_size as usize)?;
        let second = read_section(bytes, off_second, second_size as usize)?;
        let recovery_dtbo = read_section(bytes, off_rec_dtbo, recovery_dtbo_size as usize)?;
        let dtb = read_section(bytes, off_dtb, dtb_size as usize)?;

        let header = BootHeader {
            kernel_size,
            kernel_addr,
            ramdisk_size,
            ramdisk_addr,
            second_size,
            second_addr,
            tags_addr,
            page_size,
            header_version,
            os_version,
            name,
            cmdline,
            id,
            extra_cmdline,
            recovery_dtbo_size,
            recovery_dtbo_offset,
            header_size,
            dtb_size,
            dtb_addr,
        };

        Ok(Self {
            header,
            kernel,
            ramdisk,
            second,
            recovery_dtbo,
            dtb,
        })
    }

    pub fn pack(&self) -> Result<Vec<u8>, BootImgError> {
        let h = &self.header;
        if h.header_version != 2 {
            return Err(BootImgError::UnsupportedVersion(h.header_version));
        }
        if h.header_size != BEGONIA_HEADER_SIZE_V2 {
            return Err(BootImgError::InvalidHeaderSize(h.header_size));
        }
        if h.page_size == 0 || !h.page_size.is_power_of_two() || h.page_size < BEGONIA_HEADER_SIZE_V2
        {
            return Err(BootImgError::InvalidPageSize(h.page_size));
        }
        if h.name.len() >= BOOT_NAME_SIZE {
            return Err(BootImgError::NameTooLong {
                len: h.name.len(),
                max: BOOT_NAME_SIZE - 1,
            });
        }
        if h.cmdline.len() >= BOOT_ARGS_SIZE {
            return Err(BootImgError::CmdlineTooLong {
                len: h.cmdline.len(),
                max: BOOT_ARGS_SIZE - 1,
            });
        }
        if h.extra_cmdline.len() >= BOOT_EXTRA_ARGS_SIZE {
            return Err(BootImgError::ExtraCmdlineTooLong {
                len: h.extra_cmdline.len(),
                max: BOOT_EXTRA_ARGS_SIZE - 1,
            });
        }

        let p = h.page_size as usize;
        let kernel_len = u32::try_from(self.kernel.len()).map_err(|_| BootImgError::SectionOverflow)?;
        let ramdisk_len =
            u32::try_from(self.ramdisk.len()).map_err(|_| BootImgError::SectionOverflow)?;
        let second_len = u32::try_from(self.second.len()).map_err(|_| BootImgError::SectionOverflow)?;
        let rec_dtbo_len =
            u32::try_from(self.recovery_dtbo.len()).map_err(|_| BootImgError::SectionOverflow)?;
        let dtb_len = u32::try_from(self.dtb.len()).map_err(|_| BootImgError::SectionOverflow)?;

        let rec_dtbo_offset = if self.recovery_dtbo.is_empty() {
            0u64
        } else {
            let off = p
                .checked_add(page_align(self.kernel.len(), p)?)
                .and_then(|v| v.checked_add(page_align(self.ramdisk.len(), p).ok()?))
                .and_then(|v| v.checked_add(page_align(self.second.len(), p).ok()?))
                .ok_or(BootImgError::SectionOverflow)?;
            off as u64
        };

        let total_len = p
            .checked_add(page_align(self.kernel.len(), p)?)
            .and_then(|v| v.checked_add(page_align(self.ramdisk.len(), p).ok()?))
            .and_then(|v| v.checked_add(page_align(self.second.len(), p).ok()?))
            .and_then(|v| v.checked_add(page_align(self.recovery_dtbo.len(), p).ok()?))
            .and_then(|v| v.checked_add(page_align(self.dtb.len(), p).ok()?))
            .ok_or(BootImgError::SectionOverflow)?;
        if total_len > BEGONIA_BOOT_PARTITION_SIZE {
            return Err(BootImgError::ImageTooLarge {
                len: total_len,
                max: BEGONIA_BOOT_PARTITION_SIZE,
            });
        }

        let id = self.compute_id();
        let mut out = vec![0u8; p];
        out[..8].copy_from_slice(BOOT_MAGIC);
        out[8..12].copy_from_slice(&kernel_len.to_le_bytes());
        out[12..16].copy_from_slice(&h.kernel_addr.to_le_bytes());
        out[16..20].copy_from_slice(&ramdisk_len.to_le_bytes());
        out[20..24].copy_from_slice(&h.ramdisk_addr.to_le_bytes());
        out[24..28].copy_from_slice(&second_len.to_le_bytes());
        out[28..32].copy_from_slice(&h.second_addr.to_le_bytes());
        out[32..36].copy_from_slice(&h.tags_addr.to_le_bytes());
        out[36..40].copy_from_slice(&h.page_size.to_le_bytes());
        out[40..44].copy_from_slice(&h.header_version.to_le_bytes());
        out[44..48].copy_from_slice(&h.os_version.to_le_bytes());
        out[48..48 + h.name.len()].copy_from_slice(h.name.as_bytes());
        out[64..64 + h.cmdline.len()].copy_from_slice(h.cmdline.as_bytes());
        out[576..576 + BOOT_ID_SIZE].copy_from_slice(&id);
        out[608..608 + h.extra_cmdline.len()].copy_from_slice(h.extra_cmdline.as_bytes());
        out[1632..1636].copy_from_slice(&rec_dtbo_len.to_le_bytes());
        out[1636..1644].copy_from_slice(&rec_dtbo_offset.to_le_bytes());
        out[1644..1648].copy_from_slice(&BEGONIA_HEADER_SIZE_V2.to_le_bytes());
        out[1648..1652].copy_from_slice(&dtb_len.to_le_bytes());
        out[1652..1660].copy_from_slice(&h.dtb_addr.to_le_bytes());

        for part in [
            self.kernel.as_slice(),
            self.ramdisk.as_slice(),
            self.second.as_slice(),
            self.recovery_dtbo.as_slice(),
            self.dtb.as_slice(),
        ] {
            if !part.is_empty() {
                out.extend_from_slice(part);
                let aligned = page_align(part.len(), p)?;
                out.resize(out.len() + (aligned - part.len()), 0);
            }
        }

        Ok(out)
    }
}

pub fn sanitize_cmdline(stock: &str) -> String {
    stock
        .split_whitespace()
        .filter(|tok| !tok.starts_with("slub_debug=") && !tok.starts_with("page_owner="))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Wraps a raw Flattened Device Tree (`0xd00dfeed`) in a single-entry Android DT table
/// (`0xd7b7ab1e`) as required by begonia's LK bootloader. Already-wrapped tables and
/// non-FDT payloads are returned unchanged.
pub fn ensure_dt_table(dtb: &[u8], page_size: u32) -> Result<Vec<u8>, BootImgError> {
    if dtb.len() < 4 || dtb[..4] == DT_TABLE_MAGIC || dtb[..4] != FDT_MAGIC {
        return Ok(dtb.to_vec());
    }
    let dt_size = u32::try_from(dtb.len()).map_err(|_| BootImgError::SectionOverflow)?;
    let dt_offset = DT_TABLE_HEADER_SIZE
        .checked_add(DT_TABLE_ENTRY_SIZE)
        .ok_or(BootImgError::SectionOverflow)?;
    let total_size = dt_offset
        .checked_add(dt_size)
        .ok_or(BootImgError::SectionOverflow)?;

    let mut out = Vec::with_capacity(total_size as usize);
    // struct dt_table_header (big-endian, 32 bytes)
    out.extend_from_slice(&DT_TABLE_MAGIC);
    out.extend_from_slice(&total_size.to_be_bytes());
    out.extend_from_slice(&DT_TABLE_HEADER_SIZE.to_be_bytes());
    out.extend_from_slice(&DT_TABLE_ENTRY_SIZE.to_be_bytes());
    out.extend_from_slice(&1u32.to_be_bytes()); // dt_entry_count
    out.extend_from_slice(&DT_TABLE_HEADER_SIZE.to_be_bytes()); // dt_entries_offset
    out.extend_from_slice(&page_size.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // version
    // struct dt_table_entry (big-endian, 32 bytes)
    out.extend_from_slice(&dt_size.to_be_bytes());
    out.extend_from_slice(&dt_offset.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // id
    out.extend_from_slice(&0u32.to_be_bytes()); // rev
    out.extend_from_slice(&[0u8; 16]); // custom[4]
    out.extend_from_slice(dtb);
    Ok(out)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

fn page_align(size: usize, page_size: usize) -> Result<usize, BootImgError> {
    if size == 0 {
        return Ok(0);
    }
    size.checked_add(page_size - 1)
        .map(|v| (v / page_size) * page_size)
        .ok_or(BootImgError::SectionOverflow)
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, BootImgError> {
    let end = offset.checked_add(4).ok_or(BootImgError::Truncated)?;
    let slice = bytes.get(offset..end).ok_or(BootImgError::Truncated)?;
    Ok(u32::from_le_bytes(slice.try_into().unwrap()))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Result<u64, BootImgError> {
    let end = offset.checked_add(8).ok_or(BootImgError::Truncated)?;
    let slice = bytes.get(offset..end).ok_or(BootImgError::Truncated)?;
    Ok(u64::from_le_bytes(slice.try_into().unwrap()))
}

fn read_section(bytes: &[u8], offset: usize, size: usize) -> Result<Vec<u8>, BootImgError> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let end = offset.checked_add(size).ok_or(BootImgError::SectionOverflow)?;
    let slice = bytes.get(offset..end).ok_or(BootImgError::Truncated)?;
    Ok(slice.to_vec())
}

fn read_cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}
