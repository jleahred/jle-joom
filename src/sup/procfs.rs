use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::domain::health::SwapDevice;
use crate::domain::memory::{MemorySnapshot, ProcessInfo, PsiSnapshot, PsiWindow};

pub fn read_memory_snapshot() -> Result<MemorySnapshot> {
    let content = fs::read_to_string("/proc/meminfo").context("Failed to read /proc/meminfo")?;
    let mut snap = parse_meminfo(&content);
    snap.swappiness = fs::read_to_string("/proc/sys/vm/swappiness")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    Ok(snap)
}

pub fn parse_meminfo(content: &str) -> MemorySnapshot {
    let mut snap = MemorySnapshot::default();
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val_str) = parts.next() else {
            continue;
        };
        let Ok(val) = val_str.parse::<u64>() else {
            continue;
        };
        match key {
            "MemTotal:" => snap.mem_total_kib = val,
            "MemAvailable:" => snap.mem_available_kib = val,
            "MemFree:" => snap.mem_free_kib = val,
            "SwapTotal:" => snap.swap_total_kib = val,
            "SwapFree:" => snap.swap_free_kib = val,
            _ => {}
        }
    }
    snap
}

pub fn read_psi_memory() -> Option<PsiSnapshot> {
    let content = fs::read_to_string("/proc/pressure/memory").ok()?;
    parse_psi(&content)
}

pub fn parse_psi(content: &str) -> Option<PsiSnapshot> {
    let mut snap = PsiSnapshot::default();
    let mut saw_any = false;
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let kind = parts.next()?;
        let mut win = PsiWindow::default();
        for kv in parts {
            let Some((k, v)) = kv.split_once('=') else {
                continue;
            };
            match k {
                "avg10" => win.avg10 = v.parse().unwrap_or(0.0),
                "avg60" => win.avg60 = v.parse().unwrap_or(0.0),
                "avg300" => win.avg300 = v.parse().unwrap_or(0.0),
                "total" => win.total_us = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        match kind {
            "some" => {
                snap.some = win;
                saw_any = true;
            }
            "full" => {
                snap.full = win;
                saw_any = true;
            }
            _ => {}
        }
    }
    saw_any.then_some(snap)
}

pub fn read_swaps() -> Vec<SwapDevice> {
    fs::read_to_string("/proc/swaps")
        .map(|s| parse_swaps(&s))
        .unwrap_or_default()
}

pub fn parse_swaps(content: &str) -> Vec<SwapDevice> {
    content
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let path = parts.next()?.to_string();
            let kind = parts.next()?.to_string();
            let size_kib = parts.next()?.parse().ok()?;
            let used_kib = parts.next()?.parse().ok()?;
            let priority = parts.next()?.parse().ok()?;
            Some(SwapDevice {
                path,
                kind,
                size_kib,
                used_kib,
                priority,
            })
        })
        .collect()
}

pub fn read_processes() -> Vec<ProcessInfo> {
    read_processes_inner(true)
}

/// Faster scan for `joom-daemon`: skips reading `/proc/<pid>/cmdline`.
pub fn read_processes_light() -> Vec<ProcessInfo> {
    read_processes_inner(false)
}

fn read_processes_inner(include_cmdline: bool) -> Vec<ProcessInfo> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Ok(pid) = name_str.parse::<i32>() else {
            continue;
        };
        if let Some(info) = read_process(&entry.path(), pid, include_cmdline) {
            out.push(info);
        }
    }
    out
}

fn read_process(dir: &Path, pid: i32, include_cmdline: bool) -> Option<ProcessInfo> {
    let comm = fs::read_to_string(dir.join("comm"))
        .ok()?
        .trim()
        .to_string();
    let status = fs::read_to_string(dir.join("status")).ok()?;
    let mut rss_kib = 0_u64;
    let mut uid = 0_u32;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kib = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("Uid:") {
            uid = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    let pgid = fs::read_to_string(dir.join("stat"))
        .ok()
        .and_then(|s| parse_stat_pgid(&s))
        .unwrap_or(pid);
    let cmdline = if include_cmdline {
        fs::read(dir.join("cmdline"))
            .ok()
            .map(|bytes| {
                let s = String::from_utf8_lossy(&bytes);
                s.replace('\0', " ").trim().to_string()
            })
            .unwrap_or_default()
    } else {
        String::new()
    };

    Some(ProcessInfo {
        pid,
        pgid,
        uid,
        comm,
        cmdline,
        rss_kib,
    })
}

fn parse_stat_pgid(stat: &str) -> Option<i32> {
    // Format: pid (comm with spaces/parens) state ppid pgrp ...
    let rparen = stat.rfind(')')?;
    let after = stat.get(rparen + 1..)?;
    let mut fields = after.split_whitespace();
    let _state = fields.next()?;
    let _ppid = fields.next()?;
    fields.next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meminfo() {
        let sample = "\
MemTotal:       16210944 kB
MemFree:          691200 kB
MemAvailable:    9751552 kB
SwapTotal:       2097148 kB
SwapFree:        1768448 kB
";
        let snap = parse_meminfo(sample);
        assert_eq!(snap.mem_total_kib, 16_210_944);
        assert_eq!(snap.mem_available_kib, 9_751_552);
        assert_eq!(snap.swap_total_kib, 2_097_148);
        assert_eq!(snap.swap_free_kib, 1_768_448);
    }

    #[test]
    fn parses_psi() {
        let sample = "\
some avg10=1.25 avg60=0.50 avg300=0.10 total=123456
full avg10=0.40 avg60=0.20 avg300=0.05 total=65432
";
        let psi = parse_psi(sample).expect("psi parsed");
        assert!((psi.some.avg10 - 1.25).abs() < f64::EPSILON);
        assert!((psi.full.avg10 - 0.40).abs() < f64::EPSILON);
        assert_eq!(psi.full.total_us, 65432);
    }

    #[test]
    fn parses_stat_pgid_with_parens_in_comm() {
        let stat = "1234 (my (weird) proc) S 1 5678 5678 0 -1";
        assert_eq!(parse_stat_pgid(stat), Some(5678));
    }
}
