use std::time::Instant;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::app::{App, EventLine, Page, Pane, Problem, Severity, Source, Subsystem, Update};
use crate::motion::{Motion, Target};
use crate::palette::Palette;

pub const CACHE_COMMAND: &str = "paccache -rk1";

pub struct Placement {
    pub rect: Rect,
    pub picture: crate::stage::Part,
}

#[derive(Default)]
pub struct Scene {
    pub placements: Vec<Placement>,
    pub rows: [usize; 3],
    pub lists: Vec<(Pane, Rect)>,
    pub overlay: Option<Rect>,
    pub eye: Option<Rect>,
}

pub fn moving(app: &App, motion: &Motion, now: Instant) -> bool {
    if app.skipped {
        return false;
    }
    let recent = |at: Option<Instant>, window: f64| at.is_some_and(|at| ms(now, at) < window && ms(now, at) > -100_000.0);
    let pending = |at: Option<Instant>| at.is_some_and(|at| at > now);
    motion.moving(now) || app.dilating(now) || app.stage_done_at.iter().any(|at| recent(*at, 1800.0) || pending(*at)) || recent(app.anatomy_at, 1800.0) || recent(app.event_at, 1300.0)
}

pub fn draw(frame: &mut Frame, app: &App, motion: &Motion, pal: &Palette, now: Instant, cell: (u16, u16)) -> Scene {
    let area = frame.area();
    let buf = frame.buffer_mut();
    fill(buf, area, pal.page);
    let mut scene = Scene::default();
    if app.pictures {
        match crate::stage::layout(app, area, cell) {
            Some(plan) => crate::stage::draw(&plan, app, motion, pal, now, &mut scene),
            None => draw_too_small(buf, area, pal, crate::stage::least(app)),
        }
    } else {
        match crate::plain::layout(app, area) {
            Some(plan) => crate::plain::draw(&plan, buf, app, pal, now, &mut scene),
            None => draw_too_small(buf, area, pal, crate::stage::least(app)),
        }
    }
    scene
}

pub(crate) fn upgraded_that_day(app: &App, last: &str, scan: &str) -> Option<u64> {
    let anatomy = app.anatomy.as_ref()?;
    let day = |iso: &str| iso.get(..10).and_then(|date| epoch(&format!("{date}T00:00:00"))).map(|secs| secs.div_euclid(86400));
    let back = usize::try_from(day(scan)? - day(last)?).ok()?;
    let index = anatomy.upgrades_per_day.len().checked_sub(1 + back)?;
    anatomy.upgrades_per_day.get(index).copied()
}

const RC_PACKAGES: usize = 8;
const NOTE_DEPRECATED: usize = 5;

pub(crate) fn notes_origin(notes: &crate::app::OmarchyNotes) -> String {
    match notes.per_release.first().filter(|_| notes.final_release.is_some() && notes.releases == 1) {
        Some(release) => format!("from {}", release.tag),
        None => format!("in {} {}", notes.releases, if notes.releases == 1 { "release" } else { "releases" }),
    }
}

fn change_lines(lines: &mut Vec<(String, String, Color)>, breaking: &[String], keys: u64, taken: Option<&Vec<String>>, deprecations: &[String], room: usize, pal: &Palette) {
    for (index, change) in breaking.iter().enumerate() {
        indented(lines, if index == 0 { "changes" } else { "" }, change, room, pal.warn);
    }
    if let Some(taken) = taken.filter(|_| keys > 0) {
        let text = match (taken.len(), keys) {
            (0, 1) => "the new default key is not bound yet".to_string(),
            (0, keys) => format!("none of the {keys} new default keys is bound yet"),
            (_, 1) => format!("the new default key is already bound: {}", taken.join(" · ")),
            (count, keys) => format!("{count} of the {keys} new default keys already bound: {}", taken.join(" · ")),
        };
        indented(lines, "keys", &text, room, if taken.is_empty() { pal.ok } else { pal.warn });
    }
    for (index, change) in deprecations.iter().enumerate() {
        indented(lines, if index == 0 { "deprecated" } else { "" }, change, room, pal.label);
    }
}

fn indented(lines: &mut Vec<(String, String, Color)>, name: &str, text: &str, room: usize, color: Color) {
    let mut item = Vec::new();
    wrapped(&mut item, name, text, room.saturating_sub(2), color);
    for (k, (name, value, color)) in item.into_iter().enumerate() {
        lines.push((name, if k == 0 { value } else { format!("  {value}") }, color));
    }
}

pub(crate) fn checks(app: &App) -> Vec<(&'static str, String, Severity)> {
    let level = |ok: bool, bad: Severity| if ok { Severity::Ok } else { bad };
    let mut checks: Vec<(&'static str, String, Severity)> = Vec::new();
    if app.stage_done_at[0].is_some() {
        let high = app.high();
        checks.push(("risk", if high > 0 { "high" } else { "no high" }.into(), level(high == 0, Severity::Bad)));
    }
    if let Some(anatomy) = &app.anatomy {
        let (reboot, severity) = if anatomy.reboot_pending || anatomy.reboot_requested {
            ("pending", Severity::Bad)
        } else if !app.reboot_after().is_empty() {
            ("after update", Severity::Warn)
        } else {
            ("not needed", Severity::Ok)
        };
        checks.push(("reboot", reboot.into(), severity));
        if let Some(stale) = &anatomy.stale_programs {
            let value = if stale.is_empty() { "none".into() } else { counted(stale.len() as u64, "program", "programs") };
            checks.push(("restart", value, level(stale.is_empty(), Severity::Warn)));
        }
        if let Some(files) = &anatomy.config_files {
            let value = if files.is_empty() { "none".into() } else { format!("{} waiting", thousands(files.len() as u64)) };
            checks.push(("configs", value, level(files.is_empty(), Severity::Warn)));
        }
    }
    if let Some(preflight) = &app.preflight {
        let (snapshot, severity) = match preflight.snapshot_by.as_str() {
            "snap-pac" | "snapper" => ("automatic", Severity::Ok),
            "omarchy-update" => ("omarchy-update", Severity::Warn),
            _ if preflight.snapper_configured => ("not auto", Severity::Warn),
            _ => ("none", Severity::Warn),
        };
        checks.push(("snapshot", snapshot.into(), severity));
        let severity = app.space_severity().unwrap_or(Severity::Ok);
        let space = match severity {
            Severity::Bad => "too low",
            Severity::Warn => "low",
            _ => "ok",
        };
        checks.push(("space", space.into(), severity));
    }
    if app.stage_done_at[2].is_some() && app.news_checked {
        let (news, severity) = if app.news_failed {
            ("failed".to_string(), Severity::Warn)
        } else if app.manual() > 0 {
            (format!("{} manual", app.manual()), Severity::Bad)
        } else if app.news.is_empty() {
            ("none new".to_string(), Severity::Ok)
        } else {
            (format!("{} new", app.news.len()), Severity::Ok)
        };
        checks.push(("news", news, severity));
    }
    if app.finished_at.is_some() {
        let failed = app.update_errors.len() + app.problem_errors.len() + usize::from(app.news_failed);
        checks.push(("checks", if failed > 0 { format!("{failed} failed") } else { "all ran".into() }, level(failed == 0, Severity::Warn)));
    }
    checks
}

pub(crate) fn window(selected: usize, total: usize, rows: usize) -> (usize, usize) {
    let offset = (selected + 1).saturating_sub(rows);
    (offset, (offset + rows).min(total))
}

pub(crate) fn select_row(buf: &mut Buffer, area: Rect, focused: bool, pal: &Palette) {
    highlight(buf, area, if focused { pal.select } else { pal.kpi }, focused, pal);
}

pub(crate) fn highlight(buf: &mut Buffer, area: Rect, bg: Color, brighten: bool, pal: &Palette) {
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            if cell.fg == pal.page && cell.bg != pal.page {
                continue;
            }
            if cell.fg == pal.grid {
                cell.set_fg(pal.rule);
            } else if brighten && (cell.fg == pal.label || cell.fg == pal.faint || cell.fg == pal.ink2) {
                cell.set_fg(pal.ink);
            }
            cell.set_bg(bg);
        }
    }
}

pub(crate) fn updates_message(app: &App) -> &'static str {
    if app.stage_done_at[0].is_none() {
        "checking…"
    } else if app.lists[0].filter.is_empty() {
        "nothing pending"
    } else {
        "no match"
    }
}

pub(crate) fn event_stamp(event: &EventLine, today: &str) -> String {
    match event.day.get(5..) {
        Some(day) if event.day != today => format!("{day} {}", event.clock.get(..5).unwrap_or(&event.clock)),
        _ => event.clock.clone(),
    }
}

