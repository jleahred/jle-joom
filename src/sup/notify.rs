use std::collections::HashMap;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const NOTIFY_TIMEOUT: Duration = Duration::from_secs(1);
const DRY_RUN_COOLDOWN: Duration = Duration::from_secs(60);
const LIVE_COOLDOWN: Duration = Duration::from_secs(10);

static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LAST_SENT: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

/// Fire-and-forget desktop notification via D-Bus / `notify-send`.
///
/// Safety guarantees:
/// - Never blocks the caller (runs on a detached thread).
/// - At most one notification attempt is in flight at any time.
/// - Hard 1-second timeout kills stalled subprocesses.
/// - Per-family cooldown avoids notification storms (60s dry-run, 10s live).
pub fn send_async(family: &str, title: String, body: String, uids: &[u32], dry_run: bool) {
    let cooldown = if dry_run {
        DRY_RUN_COOLDOWN
    } else {
        LIVE_COOLDOWN
    };

    if !should_send(family, cooldown) {
        return;
    }

    // Drop the notification if a previous one is still hanging.
    if IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let target_uids = pick_target_uids(uids);
    if target_uids.is_empty() {
        IN_FLIGHT.store(false, Ordering::Release);
        return;
    }

    thread::spawn(move || {
        for uid in target_uids {
            let bus_path = format!("/run/user/{uid}/bus");
            if !Path::new(&bus_path).exists() {
                continue;
            }
            let addr = format!("unix:path={bus_path}");
            if run_notify_send(uid, &addr, &title, &body)
                || run_gdbus_notify(uid, &addr, &title, &body)
            {
                break;
            }
        }
        IN_FLIGHT.store(false, Ordering::Release);
    });
}

/// Send a test desktop notification synchronously (with the same 1s timeout)
/// and return a clear human-readable result for CLI/TUI diagnostics.
pub fn send_test(title: &str, body: &str) -> Result<String, String> {
    let target_uids = pick_target_uids(&[]);
    if target_uids.is_empty() {
        return Err("No active D-Bus user bus found under /run/user/<uid>/bus".into());
    }

    let mut last_err = String::from("No notification tool succeeded");
    for uid in target_uids {
        let bus_path = format!("/run/user/{uid}/bus");
        if !Path::new(&bus_path).exists() {
            continue;
        }
        let addr = format!("unix:path={bus_path}");
        if run_notify_send(uid, &addr, title, body) {
            return Ok(format!("Sent via notify-send to {bus_path}"));
        }
        if run_gdbus_notify(uid, &addr, title, body) {
            return Ok(format!("Sent via gdbus to {bus_path}"));
        }
        last_err = format!(
            "Timed out or failed on {bus_path} (is a notification daemon running?)"
        );
    }
    Err(last_err)
}

fn should_send(family: &str, cooldown: Duration) -> bool {
    let map_mutex = LAST_SENT.get_or_init(|| Mutex::new(HashMap::new()));
    let Ok(mut map) = map_mutex.lock() else {
        return false;
    };
    let now = Instant::now();
    if let Some(last) = map.get(family)
        && now.duration_since(*last) < cooldown
    {
        return false;
    }
    map.insert(family.to_string(), now);
    true
}

fn pick_target_uids(hint_uids: &[u32]) -> Vec<u32> {
    let mut uids = Vec::new();
    for &uid in hint_uids {
        if uid >= 1000 && !uids.contains(&uid) && Path::new(&format!("/run/user/{uid}/bus")).exists()
        {
            uids.push(uid);
        }
    }
    if !uids.is_empty() {
        return uids;
    }
    if let Ok(entries) = fs::read_dir("/run/user") {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && let Ok(uid) = name.parse::<u32>()
                && uid >= 1000
                && !uids.contains(&uid)
                && entry.path().join("bus").exists()
            {
                uids.push(uid);
            }
        }
    }
    uids
}

fn apply_target_uid(cmd: &mut Command, target_uid: u32) {
    // When joom-daemon runs as root, D-Bus session buses reject uid=0 peer credentials.
    // Drop the notification helper child to the target desktop user's UID.
    if unsafe { libc::geteuid() } == 0 {
        cmd.uid(target_uid);
    }
}

fn run_notify_send(target_uid: u32, dbus_addr: &str, title: &str, body: &str) -> bool {
    let mut cmd = Command::new("notify-send");
    cmd.env("DBUS_SESSION_BUS_ADDRESS", dbus_addr)
        .args(["-a", "joom-daemon", "-u", "critical", title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    apply_target_uid(&mut cmd, target_uid);
    spawn_with_timeout(cmd, NOTIFY_TIMEOUT)
}

fn run_gdbus_notify(target_uid: u32, dbus_addr: &str, title: &str, body: &str) -> bool {
    let mut cmd = Command::new("gdbus");
    cmd.env("DBUS_SESSION_BUS_ADDRESS", dbus_addr)
        .args([
            "call",
            "--session",
            "--timeout",
            "1",
            "--dest=org.freedesktop.Notifications",
            "--object-path=/org/freedesktop/Notifications",
            "--method=org.freedesktop.Notifications.Notify",
            "joom-daemon",
            "0",
            "",
            title,
            body,
            "[]",
            "{'urgency': <byte 2>}",
            "6000",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    apply_target_uid(&mut cmd, target_uid);
    spawn_with_timeout(cmd, NOTIFY_TIMEOUT)
}

fn spawn_with_timeout(mut cmd: Command, timeout: Duration) -> bool {
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldown_throttles_repeated_notifications() {
        let key = "unit-test-cooldown-family";
        assert!(should_send(key, Duration::from_secs(60)));
        assert!(!should_send(key, Duration::from_secs(60)));
    }
}
