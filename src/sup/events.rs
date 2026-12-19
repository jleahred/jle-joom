use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

use crate::domain::health::{OomEvent, OomSource};

pub fn read_recent_events(limit: usize) -> Vec<OomEvent> {
    read_recent_events_since(limit, 30)
}

pub fn read_recent_events_since(limit: usize, days: u32) -> Vec<OomEvent> {
    let mut events = Vec::new();
    events.extend(read_unit_events("earlyoom", OomSource::EarlyOom, limit, days));
    events.extend(read_unit_events("joom-daemon", OomSource::JoomDaemon, limit, days));
    events.extend(read_kernel_oom_events(limit, days));

    events.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    events.truncate(limit);
    events
}

/// Extract unique `YYYY-MM-DD` dates from events, sorted newest first.
pub fn available_days(events: &[OomEvent]) -> Vec<String> {
    let mut days: Vec<String> = Vec::new();
    for ev in events {
        if ev.timestamp.len() >= 10 {
            let day = &ev.timestamp[..10];
            if !days.iter().any(|d| d == day) {
                days.push(day.to_string());
            }
        }
    }
    days.sort_by(|a, b| b.cmp(a));
    days
}

/// Save events as a clean Markdown report suitable for sharing with an LLM.
pub fn save_events_report(path: &Path, events: &[OomEvent], day_label: &str) -> Result<()> {
    let mut out = String::new();
    out.push_str(&format!("# OOM Events ({day_label})\n\n"));
    out.push_str(&format!("Total events: {}\n\n", events.len()));
    out.push_str("```text\n");
    for ev in events {
        out.push_str(&format!(
            "[{:<11}] {} {}\n",
            ev.source.label(),
            ev.timestamp,
            ev.message
        ));
    }
    out.push_str("```\n");

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    fs::write(path, out).with_context(|| format!("Failed to save {}", path.display()))?;
    Ok(())
}

fn read_unit_events(unit: &str, source: OomSource, limit: usize, days: u32) -> Vec<OomEvent> {
    let since = format!("{days} days ago");
    let output = Command::new("journalctl")
        .args([
            "-u",
            unit,
            "--no-pager",
            "-o",
            "short-iso",
            "--since",
            &since,
            "-n",
            &limit.saturating_mul(4).max(100).to_string(),
        ])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            // Exclude earlyoom startup banner lines
            if low.contains("will avoid killing")
                || low.contains("will prefer to kill")
                || low.contains("sending sigterm when mem avail")
                || low.contains("sigkill when mem avail")
            {
                return false;
            }
            low.contains("sending sig")
                || low.contains("killing whole process group")
                || low.contains("low memory!")
                || low.contains("exited after")
                || low.contains("process storm")
                || low.contains("dry-run action:")
                || low.contains("action:")
                || low.contains("high-memory")
                || low.contains("low-disk")
                || low.contains("escalated sigkill")
        })
        .map(|l| parse_short_iso_line(l, source))
        .collect()
}

fn read_kernel_oom_events(limit: usize, days: u32) -> Vec<OomEvent> {
    let since = format!("{days} days ago");
    let output = Command::new("journalctl")
        .args([
            "_TRANSPORT=kernel",
            "--no-pager",
            "-o",
            "short-iso",
            "--since",
            &since,
        ])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut matched: Vec<OomEvent> = text
        .lines()
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("invoked oom-killer")
                || low.contains("out of memory: killed process")
                || low.contains("oom-kill:")
        })
        .map(|l| parse_short_iso_line(l, OomSource::Kernel))
        .collect();
    if matched.len() > limit {
        matched = matched.split_off(matched.len() - limit);
    }
    matched
}

fn parse_short_iso_line(line: &str, source: OomSource) -> OomEvent {
    let mut parts = line.splitn(2, ' ');
    let ts = parts.next().unwrap_or("").to_string();
    let msg = parts.next().unwrap_or(line).trim().to_string();
    OomEvent {
        source,
        timestamp: ts,
        message: msg,
    }
}