/// The keys that work now, as words in their colours.
pub(crate) fn key_words(app: &App, pal: &Palette, room: u16) -> Vec<Span<'static>> {
    let little = matches!(app.page, Page::Lines { .. } | Page::Text { wide: false, .. });
    let turned = app.window_more.get() > 0 || app.window_row.get() > 0;
    let mut pairs: Vec<(&str, &str)> = if app.options {
        vec![("type", "to filter"), ("Tab", "select"), ("←→", "change"), ("Esc", if app.at_rate || app.theme_filter.is_empty() { "close" } else { "clear" })]
    } else if app.editing {
        vec![("type", "to filter"), ("Enter", "keep"), ("Esc", "clear")]
    } else if app.overlay && app.tile == Some(1) && !app.shown_days().is_empty() {
        vec![("↑↓", "day"), ("←→", "previous/next"), ("Esc", "close"), ("c", "copy"), ("e", "export"), ("r", "rescan"), ("q", "quit")]
    } else if app.overlay && app.tile == Some(4) && app.cache_command() {
        vec![("Enter", "copy command"), ("←→", "previous/next"), ("Esc", "close"), ("c", "copy"), ("e", "export"), ("r", "rescan"), ("q", "quit")]
    } else if app.overlay && app.tile == Some(3) && app.omarchy_link().is_some() {
        vec![("Enter", "copy link"), ("←→", "previous/next"), ("Esc", "close"), ("c", "copy"), ("e", "export"), ("r", "rescan"), ("q", "quit")]
    } else if app.overlay && (app.tile.is_some() || app.part.is_some()) {
        vec![("←→", "previous/next"), ("Esc", "close"), ("c", "copy"), ("e", "export"), ("r", "rescan"), ("q", "quit")]
    } else if app.overlay {
        let mut pairs = vec![("↑↓", "previous/next"), ("Esc", "close")];
        if app.focus == Pane::Problems {
            pairs.push(("j", "journal"));
        }
        pairs.extend([("c", "copy"), ("e", "export"), ("r", "rescan"), ("q", "quit")]);
        pairs
    } else {
        let mut pairs = if app.tile.is_some() {
            vec![("Tab", "focus"), ("←→", "select"), ("Enter", "open"), ("e", "export"), ("r", "rescan"), ("q", "quit")]
        } else if app.part.is_some() {
            vec![("Tab", "focus"), ("←→", "part"), ("Enter", "open"), ("e", "export"), ("r", "rescan"), ("q", "quit")]
        } else if !app.lists_shown() {
            let mut pairs = if app.visible[0] || app.visible[1] { vec![("Tab", "focus")] } else { Vec::new() };
            pairs.extend([("e", "export"), ("r", "rescan"), ("q", "quit")]);
            pairs
        } else {
            let mut pairs = vec![("Tab", "focus"), ("↑↓", "select"), ("Enter", "open"), ("/", "filter"), ("e", "export")];
            if app.focus == Pane::Problems {
                pairs.push(("j", "journal"));
            }
            pairs.extend([("r", "rescan"), ("q", "quit")]);
            pairs
        };
        if app.options_fit() && (app.tile.is_some() || app.part.is_some() || app.lists[app.focus.index()].filter.is_empty()) {
            let place = pairs.iter().position(|(key, _)| *key == "r").unwrap_or(pairs.len());
            pairs.insert(place, ("Esc", "options"));
        }
        pairs.retain(|(key, _)| *key != "e");
        pairs
    };
    if app.overlay && turned {
        pairs.insert(1, ("PgUp/PgDn", "page"));
    }
    let wide = |pairs: &[(&str, &str)]| pairs.iter().map(|(key, word)| key.chars().count() + word.chars().count() + 4).sum::<usize>();
    for spare in ["r", "j"] {
        if little && !app.overlay && wide(&pairs) > usize::from(room) + 3 {
            pairs.retain(|(key, _)| *key != spare);
        }
    }
    let gap = if little { " · " } else { "   ·   " };
    let mut spans = Vec::new();
    if !app.editing && !app.overlay && !app.options && !little {
        for (index, on) in app.visible.iter().enumerate() {
            spans.push(Span::styled(format!("{}", index + 1), Style::new().fg(if *on { pal.ink } else { pal.faint })));
        }
        spans.push(Span::styled(format!(" show/hide{gap}"), Style::new().fg(pal.ink2)));
    }
    let mut used = width(&spans);
    for (key, word) in pairs {
        let pair = [Span::styled(key.to_string(), Style::new().fg(pal.ink)), Span::styled(format!(" {word}{gap}"), Style::new().fg(pal.ink2))];
        let size = width(&pair);
        if used + size > room + gap.chars().count() as u16 {
            break;
        }
        used += size;
        spans.extend(pair);
    }
    if let Some(last) = spans.last_mut() {
        last.content = last.content.trim_end_matches(gap).to_string().into();
    }
    spans
}

pub(crate) fn status_now(app: &App, now: Instant) -> Option<(&str, bool)> {
    app.status.as_ref().filter(|(_, _, at)| now.saturating_duration_since(*at).as_secs() < 8).map(|(message, ok, _)| (message.as_str(), *ok))
}

pub fn demangle(symbol: &str) -> String {
    let Some(rest) = symbol.strip_prefix("_R") else { return symbol.to_string() };
    let bytes = rest.as_bytes();
    let mut parts: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_digit() {
            let mut len = 0usize;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                len = len * 10 + usize::from(bytes[i] - b'0');
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'_' {
                i += 1;
            }
            let end = (i + len).min(bytes.len());
            if len > 0 {
                parts.push(&rest[i..end]);
            }
            i = end;
        } else if c == b's' || c == b'B' {
            while i < bytes.len() && bytes[i] != b'_' {
                i += 1;
            }
            i += 1;
        } else {
            i += 1;
        }
    }
    if parts.is_empty() { symbol.to_string() } else { parts.join("::") }
}

pub fn frame_text(frame: &str) -> String {
    match frame.split_once(" (") {
        Some((name, module)) => format!("{} ({module}", demangle(name)),
        None => frame.to_string(),
    }
}

pub fn signal_meaning(signal: &str) -> &'static str {
    match signal {
        "SIGSEGV" => "invalid memory access",
        "SIGABRT" => "the program stopped itself",
        "SIGBUS" => "bad memory access",
        "SIGILL" => "illegal instruction",
        "SIGFPE" => "arithmetic error",
        "SIGTRAP" => "trap",
        "SIGSYS" => "bad system call",
        "SIGXFSZ" => "file size limit reached",
        "SIGXCPU" => "CPU time limit reached",
        "SIGQUIT" => "quit with a core dump",
        _ => "",
    }
}

pub(crate) fn kind_label(kind: &str) -> &'static str {
    match kind {
        "crash" => "crash",
        "failed-unit" => "unit",
        "config" => "config",
        _ => "error",
    }
}

fn owner_text(app: &App, problem: &Problem, pal: &Palette) -> (String, Color) {
    match problem.status.as_str() {
        "possibly-fixed" => (format!("{} → {}", problem.package, target(problem.old_version(), problem.fix_version(), app.apt)), pal.teal),
        "config" => ("fix in the Hyprland config".to_string(), pal.warn),
        "not-packaged" => ("not from a package".to_string(), pal.faint),
        "unknown-owner" => ("owner unknown".to_string(), pal.faint),
        _ => (format!("{} · no update pending", problem.package), pal.label),
    }
}

fn fixes<'a>(app: &'a App, update: &Update) -> Vec<(&'a Problem, Option<&'a str>)> {
    app.problems
        .iter()
        .filter_map(|problem| {
            if problem.status == "possibly-fixed" && problem.package == update.name {
                return Some((problem, None));
            }
            problem.libraries.split('|').find_map(|pair| pair.split_once(' ').filter(|(_, package)| *package == update.name).map(|(file, _)| (problem, Some(file))))
        })
        .collect()
}

fn may_fix(app: &App, update: &Update) -> String {
    let tally: Vec<String> = fixes(app, update).into_iter().map(|(problem, _)| format!("{} × {}", thousands(problem.count), kind_label(&problem.kind))).collect();
    if tally.is_empty() { String::new() } else { format!(" · may fix {}", tally.join(" · ")) }
}

pub(crate) fn event_problems<'a>(app: &'a App, event: &EventLine) -> Vec<&'a Problem> {
    if event.source == Source::Pacman {
        let name = ["upgraded ", "downgraded ", "installed ", "reinstalled ", "removed "].iter().find_map(|verb| event.message.strip_prefix(verb)).and_then(|rest| rest.split_whitespace().next());
        return name.map(|name| app.problems.iter().filter(|problem| problem.package == name).collect()).unwrap_or_default();
    }
    app.problems.iter().filter(|problem| problem.kind != "config" && (problem.name() == event.ident || !event.program.is_empty() && problem.subject == event.program)).collect()
}

pub(crate) fn source_problem<'a>(app: &'a App, source: &crate::app::DaySource) -> Option<&'a Problem> {
    app.problems.iter().find(|problem| problem.subject == source.subject && (problem.kind == source.kind || problem.kind == "journal" && source.kind == "error"))
}

fn source_owner(app: &App, source: &crate::app::DaySource, pal: &Palette) -> Option<(String, Color)> {
    if let Some(problem) = source_problem(app, source) {
        return Some(owner_text(app, problem, pal));
    }
    if source.package.is_empty() {
        return None;
    }
    Some(match app.updates.iter().find(|update| update.name == source.package) {
        Some(update) => (format!("{} → {}", source.package, target(&update.old, &update.new, app.apt)), pal.teal),
        None => (format!("{} · no update pending", source.package), pal.label),
    })
}

fn source_package<'a>(app: &'a App, source: &'a crate::app::DaySource) -> &'a str {
    source_problem(app, source).map_or(source.package.as_str(), |problem| problem.package.as_str())
}

fn source_name(app: &App, source: &crate::app::DaySource) -> String {
    source_problem(app, source).map_or_else(|| source.subject.rsplit('/').next().unwrap_or(&source.subject).to_string(), |problem| problem.name().to_string())
}

fn way_back(change: &crate::app::DayChange, pal: &Palette) -> Option<(String, Color)> {
    let (old, _) = change.version.split_once(" -> ")?;
    match change.cached.as_str() {
        "" => None,
        "none" => Some((format!("{old} not in a package cache"), pal.warn)),
        cache => Some((format!("{old} in the {cache} cache"), pal.ink)),
    }
}

struct Start<'a> {
    day: &'a str,
    change: &'a crate::app::DayChange,
    first: String,
    problems: Vec<(&'static str, String)>,
}

