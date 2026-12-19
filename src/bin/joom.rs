use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, Gauge, List, ListItem, Paragraph, Row, Table, Tabs, Wrap,
};
use ratatui::{Frame, Terminal};

use jle_oom::domain::health::{OomSource, Severity, SystemReport};
use jle_oom::domain::memory::fmt_kib;
use jle_oom::domain::policy::Policy;
use jle_oom::sup::{config, earlyoom, events, notify, report, systemd};

#[derive(Debug, Parser)]
#[command(name = "joom", version, about = "CLI and TUI for jle-oom")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Show system status and recommendations (red / orange / green)
    Status,
    /// Open the interactive terminal UI (TUI)
    Tui {
        /// Refresh interval in seconds
        #[arg(long, default_value_t = 2)]
        refresh_secs: u64,
    },
    /// Show recent OOM events (earlyoom, kernel, joom-daemon)
    Events {
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long, value_enum, default_value_t = SourceFilter::All)]
        source: SourceFilter,
        /// Filter by exact day (YYYY-MM-DD)
        #[arg(long)]
        day: Option<String>,
        /// Save filtered events to a Markdown file
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Manage the joom-daemon TOML config file
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Install and start joom-daemon as a systemd service (system with sudo or --user without sudo)
    Install {
        /// Install in user mode (`~/.local/bin` and `systemd --user`, no sudo)
        #[arg(long)]
        user: bool,
        /// Path to the joom-daemon binary to copy
        #[arg(long)]
        bin_path: Option<PathBuf>,
        /// Path to the TOML config file
        #[arg(long)]
        config: Option<PathBuf>,
        /// Install service in --dry-run mode (does not kill processes)
        #[arg(long)]
        dry_run: bool,
        /// Allow installing a debug build (by default only release/musl binaries are allowed)
        #[arg(long)]
        allow_debug: bool,
    },
    /// Stop, disable, and remove the joom-daemon systemd service
    Uninstall {
        /// Uninstall the user service (`systemd --user`)
        #[arg(long)]
        user: bool,
    },
    /// Start the joom-daemon systemd service
    Start {
        #[arg(long)]
        user: bool,
    },
    /// Stop the joom-daemon systemd service
    Stop {
        #[arg(long)]
        user: bool,
    },
    /// Send a test desktop notification (via notify-send / D-Bus, 1s timeout)
    TestNotify,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SourceFilter {
    All,
    Earlyoom,
    Kernel,
    Joom,
}

#[derive(Debug, Subcommand)]
enum ConfigAction {
    /// Show the effective configuration
    Show {
        #[arg(long)]
        path: Option<PathBuf>,
    },
    /// Write the default TOML configuration
    Init {
        #[arg(long)]
        path: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Commands::Status) {
        Commands::Status => cmd_status(),
        Commands::Tui { refresh_secs } => cmd_tui(Duration::from_secs(refresh_secs.max(1))),
        Commands::Events {
            limit,
            source,
            day,
            out,
        } => cmd_events(limit, source, day.as_deref(), out.as_deref()),
        Commands::Config { action } => cmd_config(action),
        Commands::Install {
            user,
            bin_path,
            config: cfg_path,
            dry_run,
            allow_debug,
        } => {
            let src_daemon = bin_path.unwrap_or_else(default_daemon_bin_path);
            let src_joom = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("joom"));
            ensure_release_for_install(&src_daemon, &src_joom, allow_debug)?;
            if user {
                let res = systemd::install_user_service(
                    &src_joom,
                    &src_daemon,
                    cfg_path.as_deref(),
                    dry_run,
                )?;
                println!("Installed in user mode:");
                println!("  joom:    {}", res.joom_dest.display());
                println!("  daemon:  {}", res.daemon_dest.display());
                println!("  unit:    {}", res.unit_path.display());
                if res.in_path {
                    println!("  PATH:    OK ({} is in PATH)", res.local_bin.display());
                } else {
                    println!(
                        "  PATH:    WARN ({} is not in PATH; add it in ~/.bashrc / ~/.zshrc)",
                        res.local_bin.display()
                    );
                }
            } else {
                let unit_path = systemd::install_system_service(
                    &src_joom,
                    &src_daemon,
                    cfg_path.as_deref(),
                    dry_run,
                )?;
                println!(
                    "Service installed and started: {} (joom: {}, daemon: {})",
                    unit_path.display(),
                    systemd::SYSTEM_JOOM_PATH,
                    systemd::SYSTEM_BIN_PATH
                );
            }
            Ok(())
        }
        Commands::Uninstall { user } => {
            if user {
                systemd::uninstall_user_service()?;
                println!(
                    "User service {} and ~/.local/bin/{{joom,joom-daemon}} removed.",
                    systemd::UNIT_NAME
                );
            } else {
                systemd::uninstall_system_service()?;
                println!(
                    "Service {} and /usr/local/bin/{{joom,joom-daemon}} removed.",
                    systemd::UNIT_NAME
                );
            }
            Ok(())
        }
        Commands::Start { user } => systemd::run_systemctl(&["start", systemd::UNIT_NAME], user),
        Commands::Stop { user } => systemd::run_systemctl(&["stop", systemd::UNIT_NAME], user),
        Commands::TestNotify => match notify::send_test(
            "jle-oom test",
            "Test desktop notification from joom",
        ) {
            Ok(msg) => {
                println!("OK: {msg}");
                Ok(())
            }
            Err(err) => anyhow::bail!("{err}"),
        },
    }
}

fn ensure_release_for_install(
    daemon_bin: &std::path::Path,
    joom_bin: &std::path::Path,
    allow_debug: bool,
) -> Result<()> {
    if allow_debug {
        return Ok(());
    }
    let daemon_is_debug = daemon_bin.display().to_string().contains("/target/debug/");
    let joom_is_debug = cfg!(debug_assertions)
        || joom_bin.display().to_string().contains("/target/debug/");

    if daemon_is_debug || joom_is_debug {
        anyhow::bail!(
            "Refusing to install a debug build (daemon: {}, joom: {}). Build release first with `make release` (or `make musl`), or pass --allow-debug.",
            daemon_bin.display(),
            joom_bin.display()
        );
    }
    Ok(())
}

fn default_daemon_bin_path() -> PathBuf {
    let musl = PathBuf::from("target/x86_64-unknown-linux-musl/release/joom-daemon");
    let release = PathBuf::from("target/release/joom-daemon");
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("joom-daemon");
        if sibling.exists() && !sibling.display().to_string().contains("/target/debug/") {
            return sibling;
        }
    }
    if release.exists() {
        return release;
    }
    if musl.exists() {
        return musl;
    }
    release
}

