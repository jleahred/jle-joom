use std::fs;
use std::process::Command;

use anyhow::Result;

use crate::domain::health::{DaemonReport, HealthCheck, Severity, SystemReport, evaluate_health};
use crate::domain::memory::group_by_family;
use crate::sup::{config, disk, earlyoom, events, procfs, zram};

pub fn collect_system_report(events_limit: usize) -> Result<SystemReport> {
    let memory = procfs::read_memory_snapshot()?;
    let psi = procfs::read_psi_memory();
    let swaps = procfs::read_swaps();
    let zram_report = zram::inspect_zram(&swaps);
    let zswap_report = zram::inspect_zswap();
    let earlyoom_report = earlyoom::inspect_earlyoom();
    let processes = procfs::read_processes();
    let daemon = inspect_joom_daemon(&processes);
    let mut checks = evaluate_health(
        &memory,
        psi.as_ref(),
        &swaps,
        &zram_report,
        &zswap_report,
        &earlyoom_report,
        &daemon,
        env!("CARGO_PKG_VERSION"),
    );
    let policy = config::load_policy(None).unwrap_or_default();
    if policy.warn_disk_free_gib > 0.0 {
        for usage in disk::inspect_paths(&policy.warn_disk_paths) {
            let avail = usage.avail_gib();
            let total = usage.total_gib();
            let pct = if total > 0.0 {
                (avail / total) * 100.0
            } else {
                0.0
            };
            let (sev, rec) = if avail <= policy.warn_disk_free_gib / 2.0 {
                (
                    Severity::Red,
                    Some("Very low disk space! Clean build artifacts (`cargo clean`) or logs.".into()),
                )
            } else if avail <= policy.warn_disk_free_gib {
                (
                    Severity::Orange,
                    Some("Low disk space; consider freeing space before large builds.".into()),
                )
            } else {
                (Severity::Green, None)
            };
            checks.push(HealthCheck {
                area: format!("Disk {}", usage.path),
                severity: sev,
                summary: format!("{avail:.1} GiB free / {total:.1} GiB ({pct:.1}%)"),
                details: None,
                recommendation: rec,
            });
        }
    }
    let families = group_by_family(&processes);
    let recent_events = events::read_recent_events(events_limit);

    Ok(SystemReport {
        memory,
        psi,
        swaps,
        zram: zram_report,
        zswap: zswap_report,
        earlyoom: earlyoom_report,
        daemon,
        checks,
        families,
        processes,
        recent_events,
    })
}

fn inspect_joom_daemon(processes: &[crate::domain::memory::ProcessInfo]) -> DaemonReport {
    let service_active = earlyoom::query_service_active_scoped("joom-daemon", false);
    let user_service_active = earlyoom::query_service_active_scoped("joom-daemon", true);
    let pids: Vec<i32> = processes
        .iter()
        .filter(|p| p.comm == "joom-daemon")
        .map(|p| p.pid)
        .collect();

    let mut exe_path = None;
    let mut exe_deleted = false;
    let mut version = None;
    let mut dry_run = false;

    if let Some(&pid) = pids.first() {
        dry_run = processes
            .iter()
            .find(|p| p.pid == pid)
            .is_some_and(|p| p.cmdline.split_whitespace().any(|a| a == "--dry-run"));

        if let Ok(link) = fs::read_link(format!("/proc/{pid}/exe")) {
            let raw = link.display().to_string();
            if let Some(clean) = raw.strip_suffix(" (deleted)") {
                exe_deleted = true;
                exe_path = Some(clean.to_string());
            } else {
                exe_path = Some(raw.clone());
                version = query_binary_version(&raw);
            }
        }
        // Fallback when running joom unprivileged against a root-owned daemon:
        // parse the version & dry_run logged by joom-daemon on startup in journalctl.
        if version.is_none() || !dry_run {
            let (j_ver, j_dry) = query_daemon_info_from_journal();
            if version.is_none() {
                version = j_ver;
            }
            if !dry_run && j_dry {
                dry_run = true;
            }
        }
        // Final fallback: read /usr/local/bin/joom-daemon if the system service is active.
        if service_active == Some(true) {
            let sys_bin = crate::sup::systemd::SYSTEM_BIN_PATH;
            if exe_path.is_none() && std::path::Path::new(sys_bin).exists() {
                exe_path = Some(sys_bin.to_string());
            }
            if version.is_none() {
                version = query_binary_version(sys_bin);
            }
        }
    }

    DaemonReport {
        service_active,
        user_service_active,
        pids,
        version,
        exe_path,
        exe_deleted,
        dry_run,
    }
}

fn query_daemon_info_from_journal() -> (Option<String>, bool) {
    let Ok(output) = Command::new("journalctl")
        .args(["-u", "joom-daemon", "--no-pager", "-n", "40"])
        .output()
    else {
        return (None, false);
    };
    if !output.status.success() {
        return (None, false);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    // Match the most recent "joom-daemon vX.Y.Z started (dry_run=...)" line.
    text.lines()
        .rev()
        .find_map(|line| {
            let marker = "joom-daemon v";
            let start = line.find(marker)? + marker.len();
            let rest = &line[start..];
            let ver = rest.split_whitespace().next()?;
            let dry = line.contains("dry_run=true");
            (!ver.is_empty()).then(|| (Some(ver.to_string()), dry))
        })
        .unwrap_or((None, false))
}

fn query_binary_version(exe: &str) -> Option<String> {
    let output = Command::new(exe).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    // clap prints "<name> <version>"
    text.split_whitespace().last().map(|s| s.to_string())
}
