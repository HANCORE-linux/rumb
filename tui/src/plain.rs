//! The page in characters, for terminals without pictures.

use std::collections::VecDeque;
use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::app::{App, Page, Pane};
use crate::hardware::SPAN;
use crate::page::{self, Scene, fit, put, put_right, right, text};
use crate::palette::{Palette, mix};
use crate::stage;
use crate::tiles::{self, Bars, Detail, FULL, Graph, List, Meters, Row, Tile, Value};

const STEPS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
const TILE: u16 = 7;
const PANEL: u16 = 6;
const NAMES: u16 = 14;

/// Where the parts of the page are, in characters.
pub struct Layout {
    pub page: Page,
    area: Rect,
    tiles: Vec<Rect>,
    panels: Vec<Rect>,
    columns: usize,
    spots: Vec<(usize, usize)>,
    lists: Vec<(Pane, Rect)>,
    shared: Vec<Pane>,
}

/// The page for a terminal of this size, `None` when it is too small.
pub fn layout(app: &App, area: Rect) -> Option<Layout> {
    let (width, height) = stage::least(app);
    if area.width < width || area.height < height {
        return None;
    }
    let (tiles, band) = (app.visible[0], app.visible[1]);
    let whole = Rect::new(area.x + 2, area.y + 2, area.width - 4, area.height - 4);
    let shown = stage::shown(app);
    let mut y = whole.y;
    if area.width >= 150 && area.height >= 24 + if tiles { TILE + 1 } else { 0 } + if band { PANEL + 1 } else { 0 } {
        let mut row = |on: bool, count: usize, height: u16| {
            let shares = vec![1; if on { count } else { 0 }];
            let rects = beside(Rect::new(whole.x, y, whole.width, height), &shares);
            y += if on { height + 1 } else { 0 };
            rects
        };
        let (tiles, panels) = (row(tiles, 6, TILE), row(band, 4, PANEL));
        let shares: Vec<u16> = shown.iter().map(|pane| if *pane == Pane::Problems { 38 } else { 31 }).collect();
        let lists = shown.iter().copied().zip(beside(Rect::new(whole.x, y, whole.width, whole.bottom() - y), &shares)).collect();
        return Some(Layout { page: Page::Text { wide: true, panels: band }, area, tiles, panels, columns: 0, spots: Vec::new(), lists, shared: Vec::new() });
    }
    let panels = band && area.height >= if tiles { 28 } else { 24 };
    let (columns, spots) = stage::spots(tiles, panels, if area.width >= 110 { 1000.0 } else { 600.0 });
    if let Some(rows) = spots.iter().map(|spot| spot.1 as u16 + 1).max() {
        y += rows + 1;
    }
    let lists = if shown.is_empty() { Vec::new() } else { vec![(stage::open_one(app, &shown), Rect::new(whole.x, y, whole.width, whole.bottom() - y))] };
    Some(Layout { page: Page::Text { wide: false, panels }, area, tiles: Vec::new(), panels: Vec::new(), columns, spots, lists, shared: shown })
}

/// Parts of a row by their shares, three characters apart.
fn beside(row: Rect, shares: &[u16]) -> Vec<Rect> {
    let all: u16 = shares.iter().sum();
    let edge = |count: usize| row.x + ((u32::from(row.width + 3) * shares[..count].iter().map(|share| u32::from(*share)).sum::<u32>()) / u32::from(all.max(1))) as u16;
    (0..shares.len()).map(|index| Rect::new(edge(index), row.y, edge(index + 1) - 3 - edge(index), row.height)).collect()
}

