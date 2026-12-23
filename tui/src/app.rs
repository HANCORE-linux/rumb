use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::source::Event;

#[derive(Debug, Clone, Deserialize)]
pub struct Update {
    pub name: String,
    pub old: String,
    pub new: String,
    pub source: String,
    #[serde(default)]
    pub bump: String,
    pub risk: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub download_bytes: Option<u64>,
    #[serde(default)]
    pub installed_delta_bytes: Option<i64>,
    #[serde(default)]
    pub security: bool,
}

impl Update {
    /// Where the update comes from; security updates have a source of their own on Ubuntu and Debian.
    pub fn origin(&self) -> &str {
        if self.security { "security" } else { &self.source }
    }

    pub fn risk_rank(&self) -> u8 {
        match self.risk.as_str() {
            "high" => 0,
            "medium" => 1,
            _ => 2,
        }
    }
}

/// What a window shows: the list and its row, or the tile or part, and the day.
type Shown = (Pane, usize, Option<usize>, Option<usize>, Option<usize>);

/// How the page is laid out in the terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    /// The eye between the panels.
    #[default]
    Eye,
    /// The values as lines above one list, for small windows; `panels` when those of the hardware are among them.
    Lines { panels: bool },
    /// Characters only, for terminals without pictures; a `wide` page has tiles, panels and all lists.
    Text { wide: bool, panels: bool },
}

