use serde::{Deserialize, Serialize};

use crate::domain::memory::{MemorySnapshot, ProcessFamily, ProcessInfo, PsiSnapshot, group_by_family};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalKind {
    Term,
    Kill,
}

impl SignalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SignalKind::Term => "SIGTERM",
            SignalKind::Kill => "SIGKILL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillReason {
    LowMemory { avail_pct_x10: u32 },
    HighPsi { some_avg10_x10: u32 },
    ProcessStorm { family: String, count: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KillAction {
    pub signal: SignalKind,
    pub family: String,
    pub pgids: Vec<i32>,
    pub pids: Vec<i32>,
    pub total_rss_kib: u64,
    pub reason: KillReason,
}

fn default_true() -> bool {
    true
}

fn default_warn_family_rss_mib() -> u64 {
    4096
}

fn default_warn_family_growth_pct() -> f64 {
    20.0
}

fn default_warn_disk_free_gib() -> f64 {
    10.0
}

fn default_warn_disk_paths() -> Vec<String> {
    vec!["/".into(), "/home".into()]
}

fn default_soft_avoid_max_rss_mib() -> u64 {
    2048
}

fn default_soft_avoid_names() -> Vec<String> {
    vec![
        "Xorg",
        "Xorg.bin",
        "X",
        "Xwayland",
        "i3",
        "i3bar",
        "x0vncserver",
        "plasmashell",
        "kwin_wayland",
        "kwin_x11",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

/// Configurable policy for `joom-daemon`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub poll_interval_ms: u64,
    pub grace_period_ms: u64,
    pub mem_term_pct: f64,
    pub mem_kill_pct: f64,
    pub psi_some_term_avg10: f64,
    pub storm_process_count: usize,
    pub storm_min_total_rss_mib: u64,
    pub prefer_names: Vec<String>,
    pub avoid_names: Vec<String>,
    #[serde(default = "default_soft_avoid_names")]
    pub soft_avoid_names: Vec<String>,
    #[serde(default = "default_soft_avoid_max_rss_mib")]
    pub soft_avoid_max_rss_mib: u64,
    #[serde(default = "default_true")]
    pub enable_notifications: bool,
    #[serde(default = "default_warn_family_rss_mib")]
    pub warn_family_rss_mib: u64,
    #[serde(default = "default_warn_family_growth_pct")]
    pub warn_family_growth_pct: f64,
    #[serde(default = "default_warn_disk_free_gib")]
    pub warn_disk_free_gib: f64,
    #[serde(default = "default_warn_disk_paths")]
    pub warn_disk_paths: Vec<String>,
    pub kill_whole_family_on_storm: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            poll_interval_ms: 500,
            grace_period_ms: 2_000,
            mem_term_pct: 18.0,
            mem_kill_pct: 9.0,
            psi_some_term_avg10: 20.0,
            storm_process_count: 40,
            storm_min_total_rss_mib: 512,
            prefer_names: vec![
                "cc1",
                "cc1plus",
                "lto1",
                "gcc",
                "clang",
                "clang++",
                "ld",
                "ld.lld",
                "ld.mold",
                "make",
                "gmake",
                "ninja",
                "cargo",
                "rustc",
                "git",
                "code",
                "firefox",
                "chrome",
                "chromium",
                "agy",
                "antigravity",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            avoid_names: vec![
                "systemd",
                "systemd-journal",
                "systemd-logind",
                "systemd-udevd",
                "init",
                "xdm",
                "sddm",
                "sddm-helper",
                "kdm",
                "gdm",
                "lightdm",
                "dbus-broker",
                "dbus-broker-lau",
                "dbus-daemon",
                "NetworkManager",
                "firewalld",
                "polkitd",
                "rsyslogd",
                "auditd",
                "sshd",
                "sshd-session",
                "ssh",
                "yast",
                "yast2",
                "y2controlcenter",
                "zypper",
                "rpm",
                "dnf",
                "apt",
                "apt-get",
                "dpkg",
                "pacman",
                "earlyoom",
                "joom-daemon",
                "joom",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            soft_avoid_names: default_soft_avoid_names(),
            soft_avoid_max_rss_mib: default_soft_avoid_max_rss_mib(),
            enable_notifications: true,
            warn_family_rss_mib: default_warn_family_rss_mib(),
            warn_family_growth_pct: default_warn_family_growth_pct(),
            warn_disk_free_gib: default_warn_disk_free_gib(),
            warn_disk_paths: default_warn_disk_paths(),
            kill_whole_family_on_storm: true,
        }
    }
}

impl Policy {
    pub fn is_avoided(&self, name: &str) -> bool {
        self.avoid_names.iter().any(|a| a == name)
    }

    pub fn is_soft_avoided(&self, name: &str) -> bool {
        self.soft_avoid_names.iter().any(|a| a == name)
    }

    pub fn is_family_protected(&self, name: &str, total_rss_kib: u64) -> bool {
        if self.is_avoided(name) {
            return true;
        }
        if self.is_soft_avoided(name) && total_rss_kib < self.soft_avoid_max_rss_mib * 1024 {
            return true;
        }
        false
    }

    pub fn is_preferred(&self, name: &str) -> bool {
        self.prefer_names.iter().any(|p| p == name)
    }
}

/// Decide what kill actions (if any) should be taken for the current snapshot.
pub fn evaluate_pressure(
    policy: &Policy,
    memory: &MemorySnapshot,
    psi: Option<&PsiSnapshot>,
    processes: &[ProcessInfo],
    self_pid: i32,
) -> Vec<KillAction> {
    let avail_pct = memory.mem_available_pct();
    let psi_some = psi.map(|p| p.some.avg10).unwrap_or(0.0);

    let low_mem_kill = avail_pct <= policy.mem_kill_pct;
    let low_mem_term = avail_pct <= policy.mem_term_pct;
    let high_psi = psi_some >= policy.psi_some_term_avg10;

    let families: Vec<ProcessFamily> = group_by_family(processes)
        .into_iter()
        .filter(|f| !policy.is_family_protected(&f.name, f.total_rss_kib))
        .filter(|f| f.pids.iter().any(|&pid| pid > 1 && pid != self_pid))
        .collect();

    if families.is_empty() {
        return Vec::new();
    }

    // 1. Storm check: lots of instances of a preferred family consuming meaningful RAM
    //    (even before RAM drops below mem_term_pct if pressure is rising or RAM is tight).
    let mut actions = Vec::new();
    if policy.kill_whole_family_on_storm && (low_mem_term || high_psi || avail_pct <= 35.0) {
        for fam in &families {
            if policy.is_preferred(&fam.name)
                && fam.count >= policy.storm_process_count
                && fam.total_rss_kib >= policy.storm_min_total_rss_mib * 1024
            {
                let signal = if low_mem_kill {
                    SignalKind::Kill
                } else {
                    SignalKind::Term
                };
                actions.push(KillAction {
                    signal,
                    family: fam.name.clone(),
                    pgids: fam.pgids.clone(),
                    pids: fam
                        .pids
                        .iter()
                        .copied()
                        .filter(|&p| p > 1 && p != self_pid)
                        .collect(),
                    total_rss_kib: fam.total_rss_kib,
                    reason: KillReason::ProcessStorm {
                        family: fam.name.clone(),
                        count: fam.count,
                    },
                });
            }
        }
        if !actions.is_empty() {
            return actions;
        }
    }

    // 2. Low memory or high PSI: pick largest preferred family first, else largest allowed family.
    if !low_mem_term && !high_psi {
        return Vec::new();
    }

    let target = families
        .iter()
        .find(|f| policy.is_preferred(&f.name) && f.total_rss_kib > 0)
        .or_else(|| families.first());

    if let Some(fam) = target {
        let largest_proc = processes
            .iter()
            .filter(|p| p.comm == fam.name && p.pid > 1 && p.pid != self_pid)
            .max_by_key(|p| p.rss_kib);

        if let Some(proc) = largest_proc {
            let signal = if low_mem_kill {
                SignalKind::Kill
            } else {
                SignalKind::Term
            };
            let reason = if low_mem_term {
                KillReason::LowMemory {
                    avail_pct_x10: (avail_pct * 10.0) as u32,
                }
            } else {
                KillReason::HighPsi {
                    some_avg10_x10: (psi_some * 10.0) as u32,
                }
            };
            actions.push(KillAction {
                signal,
                family: fam.name.clone(),
                // Target only this single PID so sibling processes (e.g. another `agy`
                // instance) or others sharing the same PGID are spared.
                pgids: Vec::new(),
                pids: vec![proc.pid],
                total_rss_kib: proc.rss_kib,
                reason,
            });
        }
    }

    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_entry(pid: i32, pgid: i32, comm: &str, rss_mib: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            pgid,
            uid: 1000,
            comm: comm.into(),
            cmdline: comm.into(),
            rss_kib: rss_mib * 1024,
        }
    }

    #[test]
    fn detects_git_storm_and_kills_whole_family() {
        let policy = Policy::default();
        let mem = MemorySnapshot {
            mem_total_kib: 16 * 1024 * 1024,
            mem_available_kib: 4 * 1024 * 1024, // 25%
            ..Default::default()
        };
        let mut procs = vec![proc_entry(10, 10, "sshd", 50)];
        for i in 0..45 {
            procs.push(proc_entry(1000 + i, 500, "git", 20)); // 45 * 20 = 900 MiB
        }

        let actions = evaluate_pressure(&policy, &mem, None, &procs, 9999);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].family, "git");
        assert_eq!(actions[0].signal, SignalKind::Term);
        assert_eq!(actions[0].pids.len(), 45);
    }

    #[test]
    fn never_targets_avoided_processes() {
        let policy = Policy::default();
        let mem = MemorySnapshot {
            mem_total_kib: 16 * 1024 * 1024,
            mem_available_kib: 512 * 1024, // 3.1%
            ..Default::default()
        };
        let procs = vec![
            proc_entry(10, 10, "sshd", 8000),
            proc_entry(20, 20, "systemd", 4000),
            proc_entry(30, 30, "joom-daemon", 10),
        ];

        let actions = evaluate_pressure(&policy, &mem, None, &procs, 30);
        assert!(actions.is_empty());
    }

    #[test]
    fn prefers_preferred_family_over_other_large_process() {
        let policy = Policy::default();
        let mem = MemorySnapshot {
            mem_total_kib: 16 * 1024 * 1024,
            mem_available_kib: 1 * 1024 * 1024, // 6.25% -> SIGKILL
            ..Default::default()
        };
        let procs = vec![
            proc_entry(100, 100, "zed-editor", 4000),
            proc_entry(200, 200, "cc1plus", 1200),
        ];

        let actions = evaluate_pressure(&policy, &mem, None, &procs, 9999);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].family, "cc1plus");
        assert_eq!(actions[0].signal, SignalKind::Kill);
    }

    #[test]
    fn soft_avoid_protects_below_cap_and_allows_above_cap() {
        let policy = Policy::default();
        let mem = MemorySnapshot {
            mem_total_kib: 16 * 1024 * 1024,
            mem_available_kib: 1 * 1024 * 1024,
            ..Default::default()
        };

        let small_x = vec![proc_entry(50, 50, "Xorg.bin", 300)];
        assert!(evaluate_pressure(&policy, &mem, None, &small_x, 9999).is_empty());

        let leaking_x = vec![proc_entry(50, 50, "Xorg.bin", 2500)];
        let actions = evaluate_pressure(&policy, &mem, None, &leaking_x, 9999);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].family, "Xorg.bin");
    }

    #[test]
    fn pressure_targets_only_largest_pid_in_family() {
        let policy = Policy::default();
        let mem = MemorySnapshot {
            mem_total_kib: 16 * 1024 * 1024,
            mem_available_kib: 8 * 1024 * 1024, // 50% (not low memory)
            ..Default::default()
        };
        let psi = PsiSnapshot {
            some: crate::domain::memory::PsiWindow {
                avg10: 25.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let procs = vec![
            proc_entry(101, 101, "agy", 300),
            proc_entry(202, 202, "agy", 6000),
        ];

        let actions = evaluate_pressure(&policy, &mem, Some(&psi), &procs, 9999);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].family, "agy");
        assert_eq!(actions[0].pids, vec![202]);
        assert!(actions[0].pgids.is_empty());
        assert_eq!(actions[0].total_rss_kib, 6000 * 1024);
        assert_eq!(actions[0].signal, SignalKind::Term);
        assert_eq!(
            actions[0].reason,
            KillReason::HighPsi {
                some_avg10_x10: 250
            }
        );
    }
}
