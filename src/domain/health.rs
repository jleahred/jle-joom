use crate::domain::memory::{MemorySnapshot, ProcessFamily, ProcessInfo, PsiSnapshot, fmt_kib};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Green,
    Orange,
    Red,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Green => "OK",
            Severity::Orange => "WARN",
            Severity::Red => "CRIT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheck {
    pub area: String,
    pub severity: Severity,
    pub summary: String,
    pub details: Option<String>,
    pub recommendation: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwapDevice {
    pub path: String,
    pub kind: String,
    pub size_kib: u64,
    pub used_kib: u64,
    pub priority: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ZramReport {
    pub available: bool,
    pub active_devices: usize,
    pub total_disksize_kib: u64,
    pub generator_installed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ZswapReport {
    pub enabled: bool,
    pub compressor: Option<String>,
    pub zpool: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EarlyOomReport {
    pub installed: bool,
    pub enabled: bool,
    pub active: Option<bool>,
    pub config_path: Option<String>,
    pub args: Option<String>,
    pub has_group_kill: bool,
    pub has_prefer: bool,
    pub has_avoid: bool,
    pub missing_avoid_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OomSource {
    EarlyOom,
    Kernel,
    JoomDaemon,
}

impl OomSource {
    pub fn label(self) -> &'static str {
        match self {
            OomSource::EarlyOom => "earlyoom",
            OomSource::Kernel => "kernel",
            OomSource::JoomDaemon => "joom-daemon",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OomEvent {
    pub source: OomSource,
    pub timestamp: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DaemonReport {
    pub service_active: Option<bool>,
    pub user_service_active: Option<bool>,
    pub pids: Vec<i32>,
    pub version: Option<String>,
    pub exe_path: Option<String>,
    pub exe_deleted: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct SystemReport {
    pub memory: MemorySnapshot,
    pub psi: Option<PsiSnapshot>,
    pub swaps: Vec<SwapDevice>,
    pub zram: ZramReport,
    pub zswap: ZswapReport,
    pub earlyoom: EarlyOomReport,
    pub daemon: DaemonReport,
    pub checks: Vec<HealthCheck>,
    pub families: Vec<ProcessFamily>,
    pub processes: Vec<ProcessInfo>,
    pub recent_events: Vec<OomEvent>,
}

/// Evaluate system health into Red / Orange / Green checks with actionable advice.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_health(
    memory: &MemorySnapshot,
    psi: Option<&PsiSnapshot>,
    swaps: &[SwapDevice],
    zram: &ZramReport,
    zswap: &ZswapReport,
    earlyoom: &EarlyOomReport,
    daemon: &DaemonReport,
    expected_version: &str,
) -> Vec<HealthCheck> {
    let mut checks = Vec::new();

    // 1. Available RAM
    let avail_pct = memory.mem_available_pct();
    let (mem_sev, mem_rec) = if avail_pct < 12.0 {
        (
            Severity::Red,
            Some("Close heavy processes (compilers, browsers, IDEs) immediately.".into()),
        )
    } else if avail_pct < 25.0 {
        (
            Severity::Orange,
            Some("Low RAM headroom; watch parallel builds and open tabs.".into()),
        )
    } else {
        (Severity::Green, None)
    };
    checks.push(HealthCheck {
        area: "Available RAM".into(),
        severity: mem_sev,
        summary: format!(
            "{} / {} ({:.1}%)",
            fmt_kib(memory.mem_available_kib),
            fmt_kib(memory.mem_total_kib),
            avail_pct
        ),
        details: None,
        recommendation: mem_rec,
    });

    // 2. PSI (Pressure Stall Information)
    match psi {
        Some(p) => {
            let (sev, rec) = if p.full.avg10 >= 10.0 || p.some.avg10 >= 25.0 {
                (
                    Severity::Red,
                    Some("Critical memory pressure: processes are stalled waiting for RAM.".into()),
                )
            } else if p.full.avg10 >= 1.0 || p.some.avg10 >= 5.0 {
                (
                    Severity::Orange,
                    Some("Moderate memory pressure; reduce build parallelism.".into()),
                )
            } else {
                (Severity::Green, None)
            };
            checks.push(HealthCheck {
                area: "PSI memory".into(),
                severity: sev,
                summary: format!(
                    "some avg10={:.2}% avg60={:.2}% | full avg10={:.2}%",
                    p.some.avg10, p.some.avg60, p.full.avg10
                ),
                details: None,
                recommendation: rec,
            });
        }
        None => {
            checks.push(HealthCheck {
                area: "PSI memory".into(),
                severity: Severity::Orange,
                summary: "Not available (/proc/pressure/memory)".into(),
                details: None,
                recommendation: Some(
                    "Enable PSI in the kernel (`psi=1`) to detect thrashing early.".into(),
                ),
            });
        }
    }

    // 3. Swap / zram / zswap
    let has_zram_swap = swaps.iter().any(|s| s.path.contains("zram"));
    let has_disk_swap = swaps.iter().any(|s| !s.path.contains("zram"));

    if has_zram_swap {
        checks.push(HealthCheck {
            area: "Swap / zram".into(),
            severity: Severity::Green,
            summary: format!(
                "zram active ({} dev., total swap {})",
                zram.active_devices,
                fmt_kib(memory.swap_total_kib)
            ),
            details: None,
            recommendation: None,
        });
    } else if zswap.enabled {
        let comp = zswap.compressor.as_deref().unwrap_or("?");
        checks.push(HealthCheck {
            area: "Swap / zswap".into(),
            severity: Severity::Green,
            summary: format!(
                "zswap active (compressor: {comp}, swap: {})",
                fmt_kib(memory.swap_total_kib)
            ),
            details: None,
            recommendation: None,
        });
    } else if has_disk_swap {
        checks.push(HealthCheck {
            area: "Swap / zram".into(),
            severity: Severity::Orange,
            summary: format!(
                "Disk swap only ({}), no zram or zswap",
                fmt_kib(memory.swap_total_kib)
            ),
            details: None,
            recommendation: Some(
                "Enable `zram` (compressed swap in RAM) or `zswap` (compressed cache) to avoid disk I/O freezes.".into(),
            ),
        });
    } else {
        checks.push(HealthCheck {
            area: "Swap / zram".into(),
            severity: Severity::Red,
            summary: "No swap or zram".into(),
            details: None,
            recommendation: Some(
                "Configure `zram` (`zram-generator` or `systemd-zram-setup`) for headroom during memory spikes.".into(),
            ),
        });
    }

    // 4. earlyoom
    let earlyoom_details = earlyoom.args.as_ref().map(|args| {
        let cfg = earlyoom
            .config_path
            .as_deref()
            .unwrap_or("unknown config");
        format!("{cfg}: {args}")
    });

    if !earlyoom.installed {
        checks.push(HealthCheck {
            area: "earlyoom".into(),
            severity: Severity::Orange,
            summary: "Not installed".into(),
            details: None,
            recommendation: Some(
                "Install `earlyoom` (or use `joom-daemon`) to kill processes before the kernel OOM killer triggers.".into(),
            ),
        });
    } else if earlyoom.active == Some(false) {
        checks.push(HealthCheck {
            area: "earlyoom".into(),
            severity: Severity::Red,
            summary: "Installed but stopped".into(),
            details: earlyoom_details,
            recommendation: Some("Start it with `sudo systemctl enable --now earlyoom`.".into()),
        });
    } else {
        let mut missing: Vec<String> = Vec::new();
        if !earlyoom.has_group_kill {
            missing.push("-g (kill whole process group)".into());
        }
        if !earlyoom.has_prefer {
            missing.push("--prefer (prioritize compilers/browsers/git/agy)".into());
        }
        if !earlyoom.has_avoid {
            missing.push("--avoid (protect systemd/sshd/desktop)".into());
        } else if !earlyoom.missing_avoid_names.is_empty() {
            missing.push(format!(
                "recommended in --avoid: {}",
                earlyoom.missing_avoid_names.join(", ")
            ));
        }

        if missing.is_empty() {
            let state = match earlyoom.active {
                Some(true) => "active",
                Some(false) => "stopped",
                None => "installed (runtime state unavailable)",
            };
            checks.push(HealthCheck {
                area: "earlyoom".into(),
                severity: Severity::Green,
                summary: format!("{state}, with -g, --prefer and --avoid"),
                details: earlyoom_details,
                recommendation: None,
            });
        } else {
            checks.push(HealthCheck {
                area: "earlyoom".into(),
                severity: Severity::Orange,
                summary: format!("Missing recommended flags: {}", missing.join(", ")),
                details: earlyoom_details,
                recommendation: Some(format!(
                    "Edit {} to add the missing options.",
                    earlyoom
                        .config_path
                        .as_deref()
                        .unwrap_or("/etc/sysconfig/earlyoom")
                )),
            });
        }
    }

    // 5. joom-daemon (system systemd vs user systemd vs manual + version check)
    let is_system_active = daemon.service_active == Some(true);
    let is_user_active = !is_system_active && daemon.user_service_active == Some(true);
    let is_running = is_system_active || is_user_active || !daemon.pids.is_empty();
    let mode_label = if is_system_active {
        "System service active (sudo / root)"
    } else if is_user_active {
        "User service active (systemd --user)"
    } else {
        "Running as manual process (not via systemd)"
    };

    let mut details_parts = Vec::new();
    if !daemon.pids.is_empty() {
        let list = daemon
            .pids
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        details_parts.push(format!("PID(s): {list}"));
    }
    if let Some(ver) = &daemon.version {
        details_parts.push(format!("version: {ver} (joom: {expected_version})"));
    }
    if let Some(exe) = &daemon.exe_path {
        details_parts.push(format!("bin: {exe}"));
    }
    let daemon_details = if details_parts.is_empty() {
        None
    } else {
        Some(details_parts.join(" | "))
    };

    if is_running {
        let version_mismatch = daemon
            .version
            .as_deref()
            .is_some_and(|v| v != expected_version);

        if daemon.exe_deleted {
            checks.push(HealthCheck {
                area: "joom-daemon".into(),
                severity: Severity::Orange,
                summary: format!("{mode_label}, but binary was replaced/deleted"),
                details: daemon_details,
                recommendation: Some(
                    "Restart `joom-daemon` (or run `sudo joom install`) to load the current version.".into(),
                ),
            });
        } else if version_mismatch {
            checks.push(HealthCheck {
                area: "joom-daemon".into(),
                severity: Severity::Red,
                summary: format!(
                    "{mode_label}, version mismatch ({} ≠ {expected_version})",
                    daemon.version.as_deref().unwrap_or("?")
                ),
                details: daemon_details,
                recommendation: Some(
                    "Update and restart `joom-daemon` with `make release && sudo joom install`.".into(),
                ),
            });
        } else if is_user_active {
            checks.push(HealthCheck {
                area: "joom-daemon".into(),
                severity: Severity::Orange,
                summary: format!("{mode_label} — lacks Nice=-20 / OOMScoreAdjust=-1000"),
                details: daemon_details,
                recommendation: Some(
                    "Recommended: install as system service with `sudo joom install` (or Tab 5 → Install system service) so it survives user-session OOM kills.".into(),
                ),
            });
        } else if daemon.dry_run {
            let ver_note = match &daemon.version {
                Some(v) => format!(" v{v}"),
                None => String::new(),
            };
            checks.push(HealthCheck {
                area: "joom-daemon".into(),
                severity: Severity::Orange,
                summary: format!(
                    "{mode_label}{ver_note} — DRY-RUN (logs only, does NOT kill processes)"
                ),
                details: daemon_details,
                recommendation: Some(
                    "Once verified, switch to live mode with `sudo joom install` (or Tab 5 → Install system (sudo)).".into(),
                ),
            });
        } else if !is_system_active {
            checks.push(HealthCheck {
                area: "joom-daemon".into(),
                severity: Severity::Orange,
                summary: mode_label.into(),
                details: daemon_details,
                recommendation: Some(
                    "Recommended: install as system service with `sudo joom install` for automatic restart and priority protection.".into(),
                ),
            });
        } else {
            let ver_note = match &daemon.version {
                Some(v) => format!(" (v{v}, OK)"),
                None => String::new(),
            };
            checks.push(HealthCheck {
                area: "joom-daemon".into(),
                severity: Severity::Green,
                summary: format!("{mode_label}{ver_note}"),
                details: daemon_details,
                recommendation: None,
            });
        }
    } else if daemon.service_active == Some(false) {
        checks.push(HealthCheck {
            area: "joom-daemon".into(),
            severity: Severity::Orange,
            summary: "Stopped (not running as service or process)".into(),
            details: None,
            recommendation: Some(
                "Recommended: `sudo joom install` (best protection) or `joom install --user` (no sudo).".into(),
            ),
        });
    } else {
        checks.push(HealthCheck {
            area: "joom-daemon".into(),
            severity: Severity::Orange,
            summary: "Not active (no systemd access)".into(),
            details: None,
            recommendation: Some("Run `systemctl status joom-daemon` in your terminal.".into()),
        });
    }

    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_low_ram_and_missing_zram_as_warn_or_crit() {
        let mem = MemorySnapshot {
            mem_total_kib: 16 * 1024 * 1024,
            mem_available_kib: 1024 * 1024, // 6.25%
            mem_free_kib: 200 * 1024,
            swap_total_kib: 2 * 1024 * 1024,
            swap_free_kib: 1024 * 1024,
            swappiness: Some(60),
        };
        let swaps = vec![SwapDevice {
            path: "/dev/sda2".into(),
            kind: "partition".into(),
            size_kib: 2 * 1024 * 1024,
            used_kib: 1024 * 1024,
            priority: -2,
        }];
        let checks = evaluate_health(
            &mem,
            None,
            &swaps,
            &ZramReport::default(),
            &ZswapReport::default(),
            &EarlyOomReport::default(),
            &DaemonReport {
                service_active: Some(false),
                ..Default::default()
            },
            "0.1.0",
        );

        assert_eq!(checks[0].severity, Severity::Red);
        assert_eq!(checks[1].severity, Severity::Orange);
        assert_eq!(checks[2].severity, Severity::Orange);
        assert_eq!(checks[3].severity, Severity::Orange);
        assert_eq!(checks[4].severity, Severity::Orange);
    }

    #[test]
    fn warns_on_daemon_version_mismatch() {
        let mem = MemorySnapshot {
            mem_total_kib: 16 * 1024 * 1024,
            mem_available_kib: 8 * 1024 * 1024,
            ..Default::default()
        };
        let daemon = DaemonReport {
            service_active: Some(true),
            user_service_active: None,
            pids: vec![1234],
            version: Some("0.0.9".into()),
            exe_path: Some("/usr/local/bin/joom-daemon".into()),
            exe_deleted: false,
            dry_run: false,
        };
        let checks = evaluate_health(
            &mem,
            None,
            &[],
            &ZramReport::default(),
            &ZswapReport::default(),
            &EarlyOomReport::default(),
            &daemon,
            "0.1.0",
        );
        assert_eq!(checks[4].severity, Severity::Red);
        assert!(checks[4].summary.contains("version mismatch"));
    }
}
