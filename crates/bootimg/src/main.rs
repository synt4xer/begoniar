use bootimg::{
    ensure_dt_table, sanitize_cmdline, sha256_hex, BootHeader, BootImage,
    BEGONIA_BOOT_PARTITION_SIZE,
};
use std::env;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process;

fn main() {
    if let Err(err) = run() {
        eprintln!("bootimg: {err}");
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let cmd = args.next().ok_or_else(usage)?;

    match cmd.as_str() {
        "inspect" => {
            let path = args.next().ok_or_else(usage)?;
            let data = read_bounded(&path, BEGONIA_BOOT_PARTITION_SIZE as u64)?;
            let img = BootImage::parse(&data).map_err(|e| e.to_string())?;
            let h = &img.header;
            let (maj, min, pat) = h.os_version_tuple();
            let (yr, mo) = h.os_patch_level();
            let id_valid = img.verify_id();
            println!("file_size={}", data.len());
            println!("sha256={}", sha256_hex(&data));
            println!("header_version={}", h.header_version);
            println!("header_size={}", h.header_size);
            println!("page_size={}", h.page_size);
            println!("kernel_size={} kernel_addr=0x{:08x}", h.kernel_size, h.kernel_addr);
            println!(
                "ramdisk_size={} ramdisk_addr=0x{:08x}",
                h.ramdisk_size, h.ramdisk_addr
            );
            println!("second_size={} second_addr=0x{:08x}", h.second_size, h.second_addr);
            println!("tags_addr=0x{:08x}", h.tags_addr);
            println!("os_version=0x{:08x} ({maj}.{min}.{pat} patch {yr}-{mo:02})", h.os_version);
            println!("recovery_dtbo_size={} recovery_dtbo_offset=0x{:x}", h.recovery_dtbo_size, h.recovery_dtbo_offset);
            println!("dtb_size={} dtb_addr=0x{:016x}", h.dtb_size, h.dtb_addr);
            println!("cmdline={}", h.cmdline);
            println!("id_valid={id_valid}");
            if !id_valid {
                return Err("boot image ID verification failed".to_string());
            }
            Ok(())
        }
        "hash" => {
            let path = args.next().ok_or_else(usage)?;
            let data = read_bounded(&path, BEGONIA_BOOT_PARTITION_SIZE as u64)?;
            println!("{}", sha256_hex(&data));
            Ok(())
        }
        "unpack" => {
            let path = args.next().ok_or_else(usage)?;
            let mut out_dir = None;
            while let Some(flag) = args.next() {
                if flag == "--out" {
                    out_dir = Some(next_value(&mut args, &flag)?);
                } else {
                    return Err(usage());
                }
            }
            let out_dir = out_dir.ok_or_else(usage)?;
            let data = read_bounded(&path, BEGONIA_BOOT_PARTITION_SIZE as u64)?;
            let img = BootImage::parse(&data).map_err(|e| e.to_string())?;
            let out = Path::new(&out_dir);
            fs::create_dir_all(out).map_err(|e| format!("mkdir {out_dir}: {e}"))?;
            fs::write(out.join("kernel"), &img.kernel).map_err(|e| e.to_string())?;
            fs::write(out.join("ramdisk"), &img.ramdisk).map_err(|e| e.to_string())?;
            if !img.second.is_empty() {
                fs::write(out.join("second"), &img.second).map_err(|e| e.to_string())?;
            }
            if !img.recovery_dtbo.is_empty() {
                fs::write(out.join("recovery_dtbo"), &img.recovery_dtbo)
                    .map_err(|e| e.to_string())?;
            }
            if !img.dtb.is_empty() {
                fs::write(out.join("dtb"), &img.dtb).map_err(|e| e.to_string())?;
            }
            let meta = format!(
                "page_size={}\nkernel_addr=0x{:08x}\nramdisk_addr=0x{:08x}\ntags_addr=0x{:08x}\ndtb_addr=0x{:016x}\nos_version=0x{:08x}\ncmdline={}\n",
                img.header.page_size,
                img.header.kernel_addr,
                img.header.ramdisk_addr,
                img.header.tags_addr,
                img.header.dtb_addr,
                img.header.os_version,
                img.header.cmdline,
            );
            fs::write(out.join("header.txt"), meta).map_err(|e| e.to_string())?;
            Ok(())
        }
        "pack" => {
            let mut kernel = None;
            let mut ramdisk = None;
            let mut recovery_dtbo = None;
            let mut dtb = None;
            let mut out = None;
            let mut cmdline = String::from("bootopt=64S3,32N2,64N2 buildvariant=user");
            let mut sanitize = false;
            let mut os_version = None;

            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--sanitize-cmdline" => sanitize = true,
                    "--kernel" => kernel = Some(next_value(&mut args, &flag)?),
                    "--ramdisk" => ramdisk = Some(next_value(&mut args, &flag)?),
                    "--recovery-dtbo" => recovery_dtbo = Some(next_value(&mut args, &flag)?),
                    "--dtb" => dtb = Some(next_value(&mut args, &flag)?),
                    "--out" => out = Some(next_value(&mut args, &flag)?),
                    "--cmdline" => cmdline = next_value(&mut args, &flag)?,
                    "--os-version" => {
                        let val = next_value(&mut args, &flag)?;
                        let stripped = val.strip_prefix("0x").unwrap_or(&val);
                        os_version = Some(
                            u32::from_str_radix(stripped, 16)
                                .map_err(|e| format!("invalid --os-version: {e}"))?,
                        );
                    }
                    _ => return Err(usage()),
                }
            }

            let max = BEGONIA_BOOT_PARTITION_SIZE as u64;
            let kernel_bytes = read_bounded(&kernel.ok_or_else(usage)?, max)?;
            let ramdisk_bytes = read_bounded(&ramdisk.ok_or_else(usage)?, max)?;
            let recovery_dtbo_bytes = match recovery_dtbo {
                Some(path) => read_bounded(&path, max)?,
                None => Vec::new(),
            };
            let dtb_bytes = read_bounded(&dtb.ok_or_else(usage)?, max)?;
            let dtb_bytes = ensure_dt_table(&dtb_bytes, BootHeader::begonia_default().page_size)
                .map_err(|e| e.to_string())?;
            let out_path = out.ok_or_else(usage)?;

            let mut header = BootHeader::begonia_default();
            header.cmdline = if sanitize {
                sanitize_cmdline(&cmdline)
            } else {
                cmdline
            };
            if let Some(v) = os_version {
                header.os_version = v;
            }

            let img = BootImage::new(
                header,
                kernel_bytes,
                ramdisk_bytes,
                Vec::new(),
                recovery_dtbo_bytes,
                dtb_bytes,
            );
            let packed = img.pack().map_err(|e| e.to_string())?;
            fs::write(&out_path, &packed).map_err(|e| format!("write {out_path}: {e}"))?;
            println!("wrote {} bytes sha256={}", packed.len(), sha256_hex(&packed));
            Ok(())
        }
        _ => Err(usage()),
    }
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    let val = args
        .next()
        .ok_or_else(|| format!("missing value for {flag}"))?;
    if val.starts_with("--") {
        return Err(format!("missing value for {flag} (got flag {val})"));
    }
    Ok(val)
}

fn read_bounded(path: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("stat {path}: {e}"))?;
    if meta.len() > max_bytes {
        return Err(format!(
            "file {path} too large: {} bytes (max {max_bytes})",
            meta.len()
        ));
    }
    let file = fs::File::open(path).map_err(|e| format!("open {path}: {e}"))?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read {path}: {e}"))?;
    if buf.len() as u64 > max_bytes {
        return Err(format!("file {path} exceeded max size {max_bytes} bytes"));
    }
    Ok(buf)
}

fn usage() -> String {
    "usage:\n  bootimg inspect <boot.img>\n  bootimg hash <boot.img>\n  bootimg unpack <boot.img> --out <dir>\n  bootimg pack --kernel <p> --ramdisk <p> --dtb <p> --out <p> [--recovery-dtbo <p>] [--cmdline <s>] [--sanitize-cmdline] [--os-version <hex>]".to_string()
}