fn ansi_badge(sev: Severity) -> &'static str {
    match sev {
        Severity::Green => "\x1b[32m[OK  ]\x1b[0m",
        Severity::Orange => "\x1b[33m[WARN]\x1b[0m",
        Severity::Red => "\x1b[31m[CRIT]\x1b[0m",
    }
}

fn cmd_status() -> Result<()> {
    let rep = report::collect_system_report(10)?;

    println!("=== jle-oom (joom status) ===");
    println!(
        "Available RAM: {} / {} ({:.1}%) | Free Swap: {} / {} ({:.1}%){}",
        fmt_kib(rep.memory.mem_available_kib),
        fmt_kib(rep.memory.mem_total_kib),
        rep.memory.mem_available_pct(),
        fmt_kib(rep.memory.swap_free_kib),
        fmt_kib(rep.memory.swap_total_kib),
        rep.memory.swap_free_pct(),
        rep.memory
            .swappiness
            .map(|s| format!(" | swappiness={s}"))
            .unwrap_or_default()
    );
    println!();

    println!("Checks:");
    for check in &rep.checks {
        println!(
            "  {} {:<14} {}",
            ansi_badge(check.severity),
            check.area,
            check.summary
        );
        if let Some(details) = &check.details {
            println!("         · {details}");
        }
        if let Some(rec) = &check.recommendation {
            println!("         -> {rec}");
        }
    }

    println!();
    println!("Top process families by RSS:");
    for fam in rep.families.iter().take(8) {
        println!(
            "  {:<18} {:>4} proc(s)  {:>10}",
            fam.name,
            fam.count,
            fmt_kib(fam.total_rss_kib)
        );
    }

    if !rep.recent_events.is_empty() {
        println!();
        println!("Recent OOM events ({}):", rep.recent_events.len());
        for ev in rep.recent_events.iter().take(5) {
            println!(
                "  [{}] {} {}",
                ev.source.label(),
                ev.timestamp,
                truncate(&ev.message, 100)
            );
        }
    }

    Ok(())
}

fn cmd_events(
    limit: usize,
    source: SourceFilter,
    day: Option<&str>,
    out: Option<&std::path::Path>,
) -> Result<()> {
    let all = events::read_recent_events(limit.saturating_mul(4).max(200));
    let filtered: Vec<_> = all
        .into_iter()
        .filter(|e| match source {
            SourceFilter::All => true,
            SourceFilter::Earlyoom => e.source == OomSource::EarlyOom,
            SourceFilter::Kernel => e.source == OomSource::Kernel,
            SourceFilter::Joom => e.source == OomSource::JoomDaemon,
        })
        .filter(|e| match day {
            Some(d) => e.timestamp.starts_with(d),
            None => true,
        })
        .take(limit)
        .collect();

    if let Some(path) = out {
        let label = day.unwrap_or("all days");
        events::save_events_report(path, &filtered, label)?;
        println!("Saved {} events to {}", filtered.len(), path.display());
        return Ok(());
    }

    if filtered.is_empty() {
        println!("No OOM events found for the selected filter.");
        return Ok(());
    }

    for ev in filtered {
        println!("[{:<11}] {} {}", ev.source.label(), ev.timestamp, ev.message);
    }
    Ok(())
}

