use std::collections::HashMap;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;

use jle_oom::domain::memory::{fmt_kib, group_by_family};
use jle_oom::domain::policy::{KillAction, KillReason, SignalKind, evaluate_pressure};
use jle_oom::sup::{config, disk, killer, notify, procfs};

#[derive(Debug, Parser)]
#[command(
    name = "joom-daemon",
    version,
    about = "Lightweight OOM, PSI, and process-storm protection daemon"
)]
struct Args {
    /// Optional path to TOML config file
    #[arg(long)]
    config: Option<PathBuf>,
    /// Do not kill processes; only log what would happen
    #[arg(long)]
    dry_run: bool,
    /// Run a single check and exit
    #[arg(long)]
    once: bool,
    /// Print periodic diagnostic logs
    #[arg(long)]
    verbose: bool,
    /// Override polling interval in ms
    #[arg(long)]
    interval_ms: Option<u64>,
    /// Override available RAM SIGTERM threshold (%)
    #[arg(long)]
    mem_term_pct: Option<f64>,
    /// Override available RAM SIGKILL threshold (%)
    #[arg(long)]
    mem_kill_pct: Option<f64>,
    /// Override PSI some avg10 threshold (%)
    #[arg(long)]
    psi_some_avg10: Option<f64>,
    /// Override minimum process count to trigger storm detection
    #[arg(long)]
    storm_count: Option<usize>,
    /// Disable non-blocking desktop notifications via D-Bus
    #[arg(long)]
    no_notify: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let mut policy = config::load_policy(args.config.as_deref())?;

    if let Some(v) = args.interval_ms {
        policy.poll_interval_ms = v.max(100);
    }
    if let Some(v) = args.mem_term_pct {
        policy.mem_term_pct = v;
    }
    if let Some(v) = args.mem_kill_pct {
        policy.mem_kill_pct = v;
    }
    if let Some(v) = args.psi_some_avg10 {
        policy.psi_some_term_avg10 = v;
    }
    if let Some(v) = args.storm_count {
        policy.storm_process_count = v.max(2);
    }
    if args.no_notify {
        policy.enable_notifications = false;
    }

    let self_pid = std::process::id() as i32;
    if !args.once {
        for warn in killer::boost_daemon_priority() {
            eprintln!("WARN: {warn}");
        }
    }

    println!(
        "joom-daemon v{} started (dry_run={}, mem_term={:.1}%, mem_kill={:.1}%, psi_some={:.1}%, storm_count={}, warn_family={} MiB +{:.0}%, warn_disk={:.1} GiB)",
        env!("CARGO_PKG_VERSION"),
        args.dry_run,
        policy.mem_term_pct,
        policy.mem_kill_pct,
        policy.psi_some_term_avg10,
        policy.storm_process_count,
        policy.warn_family_rss_mib,
        policy.warn_family_growth_pct,
        policy.warn_disk_free_gib
    );

    let mut warned_rss: HashMap<String, u64> = HashMap::new();
    let mut warned_disk: HashMap<String, f64> = HashMap::new();
    let mut tick: u64 = 0;
    loop {
        tick = tick.wrapping_add(1);
        let mem = procfs::read_memory_snapshot()?;
        let psi = procfs::read_psi_memory();

        let avail_pct = mem.mem_available_pct();
        let psi_some = psi.map(|p| p.some.avg10).unwrap_or(0.0);
        let under_pressure = avail_pct <= policy.mem_term_pct
            || avail_pct <= 35.0
            || psi_some >= policy.psi_some_term_avg10;
        let periodic_scan = args.once || tick == 1 || tick % 20 == 0;

        if args.verbose && (tick == 1 || tick % 10 == 0 || args.once) {
            let psi_str = psi
                .map(|p| format!("psi_some={:.2}% psi_full={:.2}%", p.some.avg10, p.full.avg10))
                .unwrap_or_else(|| "psi=n/a".into());
            println!(
                "mem avail: {} / {} ({:.1}%) | swap free: {} | {}",
                fmt_kib(mem.mem_available_kib),
                fmt_kib(mem.mem_total_kib),
                avail_pct,
                fmt_kib(mem.swap_free_kib),
                psi_str
            );
        }

        if tick == 1 || tick % 60 == 0 {
            check_disk_space_warnings(
                &policy.warn_disk_paths,
                policy.warn_disk_free_gib,
                policy.enable_notifications,
                args.dry_run,
                &mut warned_disk,
            );
        }

        // Fast path: skip scanning /proc/<pid>/* when RAM and PSI are healthy.
        if under_pressure || periodic_scan {
            let procs = procfs::read_processes_light();

            if periodic_scan {
                check_family_memory_warnings(
                    &procs,
                    policy.warn_family_rss_mib,
                    policy.warn_family_growth_pct,
                    policy.enable_notifications,
                    args.dry_run,
                    &mut warned_rss,
                );
            }

            if under_pressure {
                let actions = evaluate_pressure(&policy, &mem, psi.as_ref(), &procs, self_pid);
                for action in actions {
                    handle_action(
                        &action,
                        &procs,
                        args.dry_run,
                        policy.grace_period_ms,
                        policy.enable_notifications,
                    );
                }
            }
        }

        if args.once {
            break;
        }
        thread::sleep(Duration::from_millis(policy.poll_interval_ms));
    }

    Ok(())
}

