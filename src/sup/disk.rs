use std::ffi::CString;
use std::mem::MaybeUninit;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUsage {
    pub path: String,
    pub fs_id: u64,
    pub total_bytes: u64,
    pub avail_bytes: u64,
}

impl DiskUsage {
    pub fn avail_gib(&self) -> f64 {
        self.avail_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    }

    pub fn total_gib(&self) -> f64 {
        self.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    }
}

/// Read available and total disk space for `paths`, deduplicated by filesystem ID.
pub fn inspect_paths(paths: &[String]) -> Vec<DiskUsage> {
    let mut out = Vec::new();
    let mut seen_fs: Vec<u64> = Vec::new();

    for path in paths {
        let Some(usage) = statvfs_path(path) else {
            continue;
        };
        if seen_fs.contains(&usage.fs_id) {
            continue;
        }
        seen_fs.push(usage.fs_id);
        out.push(usage);
    }
    out
}

fn statvfs_path(path: &str) -> Option<DiskUsage> {
    let c_path = CString::new(path).ok()?;
    let mut buf = MaybeUninit::<libc::statvfs>::uninit();
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), buf.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    let st = unsafe { buf.assume_init() };
    let block_size = st.f_frsize as u64;
    let total_bytes = (st.f_blocks as u64).saturating_mul(block_size);
    let avail_bytes = (st.f_bavail as u64).saturating_mul(block_size);
    let fs_id = st.f_fsid as u64;

    Some(DiskUsage {
        path: path.to_string(),
        fs_id,
        total_bytes,
        avail_bytes,
    })
}

/// Halving threshold evaluation:
/// - First alert when `avail_gib <= base_gib`.
/// - Re-alert each time free space drops to half of the previously crossed threshold
///   (`10 -> 5 -> 2.5 -> 1.25 ...`).
/// - Returns `Some(crossed_threshold_gib)` when a new alert should fire.
pub fn next_disk_alert_threshold(
    avail_gib: f64,
    base_gib: f64,
    last_threshold_gib: Option<f64>,
) -> Option<f64> {
    if base_gib <= 0.0 {
        return None;
    }
    let next_target = match last_threshold_gib {
        None => base_gib,
        Some(prev) => prev / 2.0,
    };
    if avail_gib > next_target || next_target < 0.05 {
        return None;
    }
    let mut crossed = next_target;
    while crossed / 2.0 >= 0.05 && avail_gib <= crossed / 2.0 {
        crossed /= 2.0;
    }
    Some(crossed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_thresholds_halve_on_each_drop() {
        assert_eq!(next_disk_alert_threshold(12.0, 10.0, None), None);
        assert_eq!(next_disk_alert_threshold(9.5, 10.0, None), Some(10.0));
        assert_eq!(next_disk_alert_threshold(6.0, 10.0, Some(10.0)), None);
        assert_eq!(next_disk_alert_threshold(4.9, 10.0, Some(10.0)), Some(5.0));
        assert_eq!(next_disk_alert_threshold(2.4, 10.0, Some(5.0)), Some(2.5));
        assert_eq!(next_disk_alert_threshold(1.0, 10.0, Some(10.0)), Some(1.25));
    }
}