fn cmd_config(action: ConfigAction) -> Result<()> {
    match action {
        ConfigAction::Show { path } => {
            let target = path.unwrap_or_else(config::default_config_path);
            let policy = config::load_policy(Some(&target))?;
            println!("# Path: {}", target.display());
            println!("{}", toml::to_string_pretty(&policy)?);
            Ok(())
        }
        ConfigAction::Init { path } => {
            let target = path.unwrap_or_else(config::default_config_path);
            config::save_default_policy(&target)?;
            println!("Default configuration written to {}", target.display());
            Ok(())
        }
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Tabs,
    Content,
}

struct TuiApp {
    tab: usize,
    focus: Focus,
    confirm_quit: bool,
    /// `None` = all days, `Some(idx)` = index in `event_days`
    event_day_idx: Option<usize>,
    event_source: SourceFilter,
    event_scroll: usize,
    family_scroll: usize,
    family_selected: usize,
    show_family_detail: bool,
    family_detail_scroll: usize,
    config_scroll: usize,
    service_selected: usize,
    config_path: PathBuf,
    policy: Policy,
    status_flash: Option<(String, Instant)>,
    report: SystemReport,
    last_refresh: Instant,
    refresh_interval: Duration,
}

impl TuiApp {
    fn new(refresh_interval: Duration) -> Result<Self> {
        let config_path = config::default_config_path();
        let policy = config::load_policy(Some(&config_path)).unwrap_or_default();
        Ok(Self {
            tab: 0,
            focus: Focus::Tabs,
            confirm_quit: false,
            event_day_idx: None,
            event_source: SourceFilter::All,
            event_scroll: 0,
            family_scroll: 0,
            family_selected: 0,
            show_family_detail: false,
            family_detail_scroll: 0,
            config_scroll: 0,
            service_selected: 0,
            config_path,
            policy,
            status_flash: None,
            report: report::collect_system_report(300)?,
            last_refresh: Instant::now(),
            refresh_interval,
        })
    }

    fn refresh(&mut self) -> Result<()> {
        self.report = report::collect_system_report(300)?;
        self.config_path = config::default_config_path();
        self.policy = config::load_policy(Some(&self.config_path)).unwrap_or_default();
        self.last_refresh = Instant::now();
        let days = events::available_days(&self.report.recent_events);
        if let Some(idx) = self.event_day_idx
            && idx >= days.len()
        {
            self.event_day_idx = None;
        }
        if !self.report.families.is_empty() && self.family_selected >= self.report.families.len() {
            self.family_selected = self.report.families.len() - 1;
        }
        Ok(())
    }

    fn event_days(&self) -> Vec<String> {
        events::available_days(&self.report.recent_events)
    }

    fn filtered_events(&self) -> Vec<&jle_oom::domain::health::OomEvent> {
        let days = self.event_days();
        let selected_day = self.event_day_idx.and_then(|i| days.get(i));
        self.report
            .recent_events
            .iter()
            .filter(|e| match self.event_source {
                SourceFilter::All => true,
                SourceFilter::Earlyoom => e.source == OomSource::EarlyOom,
                SourceFilter::Kernel => e.source == OomSource::Kernel,
                SourceFilter::Joom => e.source == OomSource::JoomDaemon,
            })
            .filter(|e| match selected_day {
                Some(d) => e.timestamp.starts_with(d.as_str()),
                None => true,
            })
            .collect()
    }

    fn cycle_source(&mut self) {
        self.event_source = match self.event_source {
            SourceFilter::All => SourceFilter::Earlyoom,
            SourceFilter::Earlyoom => SourceFilter::Kernel,
            SourceFilter::Kernel => SourceFilter::Joom,
            SourceFilter::Joom => SourceFilter::All,
        };
        self.event_scroll = 0;
    }

    fn flash(&mut self, msg: impl Into<String>) {
        self.status_flash = Some((msg.into(), Instant::now()));
    }

    fn init_config(&mut self) {
        let msg = match config::save_default_policy(&self.config_path) {
            Ok(()) => {
                self.policy = config::load_policy(Some(&self.config_path)).unwrap_or_default();
                format!("Config saved to {}", self.config_path.display())
            }
            Err(err) => format!("Failed to save config: {err}"),
        };
        self.flash(msg);
    }

    fn service_action(&mut self, verb: &str) {
        let user_scope = systemd::has_user_unit() && !systemd::has_system_unit();
        let scope_flag = if user_scope { "--user " } else { "" };
        let msg = match systemd::run_systemctl(&[verb, systemd::UNIT_NAME], user_scope) {
            Ok(()) => {
                let _ = self.refresh();
                format!("systemctl {scope_flag}{verb} {} OK", systemd::UNIT_NAME)
            }
            Err(err) => format!("Failed to run {verb}: {err} (need sudo?)"),
        };
        self.flash(msg);
    }

    fn install_user(&mut self) {
        let src_joom = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("joom"));
        let src_daemon = default_daemon_bin_path();
        if let Err(err) = ensure_release_for_install(&src_daemon, &src_joom, false) {
            self.flash(err.to_string());
            return;
        }
        let msg = match systemd::install_user_service(
            &src_joom,
            &src_daemon,
            self.config_path
                .exists()
                .then_some(self.config_path.as_path()),
            false,
        ) {
            Ok(res) => {
                let _ = self.refresh();
                if res.in_path {
                    format!(
                        "Installed in {} (PATH OK) and --user service active",
                        res.local_bin.display()
                    )
                } else {
                    format!(
                        "Installed in {} (NOT in PATH!) and --user service active",
                        res.local_bin.display()
                    )
                }
            }
            Err(err) => format!("Failed installing in ~/.local/bin: {err}"),
        };
        self.flash(msg);
    }

    fn uninstall_user(&mut self) {
        let msg = match systemd::uninstall_user_service() {
            Ok(()) => {
                let _ = self.refresh();
                format!("User service {} uninstalled", systemd::UNIT_NAME)
            }
            Err(err) => format!("Failed uninstalling --user service: {err}"),
        };
        self.flash(msg);
    }

    fn run_sudo_in_terminal(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
        subargs: &[String],
    ) {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("joom"));
        let _ = disable_raw_mode();
        let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
        let _ = terminal.show_cursor();

        println!(
            "\n>>> Running: sudo {} {}\n",
            exe.display(),
            subargs.join(" ")
        );
        let status = std::process::Command::new("sudo")
            .arg(&exe)
            .args(subargs)
            .status();

        match &status {
            Ok(s) if s.success() => println!("\n[OK] Command completed."),
            Ok(s) => println!("\n[WARN] Command exited with status {s}."),
            Err(err) => println!("\n[ERROR] Failed to launch sudo: {err}"),
        }
        println!("Press Enter to return to joom tui...");
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);

        let _ = enable_raw_mode();
        let _ = execute!(terminal.backend_mut(), EnterAlternateScreen);
        let _ = terminal.clear();

        let _ = self.refresh();
        let msg = match status {
            Ok(s) if s.success() => format!("sudo joom {} OK", subargs.join(" ")),
            Ok(s) => format!("sudo joom {} exited with {s}", subargs.join(" ")),
            Err(err) => format!("Failed to run sudo: {err}"),
        };
        self.flash(msg);
    }

    fn execute_service_menu_item(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    ) {
        match self.service_selected {
            0 => self.run_system_install(terminal, true),
            1 => self.run_system_install(terminal, false),
            2 => self.run_sudo_in_terminal(terminal, &["start".into()]),
            3 => self.run_sudo_in_terminal(terminal, &["stop".into()]),
            4 => self.run_sudo_in_terminal(terminal, &["uninstall".into()]),
            5 => self.install_user(),
            6 => self.service_action("start"),
            7 => self.service_action("stop"),
            8 => self.service_action("restart"),
            9 => self.uninstall_user(),
            _ => match notify::send_test(
                "jle-oom test",
                "Test desktop notification from joom tui",
            ) {
                Ok(msg) => self.flash(format!("OK: {msg}")),
                Err(err) => self.flash(format!("WARN: {err}")),
            },
        }
    }

    fn run_system_install(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
        dry_run: bool,
    ) {
        let daemon = default_daemon_bin_path();
        let joom_bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("joom"));
        if let Err(err) = ensure_release_for_install(&daemon, &joom_bin, false) {
            self.flash(err.to_string());
            return;
        }
        let mut args = vec![
            "install".to_string(),
            "--bin-path".to_string(),
            daemon.display().to_string(),
        ];
        if self.config_path.exists() {
            args.push("--config".to_string());
            args.push(self.config_path.display().to_string());
        }
        if dry_run {
            args.push("--dry-run".to_string());
        }
        self.run_sudo_in_terminal(terminal, &args);
    }

    fn cycle_day(&mut self, forward: bool) {
        let days = self.event_days();
        if days.is_empty() {
            self.event_day_idx = None;
            return;
        }
        let total = days.len() + 1; // 0 = Todos, 1..=len = days
        let cur = self.event_day_idx.map(|i| i + 1).unwrap_or(0);
        let next = if forward {
            (cur + 1) % total
        } else {
            (cur + total - 1) % total
        };
        self.event_day_idx = if next == 0 { None } else { Some(next - 1) };
        self.event_scroll = 0;
    }

    fn export_events(&mut self) {
        let days = self.event_days();
        let day_label = self
            .event_day_idx
            .and_then(|i| days.get(i).cloned())
            .unwrap_or_else(|| "all".to_string());
        let filename = format!("oom-events-{day_label}.md");
        let path = PathBuf::from(&filename);
        let filtered: Vec<_> = self.filtered_events().into_iter().cloned().collect();
        let msg = match events::save_events_report(&path, &filtered, &day_label) {
            Ok(()) => format!("Saved {} events to {filename}", filtered.len()),
            Err(err) => format!("Failed to save {filename}: {err}"),
        };
        self.status_flash = Some((msg, Instant::now()));
    }
}

fn cmd_tui(refresh_interval: Duration) -> Result<()> {
    enable_raw_mode().context("Failed to enable raw mode")?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = run_tui_loop(&mut terminal, refresh_interval);

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    res
}