fn starts(app: &App) -> Vec<Start<'_>> {
    let Some(window) = app.activity.first().map(|day| day.date.as_str()) else { return Vec::new() };
    let Some(watched) = app.activity.get(2).map(|day| day.date.as_str()) else { return Vec::new() };
    let mut seen: Vec<(&str, &str, &str, &str, &str)> = Vec::new();
    for day in &app.activity {
        for source in &day.sources {
            if !seen.iter().any(|(kind, subject, ..)| *kind == source.kind && *subject == source.subject) {
                seen.push((source.kind.as_str(), source.subject.as_str(), source.package.as_str(), day.date.as_str(), source.first.as_str()));
            }
        }
    }
    for problem in app.problems.iter().filter(|problem| problem.kind == "failed-unit") {
        if let (Some(day), Some(time)) = (problem.first.get(..10), problem.first.get(11..16)) {
            seen.push(("unit", problem.subject.as_str(), problem.package.as_str(), day, time));
        }
    }
    let mut groups: Vec<Start> = Vec::new();
    for (kind, subject, package, day, time) in seen {
        if package.is_empty() || day <= window {
            continue;
        }
        let Some((changed, change)) = app
            .activity
            .iter()
            .filter(|other| other.date.as_str() >= watched && other.date.as_str() <= day)
            .flat_map(|other| other.changes.iter().map(move |change| (other.date.as_str(), change)))
            .rfind(|(changed, change)| change.name == package && matches!(change.action.as_str(), "upgraded" | "downgraded") && (*changed < day || !change.time.is_empty() && !time.is_empty() && change.time.as_str() < time))
        else {
            continue;
        };
        let at = format!("{changed} {}", change.time);
        if kind != "crash" && !app.boots.iter().any(|boot| boot.as_str() > window && *boot < at) {
            continue;
        }
        let name = subject.rsplit('/').next().unwrap_or(subject).trim_end_matches(".service").to_string();
        let first = format!("{} {time}", day.get(5..).unwrap_or(day)).trim_end().to_string();
        let kind = match kind {
            "crash" => "crashed",
            "unit" => "failed",
            _ => "errors",
        };
        match groups.iter_mut().find(|group| group.day == changed && std::ptr::eq(group.change, change)) {
            Some(group) => {
                if first < group.first {
                    group.first = first;
                }
                group.problems.push((kind, name));
            }
            None => groups.push(Start { day: changed, change, first, problems: vec![(kind, name)] }),
        }
    }
    groups.sort_by(|a, b| (b.day, b.change.time.as_str()).cmp(&(a.day, a.change.time.as_str())));
    groups
}

fn change_text(app: &App, change: &crate::app::DayChange) -> String {
    match change.version.split_once(" -> ") {
        Some((old, new)) => format!("{} {}  {}", change.action, change.name, versions(old, new, 60, app.apt)),
        None => format!("{} {}  {}", change.action, change.name, short_version(&change.version)),
    }
}

fn day_parts<'a>(app: &'a App, day: &'a crate::app::Activity) -> (Vec<&'a crate::app::DaySource>, Vec<&'a crate::app::DayChange>, Vec<&'a str>) {
    let mut sources: Vec<&crate::app::DaySource> = day.sources.iter().collect();
    sources.sort_by_key(|source| (source.kind != "crash", std::cmp::Reverse(source.count)));
    let owners: Vec<&str> = sources.iter().map(|source| source_package(app, source)).filter(|name| !name.is_empty()).collect();
    let mut changes: Vec<&crate::app::DayChange> = day.changes.iter().collect();
    changes.sort_by_key(|change| !owners.contains(&change.name.as_str()));
    (sources, changes, owners)
}

fn mentioned(title: &str, name: &str) -> bool {
    title.split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ':' | '(' | ')' | '"' | '\'' | '<' | '>' | '=')).any(|word| word.eq_ignore_ascii_case(name))
}

fn pair(version: &str) -> String {
    short_version(version).split('.').take(2).collect::<Vec<_>>().join(".")
}

fn reboot_reason(after: &[(&str, &Update)]) -> String {
    let parts: Vec<String> = after
        .iter()
        .map(|(what, update)| if *what == "nvidia" { format!("nvidia {} → {}", pair(&update.old), pair(&update.new)) } else { format!("{what} {} → {}", update.old, update.new) })
        .collect();
    format!("after this update · {}", parts.join(" · "))
}

