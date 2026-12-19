use std::fs;
use std::path::Path;

use crate::domain::health::{SwapDevice, ZramReport, ZswapReport};

pub fn inspect_zram(swaps: &[SwapDevice]) -> ZramReport {
    let available = Path::new("/sys/module/zram").exists()
        || Path::new("/dev/zram0").exists()
        || swaps.iter().any(|s| s.path.contains("zram"));

    let mut active_devices = 0_usize;
    let mut total_disksize_kib = 0_u64;

    if let Ok(entries) = fs::read_dir("/sys/block") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with("zram") {
                continue;
            }
            let disksize_bytes = fs::read_to_string(entry.path().join("disksize"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            if disksize_bytes > 0 {
                active_devices += 1;
                total_disksize_kib += disksize_bytes / 1024;
            }
        }
    }

    let generator_installed = Path::new("/usr/lib/systemd/system-generators/zram-generator")
        .exists()
        || Path::new("/lib/systemd/system-generators/zram-generator").exists()
        || Path::new("/etc/systemd/zram-generator.conf").exists();

    ZramReport {
        available,
        active_devices,
        total_disksize_kib,
        generator_installed,
    }
}

pub fn inspect_zswap() -> ZswapReport {
    let base = Path::new("/sys/module/zswap/parameters");
    let enabled = fs::read_to_string(base.join("enabled"))
        .map(|s| matches!(s.trim(), "Y" | "y" | "1"))
        .unwrap_or(false);
    let compressor = fs::read_to_string(base.join("compressor"))
        .ok()
        .map(|s| s.trim().to_string());
    let zpool = fs::read_to_string(base.join("zpool"))
        .ok()
        .map(|s| s.trim().to_string());

    ZswapReport {
        enabled,
        compressor,
        zpool,
    }
}