fn run_tui_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    refresh_interval: Duration,
) -> Result<()> {
    let mut app = TuiApp::new(refresh_interval)?;

    loop {
        terminal.draw(|frame| draw_tui(frame, &app))?;

        let timeout = app
            .refresh_interval
            .saturating_sub(app.last_refresh.elapsed());
        if event::poll(timeout)?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            let is_ctrl_c =
                key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
            let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

            if app.confirm_quit {
                match key.code {
                    KeyCode::Char('s')
                    | KeyCode::Char('S')
                    | KeyCode::Char('y')
                    | KeyCode::Char('Y')
                    | KeyCode::Enter => return Ok(()),
                    _ if is_ctrl_c => return Ok(()),
                    _ => app.confirm_quit = false,
                }
            } else if app.show_family_detail {
                match key.code {
                    _ if is_ctrl_c => app.confirm_quit = true,
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                        app.show_family_detail = false;
                        app.family_detail_scroll = 0;
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        app.family_detail_scroll = app.family_detail_scroll.saturating_add(1);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        app.family_detail_scroll = app.family_detail_scroll.saturating_sub(1);
                    }
                    KeyCode::PageDown => {
                        app.family_detail_scroll = app.family_detail_scroll.saturating_add(10);
                    }
                    KeyCode::PageUp => {
                        app.family_detail_scroll = app.family_detail_scroll.saturating_sub(10);
                    }
                    KeyCode::Char('r') => app.refresh()?,
                    _ => {}
                }
            } else {
                match key.code {
                    _ if is_ctrl_c => app.confirm_quit = true,
                    KeyCode::Char('q') => return Ok(()),
                    KeyCode::Char('r') => app.refresh()?,
                    KeyCode::Char('1') => {
                        app.tab = 0;
                        app.focus = Focus::Tabs;
                    }
                    KeyCode::Char('2') => {
                        app.tab = 1;
                        app.focus = Focus::Tabs;
                    }
                    KeyCode::Char('3') => {
                        app.tab = 2;
                        app.focus = Focus::Tabs;
                    }
                    KeyCode::Char('4') => {
                        app.tab = 3;
                        app.focus = Focus::Tabs;
                    }
                    KeyCode::Char('5') => {
                        app.tab = 4;
                        app.focus = Focus::Tabs;
                    }
                    KeyCode::Tab => {
                        app.tab = (app.tab + 1) % 5;
                        app.focus = Focus::Tabs;
                    }
                    KeyCode::BackTab => {
                        app.tab = (app.tab + 4) % 5;
                        app.focus = Focus::Tabs;
                    }
                    KeyCode::Right if has_ctrl => {
                        app.tab = (app.tab + 1) % 5;
                        app.focus = Focus::Tabs;
                    }
                    KeyCode::Left if has_ctrl => {
                        app.tab = (app.tab + 4) % 5;
                        app.focus = Focus::Tabs;
                    }
                    // Focus on tab bar: ←/→ change tabs, ↓/Enter enters content, Esc confirms quit
                    _ if app.focus == Focus::Tabs => match key.code {
                        KeyCode::Right => app.tab = (app.tab + 1) % 5,
                        KeyCode::Left => app.tab = (app.tab + 4) % 5,
                        KeyCode::Down | KeyCode::Char('j') | KeyCode::Enter if app.tab != 0 => {
                            app.focus = Focus::Content;
                        }
                        KeyCode::Esc => app.confirm_quit = true,
                        KeyCode::Char('f') if app.tab == 2 => app.cycle_source(),
                        KeyCode::Char('e') | KeyCode::Char('s') if app.tab == 2 => {
                            app.export_events();
                        }
                        KeyCode::Char('i') if app.tab == 3 => app.init_config(),
                        _ => {}
                    },
                    // Focus inside tab content: Esc returns focus to tab bar
                    _ => match key.code {
                        KeyCode::Esc => app.focus = Focus::Tabs,
                        KeyCode::Right | KeyCode::Char('d') | KeyCode::Char(']')
                            if app.tab == 2 =>
                        {
                            app.cycle_day(true);
                        }
                        KeyCode::Left | KeyCode::Char('[') if app.tab == 2 => {
                            app.cycle_day(false);
                        }
                        KeyCode::Char('f') if app.tab == 2 => app.cycle_source(),
                        KeyCode::Char('e') | KeyCode::Char('s') if app.tab == 2 => {
                            app.export_events();
                        }
                        KeyCode::Char('i') if app.tab == 3 => app.init_config(),
                        KeyCode::Down | KeyCode::Char('j') if app.tab == 4 => {
                            app.service_selected = (app.service_selected + 1) % SERVICE_MENU.len();
                        }
                        KeyCode::Up | KeyCode::Char('k') if app.tab == 4 => {
                            app.service_selected =
                                (app.service_selected + SERVICE_MENU.len() - 1) % SERVICE_MENU.len();
                        }
                        KeyCode::Enter if app.tab == 4 => {
                            app.execute_service_menu_item(terminal);
                        }
                        KeyCode::Enter if app.tab == 1 && !app.report.families.is_empty() => {
                            app.show_family_detail = true;
                            app.family_detail_scroll = 0;
                        }
                        KeyCode::Down | KeyCode::Char('j') if app.tab == 1 => {
                            let max = app.report.families.len().saturating_sub(1);
                            app.family_selected = (app.family_selected + 1).min(max);
                        }
                        KeyCode::Up | KeyCode::Char('k') if app.tab == 1 => {
                            app.family_selected = app.family_selected.saturating_sub(1);
                        }
                        KeyCode::PageDown if app.tab == 1 => {
                            let max = app.report.families.len().saturating_sub(1);
                            app.family_selected = (app.family_selected + 12).min(max);
                        }
                        KeyCode::PageUp if app.tab == 1 => {
                            app.family_selected = app.family_selected.saturating_sub(12);
                        }
                        KeyCode::Down | KeyCode::Char('j') if app.tab == 3 => {
                            let lines = toml::to_string_pretty(&app.policy)
                                .map(|t| t.lines().count())
                                .unwrap_or(0);
                            app.config_scroll =
                                (app.config_scroll + 1).min(lines.saturating_sub(1));
                        }
                        KeyCode::Up | KeyCode::Char('k') if app.tab == 3 => {
                            app.config_scroll = app.config_scroll.saturating_sub(1);
                        }
                        KeyCode::PageDown if app.tab == 3 => {
                            let lines = toml::to_string_pretty(&app.policy)
                                .map(|t| t.lines().count())
                                .unwrap_or(0);
                            app.config_scroll =
                                (app.config_scroll + 10).min(lines.saturating_sub(1));
                        }
                        KeyCode::PageUp if app.tab == 3 => {
                            app.config_scroll = app.config_scroll.saturating_sub(10);
                        }
                        KeyCode::Down | KeyCode::Char('j') if app.tab == 2 => {
                            let max = app.filtered_events().len().saturating_sub(1);
                            app.event_scroll = (app.event_scroll + 1).min(max);
                        }
                        KeyCode::Up | KeyCode::Char('k') if app.tab == 2 => {
                            app.event_scroll = app.event_scroll.saturating_sub(1);
                        }
                        KeyCode::PageDown if app.tab == 2 => {
                            let max = app.filtered_events().len().saturating_sub(1);
                            app.event_scroll = (app.event_scroll + 15).min(max);
                        }
                        KeyCode::PageUp if app.tab == 2 => {
                            app.event_scroll = app.event_scroll.saturating_sub(15);
                        }
                        _ => {}
                    },
                }
            }
        }

        if app.last_refresh.elapsed() >= app.refresh_interval {
            app.refresh()?;
        }
    }
}