fn wrapped(lines: &mut Vec<(String, String, Color)>, name: &str, value: &str, width: usize, color: Color) {
    let mut current = String::new();
    let mut first = true;
    for word in value.split_whitespace() {
        if !current.is_empty() && current.chars().count() + word.chars().count() + 1 > width {
            lines.push((if first { name.to_string() } else { String::new() }, std::mem::take(&mut current), color));
            first = false;
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    lines.push((if first { name.to_string() } else { String::new() }, current, color));
}

fn tile_details(app: &App, tile: usize, room: usize, pal: &Palette) -> (&'static str, Vec<(String, String, Color)>) {
    let mut lines: Vec<(String, String, Color)> = Vec::new();
    let name = match tile {
        0 => {
            let secure: Vec<&str> = app.sorted_updates().into_iter().filter(|update| update.security).map(|update| update.name.as_str()).collect();
            if !secure.is_empty() {
                let more = if secure.len() > 24 { format!(", + {} more", secure.len() - 24) } else { String::new() };
                wrapped(&mut lines, "security", &format!("{} · {}{more}", secure.len(), secure[..secure.len().min(24)].join(", ")), room, pal.ink);
            }
            for (risk, color) in [("high", pal.alert), ("medium", pal.warn), ("low", pal.ink)] {
                let mut chosen: Vec<&Update> = app.updates.iter().filter(|update| update.risk == risk || risk == "low" && update.risk != "high" && update.risk != "medium").collect();
                chosen.sort_by(|a, b| a.name.cmp(&b.name));
                let (told, rest): (Vec<&Update>, Vec<&Update>) = chosen.into_iter().partition(|update| risk != "low" || !may_fix(app, update).is_empty());
                for (index, update) in told.iter().take(8).enumerate() {
                    let reason = if update.reason.is_empty() { String::new() } else { format!(" · {}", update.reason) };
                    lines.push((if index == 0 { risk } else { "" }.into(), format!("{}  {}{reason}{}", update.name, versions(&update.old, &update.new, 60, app.apt), may_fix(app, update)), color));
                }
                if told.len() > 8 {
                    lines.push((String::new(), format!("+ {} more", told.len() - 8), pal.label));
                }
                if !rest.is_empty() {
                    let names: Vec<&str> = rest.iter().map(|update| update.name.as_str()).collect();
                    wrapped(&mut lines, if told.is_empty() { risk } else { "" }, &format!("{} · {}", names.len(), names.join(", ")), room, pal.ink);
                }
            }
            let kinds: Vec<String> = ["epoch", "major", "minor", "patch", "date", "revision", "rebuild", "other"]
                .into_iter()
                .filter_map(|kind| {
                    let count = app.updates.iter().filter(|update| update.bump == kind).count();
                    (count > 0).then(|| format!("{count} {kind}"))
                })
                .collect();
            if !kinds.is_empty() {
                wrapped(&mut lines, "jumps", &kinds.join(" · "), room, pal.ink);
            }
            if app.updates.iter().any(|update| update.installed_delta_bytes.is_some()) {
                lines.push(("disk change".into(), signed_bytes(app.installed_delta()), pal.ink));
            }
            for (source, name, note) in [("aur", "AUR", " · built locally"), ("snap", "Snap", ""), ("flatpak", "Flatpak", ""), ("mise", "mise", "")] {
                let names: Vec<&str> = app.updates.iter().filter(|update| update.source == source).map(|update| update.name.as_str()).collect();
                if !names.is_empty() {
                    wrapped(&mut lines, name, &format!("{} · {}{note}", names.len(), names.join(", ")), room, pal.ink);
                }
            }
            if app.updates.is_empty() {
                lines.push(("updates".into(), "none pending".to_string(), pal.label));
            }
            "PENDING"
        }
        1 => {
            let days = app.shown_days();
            for activity in &days {
                let day = activity.date.get(5..).unwrap_or(&activity.date);
                let crashes = if app.crashes_known() { format!("{} · ", counted(activity.crashes, "crash", "crashes")) } else { String::new() };
                lines.push((day.into(), format!("{crashes}{}", counted(activity.errors, "error", "errors")), if activity.crashes > 0 { pal.teal } else { pal.ink }));
            }
            if let Some(day) = days.get(app.chosen_day()) {
                let (sources, changes, _) = day_parts(app, day);
                let on = format!("on {}", day.date.get(5..).unwrap_or(&day.date));
                for (index, source) in sources.iter().enumerate() {
                    let owner = source_owner(app, source, pal).map(|(owner, _)| format!(" · {owner}")).unwrap_or_default();
                    lines.push((if index == 0 { on.clone() } else { String::new() }, format!("{} × {} · {}{owner}", thousands(source.count), if source.kind == "crash" { "crash" } else { "error" }, source_name(app, source)), pal.teal));
                }
                for (index, change) in changes.iter().enumerate() {
                    lines.push((if index == 0 { app.manager().into() } else { String::new() }, change_text(app, change), pal.ink));
                }
            }
            if app.activity.iter().all(|activity| activity.crashes + activity.errors == 0) {
                lines.push(("days".into(), "nothing logged".to_string(), pal.label));
            }
            "PROBLEMS / DAY"
        }
        2 => {
            for (index, start) in starts(app).iter().take(3).enumerate() {
                let when = if start.change.time.is_empty() { start.day.get(5..).unwrap_or(start.day).to_string() } else { format!("{} {}", start.day.get(5..).unwrap_or(start.day), start.change.time) };
                let (old, new) = start.change.version.split_once(" -> ").unwrap_or(("", start.change.version.as_str()));
                wrapped(&mut lines, if index == 0 { "started after" } else { "" }, &format!("{when}  {}  {}", start.change.name, versions(old, new, 60, app.apt)), room, pal.ink);
                let mut kinds: Vec<String> = Vec::new();
                for kind in ["crashed", "failed", "errors"] {
                    let names: Vec<&str> = start.problems.iter().filter(|(other, _)| *other == kind).map(|(_, name)| name.as_str()).collect();
                    if !names.is_empty() {
                        kinds.push(format!("{kind}: {}", names.join(", ")));
                    }
                }
                wrapped(&mut lines, "", &format!("from {} · {}", start.first, kinds.join(" · ")), room, pal.teal);
                if let Some((back, color)) = way_back(start.change, pal) {
                    lines.push((String::new(), format!("back to {back}"), color));
                }
            }
            let entries: Vec<(&str, String)> = app
                .last_upgraded
                .iter()
                .map(|entry| match entry.split_once(' ').and_then(|(name, change)| change.split_once(" -> ").map(|(old, new)| (name, old, new))) {
                    Some((name, old, new)) => (name, format!("{name}  {}", versions(old, new, 60, app.apt))),
                    None => (entry.split(' ').next().unwrap_or(entry), entry.clone()),
                })
                .collect();
            let troubled = |name: &str| -> Vec<&crate::app::Problem> { app.problems.iter().filter(|problem| problem.package == name).collect() };
            let mut hit: Vec<&(&str, String)> = entries.iter().filter(|(name, _)| !troubled(name).is_empty()).collect();
            hit.sort_by_key(|(name, _)| std::cmp::Reverse(troubled(name).iter().map(|problem| problem.count).sum::<u64>()));
            let mut shown = 0;
            for (index, (name, text)) in hit.into_iter().enumerate() {
                let tally: Vec<String> = troubled(name).iter().map(|problem| format!("{} × {}", thousands(problem.count), kind_label(&problem.kind))).collect();
                lines.push((if index == 0 { "with problems" } else { "" }.into(), format!("{text} · {}", tally.join(" · ")), pal.teal));
                shown += 1;
            }
            for (index, (_, text)) in entries.iter().filter(|(name, _)| troubled(name).is_empty()).take(16usize.saturating_sub(shown)).enumerate() {
                lines.push((if index == 0 { "others" } else { "" }.into(), text.clone(), pal.ink));
                shown += 1;
            }
            let total = match (app.last_upgrade.as_deref(), app.scan_time.as_deref()) {
                (Some(last), Some(scan)) => upgraded_that_day(app, last, scan).map_or(app.last_upgraded.len(), |count| count as usize),
                _ => app.last_upgraded.len(),
            };
            if total > shown && shown > 0 {
                lines.push((String::new(), format!("+ {} more", total - shown), pal.label));
            }
            if app.last_upgraded.is_empty() {
                lines.push(("upgraded".into(), "no full upgrade logged".to_string(), pal.label));
            }
            "SINCE UPGRADE"
        }
        3 if app.omarchy => {
            if let Some(notes) = &app.omarchy_notes {
                for release in &notes.per_release {
                    let mut parts = vec![format!("{} {}", release.fixes, if release.fixes == 1 { "fix" } else { "fixes" })];
                    if release.improvements > 0 {
                        parts.push(format!("{} {}", release.improvements, if release.improvements == 1 { "improvement" } else { "improvements" }));
                    }
                    if release.security > 0 {
                        parts.push(format!("{} security", release.security));
                    }
                    lines.push((release.tag.clone(), parts.join(" · "), if release.security > 0 { pal.warn } else { pal.ink }));
                }
                if let Some(final_release) = &notes.final_release {
                    indented(&mut lines, "source", &format!("newest release candidate · {final_release} lists its changes on the web"), room, pal.label);
                }
                if let Some(link) = &notes.link {
                    lines.push(("release notes".into(), link.clone(), pal.label));
                }
                change_lines(&mut lines, &notes.breaking, notes.keys, notes.keys_taken.as_ref(), &notes.deprecations[..notes.deprecations.len().min(NOTE_DEPRECATED)], room, pal);
                let listed = !notes.breaking.is_empty();
                if !listed {
                    for (index, title) in notes.security_titles.iter().enumerate() {
                        lines.push((if index == 0 { "security" } else { "" }.into(), title.clone(), pal.ink));
                    }
                    for (index, title) in notes.titles.iter().enumerate() {
                        lines.push((if index == 0 { "fixes" } else { "" }.into(), title.clone(), pal.label));
                    }
                }
                let hidden = notes.deprecations.len().saturating_sub(NOTE_DEPRECATED) + if listed { notes.more as usize } else { ((notes.fixes + notes.security) as usize).saturating_sub(notes.titles.len() + notes.security_titles.len()) };
                if hidden > 0 {
                    lines.push((String::new(), format!("+ {} more in the release notes", thousands(hidden as u64)), pal.faint));
                }
            } else if app.updates.iter().any(|update| update.name == "omarchy" || update.name == "omarchy-dev") {
                lines.push(("release notes".into(), "unavailable".to_string(), pal.label));
            } else {
                let current = app.anatomy.as_ref().map(|anatomy| anatomy.omarchy.as_str()).filter(|version| !version.is_empty());
                lines.push(("omarchy".into(), current.map_or_else(|| "up to date".to_string(), |version| format!("{version} up to date")), pal.label));
                if let Some(page) = app.omarchy_release_page() {
                    lines.push(("release notes".into(), page, pal.label));
                }
                if let Some(rc) = &app.omarchy_rc {
                    lines.push((format!("rc {}", rc.version), "release candidate · switch with omarchy-channel-set rc".to_string(), pal.label));
                    let listed = if rc.packages.len() > RC_PACKAGES + 1 { RC_PACKAGES } else { rc.packages.len() };
                    for (index, package) in rc.packages.iter().take(listed).enumerate() {
                        let value = if package.old.is_empty() {
                            format!("{} {} · new", package.name, package.new.rsplit_once('-').map_or(package.new.as_str(), |(version, _)| version))
                        } else {
                            format!("{}  {}", package.name, versions(&package.old, &package.new, 60, app.apt))
                        };
                        lines.push((if index == 0 { "packages" } else { "" }.into(), value, pal.ink));
                    }
                    if rc.packages.len() > listed {
                        lines.push((String::new(), format!("+ {} more packages", thousands((rc.packages.len() - listed) as u64)), pal.faint));
                    }
                    match &rc.breaking {
                        Some(changes) => {
                            change_lines(&mut lines, changes, rc.keys, rc.keys_taken.as_ref(), &rc.deprecations, room, pal);
                            if rc.more > 0 {
                                lines.push((String::new(), format!("+ {} more in the release notes", thousands(rc.more)), pal.faint));
                            }
                        }
                        None => lines.push(("release notes".into(), "unavailable".to_string(), pal.label)),
                    }
                }
            }
            "OMARCHY"
        }
        3 => {
            for problem in app.problems.iter().filter(|problem| problem.status == "possibly-fixed") {
                lines.push((problem.name().into(), format!("{} × {}", thousands(problem.count), kind_label(&problem.kind)), pal.teal));
                match app.updates.iter().find(|update| update.name == problem.package) {
                    Some(update) => {
                        let (risk, color) = match update.risk.as_str() {
                            "high" => ("high risk", pal.alert),
                            "medium" => ("medium risk", pal.warn),
                            _ => ("low risk", pal.label),
                        };
                        let reason = if update.reason.is_empty() { String::new() } else { format!(" · {}", update.reason) };
                        lines.push((String::new(), format!("{}  {} · {risk}{reason}", update.name, versions(&update.old, &update.new, 60, app.apt)), color));
                    }
                    None => lines.push((String::new(), problem.update.clone(), pal.label)),
                }
            }
            if !app.problems.iter().any(|problem| problem.status == "possibly-fixed") {
                lines.push(("problems".into(), "no owner has an update".to_string(), pal.label));
            }
            "OWNER HAS UPDATE"
        }
        4 => {
            if let Some(freeable) = app.anatomy.as_ref().and_then(|anatomy| anatomy.cache_freeable_bytes).filter(|freeable| *freeable > 0) {
                lines.push(("free cache".into(), format!("{} · frees {}", app.cache_clean(), bytes(freeable)), pal.ink));
                lines.push((String::new(), if app.apt { "deletes every downloaded package" } else { "keeps the newest version of each package, so no downgrade from the cache" }.into(), pal.label));
            }
            if let Some(anatomy) = &app.anatomy {
                for (index, chunk) in anatomy.orphan_names.chunks(4).enumerate() {
                    lines.push((if index == 0 { "orphans" } else { "" }.into(), chunk.join("  "), pal.warn));
                }
                if anatomy.orphans as usize > anatomy.orphan_names.len() {
                    lines.push((String::new(), format!("+ {} more", anatomy.orphans as usize - anatomy.orphan_names.len()), pal.label));
                }
            }
            if let Some(preflight) = &app.preflight {
                lines.push(("disk size".into(), bytes(preflight.disk_total_bytes), pal.ink));
                lines.push(("used".into(), bytes(preflight.disk_used_bytes), pal.ink));
            }
            "DISK AND PACKAGES"
        }
        _ => {
            if app.stage_done_at[0].is_some() {
                let mut risky: Vec<_> = app.updates.iter().filter(|update| update.risk == "high").collect();
                risky.sort_by(|a, b| a.name.cmp(&b.name));
                if risky.is_empty() {
                    lines.push(("risk".into(), "no high-risk update".to_string(), pal.ok));
                } else {
                    lines.push(("risk".into(), format!("{} high", risky.len()), pal.alert));
                }
                for update in risky.iter().take(12) {
                    let reason = if update.reason.is_empty() { String::new() } else { format!(" · {}", update.reason) };
                    lines.push((String::new(), format!("{}  {}{reason}", update.name, versions(&update.old, &update.new, 60, app.apt)), pal.ink));
                }
                if risky.len() > 12 {
                    lines.push((String::new(), format!("+ {} more", risky.len() - 12), pal.label));
                }
            }
            if let Some(anatomy) = &app.anatomy
                && !anatomy.kernel_running.is_empty()
            {
                let installed = if anatomy.kernel_installed.is_empty() { anatomy.kernel_running.clone() } else { anatomy.kernel_installed.clone() };
                let after = app.reboot_after();
                let (state, color) = if anatomy.reboot_pending {
                    (format!("pending · {} running, {installed} installed", anatomy.kernel_running), pal.alert)
                } else if anatomy.reboot_requested {
                    (format!("pending · requested by {}", if app.apt { "an update" } else { "Omarchy" }), pal.alert)
                } else if !after.is_empty() {
                    (reboot_reason(&after), pal.warn)
                } else {
                    (format!("not needed · {} running, {installed} installed", anatomy.kernel_running), pal.ok)
                };
                wrapped(&mut lines, "reboot", &state, room, color);
            }
            if let Some(stale) = app.anatomy.as_ref().and_then(|anatomy| anatomy.stale_programs.as_ref()) {
                if stale.is_empty() {
                    lines.push(("restart".into(), "no program runs replaced files".into(), pal.ok));
                } else {
                    let mut programs: Vec<&crate::app::StaleProgram> = stale.iter().collect();
                    programs.sort_by(|a, b| b.files.split('|').count().cmp(&a.files.split('|').count()).then_with(|| a.program.cmp(&b.program)));
                    let names: Vec<&str> = programs.iter().take(12).map(|program| program.program.as_str()).collect();
                    let more = if programs.len() > 12 { format!(", + {} more", programs.len() - 12) } else { String::new() };
                    wrapped(&mut lines, "restart", &format!("{} still run replaced files · {}{more}", counted(stale.len() as u64, "program", "programs"), names.join(", ")), room, pal.warn);
                    let mut shared: std::collections::BTreeMap<(&str, &str), u64> = std::collections::BTreeMap::new();
                    for program in &programs {
                        for (file, package) in program.files.split('|').filter_map(|pair| pair.split_once(' ')) {
                            *shared.entry((file.rsplit('/').next().unwrap_or(file), package)).or_default() += 1;
                        }
                    }
                    let mut shared: Vec<((&str, &str), u64)> = shared.into_iter().collect();
                    shared.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                    for ((file, package), count) in shared.into_iter().take(3) {
                        let package = if package.is_empty() { String::new() } else { format!(" · {package}") };
                        lines.push((String::new(), format!("{file}{package} · in {}", counted(count, "program", "programs")), pal.label));
                    }
                }
            }
            if let Some(files) = app.anatomy.as_ref().and_then(|anatomy| anatomy.config_files.as_ref()) {
                if files.is_empty() {
                    lines.push(("configs".into(), "no config file waits in /etc".into(), pal.ok));
                } else {
                    let kinds: Vec<&str> = [(".pacnew", "new versions (.pacnew)"), (".pacsave", "saved old ones (.pacsave)"), (".dpkg-", "new versions (.dpkg-dist)"), (".ucf-", "new versions (.ucf-dist)")]
                        .into_iter()
                        .filter(|(kind, _)| files.iter().any(|file| file.path.contains(kind)))
                        .map(|(_, text)| text)
                        .collect();
                    let wait = if files.len() == 1 { "config file waits" } else { "config files wait" };
                    wrapped(&mut lines, "configs", &format!("{} {wait}: {}{}", thousands(files.len() as u64), kinds.join(" and "), if app.apt { "" } else { " · merge with pacdiff" }), room, pal.warn);
                    let mut files: Vec<&crate::app::ConfigFile> = files.iter().collect();
                    files.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.path.cmp(&b.path)));
                    for file in files.iter().take(8) {
                        let package = if file.package.is_empty() { String::new() } else { format!(" · {}", file.package) };
                        let changed = file.changed_lines.map(|lines| format!(" · {}", counted(lines, "changed line", "changed lines"))).unwrap_or_default();
                        lines.push((String::new(), format!("{}  {}{package}{changed}", file.date.get(5..).unwrap_or(&file.date), file.path), pal.ink));
                    }
                    if files.len() > 8 {
                        lines.push((String::new(), format!("+ {} more", files.len() - 8), pal.label));
                    }
                }
            }
            if let Some(preflight) = &app.preflight {
                let (snapshot, color) = match preflight.snapshot_by.as_str() {
                    "snap-pac" => ("snap-pac takes one before each pacman transaction", pal.ok),
                    "snapper" => ("snapper takes one before each apt transaction", pal.ok),
                    "omarchy-update" => ("omarchy-update takes one first · pacman -Syu takes none", pal.warn),
                    _ if preflight.snapper_configured && app.apt => ("snapper set up, no apt hook", pal.warn),
                    _ if preflight.snapper_configured => ("snapper set up, no pacman hook · snap-pac adds one before each pacman transaction", pal.warn),
                    _ => ("snapper not set up", pal.warn),
                };
                wrapped(&mut lines, "snapshot", snapshot, room, color);
                let need = app.space_needed();
                let space = if need > 0 { format!("{} available · ≈ {} needed", bytes(preflight.free_bytes), bytes(need)) } else { format!("{} available", bytes(preflight.free_bytes)) };
                let color = match app.space_severity() {
                    Some(Severity::Bad) => pal.alert,
                    Some(Severity::Warn) => pal.warn,
                    _ => pal.ok,
                };
                lines.push(("space".into(), space, color));
            }
            if app.stage_done_at[2].is_some() && app.news_checked && app.news.is_empty() && !app.news_failed {
                let since = app.last_upgrade.as_deref().and_then(|iso| iso.get(5..10)).map(|day| format!(" since {day}")).unwrap_or_default();
                lines.push(("news".into(), format!("none new{since}"), pal.ok));
            }
            for (index, news) in app.news.iter().enumerate() {
                let pending: Vec<&str> = app.updates.iter().filter(|update| mentioned(&news.title, &update.name)).map(|update| update.name.as_str()).collect();
                let affects = if pending.is_empty() { String::new() } else { format!(" · affects pending {}", pending.join(", ")) };
                lines.push((if index == 0 { "news" } else { "" }.into(), format!("{}  {}{affects}", news.date.get(5..).unwrap_or(&news.date), news.title), if news.manual_intervention { pal.alert } else { pal.ok }));
            }
            if app.finished_at.is_some() {
                let mut failed: Vec<&str> = app.update_errors.iter().chain(&app.problem_errors).map(String::as_str).collect();
                if app.news_failed {
                    failed.push("news");
                }
                if failed.is_empty() {
                    lines.push(("checks".into(), "all ran".to_string(), pal.ok));
                } else {
                    lines.push(("checks".into(), format!("{} failed", failed.join(", ")), pal.warn));
                }
            }
            "BEFORE YOU UPDATE"
        }
    };
    (name, lines)
}

