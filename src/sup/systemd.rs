use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

pub const UNIT_NAME: &str = "joom-daemon.service";
pub const SYSTEM_UNIT_PATH: &str = "/etc/systemd/system/joom-daemon.service";
pub const SYSTEM_JOOM_PATH: &str = "/usr/local/bin/joom";
pub const SYSTEM_BIN_PATH: &str = "/usr/local/bin/joom-daemon";

pub fn local_bin_dir() -> Result<PathBuf> {
    let home = std::env::var("HOME").context("HOME environment variable is not set")?;
    Ok(PathBuf::from(home).join(".local/bin"))
}

pub fn user_unit_path() -> Result<PathBuf> {
    let home = std::env::var("HOME").context("HOME environment variable is not set")?;
    Ok(PathBuf::from(home).join(".config/systemd/user").join(UNIT_NAME))
}

pub fn is_dir_in_path(dir: &Path) -> bool {
    let Ok(path_var) = std::env::var("PATH") else {
        return false;
    };
    let target = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    std::env::split_paths(&path_var).any(|p| {
        let cand = fs::canonicalize(&p).unwrap_or(p);
        cand == target
    })
}

pub fn render_system_unit(bin_path: &Path, config_path: Option<&Path>, dry_run: bool) -> String {
    let exec = build_exec_line(bin_path, config_path, dry_run);
    format!(
        "\
[Unit]
Description=jle-oom Daemon (PSI & process-storm OOM guard)
After=multi-user.target

[Service]
ExecStart={exec}
Nice=-20
OOMScoreAdjust=-1000
Restart=always
RestartSec=2
TasksMax=16
MemoryMax=64M

[Install]
WantedBy=multi-user.target
"
    )
}

pub fn render_user_unit(bin_path: &Path, config_path: Option<&Path>, dry_run: bool) -> String {
    let exec = build_exec_line(bin_path, config_path, dry_run);
    format!(
        "\
[Unit]
Description=jle-oom User Daemon (PSI & process-storm OOM guard)
After=default.target

[Service]
ExecStart={exec}
Restart=always
RestartSec=2
TasksMax=16
MemoryMax=64M

[Install]
WantedBy=default.target
"
    )
}

fn build_exec_line(bin_path: &Path, config_path: Option<&Path>, dry_run: bool) -> String {
    let mut exec = bin_path.display().to_string();
    if let Some(cfg) = config_path {
        exec.push_str(&format!(" --config {}", cfg.display()));
    }
    if dry_run {
        exec.push_str(" --dry-run");
    }
    exec
}

pub fn install_system_service(
    source_joom: &Path,
    source_bin: &Path,
    config_path: Option<&Path>,
    dry_run: bool,
) -> Result<PathBuf> {
    if !source_bin.exists() {
        bail!(
            "Binary not found: {} (build it first with `make release` or pass --bin-path)",
            source_bin.display()
        );
    }

    let joom_dest = PathBuf::from(SYSTEM_JOOM_PATH);
    if source_joom.exists() && source_joom != joom_dest {
        fs::copy(source_joom, &joom_dest).with_context(|| {
            format!(
                "Failed to copy {} to {} (missing sudo?)",
                source_joom.display(),
                joom_dest.display()
            )
        })?;
    }

    let dest = PathBuf::from(SYSTEM_BIN_PATH);
    if source_bin != dest {
        fs::copy(source_bin, &dest).with_context(|| {
            format!(
                "Failed to copy {} to {} (missing sudo?)",
                source_bin.display(),
                dest.display()
            )
        })?;
    }

    let unit = render_system_unit(&dest, config_path, dry_run);
    let unit_path = PathBuf::from(SYSTEM_UNIT_PATH);
    fs::write(&unit_path, unit).with_context(|| {
        format!(
            "Failed to write {} (missing sudo?)",
            unit_path.display()
        )
    })?;

    run_systemctl(&["daemon-reload"], false)?;
    run_systemctl(&["enable", "--now", UNIT_NAME], false)?;

    Ok(unit_path)
}