fn severity_color(sev: Severity) -> Color {
    match sev {
        Severity::Green => Color::Green,
        Severity::Orange => Color::Rgb(255, 165, 0),
        Severity::Red => Color::Red,
    }
}

fn draw_tui(frame: &mut Frame, app: &TuiApp) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(1),
        ])
        .split(frame.area());

    // Header gauges
    let gauge_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(chunks[0]);

    let mem = &app.report.memory;
    let used_ratio = if mem.mem_total_kib > 0 {
        (mem.mem_used_kib() as f64 / mem.mem_total_kib as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mem_color = if mem.mem_available_pct() < 12.0 {
        Color::Red
    } else if mem.mem_available_pct() < 25.0 {
        Color::Rgb(255, 165, 0)
    } else {
        Color::Green
    };
    let ram_gauge = Gauge::default()
        .block(Block::default().title(" Used RAM ").borders(Borders::ALL))
        .gauge_style(Style::default().fg(mem_color))
        .ratio(used_ratio)
        .label(format!(
            "{} / {} (free {:.1}%)",
            fmt_kib(mem.mem_used_kib()),
            fmt_kib(mem.mem_total_kib),
            mem.mem_available_pct()
        ));
    frame.render_widget(ram_gauge, gauge_chunks[0]);

    let swap_ratio = if mem.swap_total_kib > 0 {
        (mem.swap_used_kib() as f64 / mem.swap_total_kib as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let swap_gauge = Gauge::default()
        .block(Block::default().title(" Used Swap ").borders(Borders::ALL))
        .gauge_style(Style::default().fg(Color::Cyan))
        .ratio(swap_ratio)
        .label(format!(
            "{} / {} (free {:.1}%)",
            fmt_kib(mem.swap_used_kib()),
            fmt_kib(mem.swap_total_kib),
            mem.swap_free_pct()
        ));
    frame.render_widget(swap_gauge, gauge_chunks[1]);

    // Tabs
    let titles = [
        "1: Status & checks",
        "2: Families",
        "3: OOM Events",
        "4: Config",
        "5: Service",
    ]
    .into_iter()
    .map(Line::from)
    .collect::<Vec<_>>();
    let tabs_border = if app.focus == Focus::Tabs {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .title(format!(" jle-oom v{} ", env!("CARGO_PKG_VERSION")))
                .borders(Borders::ALL)
                .border_style(tabs_border),
        )
        .select(app.tab)
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(tabs, chunks[1]);

    match app.tab {
        0 => draw_checks_tab(frame, chunks[2], app),
        1 => draw_families_tab(frame, chunks[2], app),
        2 => draw_events_tab(frame, chunks[2], app),
        3 => draw_config_tab(frame, chunks[2], app),
        _ => draw_service_tab(frame, chunks[2], app),
    }

    let flash = app
        .status_flash
        .as_ref()
        .filter(|(_, ts)| ts.elapsed() < Duration::from_secs(6))
        .map(|(msg, _)| msg.as_str());
    let footer_text = if let Some(msg) = flash {
        format!(" {msg} ")
    } else if app.show_family_detail {
        " [↑↓ / PgUp / PgDn] Scroll   [Enter / Esc / q] Close detail   [r] Refresh ".into()
    } else if app.focus == Focus::Tabs {
        if app.tab == 0 {
            " [←→ / 1-5 / Tab] Switch tabs   [r] Refresh   [Esc / Ctrl+C] Quit ".into()
        } else {
            " [←→ / 1-5 / Tab] Switch tabs   [↓ / Enter] Focus tab content   [r] Refresh   [Esc / Ctrl+C] Quit ".into()
        }
    } else if app.tab == 2 {
        " [←→/d] Day  [↑↓/PgUp/PgDn] Scroll  [f] Source  [e] Export .md  [Esc] Back to tabs  [q/Ctrl+C] Quit ".into()
    } else if app.tab == 1 {
        " [↑↓/PgUp/PgDn] Select  [Enter] Inspect family  [Esc] Back to tabs  [r] Refresh  [q/Ctrl+C] Quit ".into()
    } else if app.tab == 3 {
        " [i] Write default config  [↑↓/PgUp/PgDn] Scroll  [Esc] Back to tabs  [q/Ctrl+C] Quit ".into()
    } else if app.tab == 4 {
        " [↑↓] Select action  [Enter] Run  [Esc] Back to tabs  [r] Refresh  [q/Ctrl+C] Quit ".into()
    } else {
        " [1-5 / Tab / Ctrl+←→] Tabs   [r] Refresh   [q / Ctrl+C] Quit ".into()
    };
    let footer_style = if flash.is_some() {
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let footer = Paragraph::new(footer_text).style(footer_style);
    frame.render_widget(footer, chunks[3]);

    if app.show_family_detail {
        draw_family_detail_popup(frame, app);
    }

    if app.confirm_quit {
        draw_confirm_quit(frame);
    }
}

fn draw_confirm_quit(frame: &mut Frame) {
    let area = centered_rect(54, 5, frame.area());
    frame.render_widget(Clear, area);
    let text = vec![
        Line::from(Span::styled(
            "Quit joom tui?",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("  [y / Enter / Ctrl+C] Yes     [n / Esc] No"),
    ];
    let popup = Paragraph::new(text).block(
        Block::default()
            .title(" Confirm exit ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Yellow)),
    );
    frame.render_widget(popup, area);
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

fn draw_checks_tab(frame: &mut Frame, area: ratatui::layout::Rect, app: &TuiApp) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(6)])
        .split(area);

    let mut lines: Vec<Line> = Vec::new();
    for c in &app.report.checks {
        let color = severity_color(c.severity);
        lines.push(Line::from(vec![
            Span::styled(
                format!("[{:^4}] ", c.severity.label()),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:<14} ", c.area),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(&c.summary),
        ]));
        if let Some(details) = &c.details {
            lines.push(Line::from(Span::styled(
                format!("        · {details}"),
                Style::default().fg(Color::Cyan),
            )));
        }
        if let Some(rec) = &c.recommendation {
            lines.push(Line::from(Span::styled(
                format!("        → {rec}"),
                Style::default().fg(Color::Gray),
            )));
        }
    }

    let checks = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Health checks & recommendations ")
                .borders(Borders::ALL),
        );
    frame.render_widget(checks, chunks[0]);

    let info_lines = vec![
        Line::from(vec![
            Span::styled("· Low RAM: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("sends SIGTERM (then SIGKILL) to the largest killable process family before the kernel OOM killer triggers."),
        ]),
        Line::from(vec![
            Span::styled("· PSI pressure: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("acts when /proc/pressure/memory exceeds the configured threshold (detects real thrashing)."),
        ]),
        Line::from(vec![
            Span::styled("· Process storms: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("kills entire families (e.g. dozens of git, cc1plus, make, gmake) consuming RAM together."),
        ]),
        Line::from(vec![
            Span::styled("· Protection: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("never touches systemd, sshd, desktop or earlyoom; also audits zram/zswap, earlyoom and OOM events."),
        ]),
    ];
    let info = Paragraph::new(info_lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" What jle-oom (joom-daemon) protects against ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::DarkGray)),
        );
    frame.render_widget(info, chunks[1]);
}

fn draw_families_tab(frame: &mut Frame, area: ratatui::layout::Rect, app: &TuiApp) {
    let max_rss = app
        .report
        .families
        .first()
        .map(|f| f.total_rss_kib.max(1))
        .unwrap_or(1);
    let mem_total = app.report.memory.mem_total_kib.max(1);
    let visible_rows = area.height.saturating_sub(3).max(1) as usize;
    let selected = app
        .family_selected
        .min(app.report.families.len().saturating_sub(1));
    let start = if selected >= app.family_scroll + visible_rows {
        selected + 1 - visible_rows
    } else if selected < app.family_scroll {
        selected
    } else {
        app.family_scroll
    };

    let rows: Vec<Row> = app
        .report
        .families
        .iter()
        .enumerate()
        .skip(start)
        .take(visible_rows)
        .map(|(idx, f)| {
            let is_selected = app.focus == Focus::Content && idx == selected;
            let (role_text, role_color) = if app.policy.is_avoided(&f.name) {
                ("PROT", Color::Green)
            } else if app.policy.is_soft_avoided(&f.name) {
                ("SOFT", Color::Cyan)
            } else if app.policy.is_preferred(&f.name) {
                ("PREF", Color::Rgb(255, 165, 0))
            } else {
                ("—", Color::DarkGray)
            };

            let bar_width = 24usize;
            let filled = ((f.total_rss_kib as f64 / max_rss as f64) * bar_width as f64)
                .round()
                .clamp(0.0, bar_width as f64) as usize;
            let bar = format!("{}{}", "█".repeat(filled), "░".repeat(bar_width - filled));
            let pct_total = (f.total_rss_kib as f64 / mem_total as f64) * 100.0;

            if is_selected {
                let hi = Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD);
                Row::new(vec![
                    Cell::from(format!("▸ {}", f.name)),
                    Cell::from(role_text),
                    Cell::from(f.count.to_string()),
                    Cell::from(fmt_kib(f.total_rss_kib)),
                    Cell::from(format!("{bar} {pct_total:>4.1}%")),
                    Cell::from(fmt_kib(f.max_rss_kib)),
                ])
                .style(hi)
            } else {
                let row = Row::new(vec![
                    Cell::from(format!("  {}", f.name)),
                    Cell::from(role_text).style(
                        Style::default()
                            .fg(role_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Cell::from(f.count.to_string()),
                    Cell::from(fmt_kib(f.total_rss_kib)),
                    Cell::from(format!("{bar} {pct_total:>4.1}%"))
                        .style(Style::default().fg(role_color)),
                    Cell::from(fmt_kib(f.max_rss_kib)),
                ]);
                if idx % 2 == 1 {
                    row.style(Style::default().bg(Color::Rgb(45, 50, 58)))
                } else {
                    row
                }
            }
        })
        .collect();

    let title = format!(
        " Families by RSS ({}-{} of {}) · [PROT]=hard [SOFT]=cap {} MiB [PREF]=preferred ",
        start + 1,
        (start + visible_rows).min(app.report.families.len()),
        app.report.families.len(),
        app.policy.soft_avoid_max_rss_mib
    );
    let border_style = if app.focus == Focus::Content {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let table = Table::new(
        rows,
        [
            Constraint::Length(24),
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(12),
            Constraint::Length(32),
            Constraint::Length(12),
        ],
    )
    .header(
        Row::new(vec![
            "Family",
            "Role",
            "Procs",
            "Total RSS",
            "Usage (% RAM)",
            "Max/proc",
        ])
        .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .column_spacing(2)
    .block(
        Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(border_style),
    );
    frame.render_widget(table, area);
}

fn draw_family_detail_popup(frame: &mut Frame, app: &TuiApp) {
    let Some(fam) = app.report.families.get(app.family_selected) else {
        return;
    };

    let mut procs: Vec<_> = app
        .report
        .processes
        .iter()
        .filter(|p| p.comm == fam.name)
        .collect();
    procs.sort_by(|a, b| b.rss_kib.cmp(&a.rss_kib));

    let role = if app.policy.is_avoided(&fam.name) {
        ("PROTECTED (never killed)", Color::Green)
    } else if app.policy.is_soft_avoided(&fam.name) {
        (
            "SOFT-PROTECTED (protected below RSS cap, killable above)",
            Color::Cyan,
        )
    } else if app.policy.is_preferred(&fam.name) {
        ("PREFERRED TARGET (killed first on OOM/storm)", Color::Rgb(255, 165, 0))
    } else {
        ("normal (not in avoid_names or prefer_names)", Color::Gray)
    };

    let mut lines = vec![
        Line::from(vec![
            Span::styled("Family: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(&fam.name),
            Span::raw("   |   "),
            Span::styled("Role: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(role.0, Style::default().fg(role.1)),
        ]),
        Line::from(vec![
            Span::styled("Total:  ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(format!(
                "{} across {} process(es)   |   Max/proc: {}",
                fmt_kib(fam.total_rss_kib),
                fam.count,
                fmt_kib(fam.max_rss_kib)
            )),
        ]),
        Line::from(""),
    ];

    for p in &procs {
        let cmd = if p.cmdline.is_empty() {
            p.comm.as_str()
        } else {
            p.cmdline.as_str()
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!(
                    "PID {:>7}  PGID {:>7}  UID {:>4}  {:>9}  ",
                    p.pid,
                    p.pgid,
                    p.uid,
                    fmt_kib(p.rss_kib)
                ),
                Style::default().fg(Color::Cyan),
            ),
            Span::raw(cmd),
        ]));
    }

    let area = centered_rect(
        frame.area().width.saturating_sub(6).min(120),
        frame.area().height.saturating_sub(4).min(28),
        frame.area(),
    );
    let total_lines = lines.len();
    let scroll = app.family_detail_scroll.min(total_lines.saturating_sub(1));
    frame.render_widget(Clear, area);
    let popup = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll as u16, 0))
        .block(
            Block::default()
                .title(format!(
                    " Family detail: {} ({} procs, line {}/{}) · [↑↓] scroll · [Enter/Esc/q] close ",
                    fam.name,
                    procs.len(),
                    scroll + 1,
                    total_lines.max(1)
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow)),
        );
    frame.render_widget(popup, area);
}

fn draw_events_tab(frame: &mut Frame, area: ratatui::layout::Rect, app: &TuiApp) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(5)])
        .split(area);

    let days = app.event_days();
    let mut day_spans = Vec::new();
    let all_selected = app.event_day_idx.is_none();
    day_spans.push(Span::styled(
        " All ",
        if all_selected {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        },
    ));
    for (idx, day) in days.iter().take(8).enumerate() {
        day_spans.push(Span::raw(" "));
        let selected = app.event_day_idx == Some(idx);
        day_spans.push(Span::styled(
            format!(" {day} "),
            if selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            },
        ));
    }

    let source_label = match app.event_source {
        SourceFilter::All => "all",
        SourceFilter::Earlyoom => "earlyoom",
        SourceFilter::Kernel => "kernel",
        SourceFilter::Joom => "joom-daemon",
    };
    let focus_border = if app.focus == Focus::Content {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let filter_bar = Paragraph::new(Line::from(day_spans)).block(
        Block::default()
            .title(format!(
                " Source: {source_label} ([f]) · Day ([←→]/[d]) · Export ([e]) "
            ))
            .borders(Borders::ALL)
            .border_style(focus_border),
    );
    frame.render_widget(filter_bar, chunks[0]);

    let filtered = app.filtered_events();
    if filtered.is_empty() {
        let p = Paragraph::new("No OOM events for the selected filter.")
            .block(Block::default().title(" OOM Events ").borders(Borders::ALL));
        frame.render_widget(p, chunks[1]);
        return;
    }

    let total = filtered.len();
    let start = app.event_scroll.min(total.saturating_sub(1));
    let items: Vec<ListItem> = filtered
        .iter()
        .skip(start)
        .map(|e| {
            let color = match e.source {
                OomSource::EarlyOom => Color::Yellow,
                OomSource::Kernel => Color::Red,
                OomSource::JoomDaemon => Color::Cyan,
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("[{:<11}] ", e.source.label()),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{} ", e.timestamp),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::raw(&e.message),
            ]))
        })
        .collect();

    let title = format!(" OOM Events ({}-{} of {}) ", start + 1, total, total);
    let list = List::new(items).block(Block::default().title(title).borders(Borders::ALL));
    frame.render_widget(list, chunks[1]);
}

const SERVICE_MENU: [(&str, &str); 11] = [
    (
        "Install sys dry-run",
        "RECOMMENDED FIRST: sudo install in --dry-run mode (logs only, never kills)",
    ),
    (
        "Install system (sudo)",
        "LIVE: /usr/local/bin + Nice=-20 + OOMScoreAdjust=-1000",
    ),
    ("Start system (sudo)", "Run sudo joom start"),
    ("Stop system (sudo)", "Run sudo joom stop"),
    (
        "Uninstall system (sudo)",
        "Disable and remove /etc/systemd/system/joom-daemon.service",
    ),
    (
        "Install user (--user)",
        "No sudo: ~/.local/bin + systemd --user (less resilient)",
    ),
    ("Start active service", "Run systemctl start (auto scope)"),
    ("Stop active service", "Run systemctl stop (auto scope)"),
    (
        "Restart active service",
        "Run systemctl restart (auto scope)",
    ),
    (
        "Uninstall user (--user)",
        "Disable and remove ~/.config/systemd/user/joom-daemon.service",
    ),
    (
        "Test notification",
        "Send a test D-Bus/notify-send popup (1s timeout)",
    ),
];

fn draw_config_tab(frame: &mut Frame, area: ratatui::layout::Rect, app: &TuiApp) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Length(6),
            Constraint::Min(6),
        ])
        .split(area);

    let exists_label = if app.config_path.exists() {
        "loaded from disk"
    } else {
        "using defaults (press [i] to create file)"
    };
    let header = Paragraph::new(vec![
        Line::from(vec![
            Span::styled("Config path: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(format!("{} ({exists_label})", app.config_path.display())),
        ]),
        Line::from("  [i] Write default TOML config     [↑↓ / PgUp / PgDn] Scroll"),
    ])
    .wrap(Wrap { trim: false })
    .block(
        Block::default()
            .title(" Configuration file ")
            .borders(Borders::ALL),
    );
    frame.render_widget(header, chunks[0]);

    let diff_lines = build_earlyoom_diff_lines(&app.policy, app.report.earlyoom.args.as_deref());
    let diff_box = Paragraph::new(diff_lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Comparison vs earlyoom (--avoid / --prefer) ")
                .borders(Borders::ALL),
        );
    frame.render_widget(diff_box, chunks[1]);

    let toml_text = toml::to_string_pretty(&app.policy).unwrap_or_default();
    let total_lines = toml_text.lines().count();
    let scroll = app.config_scroll.min(total_lines.saturating_sub(1));
    let cfg_title = format!(
        " Effective configuration (TOML) — line {}/{} ",
        scroll + 1,
        total_lines.max(1)
    );
    let cfg_border = if app.focus == Focus::Content {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let cfg_box = Paragraph::new(toml_text)
        .wrap(Wrap { trim: false })
        .scroll((scroll as u16, 0))
        .block(
            Block::default()
                .title(cfg_title)
                .borders(Borders::ALL)
                .border_style(cfg_border),
        );
    frame.render_widget(cfg_box, chunks[2]);
}

fn build_earlyoom_diff_lines(policy: &Policy, earlyoom_args: Option<&str>) -> Vec<Line<'static>> {
    let Some(args) = earlyoom_args else {
        return vec![Line::from(Span::styled(
            "earlyoom args not found (/etc/sysconfig/earlyoom or /etc/default/earlyoom).",
            Style::default().fg(Color::DarkGray),
        ))];
    };

    let e_avoid = earlyoom::extract_regex_names(args, "--avoid");
    let e_prefer = earlyoom::extract_regex_names(args, "--prefer");

    let missing_avoid_in_joom: Vec<&str> = e_avoid
        .iter()
        .filter(|n| !policy.avoid_names.iter().any(|p| p == *n))
        .map(String::as_str)
        .collect();
    let extra_avoid_in_joom: Vec<&str> = policy
        .avoid_names
        .iter()
        .filter(|n| !e_avoid.iter().any(|e| e == *n))
        .map(String::as_str)
        .collect();
    let missing_prefer_in_joom: Vec<&str> = e_prefer
        .iter()
        .filter(|n| !policy.prefer_names.iter().any(|p| p == *n))
        .map(String::as_str)
        .collect();
    let extra_prefer_in_joom: Vec<&str> = policy
        .prefer_names
        .iter()
        .filter(|n| !e_prefer.iter().any(|e| e == *n))
        .map(String::as_str)
        .collect();

    let fmt_diff = |label: &str, items: &[&str], color: Color| -> Line<'static> {
        if items.is_empty() {
            Line::from(vec![
                Span::styled(format!("{label:<22}"), Style::default().add_modifier(Modifier::BOLD)),
                Span::styled("none (in sync)", Style::default().fg(Color::Green)),
            ])
        } else {
            Line::from(vec![
                Span::styled(format!("{label:<22}"), Style::default().add_modifier(Modifier::BOLD)),
                Span::styled(items.join(", "), Style::default().fg(color)),
            ])
        }
    };

    vec![
        fmt_diff("avoid only earlyoom:", &missing_avoid_in_joom, Color::Rgb(255, 165, 0)),
        fmt_diff("avoid only joom:", &extra_avoid_in_joom, Color::Cyan),
        fmt_diff("prefer only earlyoom:", &missing_prefer_in_joom, Color::Rgb(255, 165, 0)),
        fmt_diff("prefer only joom:", &extra_prefer_in_joom, Color::Cyan),
    ]
}