pub fn draw(plan: &Layout, buf: &mut Buffer, app: &App, pal: &Palette, now: Instant, scene: &mut Scene) {
    app.show_window();
    let area = plan.area;
    let whole = Rect::new(area.x + 2, area.y + 2, area.width - 4, area.height - 4);
    draw_header(buf, Rect::new(whole.x, area.y, whole.width, 1), app, pal);
    rule(buf, whole.x, area.y + 1, whole.width, pal.rule);

    let window = app.overlay.then(|| window_at(plan, app, whole)).and_then(|at| Some((at, window_in(plan, at, app, pal)?)));
    if window.as_ref().is_none_or(|(at, _)| *at != whole) {
        draw_page(plan, buf, whole, app, pal, now, scene, window.as_ref().map(|(at, _)| *at));
    }
    if let Some((at, detail)) = window {
        draw_detail(buf, at, &detail, pal);
        scene.overlay = Some(at);
    }

    rule(buf, whole.x, whole.bottom(), whole.width, pal.rule);
    let keys = stage::keys_now(app, pal, now, f32::from(whole.width));
    put(buf, whole.x, whole.bottom() + 1, keys.spans.into_iter().map(|(value, color)| Span::styled(value, ink(color))).collect(), whole.width);
    if let Some((value, color)) = keys.status {
        right(buf, whole.right(), whole.bottom() + 1, &value, ink(color));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_page(plan: &Layout, buf: &mut Buffer, whole: Rect, app: &App, pal: &Palette, now: Instant, scene: &mut Scene, window: Option<Rect>) {
    for row in [&plan.tiles, &plan.panels] {
        divide(buf, row, pal);
        if let Some(at) = row.first() {
            rule(buf, whole.x, at.bottom(), whole.width, pal.rule);
        }
    }
    for (index, at) in plan.tiles.iter().enumerate() {
        draw_tile(buf, *at, &Tile { focused: app.tile == Some(index), ..stage::tile(app, index, pal, now) }, pal);
    }
    let values = stage::values(app, true, (0..10).map(|row| (0, row)).collect(), &|_| false, pal, now);
    for (index, (at, value)) in plan.panels.iter().zip(&values[values.len() - 4..]).enumerate() {
        draw_panel(buf, *at, app, index, value, pal);
    }
    let each = (whole.width + 3) / plan.columns.max(1) as u16;
    for value in stage::values(app, plan.page.panels(), plan.spots.clone(), &|_| false, pal, now) {
        let (column, row) = value.place;
        let left = whole.x + column as u16 * each;
        let wide = if column + 1 == plan.columns { whole.right() - left } else { each - 3 };
        draw_value(buf, Rect::new(left, whole.y + row as u16, wide, 1), &value, pal);
    }
    if let Some(rows) = plan.spots.iter().map(|spot| spot.1 as u16 + 1).max() {
        rule(buf, whole.x, whole.y + rows, whole.width, pal.rule);
    }
    divide(buf, &plan.lists.iter().map(|(_, at)| *at).collect::<Vec<_>>(), pal);
    for (pane, at) in &plan.lists {
        let titled = u16::from(plan.shared.is_empty());
        let rows = usize::from(at.height.saturating_sub(2 + titled));
        let list = stage::list(app, *pane, rows, false, pal, now);
        scene.rows[pane.index()] = rows;
        scene.lists.push((*pane, *at));
        if window == Some(*at) {
            continue;
        }
        let own = [*pane];
        let names = if plan.shared.is_empty() { &own[..] } else { &plan.shared };
        let tabs: Vec<(String, bool)> = names.iter().map(|name| (stage::TABS[name.index()].replace("  ", " "), name == pane && (names.len() > 1 || app.list_focused(*pane)))).collect();
        draw_tabs(buf, *at, &tabs, &list.right, if list.typed { pal.ink } else { pal.ink2 }, pal);
        draw_list(buf, Rect::new(at.x, at.y + 2, at.width, at.height.saturating_sub(2)), &list, titled > 0, pal);
    }
}

/// The open window takes the list beside its row, or below its tile or panel; on a small page it takes everything.
fn window_at(plan: &Layout, app: &App, whole: Rect) -> Rect {
    let Some(last) = plan.lists.len().checked_sub(1).filter(|_| plan.shared.is_empty()) else { return whole };
    let index = if let Some(at) = app.tile.and_then(|tile| plan.tiles.get(tile)) {
        plan.lists.iter().position(|(_, list)| at.x + at.width / 2 <= list.right()).unwrap_or(last)
    } else if let Some(part) = app.part {
        if stage::panel_of(part as u8) < 2 { 0 } else { last }
    } else {
        let own = plan.lists.iter().position(|(pane, _)| *pane == app.focus).unwrap_or(0);
        if own < last { own + 1 } else { own.saturating_sub(1) }
    };
    plan.lists[index].1
}

fn window_in(plan: &Layout, at: Rect, app: &App, pal: &Palette) -> Option<Detail> {
    let mut detail = stage::details(app, usize::from(at.width - NAMES), pal)?;
    let own = plan.lists.iter().find(|(pane, list)| *pane == Pane::Updates && *list != at && app.list_focused(*pane));
    if let (Some((_, list)), Some(update)) = (own, app.visible_updates().get(app.lists[0].selected))
        && arrow(&update.old, &update.new).chars().count() <= version_room(list.width)
        && page::upstream(&update.old, &update.new).is_none()
        && at.width < plan.area.width - 4
    {
        detail.facts.retain(|(name, ..)| name != "version");
    }
    let hang = if indent(&detail) == 0 { "  " } else { "" };
    let room = usize::from(at.width - indent(&detail)) - hang.len();
    detail.facts = detail.facts.into_iter().flat_map(|(name, value, color)| unfold(&value, room).into_iter().enumerate().map(move |(row, part)| if row == 0 { (name.clone(), part, color) } else { (String::new(), format!("{hang}{part}"), color) })).collect();
    detail.keep(usize::from(at.height.saturating_sub(2 + chart_rows(&detail, at.height))).max(2), app.window_row.get());
    app.window_more.set(detail.more);
    Some(detail)
}

/// Where the values start: after the names, if there are any.
fn indent(detail: &Detail) -> u16 {
    if detail.facts.iter().all(|(name, ..)| name.is_empty()) { 0 } else { NAMES }
}

/// The value in lines of this width, broken between words or else behind a slash.
fn unfold(value: &str, room: usize) -> Vec<String> {
    let mut rest: Vec<char> = value.chars().collect();
    let mut lines = Vec::new();
    while rest.len() > room.max(1) {
        let space = rest[..=room].iter().rposition(|ch| *ch == ' ').filter(|at| *at > 0);
        let end = space.or_else(|| rest[..room].iter().rposition(|ch| *ch == '/').map(|at| at + 1)).unwrap_or(room.max(1));
        let next = rest.split_off(end);
        lines.push(rest.into_iter().collect::<String>().trim_end().to_string());
        rest = next.into_iter().skip_while(|ch| *ch == ' ').collect();
    }
    lines.push(rest.into_iter().collect());
    lines
}

fn chart_rows(detail: &Detail, height: u16) -> u16 {
    let rows = if detail.bars.is_some() { 7 } else { detail.meters.as_ref().map_or(0, |meters| meters.rows.len() as u16 + if detail.facts.is_empty() { 1 } else { 2 }) };
    if rows + 4 <= height { rows } else { 0 }
}

fn ink(color: Color) -> Style {
    Style::new().fg(color)
}

fn letters(text: &str) -> u16 {
    text.chars().count() as u16
}

/// The same separators with less space around them.
fn close(text: &str) -> String {
    text.replace("   ·   ", " · ").replace("  ·  ", " · ")
}

/// The text without its last parts, until it fits.
fn whole_parts(text: &str, room: u16) -> String {
    let mut text = close(text);
    while letters(&text) > room {
        let Some(end) = text.rfind(" · ").or_else(|| text.rfind(", ")) else { return fit(&text, usize::from(room)) };
        text.truncate(end);
    }
    text
}

fn rule(buf: &mut Buffer, x: u16, y: u16, width: u16, color: Color) {
    text(buf, x, y, &"─".repeat(usize::from(width)), ink(color), width);
}

fn underline(buf: &mut Buffer, x: u16, y: u16, width: u16, pal: &Palette) {
    text(buf, x, y, &"━".repeat(usize::from(width)), ink(pal.ink), width);
}

fn divide(buf: &mut Buffer, row: &[Rect], pal: &Palette) {
    for at in row.iter().skip(1) {
        for y in at.top()..at.bottom() {
            text(buf, at.x - 2, y, "│", ink(pal.grid), 1);
        }
    }
}

fn draw_header(buf: &mut Buffer, at: Rect, app: &App, pal: &Palette) {
    let head = stage::header(app, pal);
    let mut spans = vec![Span::styled("rumb", ink(pal.ink).add_modifier(Modifier::BOLD)), Span::styled(format!("  {}", head.version), ink(pal.ink2))];
    if at.width >= 126 {
        spans.push(Span::styled(format!("     {}", head.middle), ink(pal.ink2)));
    }
    put(buf, at.x, at.y, spans, at.width);
    let mut status = Vec::new();
    for (index, (value, color)) in head.status.iter().enumerate() {
        match head.live.filter(|_| index + 1 == head.status.len()) {
            Some(dot) => status.push(Span::styled("  ● ", ink(dot))),
            None if index > 0 => status.push(Span::raw("  ")),
            None => {}
        }
        status.push(Span::styled(close(value), ink(*color)));
    }
    put_right(buf, at.right(), at.y, status);
}

fn draw_tabs(buf: &mut Buffer, at: Rect, tabs: &[(String, bool)], facts: &str, tone: Color, pal: &Palette) {
    rule(buf, at.x, at.y + 1, at.width, pal.grid);
    let mut x = at.x;
    for (name, open) in tabs {
        let style = if *open { ink(pal.ink).add_modifier(Modifier::BOLD) } else { ink(pal.ink2) };
        text(buf, x, at.y, name, style, at.right().saturating_sub(x));
        if *open {
            underline(buf, x, at.y + 1, letters(name).min(at.right().saturating_sub(x)), pal);
        }
        x += letters(name) + 3;
    }
    let room = at.right().saturating_sub(x);
    let facts = close(facts);
    let facts = if letters(&facts) > room { facts.split(" · ").next().unwrap_or_default() } else { &facts };
    right(buf, at.right(), at.y, &fit(facts, usize::from(room)), ink(tone));
}

fn draw_value(buf: &mut Buffer, at: Rect, value: &Value, pal: &Palette) {
    text(buf, at.x, at.y, value.name, ink(pal.ink2), at.width);
    right(buf, at.right(), at.y, &value.text, ink(value.tone));
    if value.focused {
        page::select_row(buf, at, true, pal);
    }
}

fn draw_title(buf: &mut Buffer, at: Rect, title: &str, focused: bool, pal: &Palette) {
    text(buf, at.x, at.y, title, if focused { ink(pal.ink).add_modifier(Modifier::BOLD) } else { ink(pal.ink2) }, at.width);
    if focused {
        underline(buf, at.x, at.y - 1, at.width, pal);
    }
}

fn draw_tile(buf: &mut Buffer, at: Rect, tile: &Tile, pal: &Palette) {
    draw_title(buf, at, tile.title, tile.focused, pal);
    let facts = close(&tile.right);
    if letters(tile.title) + letters(&facts) + 2 <= at.width {
        right(buf, at.right(), at.y, &facts, ink(pal.label));
    }
    text(buf, at.x, at.y + 1, &tile.big, ink(tile.tone).add_modifier(Modifier::BOLD), at.width);
    text(buf, at.x, at.y + 2, &whole_parts(&tile.sub, at.width), ink(pal.ink2), at.width);
    let floor = at.y + 5;
    match &tile.graph {
        Graph::None => {}
        Graph::Bars { bars, .. } => {
            let step = (at.width / bars.len().max(1) as u16).clamp(1, 2);
            for (index, bar) in bars.iter().enumerate().take(usize::from(at.width / step)) {
                column(buf, (at.x + index as u16 * step, floor), 2, bar.height, bar.color, bar.cap);
            }
        }
        Graph::Days { days, last, .. } => {
            let first = days.len().saturating_sub(usize::from(at.width));
            for (index, height) in days.iter().enumerate().skip(first) {
                let x = at.x + (index - first) as u16;
                let color = if *height == 0 { pal.grid } else if Some(index) == *last { pal.ink } else { pal.ink2 };
                column(buf, (x, floor), 2, *height, color, None);
            }
        }
        Graph::Disk { full, color, .. } => bar(buf, Rect::new(at.x, floor, at.width, 1), &[(f32::from(*full) / f32::from(tiles::DISK_CELLS), *color)], pal),
    }
}

/// A column of eighths, `height` in thousandths of `rows`, with its upper part in another color.
fn column(buf: &mut Buffer, (x, floor): (u16, u16), rows: u16, height: u16, color: Color, cap: Option<(u16, Color)>) {
    let eighths = |part: u16| (f32::from(part) / f32::from(FULL) * f32::from(rows * 8)).round() as u16;
    let tall = eighths(height).max(1);
    for row in 0..rows.min(tall.div_ceil(8)) {
        let capped = cap.filter(|(part, _)| tall - eighths(*part).min(tall) <= row * 8 + 4);
        text(buf, x, floor - row, STEPS[usize::from((tall - row * 8).min(8))], ink(capped.map_or(color, |(_, color)| color)), 1);
    }
}

fn bar(buf: &mut Buffer, at: Rect, parts: &[(f32, Color)], pal: &Palette) {
    text(buf, at.x, at.y, &"■".repeat(usize::from(at.width)), ink(pal.grid), at.width);
    let mut from = 0.0;
    for (share, color) in parts {
        let cell = |share: f32| (share.clamp(0.0, 1.0) * f32::from(at.width)).round() as u16;
        let (start, end) = (cell(from), cell(from + share));
        text(buf, at.x + start, at.y, &"■".repeat(usize::from(end - start)), ink(*color), at.width - start);
        from += share;
    }
}

/// The last 45 seconds, the newest at the right.
fn curve(buf: &mut Buffer, at: Rect, values: &VecDeque<f32>, full: f32, color: Color) {
    let Some(last) = values.len().checked_sub(1) else { return };
    for cell in 0..at.width {
        let back = SPAN as f32 * (1.0 - f32::from(cell) / f32::from(at.width - 1));
        let place = last as f32 - back;
        if place >= 0.0 {
            let (low, high) = (values[place as usize], values[(place as usize + 1).min(last)]);
            let share = ((low + (high - low) * place.fract()) / full).clamp(0.0, 1.0);
            column(buf, (at.x + cell, at.bottom() - 1), at.height, (share * f32::from(FULL)) as u16, color, None);
        }
    }
}

fn draw_panel(buf: &mut Buffer, at: Rect, app: &App, index: usize, value: &Value, pal: &Palette) {
    draw_title(buf, at, value.name, value.focused, pal);
    right(buf, at.right(), at.y, &value.text, ink(pal.ink));
    let chart = |top: u16, height: u16| Rect::new(at.x, at.y + top, at.width, height);
    let hardware = &app.hardware;
    match index {
        0 => curve(buf, chart(2, 3), &hardware.load, 100.0, pal.ink2),
        1 => {
            let Some(memory) = &hardware.now.memory else { return };
            let active = memory.used();
            let cache = memory.total.saturating_sub(memory.free).saturating_sub(active + memory.buffers);
            let share = |bytes: u64| bytes as f32 / memory.total.max(1) as f32;
            bar(buf, chart(2, 1), &[(share(active), pal.ink), (share(cache), pal.faint)], pal);
            let mut x = at.x;
            for (name, bytes, color) in [("active", active, pal.ink), ("cache", cache, pal.faint), ("free", memory.free, pal.grid)] {
                let words = format!("{name} {:.1}", bytes as f32 / 1_073_741_824.0);
                put(buf, x, at.y + 4, vec![Span::styled("■ ", ink(color)), Span::styled(words.clone(), ink(pal.ink2))], at.right().saturating_sub(x));
                x += letters(&words) + 3;
            }
        }
        2 => curve(buf, chart(2, 3), &hardware.gpu, 100.0, pal.ink2),
        _ => {
            let most = hardware.down.iter().chain(&hardware.up).copied().fold(1.0, f32::max);
            curve(buf, chart(2, 2), &hardware.down, most, pal.ink);
            curve(buf, chart(4, 1), &hardware.up, most, pal.ink2);
        }
    }
}

fn arrow(old: &str, new: &str) -> String {
    format!("{old} → {new}")
}

fn version_at(width: u16) -> u16 {
    (width * 2 / 5).min(32)
}

fn version_room(width: u16) -> usize {
    usize::from(width - version_at(width) - 8)
}

fn draw_list(buf: &mut Buffer, at: Rect, list: &List, titled: bool, pal: &Palette) {
    let (x, w) = (at.x, at.width);
    if !list.message.is_empty() {
        text(buf, x, at.y, &list.message, ink(pal.ink2), w);
        return;
    }
    let longest = |of: fn(&Row) -> usize| list.rows.iter().map(of).max().unwrap_or(0) as u16;
    let days = longest(|row| if let Row::Problem { days, .. } = row { days.len() } else { 0 });
    let stamp = longest(|row| if let Row::Event { time, .. } = row { time.chars().count() } else { 0 });
    let kind = w - letters(&list.columns[3]).max(6) - 7;
    let days = if kind >= days + 20 { days } else { 0 };
    let second = match list.rows.first() {
        Some(Row::Update { .. }) => version_at(w),
        Some(Row::Problem { .. }) => kind - if days > 0 { days + 4 } else { 2 },
        _ => stamp + 2,
    };
    if titled {
        let places = match list.rows.first() {
            Some(Row::Update { .. }) => [Some(0), Some(second), None, None],
            Some(Row::Problem { .. }) => [Some(0), (days > 0).then_some(second), Some(kind), None],
            _ => [Some(0), Some(second), Some(second + 14), None],
        };
        for (name, place) in list.columns.iter().zip(places) {
            if let Some(place) = place {
                text(buf, x + place, at.y, name, ink(pal.label), w - place);
            }
        }
        right(buf, at.right(), at.y, &list.columns[3], ink(pal.label));
    }
    for (index, row) in list.rows.iter().enumerate() {
        let y = at.y + u16::from(titled) + index as u16;
        let chosen = list.chosen.filter(|(chosen, _)| *chosen == index);
        let strong = if chosen.is_some() { pal.ink } else { pal.ink2 };
        let name_in = |room: u16, name: &str| fit(name, usize::from(room));
        match row {
            Row::Update { name, versions: [old, new], risk, color, .. } => {
                text(buf, x, y, &name_in(second - 2, name), ink(strong), w);
                let full = arrow(old, new);
                let room = version_room(w);
                text(buf, x + second, y, &if full.chars().count() <= room && page::upstream(old, new).is_none() { full } else { page::versions(old, new, room, list.apt) }, ink(pal.ink2), w - second);
                right(buf, at.right(), y, risk, ink(*color));
            }
            Row::Problem { name, days: steps, kind: what, count, crash, own, .. } => {
                text(buf, x, y, &name_in(second - 2, name), ink(if *own { pal.ink } else { strong }), w);
                let tone = if *crash { pal.teal } else { pal.ink2 };
                let cell = |step: &usize| step.checked_sub(1).map_or(Span::styled("·", ink(pal.faint)), |step| Span::styled("■", ink(mix(pal.page, tone, f64::from(tiles::SHADES[step])))));
                put(buf, x + second, y, steps.iter().map(cell).collect(), days);
                text(buf, x + kind, y, what, ink(pal.ink2), 7);
                right(buf, at.right(), y, count, ink(if *crash { pal.teal } else { pal.ink }));
            }
            Row::Event { time, name, message, newest, .. } => {
                text(buf, x, y, time, ink(pal.ink2), w);
                text(buf, x + second, y, &name_in(13, name), ink(if *newest == Some(true) { pal.teal } else { pal.ink }), w);
                text(buf, x + second + 14, y, &name_in(w - second - 14, message), ink(pal.ink2), w);
            }
        }
        if let Some((_, focused)) = chosen {
            page::select_row(buf, Rect::new(x, y, w, 1), focused, pal);
        }
        if let Row::Problem { own: true, .. } = row {
            text(buf, x - 1, y, "▎", ink(pal.relation), 1);
        }
    }
}

fn draw_detail(buf: &mut Buffer, at: Rect, detail: &Detail, pal: &Palette) {
    draw_tabs(buf, at, &[(close(&detail.title), true)], &detail.right, pal.ink2, pal);
    let charted = chart_rows(detail, at.height) > 0;
    let mut y = at.y + 2;
    let left = indent(detail);
    let room = at.width - left;
    for (name, value, color) in &detail.facts {
        text(buf, at.x, y, name, ink(pal.label), left.saturating_sub(1));
        text(buf, at.x + left, y, &fit(value, usize::from(room)), ink(*color), room);
        y += 1;
    }
    if detail.more > 0 {
        text(buf, at.x + left, y, &format!("↓ {} more", detail.more), ink(pal.ink2), room);
        y += 1;
    }
    let below = Rect::new(at.x, y + u16::from(!detail.facts.is_empty()), at.width, 0);
    if let Some(bars) = detail.bars.as_ref().filter(|_| charted) {
        draw_bars(buf, below, bars, pal);
    }
    if let Some(meters) = detail.meters.as_ref().filter(|_| charted) {
        draw_meters(buf, below, meters, pal);
    }
}

fn draw_bars(buf: &mut Buffer, at: Rect, chart: &Bars, pal: &Palette) {
    text(buf, at.x, at.y, chart.name, ink(pal.label), at.width);
    right(buf, at.right(), at.y, &chart.unit, ink(pal.label));
    let pitch = (at.width / chart.bars.len().max(1) as u16).clamp(1, 7);
    let thick = (pitch * 2 / 3).max(1);
    let widest = chart.bars.iter().map(|(label, ..)| letters(label)).max().unwrap_or(0);
    let every = usize::from((widest + 1).div_ceil(pitch));
    for (index, (label, height, crashes)) in chart.bars.iter().enumerate().take(usize::from(at.width / pitch)) {
        let x = at.x + index as u16 * pitch;
        let lit = chart.chosen == Some(index);
        for cell in x..x + thick {
            column(buf, (cell, at.y + 4), 4, *height, if lit { pal.ink } else { pal.ink2 }, (*crashes > 0).then_some((*crashes, pal.teal)));
        }
        if lit || index % every == 0 && chart.chosen.is_none_or(|chosen| index.abs_diff(chosen) >= every) {
            text(buf, x.min(at.right() - widest), at.y + 5, label, ink(if lit { pal.ink } else { pal.ink2 }), widest);
        }
    }
}

fn draw_meters(buf: &mut Buffer, at: Rect, chart: &Meters, pal: &Palette) {
    text(buf, at.x, at.y, chart.name, ink(pal.label), at.width);
    right(buf, at.right(), at.y, &chart.unit, ink(pal.label));
    for (index, (name, share, value)) in chart.rows.iter().enumerate() {
        let y = at.y + 1 + index as u16;
        text(buf, at.x, y, &fit(name, 17), ink(pal.ink2), 17);
        bar(buf, Rect::new(at.x + 18, y, at.width.saturating_sub(29), 1), &[(f32::from(*share) / f32::from(FULL), pal.ink2)], pal);
        right(buf, at.right(), y, value, ink(pal.ink));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_values_break_between_words_or_behind_a_slash() {
        assert_eq!(unfold("91 fixes · 58 improvements · 13 security", 26), ["91 fixes · 58 improvements", "· 13 security"]);
        assert_eq!(unfold("https://omarchy.org/news/2026/11/omarchy-4-5/", 36), ["https://omarchy.org/news/2026/11/", "omarchy-4-5/"]);
        assert_eq!(unfold("libgallium-25.2.4", 10), ["libgallium", "-25.2.4"]);
        assert_eq!((unfold("", 10), unfold("hyprland  0.56.0", 16)), (vec![String::new()], vec!["hyprland  0.56.0".to_string()]));
    }
}