fn check_disk_space_warnings(
    paths: &[String],
    base_gib: f64,
    enable_notifications: bool,
    dry_run: bool,
    warned_disk: &mut HashMap<String, f64>,
) {
    if base_gib <= 0.0 || paths.is_empty() {
        return;
    }
    let reset_gib = base_gib * 1.15;
    for usage in disk::inspect_paths(paths) {
        let avail = usage.avail_gib();
        let prev = warned_disk.get(&usage.path).copied();
        if let Some(crossed) = disk::next_disk_alert_threshold(avail, base_gib, prev) {
            println!(
                "WARN low-disk path={} avail={:.2} GiB total={:.1} GiB threshold={:.2} GiB",
                usage.path,
                avail,
                usage.total_gib(),
                crossed
            );
            if enable_notifications {
                let title = format!("jle-oom: low disk ({})", usage.path);
                let body = format!(
                    "{:.2} GiB free of {:.1} GiB (below {:.2} GiB)",
                    avail,
                    usage.total_gib(),
                    crossed
                );
                notify::send_async(&format!("disk:{}", usage.path), title, body, &[], dry_run);
            }
            warned_disk.insert(usage.path, crossed);
        } else if avail > reset_gib {
            warned_disk.remove(&usage.path);
        }
    }
}

fn check_family_memory_warnings(
    procs: &[jle_oom::domain::memory::ProcessInfo],
    threshold_mib: u64,
    growth_pct: f64,
    enable_notifications: bool,
    dry_run: bool,
    warned_rss: &mut HashMap<String, u64>,
) {
    if threshold_mib == 0 {
        return;
    }
    let threshold_kib = threshold_mib * 1024;
    let reset_kib = (threshold_kib as f64 * 0.8) as u64;
    let growth_factor = 1.0 + (growth_pct.max(1.0) / 100.0);

    let families = group_by_family(procs);
    let mut active_names = Vec::with_capacity(families.len());

    for fam in &families {
        active_names.push(fam.name.as_str());
        let prev = warned_rss.get(&fam.name).copied();
        let should_warn = match prev {
            None => fam.total_rss_kib >= threshold_kib,
            Some(last_kib) => fam.total_rss_kib as f64 >= (last_kib as f64) * growth_factor,
        };

        if should_warn {
            let growth_note = match prev {
                Some(last_kib) if last_kib > 0 => {
                    let pct = ((fam.total_rss_kib as f64 - last_kib as f64) / last_kib as f64)
                        * 100.0;
                    format!(" (+{pct:.0}% since last alert)")
                }
                _ => String::new(),
            };
            println!(
                "WARN high-memory family={} procs={} rss={}{growth_note}",
                fam.name,
                fam.count,
                fmt_kib(fam.total_rss_kib)
            );
            if enable_notifications {
                let uids: Vec<u32> = procs
                    .iter()
                    .filter(|p| p.comm == fam.name)
                    .map(|p| p.uid)
                    .collect();
                let title = format!("jle-oom: high memory ({})", fam.name);
                let body = format!(
                    "{} proc(s) using {}{growth_note}",
                    fam.count,
                    fmt_kib(fam.total_rss_kib)
                );
                notify::send_async(&format!("warn:{}", fam.name), title, body, &uids, dry_run);
            }
            warned_rss.insert(fam.name.clone(), fam.total_rss_kib);
        } else if fam.total_rss_kib < reset_kib {
            warned_rss.remove(&fam.name);
        }
    }

    warned_rss.retain(|name, _| active_names.contains(&name.as_str()));
}

fn handle_action(
    action: &KillAction,
    procs: &[jle_oom::domain::memory::ProcessInfo],
    dry_run: bool,
    grace_period_ms: u64,
    enable_notifications: bool,
) {
    let reason = match &action.reason {
        KillReason::LowMemory { avail_pct_x10 } => {
            format!("low memory ({:.1}% avail)", *avail_pct_x10 as f64 / 10.0)
        }
        KillReason::HighPsi { some_avg10_x10 } => {
            format!("high PSI (some avg10={:.1}%)", *some_avg10_x10 as f64 / 10.0)
        }
        KillReason::ProcessStorm { family, count } => {
            format!("process storm ({count} x {family})")
        }
    };

    let prefix = if dry_run { "DRY-RUN " } else { "" };
    println!(
        "{prefix}action: {} family={} pids={} pgids={} rss={} reason={}",
        action.signal.as_str(),
        action.family,
        action.pids.len(),
        action.pgids.len(),
        fmt_kib(action.total_rss_kib),
        reason
    );

    let sent = killer::execute_action(action, dry_run);
    println!("{prefix}signals sent: {sent}");

    // Act first, notify after (non-blocking, timeout + cooldown).
    if enable_notifications {
        let uids: Vec<u32> = procs
            .iter()
            .filter(|p| action.pids.contains(&p.pid))
            .map(|p| p.uid)
            .collect();
        let title = if dry_run {
            format!("jle-oom [DRY-RUN]: {}", action.family)
        } else {
            format!("jle-oom: {} {}", action.signal.as_str(), action.family)
        };
        let body = format!(
            "{} proc(s), {} — {}",
            action.pids.len(),
            fmt_kib(action.total_rss_kib),
            reason
        );
        notify::send_async(&action.family, title, body, &uids, dry_run);
    }

    if !dry_run && action.signal == SignalKind::Term && grace_period_ms > 0 {
        thread::sleep(Duration::from_millis(grace_period_ms));
        let survivors: Vec<i32> = action
            .pids
            .iter()
            .copied()
            .filter(|&pid| killer::is_pid_alive(pid))
            .collect();
        if !survivors.is_empty() {
            let escalation = KillAction {
                signal: SignalKind::Kill,
                family: action.family.clone(),
                pgids: action.pgids.clone(),
                pids: survivors,
                total_rss_kib: action.total_rss_kib,
                reason: action.reason.clone(),
            };
            let kill_sent = killer::execute_action(&escalation, false);
            println!(
                "escalated SIGKILL to {} survivors of {} (signals sent: {})",
                escalation.pids.len(),
                escalation.family,
                kill_sent
            );
        }
    }
}