fn draw_service_tab(frame: &mut Frame, area: ratatui::layout::Rect, app: &TuiApp) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(9), Constraint::Min(8)])
        .split(area);

    let (daemon_state, state_color) = if app.report.daemon.service_active == Some(true) {
        ("ACTIVE (system systemd / root — recommended)", Color::Green)
    } else if app.report.daemon.user_service_active == Some(true) {
        (
            "ACTIVE (systemd --user — consider sudo install)",
            Color::Rgb(255, 165, 0),
        )
    } else if !app.report.daemon.pids.is_empty() {
        (
            "ACTIVE (manual process — consider sudo install)",
            Color::Rgb(255, 165, 0),
        )
    } else {
        ("STOPPED", Color::Rgb(255, 165, 0))
    };

    let is_running = app.report.daemon.service_active == Some(true)
        || app.report.daemon.user_service_active == Some(true)
        || !app.report.daemon.pids.is_empty();
    let expected = env!("CARGO_PKG_VERSION");
    let (ver_text, ver_color) = match &app.report.daemon.version {
        Some(v) if app.report.daemon.exe_deleted => (
            format!("v{v} (binary deleted/replaced — restart needed!)"),
            Color::Rgb(255, 165, 0),
        ),
        Some(v) if v != expected => (
            format!("v{v} (ERROR: mismatch with joom v{expected}!)"),
            Color::Red,
        ),
        Some(v) => (format!("v{v} (matches joom v{expected})"), Color::Green),
        None if is_running => (
            format!("unknown (running as root? joom v{expected})"),
            Color::Rgb(255, 165, 0),
        ),
        None => (format!("not running (joom v{expected})"), Color::DarkGray),
    };

    let pids_str = if app.report.daemon.pids.is_empty() {
        "none".into()
    } else {
        app.report
            .daemon
            .pids
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };

    let bin_str = app
        .report
        .daemon
        .exe_path
        .as_deref()
        .unwrap_or("—");

    let system_active = app.report.daemon.service_active == Some(true);
    let user_active = app.report.daemon.user_service_active == Some(true);
    let (path_span, local_bin_str) = match systemd::local_bin_dir() {
        Ok(dir) => {
            let ok = systemd::is_dir_in_path(&dir);
            let user_installed =
                user_active || dir.join("joom").exists() || dir.join("joom-daemon").exists();
            let span = if ok {
                Span::styled("OK (in PATH)", Style::default().fg(Color::Green))
            } else if system_active && !user_installed {
                Span::styled(
                    "not needed (system install)",
                    Style::default().fg(Color::DarkGray),
                )
            } else {
                Span::styled(
                    "NOT in PATH (add it to ~/.bashrc or ~/.zshrc)",
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )
            };
            (span, dir.display().to_string())
        }
        Err(_) => (
            Span::styled("unknown", Style::default().fg(Color::DarkGray)),
            "~/.local/bin".into(),
        ),
    };

    let (mode_text, mode_color) = if !is_running {
        ("—", Color::DarkGray)
    } else if app.report.daemon.dry_run {
        (
            "DRY-RUN (WARN: simulation only — does NOT kill processes!)",
            Color::Rgb(255, 165, 0),
        )
    } else {
        ("LIVE (active protection)", Color::Green)
    };

    let status_lines = vec![
        Line::from(vec![
            Span::styled("Unit:      ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(format!("{} — ", systemd::UNIT_NAME)),
            Span::styled(
                daemon_state,
                Style::default()
                    .fg(state_color)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Mode:      ", Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(
                mode_text,
                Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Version:   ", Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(
                ver_text,
                if ver_color == Color::Red {
                    Style::default().fg(ver_color).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(ver_color)
                },
            ),
        ]),
        Line::from(vec![
            Span::styled("PID(s):    ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(pids_str),
        ]),
        Line::from(vec![
            Span::styled("Binary:    ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(bin_str),
        ]),
        Line::from(vec![
            Span::styled("Local bin: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(format!("{local_bin_str} — ")),
            path_span,
        ]),
        Line::from(vec![
            Span::styled("System:    ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("sudo joom install [--dry-run]   |   sudo joom uninstall"),
        ]),
    ];

    let status_box = Paragraph::new(status_lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" joom-daemon status ")
                .borders(Borders::ALL),
        );
    frame.render_widget(status_box, chunks[0]);

    let items: Vec<ListItem> = SERVICE_MENU
        .iter()
        .enumerate()
        .map(|(i, (label, desc))| {
            let selected = app.focus == Focus::Content && i == app.service_selected;
            let prefix = if selected { "▸ " } else { "  " };
            let style = if selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            let desc_style = if selected {
                Style::default().fg(Color::Black).bg(Color::Yellow)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{prefix}{label:<24}"), style),
                Span::styled(format!(" {desc}"), desc_style),
            ]))
        })
        .collect();

    let menu_border = if app.focus == Focus::Content {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let menu = List::new(items).block(
        Block::default()
            .title(" Actions ([↑↓] move · [Enter] run · [Esc] back to tabs) ")
            .borders(Borders::ALL)
            .border_style(menu_border),
    );
    frame.render_widget(menu, chunks[1]);
}