/// What the window of the processor says about the kernel.
pub fn kernel_facts(app: &App, room: usize, pal: &Palette) -> Vec<(String, String, Color)> {
    let mut lines = Vec::new();
    if let Some(kernel) = &app.health.kernel {
        lines.push(("running".into(), kernel.running.clone(), pal.ink));
        if !kernel.installed.is_empty() {
            lines.push(("installed".into(), kernel.installed.clone(), pal.ink));
        }
        if let Some(seconds) = kernel.uptime_seconds {
            let (days, hours) = (seconds / 86_400, (seconds % 86_400) / 3600);
            let up = if days > 0 { format!("{days} {} {hours} h", if days == 1 { "day" } else { "days" }) } else { format!("{hours} h") };
            lines.push(("up".into(), up, pal.ink));
        }
        let after = app.reboot_after();
        let (reboot, color) = if kernel.reboot_pending {
            ("pending now".to_string(), pal.alert)
        } else if app.anatomy.as_ref().is_some_and(|anatomy| anatomy.reboot_requested) {
            (format!("pending · requested by {}", if app.apt { "an update" } else { "Omarchy" }), pal.alert)
        } else if !after.is_empty() {
            (reboot_reason(&after), pal.warn)
        } else {
            ("not needed".to_string(), pal.ink)
        };
        wrapped(&mut lines, "reboot", &reboot, room, color);
    }
    lines
}

/// What the window of the graphics card says about its driver.
pub fn driver_facts(app: &App, pal: &Palette) -> Vec<(String, String, Color)> {
    let mut lines = Vec::new();
    if let Some((loaded, installed)) = &app.health.nvidia {
        lines.push(("loaded".into(), format!("nvidia {loaded}"), pal.ink));
        if !installed.is_empty() {
            lines.push(("installed".into(), format!("nvidia {installed}"), pal.ink));
        }
    }
    lines
}

pub fn overlay_text(app: &App, pal: &Palette) -> Option<String> {
    if !app.overlay {
        return None;
    }
    if let Some(text) = crate::stage::window_text(app, pal) {
        return Some(text);
    }
    let (mut text, lines) = overlay_details(app, usize::MAX, pal)?;
    for (name, value, _) in &lines {
        text.push('\n');
        text.push_str(format!("{name:<13} {value}").trim_end());
    }
    Some(text)
}

type Details = (String, Vec<(String, String, Color)>);