pub fn uninstall_system_service() -> Result<()> {
    let _ = run_systemctl(&["disable", "--now", UNIT_NAME], false);
    remove_if_exists(Path::new(SYSTEM_UNIT_PATH))?;
    remove_if_exists(Path::new(SYSTEM_JOOM_PATH))?;
    remove_if_exists(Path::new(SYSTEM_BIN_PATH))?;
    let _ = run_systemctl(&["daemon-reload"], false);
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<()> {
    if path.exists() {
        fs::remove_file(path)
            .with_context(|| format!("Failed to remove {}", path.display()))?;
    }
    Ok(())
}

pub struct UserInstallResult {
    pub local_bin: PathBuf,
    pub joom_dest: PathBuf,
    pub daemon_dest: PathBuf,
    pub unit_path: PathBuf,
    pub in_path: bool,
}

/// Install both `joom` and `joom-daemon` into `~/.local/bin` and enable the user systemd unit.
pub fn install_user_service(
    source_joom: &Path,
    source_daemon: &Path,
    config_path: Option<&Path>,
    dry_run: bool,
) -> Result<UserInstallResult> {
    if !source_daemon.exists() {
        bail!(
            "Binary not found: {} (build it first with `make build` or `make release`)",
            source_daemon.display()
        );
    }

    let local_bin = local_bin_dir()?;
    fs::create_dir_all(&local_bin)
        .with_context(|| format!("Failed to create {}", local_bin.display()))?;

    let joom_dest = local_bin.join("joom");
    if source_joom.exists() && source_joom != joom_dest {
        fs::copy(source_joom, &joom_dest).with_context(|| {
            format!(
                "Failed to copy {} to {}",
                source_joom.display(),
                joom_dest.display()
            )
        })?;
    }

    let daemon_dest = local_bin.join("joom-daemon");
    if source_daemon != daemon_dest {
        fs::copy(source_daemon, &daemon_dest).with_context(|| {
            format!(
                "Failed to copy {} to {}",
                source_daemon.display(),
                daemon_dest.display()
            )
        })?;
    }

    let unit_path = user_unit_path()?;
    if let Some(parent) = unit_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    let unit = render_user_unit(&daemon_dest, config_path, dry_run);
    fs::write(&unit_path, unit)
        .with_context(|| format!("Failed to write {}", unit_path.display()))?;

    run_systemctl(&["daemon-reload"], true)?;
    run_systemctl(&["enable", "--now", UNIT_NAME], true)?;

    let in_path = is_dir_in_path(&local_bin);
    Ok(UserInstallResult {
        local_bin,
        joom_dest,
        daemon_dest,
        unit_path,
        in_path,
    })
}

pub fn uninstall_user_service() -> Result<()> {
    let _ = run_systemctl(&["disable", "--now", UNIT_NAME], true);
    remove_if_exists(&user_unit_path()?)?;
    if let Ok(local_bin) = local_bin_dir() {
        remove_if_exists(&local_bin.join("joom"))?;
        remove_if_exists(&local_bin.join("joom-daemon"))?;
    }
    let _ = run_systemctl(&["daemon-reload"], true);
    Ok(())
}

pub fn has_user_unit() -> bool {
    user_unit_path().map(|p| p.exists()).unwrap_or(false)
}

pub fn has_system_unit() -> bool {
    Path::new(SYSTEM_UNIT_PATH).exists()
}

pub fn run_systemctl(args: &[&str], user_scope: bool) -> Result<()> {
    let mut cmd = Command::new("systemctl");
    if user_scope {
        cmd.arg("--user");
    }
    let status = cmd
        .args(args)
        .status()
        .with_context(|| format!("Failed to run systemctl {}", args.join(" ")))?;
    if !status.success() {
        bail!("systemctl {} exited with status {status}", args.join(" "));
    }
    Ok(())
}
