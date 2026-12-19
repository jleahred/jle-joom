use std::fs;

use crate::domain::policy::{KillAction, SignalKind};

pub fn boost_daemon_priority() -> Vec<String> {
    let mut warnings = Vec::new();
    unsafe {
        if libc::setpriority(libc::PRIO_PROCESS, 0, -20) != 0 {
            warnings.push("Could not set nice=-20 (requires root/CAP_SYS_NICE)".into());
        }
        if libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE) != 0 {
            warnings.push("Could not lock memory with mlockall (requires CAP_IPC_LOCK)".into());
        }
    }
    if let Err(err) = fs::write("/proc/self/oom_score_adj", "-1000\n") {
        warnings.push(format!("Could not set oom_score_adj=-1000: {err}"));
    }
    warnings
}

pub fn execute_action(action: &KillAction, dry_run: bool) -> usize {
    let sig = match action.signal {
        SignalKind::Term => libc::SIGTERM,
        SignalKind::Kill => libc::SIGKILL,
    };
    let self_pid = std::process::id() as i32;
    let self_pgid = unsafe { libc::getpgrp() };

    let mut sent = 0_usize;
    for &pgid in &action.pgids {
        if pgid <= 1 || pgid == self_pgid {
            continue;
        }
        if dry_run {
            sent += 1;
            continue;
        }
        let rc = unsafe { libc::kill(-pgid, sig) };
        if rc == 0 {
            sent += 1;
        }
    }

    // Fallback per-PID for any PID whose PGID call didn't run or failed.
    if sent == 0 {
        for &pid in &action.pids {
            if pid <= 1 || pid == self_pid {
                continue;
            }
            if dry_run {
                sent += 1;
                continue;
            }
            let rc = unsafe { libc::kill(pid, sig) };
            if rc == 0 {
                sent += 1;
            }
        }
    }

    sent
}

pub fn is_pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    unsafe { libc::kill(pid, 0) == 0 }
}