pub fn overlay_details(app: &App, room: usize, pal: &Palette) -> Option<Details> {
    let mut lines: Vec<(String, String, Color)> = Vec::new();
    let title;
    if let Some(tile) = app.tile {
        let (name, details) = tile_details(app, tile, room, pal);
        title = name.to_string();
        lines = details;
    } else {
    match app.focus {
        Pane::Updates => {
            let updates = app.visible_updates();
            let update = updates.get(app.lists[0].selected.min(updates.len().saturating_sub(1)))?;
            title = update.name.clone();
            let deps = app.anatomy.as_ref().filter(|_| update.source != "snap").and_then(|anatomy| anatomy.deps.get(&update.name));
            let commit = update.bump == "commit";
            lines.push((if commit { "commit" } else { "version" }.into(), format!("{} → {}", update.old, update.new), pal.ink));
            let risk_color = match update.risk.as_str() {
                "high" => pal.alert,
                "medium" => pal.warn,
                _ => pal.ink,
            };
            let risk = if update.reason.is_empty() { update.risk.clone() } else { format!("{} · {}", update.risk, update.reason) };
            wrapped(&mut lines, "risk", &risk, room, risk_color);
            if !update.bump.is_empty() && !commit && !update.reason.contains(update.bump.as_str()) {
                lines.push(("jump".into(), update.bump.clone(), pal.ink));
            }
            lines.push(("source".into(), update.origin().to_string(), pal.ink));
            match update.source.as_str() {
                "snap" => lines.push(("update with".into(), format!("snap refresh {}", update.name), pal.ink)),
                "flatpak" => lines.push(("update with".into(), format!("flatpak update {}", update.name), pal.ink)),
                "mise" => lines.push(("update with".into(), format!("mise upgrade {}", update.name), pal.ink)),
                _ => {}
            }
            lines.push(("part".into(), Subsystem::of(&update.name).label().to_string(), pal.ink));
            if let Some(download) = update.download_bytes {
                lines.push(("download".into(), bytes(download), pal.ink));
            }
            if let Some(delta) = update.installed_delta_bytes {
                lines.push(("disk change".into(), signed_bytes(delta), pal.ink));
            }
            for (index, (problem, library)) in fixes(app, update).into_iter().enumerate() {
                let place = library.map(|file| format!(" · crashed in {file}")).unwrap_or_default();
                wrapped(&mut lines, if index == 0 { "may fix" } else { "" }, &format!("{} × {} · {}{place}", thousands(problem.count), kind_label(&problem.kind), problem.subject), room, pal.teal);
            }
            for (index, news) in app.news.iter().filter(|news| mentioned(&news.title, &update.name)).enumerate() {
                wrapped(&mut lines, if index == 0 { "news" } else { "" }, &format!("{}  {}", news.date.get(5..).unwrap_or(&news.date), news.title), room, if news.manual_intervention { pal.alert } else { pal.ok });
            }
            if app.reboot_after().iter().any(|(_, after)| after.name == update.name) {
                lines.push(("reboot".into(), "needed after this update".into(), pal.warn));
            }
            if let Some(cached) = app.anatomy.as_ref().and_then(|anatomy| anatomy.cached.as_ref()).filter(|_| matches!(update.source.as_str(), "repo" | "aur")) {
                match cached.get(&update.name) {
                    Some(cache) => lines.push(("rollback".into(), format!("{} in the {cache} cache", update.old), pal.ink)),
                    None if app.apt => {}
                    None => lines.push(("rollback".into(), format!("{} not in a package cache", update.old), pal.warn)),
                }
            }
            if update.source == "snap" {
                lines.push(("rollback".into(), format!("snap revert {}", update.name), pal.ink));
            }
            if let Some(deps) = deps {
                let along: Vec<&str> = app.sorted_updates().into_iter().map(|other| other.name.as_str()).filter(|name| deps.depends_on.iter().chain(&deps.required_names).any(|dep| dep == name)).collect();
                if !along.is_empty() {
                    wrapped(&mut lines, "updating too", &along.join(", "), room, pal.ink);
                }
                let mut added: Vec<(String, Color)> = Vec::new();
                for name in &deps.added {
                    if let Some(problem) = app.problems.iter().find(|problem| problem.package == *name) {
                        added.push((format!("{name} · {} × {} · {}", thousands(problem.count), kind_label(&problem.kind), problem.subject), pal.teal));
                    }
                }
                let mut calm: Vec<&str> = deps.added.iter().filter(|name| !app.problems.iter().any(|problem| problem.package == **name)).map(String::as_str).collect();
                calm.sort_unstable();
                if !calm.is_empty() {
                    added.push((calm.join(", "), pal.ink));
                }
                for (index, (text, color)) in added.into_iter().enumerate() {
                    wrapped(&mut lines, if index == 0 { "new deps" } else { "" }, &text, room, color);
                }
                if !deps.dropped.is_empty() {
                    wrapped(&mut lines, "dropped deps", &deps.dropped.join(", "), room, pal.ink);
                }
                let shown: Vec<&str> = along.iter().copied().chain(deps.added.iter().map(String::as_str)).collect();
                for (name, total, names, rows) in [("depends on", deps.depends, &deps.depends_on, 1), ("required by", deps.required_by, &deps.required_names, 2)] {
                    for (index, row) in name_rows(total, names, &shown, room, rows).into_iter().enumerate() {
                        lines.push((if index == 0 { name } else { "" }.into(), row, pal.ink));
                    }
                }
            }
        }
        Pane::Problems => {
            let problems = app.visible_problems();
            let problem = problems.get(app.lists[1].selected.min(problems.len().saturating_sub(1)))?;
            title = problem.name().to_string();
            lines.push(("subject".into(), problem.subject.clone(), pal.ink));
            lines.push(("kind".into(), kind_label(&problem.kind).to_string(), pal.ink));
            let since = app.since.as_deref().and_then(|since| since.get(5..16)).map(|since| format!(" since {}", since.replace('T', " "))).unwrap_or_default();
            lines.push(("count".into(), format!("{}{since}", thousands(problem.count)), pal.ink));
            if !problem.last.is_empty() {
                lines.push(("last".into(), problem.last.clone(), pal.ink));
            }
            if let Some((first, change)) = app.first_seen(problem) {
                let first = if problem.kind == "failed-unit" { problem.first.get(5..16).unwrap_or(first) } else { first.get(5..).unwrap_or(first) };
                lines.push(("first seen".into(), first.to_string(), pal.ink));
                if let Some((day, change)) = change {
                    lines.push(("owner changed".into(), format!("{} · {}", day.get(5..).unwrap_or(day), change_text(app, change)), pal.ink));
                    if let Some(back) = way_back(change, pal) {
                        lines.push(("go back".into(), back.0, back.1));
                    }
                }
            }
            if !problem.message.is_empty() {
                wrapped(&mut lines, "message", &problem.message, room, pal.ink);
            }
            if !problem.signal.is_empty() {
                let meaning = signal_meaning(&problem.signal);
                lines.push(("signal".into(), if meaning.is_empty() { problem.signal.clone() } else { format!("{} · {meaning}", problem.signal) }, pal.ink));
            }
            for (index, frame) in problem.frames.split('|').filter(|frame| !frame.is_empty()).enumerate() {
                lines.push((if index == 0 { "crashed in".into() } else { String::new() }, frame_text(frame), if index == 0 { pal.ink } else { pal.label }));
            }
            for (index, (file, package)) in problem.libraries.split('|').filter_map(|pair| pair.split_once(' ')).enumerate() {
                let (text, color) = match app.updates.iter().find(|update| update.name == package) {
                    Some(update) => (format!("{file} · {package} → {}", target(&update.old, &update.new, app.apt)), pal.teal),
                    None => (format!("{file} · {package} · no update pending"), pal.ink),
                };
                lines.push((if index == 0 { "library" } else { "" }.into(), text, color));
            }
            if !problem.package.is_empty() {
                lines.push(("owner".into(), problem.package.clone(), pal.ink));
            }
            let status = match problem.status.as_str() {
                "possibly-fixed" => match problem.update.split_once(' ').and_then(|(name, change)| change.split_once(" -> ").map(|(old, new)| (name, old, new))) {
                    Some((name, old, new)) => format!("the owner has an update: {name}  {}", versions(old, new, 60, app.apt)),
                    None => format!("the owner has an update: {}", problem.update),
                },
                "config" => "a configuration error, no package can fix it".into(),
                "not-packaged" => "the program is not from a package".into(),
                "unknown-owner" => match problem.kind.as_str() {
                    "crash" => "the program file no longer exists".into(),
                    "failed-unit" => "no unit file found".into(),
                    _ => "the journal has no program path for it".into(),
                },
                _ => "no update pending for the owner".into(),
            };
            wrapped(&mut lines, "status", &status, room, if problem.status == "possibly-fixed" { pal.teal } else { pal.ink });
            if problem.status == "possibly-fixed" {
                lines.push(("note".into(), "an update to the owner is not a verified fix".into(), pal.faint));
            }
        }
        Pane::Events => {
            let events = app.visible_events();
            let event = events.get(app.lists[2].selected.min(events.len().saturating_sub(1)))?;
            title = event.ident.clone();
            let when = match event.day.get(5..) {
                Some(day) => format!("{day} {}", event.clock),
                None => event.clock.clone(),
            };
            lines.push(("time".into(), when, pal.ink));
            if !event.program.is_empty() && event.program != event.ident {
                lines.push(("program".into(), event.program.clone(), pal.ink));
            }
            if event.source == Source::Pacman {
                lines.push(("source".into(), format!("{} log", app.manager()), pal.ink));
            } else {
                lines.push(("source".into(), "journal".into(), pal.ink));
                let priority = match event.priority.as_str() {
                    "0" => "emergency",
                    "1" => "alert",
                    "2" => "critical",
                    "3" => "error",
                    _ => "",
                };
                if !priority.is_empty() {
                    lines.push(("priority".into(), priority.into(), pal.ink));
                }
                if !event.unit.is_empty() {
                    lines.push(("unit".into(), event.unit.clone(), pal.ink));
                }
            }
            wrapped(&mut lines, "message", &event.message, room, pal.ink);
            let since = app.since.as_deref().and_then(|since| since.get(5..10)).map(|day| format!(" since {day}")).unwrap_or_default();
            if event_problems(app, event).is_empty() && !event.package.is_empty() {
                lines.push(match app.updates.iter().find(|update| update.name == event.package) {
                    Some(update) => ("owner".into(), format!("{} → {}", event.package, target(&update.old, &update.new, app.apt)), pal.teal),
                    None => ("owner".into(), format!("{} · no update pending", event.package), pal.label),
                });
            }
            for (index, problem) in event_problems(app, event).into_iter().enumerate() {
                let name = if event.source == Source::Pacman { "its problems" } else { "problem" };
                lines.push((if index == 0 { name } else { "" }.into(), format!("{} × {} · {}{since}", thousands(problem.count), kind_label(&problem.kind), problem.subject), pal.teal));
                let (owner, color) = owner_text(app, problem, pal);
                lines.push((String::new(), owner, color));
            }
        }
    }
    }
    Some((title, lines))
}