impl Page {
    /// Whether the values of the hardware are on the page.
    pub fn panels(self) -> bool {
        match self {
            Page::Eye => true,
            Page::Lines { panels } | Page::Text { panels, .. } => panels,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subsystem {
    Kernel,
    Graphics,
    Compositor,
    Toolkit,
    Shell,
    Base,
    Apps,
}

impl Subsystem {
    pub const ALL: [Subsystem; 7] = [
        Subsystem::Kernel,
        Subsystem::Graphics,
        Subsystem::Compositor,
        Subsystem::Toolkit,
        Subsystem::Shell,
        Subsystem::Base,
        Subsystem::Apps,
    ];

    /// Which part of the system a package belongs to, by name.
    pub fn of(name: &str) -> Self {
        let starts = |prefix: &str| name.starts_with(prefix);
        if matches!(name, "m1n1" | "uboot-asahi" | "omarchy-mac-boot") {
            Subsystem::Base
        } else if name == "linux" || starts("linux-") || name == "kernel" {
            Subsystem::Kernel
        } else if ["mesa", "lib32-mesa", "nvidia", "lib32-nvidia", "vulkan", "lib32-vulkan", "libva", "intel-media"].iter().any(|p| starts(p)) {
            Subsystem::Graphics
        } else if starts("hypr") || matches!(name, "aquamarine" | "xdg-desktop-portal-hyprland" | "uwsm" | "sddm" | "Hyprland" | "omarchy-hyprland-titlebars") {
            Subsystem::Compositor
        } else if ["qt5-", "qt6-", "gtk", "libadwaita"].iter().any(|p| starts(p)) {
            Subsystem::Toolkit
        } else if starts("omarchy") || starts("walker") || starts("elephant") || matches!(name, "quickshell" | "waybar" | "mako" | "swayosd") {
            Subsystem::Shell
        } else if starts("limine")
            || matches!(name, "systemd" | "systemd-libs" | "glibc" | "lib32-glibc" | "pacman" | "mkinitcpio" | "bash" | "coreutils" | "openssl" | "util-linux" | "filesystem" | "dbus-broker" | "bluez")
        {
            Subsystem::Base
        } else {
            Subsystem::Apps
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Subsystem::Kernel => "kernel",
            Subsystem::Graphics => "graphics",
            Subsystem::Compositor => "compositor",
            Subsystem::Toolkit => "toolkit",
            Subsystem::Shell => "shell",
            Subsystem::Base => "base",
            Subsystem::Apps => "other",
        }
    }
}

pub fn problem_part(kind: &str, subject: &str, package: &str) -> Subsystem {
    if kind == "config" {
        Subsystem::Compositor
    } else if kind == "journal" && subject == "kernel" {
        Subsystem::Kernel
    } else if package.is_empty() {
        Subsystem::Apps
    } else {
        Subsystem::of(package)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StaleProgram {
    pub program: String,
    #[serde(default)]
    pub files: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ConfigFile {
    pub path: String,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub changed_lines: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Deps {
    pub depends: u64,
    pub required_by: u64,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub required_names: Vec<String>,
    #[serde(default)]
    pub added: Vec<String>,
    #[serde(default)]
    pub dropped: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct JournalLine {
    pub time: String,
    #[serde(default)]
    pub day: String,
    pub ident: String,
    #[serde(default, deserialize_with = "crate::source::or_empty")]
    pub program: String,
    pub message: String,
    #[serde(default, deserialize_with = "crate::source::or_empty")]
    pub priority: String,
    #[serde(default, deserialize_with = "crate::source::or_empty")]
    pub unit: String,
    #[serde(default, deserialize_with = "crate::source::or_empty")]
    pub package: String,
}

/// Facts about the installed software as a whole.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Anatomy {
    pub packages: u64,
    pub explicit: u64,
    pub orphans: u64,
    pub cache_bytes: u64,
    pub kernel_running: String,
    #[serde(default)]
    pub kernel_installed: String,
    #[serde(default)]
    pub kernel_package: String,
    #[serde(default)]
    pub cache_freeable_bytes: Option<u64>,
    #[serde(default)]
    pub reboot_pending: bool,
    #[serde(default)]
    pub reboot_requested: bool,
    #[serde(default)]
    pub upgrades_per_day: Vec<u64>,
    #[serde(default)]
    pub repos: BTreeMap<String, u64>,
    #[serde(default)]
    pub deps: HashMap<String, Deps>,
    #[serde(default)]
    pub cached: Option<HashMap<String, String>>,
    #[serde(default)]
    pub journal: Vec<JournalLine>,
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub desktop: String,
    #[serde(default)]
    pub omarchy: String,
    #[serde(default)]
    pub orphan_names: Vec<String>,
    #[serde(default)]
    pub uptime_seconds: Option<u64>,
    #[serde(default)]
    pub nvidia_loaded: String,
    #[serde(default)]
    pub nvidia_installed: String,
    #[serde(default)]
    pub hyprland_running: String,
    #[serde(default)]
    pub hyprland_installed: String,
    #[serde(default)]
    pub stale_programs: Option<Vec<StaleProgram>>,
    #[serde(default)]
    pub config_files: Option<Vec<ConfigFile>>,
}

#[derive(Debug, Clone, Default)]
pub struct Health {
    pub kernel: Option<KernelHealth>,
    pub nvidia: Option<(String, String)>,
    pub hyprland: Option<(String, String)>,
    pub config_errors: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct KernelHealth {
    pub running: String,
    pub installed: String,
    pub package: String,
    pub uptime_seconds: Option<u64>,
    pub reboot_pending: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Problem {
    pub kind: String,
    pub subject: String,
    pub count: u64,
    #[serde(default)]
    pub package: String,
    pub status: String,
    #[serde(default)]
    pub update: String,
    #[serde(default)]
    pub signal: String,
    #[serde(default)]
    pub frames: String,
    #[serde(default)]
    pub last: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub libraries: String,
    #[serde(default)]
    pub first: String,
}

impl Problem {
    pub fn name(&self) -> &str {
        if self.kind == "journal" && self.subject == "kernel" {
            return "kernel";
        }
        if self.kind == "config" {
            return "Hyprland";
        }
        self.subject.rsplit('/').next().unwrap_or(&self.subject)
    }

    /// The version the fixing update brings, from "pkg old -> new".
    pub fn fix_version(&self) -> &str {
        self.update.rsplit("-> ").next().unwrap_or("")
    }

    pub fn old_version(&self) -> &str {
        self.update.split(' ').nth(1).unwrap_or("")
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct OmarchyNotes {
    pub releases: u64,
    pub fixes: u64,
    pub improvements: u64,
    pub security: u64,
    #[serde(default)]
    pub per_release: Vec<OmarchyRelease>,
    #[serde(default)]
    pub titles: Vec<String>,
    #[serde(default)]
    pub security_titles: Vec<String>,
    #[serde(default, rename = "final")]
    pub final_release: Option<String>,
    #[serde(default)]
    pub link: Option<String>,
    #[serde(default)]
    pub breaking: Vec<String>,
    #[serde(default)]
    pub deprecations: Vec<String>,
    #[serde(default)]
    pub more: u64,
    #[serde(default)]
    pub keys: u64,
    #[serde(default)]
    pub keys_taken: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OmarchyRc {
    pub version: String,
    #[serde(default)]
    pub packages: Vec<RcPackage>,
    #[serde(default)]
    pub breaking: Option<Vec<String>>,
    #[serde(default)]
    pub deprecations: Vec<String>,
    #[serde(default)]
    pub more: u64,
    #[serde(default)]
    pub keys: u64,
    #[serde(default)]
    pub keys_taken: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RcPackage {
    pub name: String,
    #[serde(default)]
    pub old: String,
    pub new: String,
}

impl OmarchyRc {
    /// The tile rows that are known: rc, packages, changes, keys taken.
    pub fn rows(&self) -> Vec<(&'static str, String, Severity)> {
        let mut rows = vec![("rc", self.version.clone(), Severity::Neutral), ("packages", self.packages.len().to_string(), Severity::Neutral)];
        if let Some(changes) = &self.breaking {
            rows.push(("changes", changes.len().to_string(), if changes.is_empty() { Severity::Neutral } else { Severity::Warn }));
        }
        if let Some(taken) = self.keys_taken.as_ref().filter(|_| self.keys > 0) {
            rows.push(("keys taken", taken.len().to_string(), if taken.is_empty() { Severity::Ok } else { Severity::Warn }));
        }
        rows
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct OmarchyRelease {
    pub tag: String,
    pub fixes: u64,
    pub improvements: u64,
    pub security: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct News {
    pub date: String,
    pub title: String,
    #[serde(default)]
    pub link: String,
    pub manual_intervention: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Activity {
    pub date: String,
    pub crashes: u64,
    pub errors: u64,
    #[serde(default)]
    pub sources: Vec<DaySource>,
    #[serde(default)]
    pub changes: Vec<DayChange>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DaySource {
    pub kind: String,
    pub subject: String,
    pub count: u64,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub first: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DayChange {
    pub action: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub time: String,
    #[serde(default)]
    pub cached: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Preflight {
    pub free_bytes: u64,
    pub free_ok: bool,
    pub snapper_configured: bool,
    #[serde(default)]
    pub snapshot_by: String,
    #[serde(default)]
    pub disk_total_bytes: u64,
    #[serde(default)]
    pub disk_used_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageState {
    Waiting,
    Running,
    Done,
}

pub const STAGES: [&str; 4] = ["updates", "problems", "news", "preflight"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Ok,
    Warn,
    Bad,
    Neutral,
}

#[cfg_attr(test, derive(Clone))]
pub struct Step {
    pub label: String,
    pub started: Instant,
    pub ended: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pane {
    Updates,
    Problems,
    Events,
}

impl Pane {
    pub const ALL: [Pane; 3] = [Pane::Updates, Pane::Problems, Pane::Events];

    pub fn index(self) -> usize {
        match self {
            Pane::Updates => 0,
            Pane::Problems => 1,
            Pane::Events => 2,
        }
    }

    pub fn panel(self) -> usize {
        self.index() + 2
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Journal,
    Pacman,
}

#[cfg_attr(test, derive(Clone))]
pub struct EventLine {
    pub at: Instant,
    pub clock: String,
    pub day: String,
    pub source: Source,
    pub ident: String,
    pub program: String,
    pub message: String,
    pub priority: String,
    pub unit: String,
    pub package: String,
}

#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub struct ListState {
    pub selected: usize,
    pub filter: String,
}

pub const MAX_EVENTS: usize = 10_000;
pub const DILATE: Duration = Duration::from_millis(360);
/// The options close by themselves after this time without a key.
const UNUSED: Duration = Duration::from_secs(10);

#[cfg_attr(test, derive(Clone))]
pub struct App {
    pub demo: bool,
    #[cfg(test)]
    pub started: Instant,
    pub stages: [StageState; 4],
    pub stage_done_at: [Option<Instant>; 4],
    pub steps: Vec<Step>,
    pub scan_time: Option<String>,
    pub last_upgrade: Option<String>,
    pub last_upgraded: Vec<String>,
    pub omarchy: bool,
    pub apt: bool,
    pub since: Option<String>,
    pub updates: Vec<Update>,
    pub update_errors: Vec<String>,
    pub aur_unavailable: bool,
    pub checked_sources: Vec<String>,
    pub problems: Vec<Problem>,
    pub problem_errors: Vec<String>,
    pub activity: Vec<Activity>,
    pub boots: Vec<String>,
    pub news: Vec<News>,
    pub news_failed: bool,
    pub news_checked: bool,
    pub crash_reports: String,
    pub omarchy_notes: Option<OmarchyNotes>,
    pub omarchy_rc: Option<OmarchyRc>,
    pub preflight: Option<Preflight>,
    pub anatomy: Option<Anatomy>,
    pub anatomy_at: Option<Instant>,
    pub hardware: std::sync::Arc<crate::hardware::Hardware>,
    pub hardware_at: Option<Instant>,
    pub journal_live: usize,
    pub events: Vec<EventLine>,
    pub event_at: Option<Instant>,
    pub start_at: Option<Instant>,
    pub transaction: Option<(Instant, Option<Instant>)>,
    pub applied: Vec<(Update, Instant)>,
    pub applied_total: usize,
    pub full_upgrade: bool,
    pub full_upgrade_at: Option<Instant>,
    pub visible: [bool; 5],
    pub focus: Pane,
    pub lists: [ListState; 3],
    pub editing: bool,
    pub overlay: bool,
    pub options: bool,
    pub options_from: (f32, Option<Instant>),
    /// When a key last did something in the options.
    pub options_used: Instant,
    pub theme_filter: String,
    pub theme: String,
    /// The options are at the rate of the eye, not at the theme.
    pub at_rate: bool,
    /// The most frames per second, as chosen in the options.
    pub rate: u32,
    pub tile: Option<usize>,
    pub day: Option<usize>,
    pub last_tile: usize,
    pub part: Option<usize>,
    pub last_part: usize,
    pub page_fits: bool,
    pub page: Page,
    /// The list that shows when problems and events share a place.
    pub beside: Pane,
    /// The window that is open, its first line, and how many are left below it.
    pub window_of: std::cell::Cell<Option<Shown>>,
    pub window_row: std::cell::Cell<usize>,
    pub window_more: std::cell::Cell<usize>,
    pub pictures: bool,
    pub follow: bool,
    pub status: Option<(String, bool, Instant)>,
    pub finished_at: Option<Instant>,
    pub error: Option<String>,
    pub live_lost: bool,
    pub skipped: bool,
    pub health: Health,
}

impl App {
    pub fn new(demo: bool, animate: bool, now: Instant) -> Self {
        App {
            demo,
            #[cfg(test)]
            started: now,
            stages: [StageState::Waiting; 4],
            stage_done_at: [None; 4],
            steps: Vec::new(),
            scan_time: None,
            last_upgrade: None,
            last_upgraded: Vec::new(),
            omarchy: false,
            apt: false,
            since: None,
            updates: Vec::new(),
            update_errors: Vec::new(),
            aur_unavailable: false,
            checked_sources: Vec::new(),
            problem_errors: Vec::new(),
            problems: Vec::new(),
            activity: Vec::new(),
            boots: Vec::new(),
            news: Vec::new(),
            news_failed: false,
            news_checked: true,
            crash_reports: String::new(),
            omarchy_notes: None,
            omarchy_rc: None,
            preflight: None,
            anatomy: None,
            anatomy_at: None,
            hardware: std::sync::Arc::default(),
            hardware_at: None,
            journal_live: 0,
            events: Vec::new(),
            event_at: None,
            start_at: None,
            transaction: None,
            applied: Vec::new(),
            applied_total: 0,
            full_upgrade: false,
            full_upgrade_at: None,
            visible: [true; 5],
            focus: Pane::Updates,
            lists: Default::default(),
            editing: false,
            overlay: false,
            options: false,
            options_from: (0.0, None),
            options_used: now,
            theme_filter: String::new(),
            theme: String::new(),
            at_rate: false,
            rate: 60,
            tile: None,
            day: None,
            last_tile: 0,
            part: None,
            last_part: 0,
            page_fits: true,
            page: Page::Eye,
            beside: Pane::Problems,
            window_of: std::cell::Cell::new(None),
            window_row: std::cell::Cell::new(0),
            window_more: std::cell::Cell::new(0),
            pictures: true,
            follow: true,
            status: None,
            finished_at: None,
            error: None,
            live_lost: false,
            skipped: !animate,
            health: Health::default(),
        }
    }

    pub fn apply(&mut self, event: Event, now: Instant) {
        match event {
            Event::Start { last_upgrade, problems_since, now: scan_time, omarchy, last_upgraded, manager } => {
                self.start_at.get_or_insert(now);
                self.omarchy = omarchy;
                self.apt = manager == "apt";
                self.last_upgraded = last_upgraded;
                self.scan_time = scan_time;
                self.last_upgrade = last_upgrade;
                self.since = Some(problems_since);
            }
            Event::Step { stage, label } => {
                if let Some(index) = stage_index(&stage)
                    && self.stages[index] == StageState::Waiting
                {
                    self.stages[index] = StageState::Running;
                }
                self.end_step(now);
                self.steps.push(Step { label, started: now, ended: None });
            }
            Event::Stage { stage, data } => {
                if let Err(error) = self.stage(&stage, data, now) {
                    self.error = Some(format!("rumb-scan sent unreadable {stage} data: {error}"));
                    self.finish(now);
                }
            }
            Event::Done { label, value, .. } => self.done(&label, &value),
            Event::Result {} => self.finish(now),
            Event::Activity { line } => self.activity(&line, now),
            Event::Journal { time, day, ident, program, message, priority, unit, package } => self.journal(JournalLine { time, day, ident, program, message, priority, unit, package }, now),
        }
    }

    fn done(&mut self, label: &str, value: &Value) {
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
        match label {
            "reading the running kernel" => {
                self.health.kernel = Some(KernelHealth { running: text("running"), installed: text("installed"), package: text("package"), uptime_seconds: value["uptime_seconds"].as_u64(), reboot_pending: value["reboot_pending"].as_bool().unwrap_or(false) });
            }
            "reading the loaded nvidia module" => self.health.nvidia = Some((text("loaded"), text("installed"))),
            "reading the running Hyprland" => self.health.hyprland = Some((text("running"), text("installed"))),
            "checking Hyprland config" => self.health.config_errors = value.as_u64(),
            _ => {}
        }
    }

    fn stage(&mut self, stage: &str, data: Value, now: Instant) -> Result<(), serde_json::Error> {
        if stage == "anatomy" {
            let anatomy: Anatomy = serde_json::from_value(data)?;
            if self.health.kernel.is_none() && !anatomy.kernel_running.is_empty() {
                self.health.kernel = Some(KernelHealth { running: anatomy.kernel_running.clone(), installed: anatomy.kernel_installed.clone(), package: anatomy.kernel_package.clone(), uptime_seconds: anatomy.uptime_seconds, reboot_pending: anatomy.reboot_pending });
            }
            if self.health.nvidia.is_none() && !anatomy.nvidia_loaded.is_empty() {
                self.health.nvidia = Some((anatomy.nvidia_loaded.clone(), anatomy.nvidia_installed.clone()));
            }
            if self.health.hyprland.is_none() && !anatomy.hyprland_running.is_empty() {
                self.health.hyprland = Some((anatomy.hyprland_running.clone(), anatomy.hyprland_installed.clone()));
            }
            if self.events.is_empty() {
                for line in &anatomy.journal {
                    self.events.push(EventLine { at: now, clock: line.time.clone(), day: line.day.clone(), source: Source::Journal, ident: line.ident.clone(), program: line.program.clone(), message: line.message.trim().to_string(), priority: line.priority.clone(), unit: line.unit.clone(), package: line.package.clone() });
                }
            }
            self.anatomy = Some(anatomy);
            self.anatomy_at = Some(now);
            return Ok(());
        }
        let Some(index) = stage_index(stage) else { return Ok(()) };
        match index {
            0 => {
                self.updates = field(&data, "updates")?;
                self.update_errors = field(&data, "update_check_errors")?;
                self.aur_unavailable = field(&data, "aur_unavailable")?;
                self.checked_sources = field(&data, "checked")?;
            }
            1 => {
                self.problems = field(&data, "problems")?;
                self.activity = field(&data, "activity")?;
                self.boots = field(&data, "boots")?;
                self.problem_errors = field(&data, "problem_check_errors")?;
                self.crash_reports = field(&data, "crash_reports")?;
                if let Some(errors) = data.get("config_errors").and_then(Value::as_u64) {
                    self.health.config_errors = Some(errors);
                }
                self.journal_live = 0;
            }
            2 => {
                self.news = field(&data, "news")?;
                self.news_failed = field(&data, "news_check_failed")?;
                self.news_checked = data.get("news_checked").and_then(Value::as_bool).unwrap_or(true);
                self.omarchy_notes = data.get("omarchy_notes").cloned().and_then(|notes| serde_json::from_value(notes).ok());
                self.omarchy_rc = data.get("omarchy_rc").cloned().and_then(|rc| serde_json::from_value(rc).ok());
            }
            _ => {
                self.preflight = Some(serde_json::from_value(data)?);
            }
        }
        self.stages[index] = StageState::Done;
        self.stage_done_at[index] = Some(now);
        Ok(())
    }

    fn journal(&mut self, line: JournalLine, now: Instant) {
        if self.finished_at.is_some() {
            self.journal_live += 1;
        }
        self.push_event(EventLine { at: now, clock: line.time, day: line.day, source: Source::Journal, ident: line.ident, program: line.program, message: line.message.trim().to_string(), priority: line.priority, unit: line.unit, package: line.package }, now);
    }

    fn push_event(&mut self, event: EventLine, now: Instant) {
        if !self.follow && self.shows_event(&event) {
            self.lists[Pane::Events.index()].selected += 1;
        }
        self.events.push(event);
        let excess = self.events.len().saturating_sub(MAX_EVENTS);
        self.events.drain(..excess);
        self.event_at = Some(now);
    }

    fn shows_event(&self, event: &EventLine) -> bool {
        let filter = self.lists[Pane::Events.index()].filter.to_lowercase();
        filter.is_empty() || format!("{} {} {}", event.ident, event.program, event.message).to_lowercase().contains(&filter)
    }

    fn activity(&mut self, line: &str, now: Instant) {
        let line = line.trim();
        let mut words = line.splitn(3, ' ');
        let (action, name, rest) = (words.next().unwrap_or(""), words.next().unwrap_or(""), words.next().unwrap_or(""));
        let versions = rest.trim_matches(|c| c == '(' || c == ')');
        match (action, name) {
            ("transaction", "started") => {
                self.transaction = Some((now, None));
                self.applied.clear();
                self.applied_total = self.updates.len();
            }
            ("starting", "full") => self.full_upgrade = true,
            ("transaction", "completed") => {
                if let Some((_, end)) = &mut self.transaction {
                    *end = Some(now);
                }
                if std::mem::take(&mut self.full_upgrade) {
                    self.full_upgrade_at = Some(now);
                }
            }
            ("upgraded" | "downgraded" | "installed" | "removed" | "reinstalled", _) => {
                if let Some(position) = self.updates.iter().position(|update| update.name == name) {
                    let installed = versions.split_once(" -> ").map_or(versions, |(_, new)| new);
                    match action {
                        "upgraded" | "installed" => {
                            let mut update = self.updates.remove(position);
                            update.new = installed.to_string();
                            self.applied.push((update, now));
                        }
                        "removed" => {
                            self.updates.remove(position);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        let clock = clock_now();
        self.push_event(EventLine { at: now, clock, day: today(), source: Source::Pacman, ident: self.manager().into(), program: String::new(), message: line.to_string(), priority: String::new(), unit: String::new(), package: String::new() }, now);
    }

    pub fn manager(&self) -> &'static str {
        if self.apt { "apt" } else { "pacman" }
    }

    /// Whether the system keeps crash reports; Debian has none unless systemd-coredump or apport is installed.
    pub fn crashes_known(&self) -> bool {
        self.crash_reports != "none"
    }

    pub fn cache_clean(&self) -> &'static str {
        if self.apt { "apt-get clean" } else { crate::page::CACHE_COMMAND }
    }

    pub fn transacting(&self) -> bool {
        self.transaction.is_some_and(|(_, end)| end.is_none())
    }

    fn end_step(&mut self, now: Instant) {
        if let Some(step) = self.steps.last_mut()
            && step.ended.is_none()
        {
            step.ended = Some(now);
        }
    }

    pub fn fail(&mut self, message: String, now: Instant) {
        if self.finished_at.is_none() {
            self.error = Some(message);
            self.finish(now);
        }
    }

    fn finish(&mut self, now: Instant) {
        if self.finished_at.is_some() {
            return;
        }
        self.end_step(now);
        self.finished_at = Some(now);
    }

    pub fn high(&self) -> usize {
        self.updates.iter().filter(|update| update.risk == "high").count()
    }

    pub fn medium(&self) -> usize {
        self.updates.iter().filter(|update| update.risk == "medium").count()
    }

    pub fn manual(&self) -> usize {
        self.news.iter().filter(|news| news.manual_intervention).count()
    }

    pub fn download_bytes(&self) -> u64 {
        self.updates.iter().filter_map(|update| update.download_bytes).sum()
    }

    pub fn installed_delta(&self) -> i64 {
        self.updates.iter().filter_map(|update| update.installed_delta_bytes).sum()
    }

    pub fn source_updates(&self, source: &str) -> usize {
        self.updates.iter().filter(|update| update.source == source).count()
    }

    pub fn space_needed(&self) -> u64 {
        self.download_bytes() + self.installed_delta().max(0).unsigned_abs()
    }

    pub fn space_severity(&self) -> Option<Severity> {
        let preflight = self.preflight.as_ref()?;
        Some(if preflight.free_bytes < self.space_needed() {
            Severity::Bad
        } else if !preflight.free_ok {
            Severity::Warn
        } else {
            Severity::Ok
        })
    }

    pub fn reboot_after(&self) -> Vec<(&'static str, &Update)> {
        let mut parts = Vec::new();
        let kernel = self.health.kernel.as_ref().map(|kernel| kernel.package.as_str()).filter(|name| !name.is_empty());
        if let Some(update) = kernel.and_then(|name| self.updates.iter().find(|update| update.name == name)) {
            parts.push(("kernel", update));
        }
        if self.health.nvidia.is_some()
            && let Some(update) = self.updates.iter().find(|update| update.name == "nvidia-utils")
        {
            parts.push(("nvidia", update));
        }
        parts
    }

    pub fn live_feed(&self) -> bool {
        self.finished_at.is_some() && !self.live_lost && self.error.is_none()
    }

    pub fn incomplete(&self) -> bool {
        !self.update_errors.is_empty() || !self.problem_errors.is_empty() || self.news_failed
    }

    pub fn security(&self) -> usize {
        self.updates.iter().filter(|update| update.security).count()
    }

    pub fn sorted_updates(&self) -> Vec<&Update> {
        let mut updates: Vec<&Update> = self.updates.iter().collect();
        updates.sort_by(|a, b| a.risk_rank().cmp(&b.risk_rank()).then(b.security.cmp(&a.security)).then_with(|| a.name.cmp(&b.name)));
        updates
    }

    /// Verdict headline and its severity.
    pub fn verdict(&self) -> (String, Severity) {
        if self.error.is_some() {
            return ("SCAN FAILED".into(), Severity::Bad);
        }
        if self.high() > 0 || self.manual() > 0 {
            let severity = if self.high() > 0 { Severity::Bad } else { Severity::Warn };
            return ("REVIEW FIRST".into(), severity);
        }
        if self.incomplete() {
            return ("INCOMPLETE".into(), Severity::Warn);
        }
        if self.updates.is_empty() {
            return ("UP TO DATE".into(), Severity::Neutral);
        }
        ("READY TO UPDATE".into(), Severity::Ok)
    }
}

impl App {
    pub fn visible_updates(&self) -> Vec<&Update> {
        let filter = self.lists[0].filter.to_lowercase();
        self.sorted_updates()
            .into_iter()
            .filter(|update| filter.is_empty() || format!("{} {} {} {} {} {} {}", update.name, update.old, update.new, update.risk, update.bump, update.origin(), Subsystem::of(&update.name).label()).to_lowercase().contains(&filter))
            .collect()
    }

    pub fn problems_by_count(&self) -> Vec<&Problem> {
        let mut problems: Vec<&Problem> = self.problems.iter().collect();
        problems.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.subject.cmp(&b.subject)));
        problems
    }

    pub fn visible_problems(&self) -> Vec<&Problem> {
        let filter = self.lists[1].filter.to_lowercase();
        self.problems_by_count()
            .into_iter()
            .filter(|problem| filter.is_empty() || format!("{} {} {} {} {}", problem.kind, problem.subject, problem.package, problem.status, problem.update).to_lowercase().contains(&filter))
            .collect()
    }

    pub fn visible_events(&self) -> Vec<&EventLine> {
        self.events.iter().rev().filter(|event| self.shows_event(event)).collect()
    }

    pub fn rows(&self, pane: Pane) -> usize {
        match pane {
            Pane::Updates => self.visible_updates().len(),
            Pane::Problems => self.visible_problems().len(),
            Pane::Events => self.visible_events().len(),
        }
    }

    pub fn select(&mut self, pane: Pane, target: isize) {
        let rows = self.rows(pane);
        let selected = target.clamp(0, rows.saturating_sub(1) as isize) as usize;
        self.lists[pane.index()].selected = selected;
        if pane == Pane::Events {
            self.follow = selected == 0;
        }
    }

    pub fn toggle(&mut self, panel: usize) {
        self.visible[panel] = !self.visible[panel];
        if panel == 0 && !self.visible[0] {
            self.leave_tiles();
        }
        if panel == 1 && !self.visible[1] {
            self.leave_band();
        }
        if !self.visible[self.focus.panel()]
            && let Some(next) = Pane::ALL.into_iter().find(|pane| self.visible[pane.panel()])
        {
            self.focus = next;
        }
    }

    pub fn lists_shown(&self) -> bool {
        self.visible[2..].iter().any(|on| *on)
    }

    pub fn shown_days(&self) -> Vec<&Activity> {
        self.activity[self.activity.len().saturating_sub(30)..].iter().rev().filter(|activity| activity.crashes + activity.errors > 0 || !activity.changes.is_empty()).collect()
    }

    pub fn chosen_day(&self) -> usize {
        let days = self.shown_days();
        self.day.unwrap_or_else(|| days.iter().enumerate().filter(|(_, day)| day.crashes > 0).max_by_key(|(k, day)| (day.crashes, std::cmp::Reverse(*k))).map_or(0, |(k, _)| k)).min(days.len().saturating_sub(1))
    }

    pub fn move_day(&mut self, forward: bool) {
        let last = self.shown_days().len().saturating_sub(1);
        let chosen = self.chosen_day();
        self.day = Some(if forward { (chosen + 1).min(last) } else { chosen.saturating_sub(1) });
    }

    pub fn first_seen<'a>(&'a self, problem: &'a Problem) -> Option<(&'a str, Option<(&'a str, &'a DayChange)>)> {
        let kind = if problem.kind == "crash" { "crash" } else { "error" };
        let first = match problem.first.get(..10) {
            Some(day) if problem.kind == "failed-unit" => day,
            _ => self.activity.iter().find(|day| day.sources.iter().any(|source| source.kind == kind && source.subject == problem.subject))?.date.as_str(),
        };
        let change = (!problem.package.is_empty())
            .then(|| self.activity.iter().filter(|day| day.date.as_str() <= first).flat_map(|day| day.changes.iter().filter(|change| change.name == problem.package).map(move |change| (day.date.as_str(), change))).last())
            .flatten();
        Some((first, change))
    }

    pub fn omarchy_release_page(&self) -> Option<String> {
        let version = self.anatomy.as_ref()?.omarchy.as_str();
        let (base, candidate) = match version.split_once("rc") {
            Some((base, number)) if !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit()) => (base, format!("-rc{number}")),
            Some(_) => return None,
            None => (version, String::new()),
        };
        (base.starts_with(|ch: char| ch.is_ascii_digit()) && base.chars().all(|ch| ch.is_ascii_digit() || ch == '.')).then(|| format!("https://github.com/omacom/omarchy/releases/tag/v{base}{candidate}"))
    }

    pub fn omarchy_link(&self) -> Option<String> {
        if !self.omarchy {
            return None;
        }
        if let Some(notes) = &self.omarchy_notes {
            return notes.link.clone();
        }
        let pending = self.updates.iter().any(|update| update.name == "omarchy" || update.name == "omarchy-dev");
        if pending || self.stage_done_at[2].is_none() { None } else { self.omarchy_release_page() }
    }

    pub fn cache_command(&self) -> bool {
        self.anatomy.as_ref().and_then(|anatomy| anatomy.cache_freeable_bytes).is_some_and(|freeable| freeable > 0)
    }

    pub fn list_focused(&self, pane: Pane) -> bool {
        self.tile.is_none() && self.part.is_none() && self.focus == pane
    }

    pub fn cycle_focus(&mut self, forward: bool) {
        #[derive(Clone, Copy, PartialEq)]
        enum Stop {
            Tiles,
            Band,
            List(Pane),
        }
        let mut order = Vec::new();
        if self.visible[0] {
            order.push(Stop::Tiles);
        }
        if self.visible[1] && self.page.panels() {
            order.push(Stop::Band);
        }
        order.extend(Pane::ALL.into_iter().filter(|pane| self.visible[pane.panel()]).map(Stop::List));
        self.overlay = false;
        if order.is_empty() {
            return;
        }
        let current = if self.tile.is_some() {
            Stop::Tiles
        } else if self.part.is_some() {
            Stop::Band
        } else {
            Stop::List(self.focus)
        };
        let next = match order.iter().position(|stop| *stop == current) {
            Some(position) => order[if forward { (position + 1) % order.len() } else { (position + order.len() - 1) % order.len() }],
            None => order.iter().copied().find(|stop| matches!(stop, Stop::List(_))).unwrap_or(order[0]),
        };
        if next == current {
            return;
        }
        match next {
            Stop::Tiles => self.enter_tiles(),
            Stop::Band => self.enter_band(),
            Stop::List(pane) => {
                self.leave_tiles();
                self.leave_band();
                self.focus = pane;
            }
        }
    }

    pub fn enter_tiles(&mut self) {
        if self.visible[0] {
            self.leave_band();
            self.tile = Some(self.last_tile);
            self.overlay = false;
        }
    }

    pub fn leave_tiles(&mut self) {
        if let Some(tile) = self.tile.take() {
            self.last_tile = tile;
        }
        self.overlay = false;
    }

    pub fn move_tile(&mut self, forward: bool) {
        if let Some(tile) = self.tile {
            self.tile = Some(if forward { (tile + 1) % 6 } else { (tile + 5) % 6 });
        }
    }

    pub fn enter_band(&mut self) {
        if self.visible[1] {
            self.leave_tiles();
            self.part = Some(self.last_part);
            self.overlay = false;
        }
    }

    pub fn leave_band(&mut self) {
        if let Some(part) = self.part.take() {
            self.last_part = part;
        }
        self.overlay = false;
    }

    pub fn eye_shown(&self) -> bool {
        self.visible[1] && self.page_fits && self.page == Page::Eye
    }

    /// The options open in the pupil of the eye, or in a pupil of their own in a small window.
    pub fn options_fit(&self) -> bool {
        self.eye_shown() || self.page_fits && matches!(self.page, Page::Lines { .. })
    }

    pub fn fit_page(&mut self, page: Option<Page>) {
        self.page_fits = page.is_some();
        self.page = page.unwrap_or(self.page);
        if self.focus != Pane::Updates {
            self.beside = self.focus;
        }
        if !self.page.panels() && self.part.is_some() && !self.overlay {
            self.leave_band();
        }
        if self.options && !self.options_fit() {
            (self.options, self.options_from) = (false, (0.0, None));
            self.theme_filter.clear();
        }
    }

    pub fn toggle_options(&mut self, now: Instant) {
        self.options_from = (self.dilation(now), Some(now));
        self.options = !self.options;
        self.options_used = now;
        self.at_rate = false;
        self.theme_filter.clear();
    }

    /// The frames per second right now: a battery and a page without the eye get at most 30.
    pub fn frame_rate(&self) -> u32 {
        if self.page == Page::Eye && !self.hardware.now.battery { self.rate } else { self.rate.min(30) }
    }

    /// Closes the options when nobody chooses anything.
    pub fn leave_options(&mut self, now: Instant) {
        if self.options && now.saturating_duration_since(self.options_used) >= UNUSED {
            self.toggle_options(now);
        }
    }

    pub fn dilation(&self, now: Instant) -> f32 {
        let goal = if self.options { 1.0 } else { 0.0 };
        let (from, at) = self.options_from;
        let Some(at) = at.filter(|_| !self.skipped) else { return goal };
        let t = (now.saturating_duration_since(at).as_secs_f32() / DILATE.as_secs_f32()).clamp(0.0, 1.0);
        from + (goal - from) * t * t * (3.0 - 2.0 * t)
    }

    pub fn dilating(&self, now: Instant) -> bool {
        self.options_from.1.is_some_and(|at| now.saturating_duration_since(at) < DILATE)
    }

    pub fn scroll_window(&mut self, forward: bool) {
        const LINES: usize = 5;
        let row = self.window_row.get();
        self.window_row.set(if forward { row + self.window_more.get().min(LINES) } else { row.saturating_sub(LINES) });
    }

    /// Another window starts at its first line.
    pub fn show_window(&self) {
        let shown = self.overlay.then_some((self.focus, self.lists[self.focus.index()].selected, self.tile, self.part, self.day));
        if self.window_of.replace(shown) != shown || shown.is_none() {
            self.window_row.set(0);
            self.window_more.set(0);
        }
    }

    pub fn move_part(&mut self, forward: bool) {
        let stops = crate::stage::PARTS;
        if let Some(part) = self.part {
            let place = usize::from(crate::stage::panel_of(part as u8));
            self.part = Some(stops[(place + if forward { 1 } else { stops.len() - 1 }) % stops.len()]);
        }
    }
}

fn local_now() -> libc::tm {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    tm
}

pub fn clock_now() -> String {
    let tm = local_now();
    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
}

pub fn today() -> String {
    let tm = local_now();
    format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

pub fn local_stamp() -> String {
    let tm = local_now();
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

fn stage_index(stage: &str) -> Option<usize> {
    STAGES.iter().position(|name| *name == stage)
}

fn field<T: DeserializeOwned + Default>(data: &Value, key: &str) -> Result<T, serde_json::Error> {
    match data.get(key) {
        Some(value) => serde_json::from_value(value.clone()),
        None => Ok(T::default()),
    }
}
