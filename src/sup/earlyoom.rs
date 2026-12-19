use std::fs;
use std::path::Path;
use std::process::Command;

use crate::domain::health::EarlyOomReport;

pub fn inspect_earlyoom() -> EarlyOomReport {
    let installed = Path::new("/usr/bin/earlyoom").exists()
        || Path::new("/usr/local/bin/earlyoom").exists();
    let enabled =
        Path::new("/etc/systemd/system/multi-user.target.wants/earlyoom.service").exists();

    let config_candidates = ["/etc/sysconfig/earlyoom", "/etc/default/earlyoom"];
    let mut config_path = None;
    let mut args = None;

    for candidate in config_candidates {
        if let Ok(content) = fs::read_to_string(candidate) {
            config_path = Some(candidate.to_string());
            args = extract_earlyoom_args(&content);
            break;
        }
    }

    let args_str = args.as_deref().unwrap_or("");
    let has_group_kill = args_str
        .split_whitespace()
        .any(|tok| tok == "-g" || (tok.starts_with('-') && !tok.starts_with("--") && tok.contains('g')));
    let has_prefer = args_str.contains("--prefer");
    let has_avoid = args_str.contains("--avoid");

    let missing_avoid_names = if has_avoid {
        let configured = extract_regex_names(args_str, "--avoid");
        recommended_earlyoom_avoid_names()
            .into_iter()
            .filter(|name| !configured.iter().any(|c| c == *name))
            .map(String::from)
            .collect()
    } else {
        Vec::new()
    };

    let active = query_service_active("earlyoom");

    EarlyOomReport {
        installed,
        enabled,
        active,
        config_path,
        args,
        has_group_kill,
        has_prefer,
        has_avoid,
        missing_avoid_names,
    }
}

/// Core critical processes recommended in `earlyoom --avoid` across distros
/// (openSUSE, Debian/Ubuntu, Fedora, Arch).
pub fn recommended_earlyoom_avoid_names() -> Vec<&'static str> {
    vec![
        "systemd",
        "systemd-journal",
        "systemd-logind",
        "systemd-udevd",
        "sshd-session",
        "ssh",
        "NetworkManager",
        "firewalld",
        "dbus-broker",
        "dbus-daemon",
    ]
}

pub fn query_service_active(unit: &str) -> Option<bool> {
    query_service_active_scoped(unit, false)
}

pub fn query_service_active_scoped(unit: &str, user_scope: bool) -> Option<bool> {
    let mut cmd = Command::new("systemctl");
    if user_scope {
        cmd.arg("--user");
    }
    let output = cmd.args(["is-active", unit]).output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    match stdout.as_str() {
        "active" => Some(true),
        "inactive" | "failed" | "deactivating" | "activating" | "unknown" => Some(false),
        _ => None,
    }
}

fn extract_earlyoom_args(content: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("EARLYOOM_ARGS=") {
            let unquoted = rest
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| rest.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(rest);
            return Some(unquoted.to_string());
        }
    }
    None
}

/// Extract simple process names from an earlyoom `--avoid` or `--prefer` regex
/// such as `'(^|/)(systemd|clang\+\+|ssh)$'`.
pub fn extract_regex_names(args: &str, flag: &str) -> Vec<String> {
    let Some(idx) = args.find(flag) else {
        return Vec::new();
    };
    let rest = args[idx + flag.len()..].trim_start();
    let value = if let Some(after_quote) = rest.strip_prefix('\'') {
        after_quote.split('\'').next().unwrap_or(after_quote)
    } else if let Some(after_quote) = rest.strip_prefix('"') {
        after_quote.split('"').next().unwrap_or(after_quote)
    } else {
        rest.split_whitespace().next().unwrap_or("")
    };

    let inner = value
        .trim_start_matches("(^|/)(")
        .trim_end_matches(")$")
        .trim_start_matches('^')
        .trim_end_matches('$');

    inner
        .split('|')
        .map(|s| s.replace("\\+", "+").replace("\\.", ".").trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_names_from_earlyoom_flags() {
        let args = "-g --avoid '(^|/)(systemd|ssh|zypper)$' --prefer '(^|/)(gcc|clang\\+\\+|git)$'";
        assert_eq!(
            extract_regex_names(args, "--avoid"),
            vec!["systemd", "ssh", "zypper"]
        );
        assert_eq!(
            extract_regex_names(args, "--prefer"),
            vec!["gcc", "clang++", "git"]
        );
    }
}