fn name_rows(total: u64, names: &[String], shown: &[&str], width: usize, rows: usize) -> Vec<String> {
    if total == 0 {
        return vec!["nothing".to_string()];
    }
    let mut rest: Vec<&str> = names.iter().map(String::as_str).filter(|name| !shown.contains(name)).collect();
    rest.sort_unstable();
    let mut lines = vec![total.to_string()];
    for (index, name) in rest.iter().enumerate() {
        let gap = if index == 0 { " · " } else { ", " };
        let after = rest.len() - index - 1;
        let tail = if after > 0 && lines.len() == rows { format!(", + {after} more") } else { String::new() };
        let full = lines.len() == rows;
        let current = lines.last_mut().unwrap();
        if current.chars().count() + gap.chars().count() + name.chars().count() + tail.chars().count() <= width {
            current.push_str(gap);
            current.push_str(name);
        } else if !full {
            current.push(',');
            lines.push((*name).to_string());
        } else {
            current.push_str(&format!("{gap}+ {} more", rest.len() - index));
            break;
        }
    }
    lines
}

/// How the page is laid out in a terminal of this size, `None` when it is too small.
pub fn page_for(app: &App, width: u16, height: u16, cell: (u16, u16)) -> Option<Page> {
    let area = Rect::new(0, 0, width, height);
    if app.pictures { crate::stage::page(app, area, cell) } else { crate::plain::layout(app, area).map(|plan| plan.page) }
}

fn draw_too_small(buf: &mut Buffer, area: Rect, pal: &Palette, (min_width, min_height): (u16, u16)) {
    let ink = Style::new().fg(pal.ink);
    let size = |value: u16, min: u16| Span::styled(value.to_string(), if value < min { ink.fg(pal.alert) } else { ink });
    let lines = [
        vec![Span::styled("Terminal size too small:", ink)],
        vec![Span::styled("Width = ", ink), size(area.width, min_width), Span::styled(" Height = ", ink), size(area.height, min_height)],
        vec![],
        vec![Span::styled("Needed:", ink)],
        vec![Span::styled(format!("Width = {min_width} Height = {min_height}"), ink)],
    ];
    let top = area.y + (area.height / 2).saturating_sub(2);
    for (y, spans) in (top..area.bottom()).zip(lines) {
        let x = area.x + area.width.saturating_sub(width(&spans)) / 2;
        put(buf, x, y, spans, area.right() - x);
    }
}

pub(crate) fn put(buf: &mut Buffer, x: u16, y: u16, spans: Vec<Span<'static>>, max: u16) {
    if y < buf.area.bottom() && x < buf.area.right() {
        buf.set_line(x, y, &Line::from(spans), max.min(buf.area.right() - x));
    }
}

pub(crate) fn put_right(buf: &mut Buffer, right_x: u16, y: u16, spans: Vec<Span<'static>>) {
    let w = width(&spans);
    put(buf, right_x.saturating_sub(w), y, spans, w);
}

pub(crate) fn text(buf: &mut Buffer, x: u16, y: u16, value: &str, style: Style, max: u16) {
    put(buf, x, y, vec![Span::styled(value.to_string(), style)], max);
}

pub(crate) fn right(buf: &mut Buffer, right_x: u16, y: u16, value: &str, style: Style) {
    put_right(buf, right_x, y, vec![Span::styled(value.to_string(), style)]);
}

pub(crate) fn fill(buf: &mut Buffer, area: Rect, color: Color) {
    buf.set_style(area.intersection(buf.area), Style::new().bg(color));
}

pub(crate) fn width(spans: &[Span]) -> u16 {
    spans.iter().map(|span| span.width() as u16).sum()
}

pub(crate) fn fit(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub(crate) fn ms(now: Instant, then: Instant) -> f64 {
    now.saturating_duration_since(then).as_secs_f64() * 1000.0
}

pub fn bytes(value: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut amount = value as f64;
    let mut unit = 0;
    while amount >= 1024.0 && unit + 1 < units.len() {
        amount /= 1024.0;
        unit += 1;
    }
    if unit == 0 || amount >= 100.0 { format!("{amount:.0} {}", units[unit]) } else { format!("{amount:.1} {}", units[unit]) }
}

/// Two Debian versions without the distribution's part, like 1ubuntu0.3, when the rest differs.
pub(crate) fn upstream<'a>(old: &'a str, new: &'a str) -> Option<(&'a str, &'a str)> {
    let ((head_old, tail_old), (head_new, tail_new)) = (old.rsplit_once('-')?, new.rsplit_once('-')?);
    let own = |tail: &str| tail.starts_with(|ch: char| ch.is_ascii_digit()) && tail.contains(|ch: char| !ch.is_ascii_digit() && ch != '.');
    (head_old != head_new && !head_old.is_empty() && !head_new.is_empty() && (own(tail_old) || own(tail_new))).then_some((head_old, head_new))
}

fn revision_only(old: &str, new: &str) -> bool {
    let upstream = |version: &str| version.rsplit_once('-').map_or(version.len(), |(head, _)| head.len());
    old[..upstream(old)] == new[..upstream(new)]
}

/// Both versions without what does not count; apt has no rebuilds, so a change of the revision alone stays whole.
fn shortened<'a>(old: &'a str, new: &'a str, apt: bool) -> (&'a str, &'a str) {
    if apt && revision_only(old, new) { (old, new) } else { upstream(old, new).unwrap_or((short_version(old), short_version(new))) }
}

fn target<'a>(old: &str, new: &'a str, apt: bool) -> &'a str {
    if apt && revision_only(old, new) { new } else { short_version(new) }
}

pub(crate) fn moved(old: &str, new: &str, apt: bool) -> String {
    let (old, new) = shortened(old, new, apt);
    format!("{old} → {new}")
}

pub(crate) fn versions(old: &str, new: &str, room: usize, apt: bool) -> String {
    let (old, new) = shortened(old, new, apt);
    if old == new {
        return fit(&format!("{old} rebuild"), room);
    }
    let full = format!("{old} → {new}");
    if full.chars().count() <= room {
        return full;
    }
    let shared = old.chars().rev().zip(new.chars().rev()).take_while(|(a, b)| a == b).map(|(ch, _)| ch.len_utf8()).sum::<usize>();
    let (old, new) = match old[old.len() - shared..].find(['.', '-', '+', '_', ':']) {
        Some(index) if shared - index < old.len() && shared - index < new.len() => (&old[..old.len() - shared + index], &new[..new.len() - shared + index]),
        _ => (old, new),
    };
    let short = format!("{old} → {new}");
    if short.chars().count() <= room {
        return short;
    }
    let lead = |text: &str, parts: usize| text.split('.').take(parts).collect::<Vec<_>>().join(".");
    for parts in (1..old.split('.').count().min(new.split('.').count())).rev() {
        let (head_old, head_new) = (lead(old, parts), lead(new, parts));
        let heads = format!("{head_old} → {head_new}");
        if head_old != head_new && heads.chars().count() <= room {
            return heads;
        }
    }
    let common = old.char_indices().zip(new.chars()).take_while(|((_, a), b)| a == b).filter(|((_, ch), _)| matches!(ch, '.' | '-' | '+' | '_' | ':')).map(|((index, ch), _)| index + ch.len_utf8()).last().unwrap_or(0);
    let tail = format!("…{} → {new}", &old[common..]);
    if common > 0 && tail.chars().count() <= room {
        return tail;
    }
    let keep = room.saturating_sub(new.chars().count() + 3);
    if keep == 0 {
        return fit(&short, room);
    }
    format!("{} → {new}", fit(old, keep))
}

fn signed_bytes(value: i64) -> String {
    let sign = if value < 0 { "-" } else { "+" };
    format!("{sign}{}", bytes(value.unsigned_abs()))
}

pub fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn short_version(version: &str) -> &str {
    match version.rsplit_once('-') {
        Some((head, tail)) if tail.chars().all(|ch| ch.is_ascii_digit() || ch == '.') => head,
        _ => version,
    }
}

pub(crate) fn short_time(iso: &str) -> String {
    iso.get(11..16).map(str::to_string).unwrap_or_else(|| iso.to_string())
}

pub(crate) fn epoch(iso: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| iso.get(range).and_then(|part| part.parse::<i64>().ok());
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let offset = match iso.get(19..) {
        Some(zone) if zone.len() >= 6 => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            sign * (zone.get(1..3)?.parse::<i64>().ok()? * 3600 + zone.get(4..6)?.parse::<i64>().ok()? * 60)
        }
        _ => 0,
    };
    let (y, m) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let day_of_year = (153 * m + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146097 + day_of_era - 719468;
    Some(days * 86400 + hour * 3600 + minute * 60 + second - offset)
}

pub(crate) fn counted(value: u64, one: &str, many: &str) -> String {
    format!("{} {}", thousands(value), if value == 1 { one } else { many })
}

