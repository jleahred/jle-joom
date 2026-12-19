use std::collections::BTreeMap;

/// Snapshot of system RAM and swap in KiB (matching `/proc/meminfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemorySnapshot {
    pub mem_total_kib: u64,
    pub mem_available_kib: u64,
    pub mem_free_kib: u64,
    pub swap_total_kib: u64,
    pub swap_free_kib: u64,
    pub swappiness: Option<u32>,
}

impl MemorySnapshot {
    pub fn mem_available_pct(&self) -> f64 {
        if self.mem_total_kib == 0 {
            return 0.0;
        }
        (self.mem_available_kib as f64 / self.mem_total_kib as f64) * 100.0
    }

    pub fn mem_used_kib(&self) -> u64 {
        self.mem_total_kib.saturating_sub(self.mem_available_kib)
    }

    pub fn swap_used_kib(&self) -> u64 {
        self.swap_total_kib.saturating_sub(self.swap_free_kib)
    }

    pub fn swap_free_pct(&self) -> f64 {
        if self.swap_total_kib == 0 {
            return 100.0;
        }
        (self.swap_free_kib as f64 / self.swap_total_kib as f64) * 100.0
    }
}

/// One PSI pressure line (`some` or `full`) from `/proc/pressure/memory`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PsiWindow {
    pub avg10: f64,
    pub avg60: f64,
    pub avg300: f64,
    pub total_us: u64,
}

/// Memory Pressure Stall Information (`/proc/pressure/memory`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PsiSnapshot {
    pub some: PsiWindow,
    pub full: PsiWindow,
}

/// Lightweight information about a running process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: i32,
    pub pgid: i32,
    pub uid: u32,
    pub comm: String,
    pub cmdline: String,
    pub rss_kib: u64,
}

/// Processes grouped by executable name (`comm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessFamily {
    pub name: String,
    pub count: usize,
    pub total_rss_kib: u64,
    pub max_rss_kib: u64,
    pub pids: Vec<i32>,
    pub pgids: Vec<i32>,
}

/// Aggregate processes into families ordered by total RSS descending.
pub fn group_by_family(processes: &[ProcessInfo]) -> Vec<ProcessFamily> {
    let mut map: BTreeMap<String, ProcessFamily> = BTreeMap::new();
    for p in processes {
        let entry = map.entry(p.comm.clone()).or_insert_with(|| ProcessFamily {
            name: p.comm.clone(),
            count: 0,
            total_rss_kib: 0,
            max_rss_kib: 0,
            pids: Vec::new(),
            pgids: Vec::new(),
        });
        entry.count += 1;
        entry.total_rss_kib += p.rss_kib;
        if p.rss_kib > entry.max_rss_kib {
            entry.max_rss_kib = p.rss_kib;
        }
        entry.pids.push(p.pid);
        if p.pgid > 0 && !entry.pgids.contains(&p.pgid) {
            entry.pgids.push(p.pgid);
        }
    }
    let mut families: Vec<ProcessFamily> = map.into_values().collect();
    families.sort_by(|a, b| {
        b.total_rss_kib
            .cmp(&a.total_rss_kib)
            .then_with(|| b.count.cmp(&a.count))
    });
    families
}

/// Format KiB as a human-readable string (`MiB` / `GiB`).
pub fn fmt_kib(kib: u64) -> String {
    let mib = kib as f64 / 1024.0;
    if mib >= 1024.0 {
        format!("{:.2} GiB", mib / 1024.0)
    } else if mib >= 1.0 {
        format!("{:.0} MiB", mib)
    } else {
        format!("{kib} KiB")
    }
}