pub fn eye_log(app: &App) -> (Vec<(String, String, usize)>, bool) {
    let mut lines: Vec<(String, String)> = Vec::new();
    let kind = |name: &str| app.problems.iter().filter(|problem| problem.kind == name).map(|problem| problem.count).sum::<u64>();
    if let Some(last) = &app.last_upgrade {
        lines.push((crate::motion::log_name(app.apt).into(), crate::motion::upgrade_tail(Some(last))));
    }
    if app.stage_done_at[0].is_some() {
        lines.push((format!("› {}", crate::motion::command_of("checking repository updates", app.apt)), counted(app.source_updates("repo") as u64, "update", "updates")));
        if !app.apt {
            lines.push(("› yay -Qua".into(), format!("{} aur", app.source_updates("aur"))));
        }
        for (source, command) in [("snap", "› snap refresh --list"), ("flatpak", "› flatpak remote-ls --updates"), ("mise", "› mise outdated")] {
            if app.checked_sources.iter().any(|checked| checked == source) {
                lines.push((command.into(), counted(app.source_updates(source) as u64, "update", "updates")));
            }
        }
    }
    if app.stage_done_at[1].is_some() {
        match app.crash_reports.as_str() {
            "none" => {}
            "apport" => lines.push(("› ls /var/crash".into(), counted(kind("crash"), "crash", "crashes"))),
            _ => lines.push(("› coredumpctl list".into(), counted(kind("crash"), "crash", "crashes"))),
        }
        lines.push(("› journalctl -p err".into(), counted(kind("journal"), "error", "errors")));
        lines.push(("› systemctl --failed".into(), counted(kind("failed-unit"), "unit", "units")));
        if let Some(errors) = app.health.config_errors {
            lines.push(("› hyprctl configerrors".into(), errors.to_string()));
        }
    }
    if let Some(kernel) = &app.health.kernel {
        lines.push(("› uname -r".into(), kernel.running.clone()));
    }
    if let Some((loaded, _)) = &app.health.nvidia {
        lines.push(("› /sys/module/nvidia/version".into(), loaded.clone()));
    }
    if let Some((running, _)) = &app.health.hyprland {
        lines.push(("› hyprctl version".into(), format!("v{running}")));
    }
    if let Some(anatomy) = &app.anatomy {
        lines.push((format!("› {}", crate::motion::command_of("listing installed packages", app.apt)), format!("{} · {}", thousands(anatomy.packages), counted(anatomy.orphans, "orphan", "orphans"))));
        if let Some(freeable) = anatomy.cache_freeable_bytes {
            lines.push((format!("› {}", crate::motion::command_of("measuring the package cache", app.apt)), format!("{} freeable", bytes(freeable))));
        }
    }
    if app.stage_done_at[2].is_some() && app.news_checked {
        let news = if app.news_failed { "failed".to_string() } else if app.news.is_empty() { "none new".to_string() } else { format!("{} new", app.news.len()) };
        lines.push(("› curl archlinux.org/feeds/news".into(), news));
    }
    if let Some(preflight) = &app.preflight {
        lines.push(("› df /".into(), format!("{} available", bytes(preflight.free_bytes))));
    }
    let mut typing = false;
    if app.finished_at.is_none() {
        if let Some(step) = app.steps.last().filter(|step| step.ended.is_none()) {
            lines.push((format!("› {}", crate::motion::command_of(&step.label, app.apt)), String::new()));
            typing = true;
        }
    } else {
        lines.push(("› journalctl -f".into(), "following".into()));
        let events = app.visible_events();
        for event in events.iter().take(app.journal_live.min(4)).rev() {
            lines.push((fit(&event.ident, 14), event.message.clone()));
        }
    }
    (lines.into_iter().map(|(head, tail)| (head, tail, usize::MAX)).collect(), typing)
}

/// Whether the scan has already brought what a panel shows.
pub(crate) fn delivered(app: &App, target: Target) -> bool {
    match target {
        Target::Tile(0) | Target::List(0) => app.stage_done_at[0].is_some(),
        Target::Tile(3) if app.omarchy => app.stage_done_at[2].is_some(),
        Target::Tile(1 | 3) | Target::List(1) => app.stage_done_at[1].is_some(),
        Target::Tile(2) => app.start_at.is_some(),
        Target::Tile(4) | Target::List(2) => app.anatomy.is_some(),
        Target::Tile(_) => app.stage_done_at[2].is_some(),
        _ => true,
    }
}

pub(crate) fn rain(rain: crate::motion::Rain, pal: &Palette) -> crate::ink::Rain {
    crate::ink::Rain {
        clock: rain.clock,
        level: rain.level,
        text: rain.text,
        before: rain.before,
        feed: rain.feed,
        previous: rain.previous,
        switch: rain.switch,
        tint: rain.tint.map(|(kind, strength)| (if kind == 2 { pal.alert } else { pal.teal }, strength)),
        pupil: rain.pupil,
    }
}

/// The updates around the iris, sorted by what they belong to.
pub(crate) fn fibers(app: &App) -> Vec<crate::ink::Fiber> {
    use std::f32::consts::TAU;
    let group = |update: &crate::app::Update| Subsystem::ALL.iter().position(|s| *s == Subsystem::of(&update.name)).unwrap_or(Subsystem::ALL.len());
    let mut updates: Vec<&crate::app::Update> = if app.stage_done_at[0].is_some() { app.updates.iter().collect() } else { Vec::new() };
    updates.sort_by(|a, b| group(a).cmp(&group(b)).then(a.name.cmp(&b.name)));
    let mut groups: Vec<usize> = updates.iter().map(|update| group(update)).collect();
    groups.dedup();
    let gap = if groups.len() > 1 { (TAU * 0.2 / groups.len() as f32).min(0.07) } else { 0.0 };
    let step = (TAU - gap * groups.len() as f32) / updates.len().max(1) as f32;
    let mut fibers = Vec::new();
    let mut angle = -TAU / 4.0;
    for g in &groups {
        if groups.len() > 1 {
            angle += gap;
        }
        for update in updates.iter().filter(|update| group(update) == *g) {
            fibers.push(crate::ink::Fiber { angle: angle + step / 2.0, risk: update.risk_rank() });
            angle += step;
        }
    }
    fibers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_shorten_to_the_changed_part_and_sizes_stay_short() {
        assert_eq!(versions("610.57.04-1", "615.78.08-1", 30, false), "610.57.04 → 615.78.08");
        assert_eq!(versions("610.57.04-1", "615.78.08-1", 18, false), "610.57 → 615.78");
        assert_eq!(versions("6.17.2.arch1-1", "6.17.4.arch1-1", 18, false), "6.17.2 → 6.17.4");
        assert_eq!(versions("1:25.2.4-1", "1:25.2.4-2", 18, false), "1:25.2.4 rebuild");
        assert_eq!(versions("1:1.2.74-1", "1:1.2.75-1", 18, false), "…74 → 1:1.2.75");
        assert_eq!(versions("141.0.7390.54-1", "142.0.7444.59-1", 18, false), "141.0 → 142.0");
        assert_eq!(versions("141.0.7390.54-1", "142.0.7444.59-1", 24, false), "141.0.7390 → 142.0.7444");
        assert_eq!(versions("2026.10.21-1", "2026.10.24-1", 21, false), "…21 → 2026.10.24");
        assert_eq!(versions("1.0ä-1", "2.0ö-1", 6, false), "1 → 2");
        assert_eq!(versions("a.b-1", "c.b-1", 4, false).chars().count(), 4);
    }

    #[test]
    fn debian_versions_drop_the_part_of_the_distribution_only_when_the_rest_differs() {
        assert_eq!(versions("26.0.8-1ubuntu0.3", "26.2.4-1ubuntu1~26.04.1", 60, false), "26.0.8 → 26.2.4");
        assert_eq!(moved("259.5-0ubuntu3.4", "259.9-0ubuntu0.1", true), "259.5 → 259.9");
        assert_eq!(versions("6.12.48-1", "6.12.57-1+deb13u1", 60, false), "6.12.48 → 6.12.57");
        assert_eq!(versions("2.4.8-4ubuntu3.1", "2.4.8-4ubuntu3.2", 60, false), "2.4.8-4ubuntu3.1 → 2.4.8-4ubuntu3.2");
        assert_eq!(versions("7.0.0-30.30", "7.0.0-56.56", 60, true), "7.0.0-30.30 → 7.0.0-56.56");
        assert_eq!(versions("7.0.0-30.30", "7.0.0-56.56", 20, true), "7.0.0-30 → 7.0.0-56");
        assert_eq!(versions("2.41-12", "2.41-13", 60, true), "2.41-12 → 2.41-13");
        assert_eq!(moved("2.41-12", "2.41-13", true), "2.41-12 → 2.41-13");
        assert_eq!(versions("3.6-6", "3.6-6ubuntu0.1", 60, true), "3.6-6 → 3.6-6ubuntu0.1");
        assert_eq!(target("3.6-6ubuntu1", "3.6-7", true), "3.6-7");
        assert_eq!(versions("6.17.0-30.30", "7.0.0-56.56", 60, true), "6.17.0 → 7.0.0");
        assert_eq!((target("7.0.0-30.30", "7.0.0-56.56", true), target("6.17.0-30.30", "7.0.0-56.56", true), target("1:25.2.4-1", "1:25.2.4-2", false)), ("7.0.0-56.56", "7.0.0", "1:25.2.4"));
        for (old, new) in [("610.57.04-1", "615.78.08-1"), ("4.0.6-1", "4.5.0rc3-1.1"), ("3.2.1ubuntu0.1", "3.2.2ubuntu0.1"), ("3.14.0-rc1", "3.14.1-rc2"), ("temurin-21.0.8+9", "temurin-21.0.9+10")] {
            assert_eq!(upstream(old, new), None, "{old} {new}");
        }
    }

    #[test]
    fn crash_frames_read_like_code() {
        assert_eq!(demangle("_RNvNtCsizGlShMkh4s_7ratatui4init7restore"), "ratatui::init::restore");
        assert_eq!(demangle("_RNvNtNtCsbMFzxhRXeuD_3std2io5stdio7__eprint"), "std::io::stdio::_eprint");
        assert_eq!(demangle("g_variant_n_children"), "g_variant_n_children");
        assert_eq!(frame_text("_RNvNtCsizGlShMkh4s_7ratatui4init7restore (rumb)"), "ratatui::init::restore (rumb)");
        assert_eq!(frame_text("playerctld + 0x534f"), "playerctld + 0x534f");
        assert_eq!(signal_meaning("SIGSEGV"), "invalid memory access");
    }
}
