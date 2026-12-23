//! The pictures that show the state of the packages: the header, the six
//! tiles, the three lists and the keys. Sizes are the ones of the design.

use ratatui::style::Color;

use crate::canvas::{Canvas, blend, gray};
use crate::panels::{corners, panel};

pub const DISK_CELLS: u16 = 40;
pub const DEP_BLOCKS: u64 = 24;
/// Bars are given in thousandths of their full height.
pub const FULL: u16 = 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Header {
    pub version: String,
    pub middle: String,
    pub status: Vec<(String, Color)>,
    pub live: Option<Color>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Bar {
    pub height: u16,
    pub color: Color,
    /// The upper part of the bar in another color.
    pub cap: Option<(u16, Color)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum Graph {
    #[default]
    None,
    Bars { bars: Vec<Bar>, gap: u8 },
    /// Upgraded packages per day; `last` is the day of the last full upgrade, `None` when it is older.
    Days { days: Vec<u16>, from: String, last: Option<usize> },
    Disk { full: u16, total: String, color: Color },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tile {
    pub title: &'static str,
    pub right: String,
    pub big: String,
    pub tone: Color,
    pub sub: String,
    pub graph: Graph,
    pub focused: bool,
    pub divided: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Side {
    pub count: u64,
    /// How many of them are part of this update.
    pub lit: u64,
    pub names: Vec<(String, bool)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Context {
    None,
    Deps { name: String, needs: Side, needed: Side },
    /// The axis of the daily activity: how many days, and its first, middle and last date.
    Days { days: u16, dates: [String; 3] },
    /// Messages per 30 seconds, the newest last; `true` marks the newest message when it is a problem.
    Minutes(Vec<(u16, bool)>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Row {
    Update { name: String, versions: [String; 2], source: String, risk: String, color: Color },
    /// `own` marks a problem of the selected update; `days` are the steps of `day_step` for the records per day.
    /// `hit` is how strongly a message of it that just came in shines, in thousandths.
    Problem { name: String, days: Vec<usize>, kind: String, count: String, crash: bool, own: bool, hit: u16 },
    /// `newest` tells whether the newest message is a problem.
    Event { time: String, name: String, message: String, newest: Option<bool>, hit: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct List {
    pub title: &'static str,
    /// The lists that share this place, and which of them is open.
    pub tabs: Vec<(&'static str, bool)>,
    pub right: String,
    pub typed: bool,
    pub columns: [String; 4],
    pub context: Context,
    pub rows: Vec<Row>,
    /// Shown instead of rows.
    pub message: String,
    /// The selected row and whether the list has the focus.
    pub chosen: Option<(usize, bool)>,
    pub divided: bool,
    pub apt: bool,
}

/// The keys that work now, and at the right what just happened.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Keys {
    pub spans: Vec<(String, Color)>,
    pub status: Option<(String, Color)>,
}

/// The first row of a list, the height of a row and the space below the last one.
pub const FIRST: f32 = 153.0;
pub const ROW: f32 = 48.0;
pub const REST: f32 = 59.0;

pub fn rows_in(height: f32, rest: f32) -> usize {
    (((height - FIRST - rest) / ROW + 0.001).floor() as usize) + 1
}

fn ends(canvas: &mut Canvas, x: f32, y: f32, w: f32) {
    let pal = canvas.pal;
    canvas.line((x, y), (x + w, y), pal.rule, 1.0, 1.0);
    for x in [x, x + w] {
        canvas.line((x, y - 4.0), (x, y + 4.0), pal.faint, 1.0, 1.3);
    }
}

/// As many of the parts from the first on as fit into this room.
fn between(text: &str, room: f32, advance: f32) -> &str {
    let mut text = text;
    while !text.is_empty() && text.chars().count() as f32 * advance > room {
        text = text.rsplit_once("   /   ").map_or("", |(front, _)| front);
    }
    text
}

/// The first line of the page, `w` wide.
pub fn header(canvas: &mut Canvas, header: &Header, w: f32) {
    let pal = canvas.pal;
    canvas.left(32.0, 27.0, 24.0, pal.ink, "rumb");
    canvas.left(114.0, 28.0, 15.0, pal.ink2, &header.version);
    let mut x = w - 32.0;
    let advance = canvas.advance(15.0);
    for (index, (text, color)) in header.status.iter().rev().enumerate() {
        canvas.right(x, 28.0, 15.0, *color, text);
        x -= text.chars().count() as f32 * advance + 20.0;
        if let Some(color) = header.live.filter(|_| index == 0) {
            canvas.glow_dot((x, 28.0), 3.6, color);
            x -= 22.0;
        }
    }
    let used = 134.0 + header.version.chars().count() as f32 * advance;
    canvas.mid(w * 0.5, 28.0, 15.0, pal.ink2, between(&header.middle, 2.0 * (w * 0.5 - used).min(x - w * 0.5), advance));
    ends(canvas, 32.0, 50.0, w - 64.0);
}

/// The last line of the page, whose lower edge is at `h`.
pub fn keys(canvas: &mut Canvas, keys: &Keys, w: f32, h: f32) {
    ends(canvas, 32.0, h - 42.0, w - 64.0);
    let advance = canvas.advance(14.5);
    let mut x = 32.0;
    for (text, color) in &keys.spans {
        canvas.left(x, h - 21.0, 14.5, *color, text);
        x += text.chars().count() as f32 * advance;
    }
    if let Some((text, color)) = &keys.status {
        canvas.right(w - 32.0, h - 21.0, 14.5, *color, text);
    }
}

/// The lower edge of a tile, for the picture that begins there.
pub fn frame(canvas: &mut Canvas, w: f32, h: f32) {
    let pal = canvas.pal;
    canvas.line((0.0, 0.0), (w, 0.0), pal.rule, 1.0, 1.1);
    canvas.line((0.0, h), (w, h), pal.grid, 1.0, 1.0);
    corners(canvas, 0.0, 0.0, w, h, 7.0);
}

pub fn tile(canvas: &mut Canvas, tile: &Tile, w: f32) {
    let pal = canvas.pal;
    if tile.divided {
        canvas.line((w + 7.0, 8.0), (w + 7.0, 142.0), pal.grid, 1.0, 1.0);
    }
    let titled = (tile.title.chars().count() as f32 + 2.0) * canvas.advance(15.0) + tile.right.chars().count() as f32 * canvas.advance(14.0) + 32.0;
    panel(canvas, 0.0, 0.0, w, 150.0, tile.title, if titled <= w { &tile.right } else { "" });
    if tile.focused {
        focus(canvas, 0.0, 0.0, w, 150.0);
    }
    canvas.left(16.0, 60.0, 26.0, tile.tone, &tile.big);
    let small = if tile.sub.chars().count() as f32 * canvas.advance(14.5) <= w - 32.0 { 14.5 } else { 13.8 };
    let advance = canvas.advance(small);
    canvas.left(16.0, 91.0, small, pal.ink2, &whole_parts(&tile.sub, w - 30.0, advance));
    let (x, top, wide, high) = (16.0, 113.0, w - 32.0, 22.0);
    match &tile.graph {
        Graph::None => {}
        Graph::Bars { bars, gap } => {
            let count = bars.len().max(1) as f32;
            let gap = f32::from(*gap).min(wide / count * 0.4);
            let each = (wide - gap * (count - 1.0)) / count;
            for (index, bar) in bars.iter().enumerate() {
                let left = x + index as f32 * (each + gap);
                let tall = high * f32::from(bar.height) / f32::from(FULL);
                canvas.rect(left, top + high - tall, each, tall, bar.color);
                if let Some((part, color)) = bar.cap {
                    canvas.rect(left, top + high - tall, each, high * f32::from(part) / f32::from(FULL), color);
                }
            }
            canvas.line((x, top + high + 2.0), (x + wide, top + high + 2.0), pal.rule, 1.0, 1.0);
        }
        Graph::Days { days, from, last } => {
            canvas.left(x, top + 14.0, 12.5, pal.ink2, from);
            canvas.right(x + wide, top + 14.0, 12.5, pal.ink2, "today");
            let (left, span) = (x + 48.0, wide - 96.0);
            let pitch = span / days.len().max(1) as f32;
            for (index, height) in days.iter().enumerate().filter(|(_, height)| **height > 0) {
                let tall = 3.0 + 16.0 * f32::from(*height) / f32::from(FULL);
                canvas.rect(left + pitch * index as f32 + 1.5, top + 20.0 - tall, pitch - 3.0, tall, if Some(index) == *last { pal.ink } else { pal.ink2 });
            }
            canvas.line((left, top + 22.0), (left + span, top + 22.0), pal.rule, 1.0, 1.0);
            let since = last.map_or(left, |day| left + pitch * (day as f32 + 0.5));
            canvas.line((since, top + 22.0), (left + span, top + 22.0), pal.ink, 1.0, 2.4);
        }
        Graph::Disk { full, total, color } => {
            canvas.left(x, top + 13.5, 12.5, pal.ink2, "0");
            canvas.right(x + wide, top + 13.5, 12.5, pal.ink2, total);
            let (left, span) = (x + 18.0, wide - 84.0);
            let pitch = span / f32::from(DISK_CELLS);
            for cell in 0..DISK_CELLS {
                canvas.rect(left + pitch * f32::from(cell), top + 6.0, pitch - 2.4, 15.0, if cell < *full { *color } else { pal.grid });
            }
        }
    }
}

pub fn focus(canvas: &mut Canvas, x: f32, y: f32, w: f32, h: f32) {
    let color = canvas.pal.ink;
    for (cx, dx) in [(x, 14.0), (x + w, -14.0)] {
        for (cy, dy) in [(y, 14.0), (y + h, -14.0)] {
            canvas.line((cx, cy), (cx + dx, cy), color, 1.0, 1.8);
            canvas.line((cx, cy), (cx, cy + dy), color, 1.0, 1.8);
        }
    }
}

/// The names of the lists in one place, the open one bright and underlined.
fn tabs(canvas: &mut Canvas, tabs: &[(&str, bool)]) -> f32 {
    let pal = canvas.pal;
    let advance = canvas.advance(15.0);
    let mut x = 16.0;
    for (name, open) in tabs {
        let wide = name.chars().count() as f32 * advance;
        canvas.left(x, 17.0, 15.0, if *open { pal.ink } else { pal.ink2 }, name);
        if *open {
            canvas.line((x, 34.0), (x + wide, 34.0), pal.ink, 1.0, 2.0);
        }
        x += wide + 28.0;
    }
    x
}

/// The text without its last parts, until it fits.
fn whole_parts(text: &str, room: f32, advance: f32) -> String {
    let most = (room / advance).max(1.0) as usize;
    let mut text = text.to_string();
    if text.chars().count() > most {
        text = text.replace("  ·  ", " · ");
    }
    while text.chars().count() > most
        && let Some((front, _)) = text.rsplit_once(" · ")
    {
        text = front.to_string();
    }
    if text.chars().count() > most
        && let Some((front, _)) = text.rsplit_once(", ")
    {
        text = front.to_string();
    }
    crate::page::fit(&text, most)
}

/// One bar per part, in thousandths, with the crashes in it and its name; one can be chosen.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Bars {
    pub name: &'static str,
    pub unit: String,
    pub bars: Vec<(String, u16, u16)>,
    pub chosen: Option<usize>,
}

/// Rows with a name, a bar in thousandths and a value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Meters {
    pub name: &'static str,
    pub unit: String,
    pub rows: Vec<(String, u16, String)>,
}

/// What a window shows: facts with their names, and below them a chart.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Detail {
    pub title: String,
    pub right: String,
    pub facts: Vec<(String, String, Color)>,
    /// How many facts are left below the last one shown.
    pub more: usize,
    pub bars: Option<Bars>,
    pub meters: Option<Meters>,
}

const FACT: (f32, f32) = (19.0, 26.0);
const METER: f32 = 26.0;

impl Detail {
    /// The height a window has for its facts.
    fn room(&self, h: f32) -> f32 {
        h - 86.0 - if self.bars.is_some() { 142.0 } else { self.meters.as_ref().map_or(0.0, |meters| 34.0 + METER * meters.rows.len() as f32) }
    }

    /// Keeps the facts from the `first` on that a window of this height has room for.
    pub fn fit(&mut self, h: f32, first: usize) {
        self.keep((self.room(h) / FACT.0 + 0.01).max(0.0) as usize + 1, first);
    }

    /// Keeps this many lines from the `first` fact on.
    pub fn keep(&mut self, lines: usize, first: usize) {
        self.facts.drain(..first.min(self.facts.len().saturating_sub(1)));
        if self.facts.len() > lines {
            self.more = self.facts.len() - (lines - 1).max(1);
            self.facts.truncate((lines - 1).max(1));
        }
    }
}

pub fn detail(canvas: &mut Canvas, detail: &Detail, w: f32, h: f32) {
    let pal = canvas.pal;
    panel(canvas, 0.0, 0.0, w, h, "", &detail.right);
    tabs(canvas, &[(&detail.title, true)]);
    let gaps = detail.facts.len() + usize::from(detail.more > 0);
    let pitch = (detail.room(h) / gaps.saturating_sub(1).max(1) as f32).clamp(FACT.0, FACT.1);
    let (left, advance) = (142.0, canvas.advance(14.5));
    let mut y = 56.0;
    for (name, value, color) in &detail.facts {
        canvas.left(18.0, y, 13.5, pal.ink2, name);
        canvas.left(left, y, 14.5, *color, &cut(value, w - 16.0 - left, advance));
        y += pitch;
    }
    if detail.more > 0 {
        canvas.left(left, y, 14.5, pal.ink2, &format!("↓ {} more", detail.more));
        y += pitch;
    }
    if let Some(bars) = &detail.bars {
        self::bars(canvas, bars, y + 14.0, (h - y - 54.0).clamp(70.0, 180.0) - 30.0, w);
    }
    if let Some(meters) = &detail.meters {
        self::meters(canvas, meters, y + 10.0, w);
    }
}

fn bars(canvas: &mut Canvas, chart: &Bars, top: f32, high: f32, w: f32) {
    let pal = canvas.pal;
    canvas.left(18.0, top, 12.5, pal.ink2, chart.name);
    canvas.right(w - 18.0, top, 12.5, pal.ink2, &chart.unit);
    let base = top + 14.0 + high;
    let pitch = (w - 36.0) / chart.bars.len().max(1) as f32;
    let thick = (pitch * 0.7).min(16.0);
    let letters = chart.bars.iter().map(|(label, ..)| label.chars().count()).max().unwrap_or(0) as f32;
    let every = ((letters + 1.0) * canvas.advance(11.5) / pitch).ceil().max(1.0) as usize;
    for (index, (label, bar, crashes)) in chart.bars.iter().enumerate() {
        let middle = 18.0 + pitch * (index as f32 + 0.5);
        let x = middle - thick * 0.5;
        canvas.rect(x, top + 14.0, thick, high, blend(pal.page, pal.grid, 0.55));
        let tall = (high * f32::from(*bar) / f32::from(FULL)).max(2.0);
        let lit = chart.chosen == Some(index);
        canvas.rect(x, base - tall, thick, tall, if lit { pal.ink } else { pal.ink2 });
        if *crashes > 0 {
            canvas.rect(x, base - tall, thick, (high * f32::from(*crashes) / f32::from(FULL)).max(2.5), pal.teal);
        }
        if index % every == 0 {
            canvas.mid(middle, base + 12.0, 11.5, if lit { pal.ink } else { pal.ink2 }, label);
        }
    }
    canvas.line((18.0, base), (w - 18.0, base), pal.rule, 1.0, 1.0);
}

fn meters(canvas: &mut Canvas, chart: &Meters, top: f32, w: f32) {
    const CELLS: u16 = 40;
    let pal = canvas.pal;
    canvas.left(18.0, top, 12.5, pal.ink2, chart.name);
    canvas.right(w - 18.0, top, 12.5, pal.ink2, &chart.unit);
    let pitch = (w - 320.0) / f32::from(CELLS);
    for (index, (name, share, value)) in chart.rows.iter().enumerate() {
        let y = top + METER * (index as f32 + 1.0);
        canvas.left(18.0, y, 14.5, pal.ink, name);
        for cell in 0..CELLS {
            let lit = u32::from(cell) * u32::from(FULL) < u32::from(*share) * u32::from(CELLS);
            canvas.rect(200.0 + pitch * f32::from(cell), y - 6.0, pitch - 2.4, 12.0, if lit { filled(pal) } else { pal.grid });
        }
        canvas.right(w - 18.0, y, 14.5, pal.ink, value);
    }
}

/// A value of a tile or panel as a line, with its column and row.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Value {
    pub name: &'static str,
    pub text: String,
    pub tone: Color,
    pub focused: bool,
    pub place: (usize, usize),
}

/// The height of a value.
pub const VALUE: f32 = 28.0;

/// The values of a small window, `columns` beside each other.
pub fn values(canvas: &mut Canvas, values: &[Value], columns: usize, w: f32) {
    let pal = canvas.pal;
    let pitch = (w + 28.0) / columns as f32;
    for value in values {
        let (column, row) = value.place;
        let (x, y, wide) = (pitch * column as f32, 15.0 + VALUE * row as f32, pitch - 28.0);
        if value.focused {
            canvas.rect(x - 8.0, y - 13.0, wide + 14.0, 26.0, pal.select);
            canvas.rect(x - 8.0, y - 13.0, 3.5, 26.0, pal.ink);
        }
        canvas.left(x + 2.0, y, 13.5, if value.focused { pal.ink } else { pal.ink2 }, value.name);
        canvas.right(x + wide - 2.0, y, 16.0, value.tone, &value.text);
        if values.iter().any(|other| other.place == (column, row + 1)) {
            canvas.line((x, y + 14.0), (x + wide, y + 14.0), pal.grid, 1.0, 1.0);
        }
    }
}

/// The first row of a small list and the height of a row.
const START: f32 = 54.0;
const LINE: f32 = 30.0;

pub fn lines_in(height: f32) -> usize {
    ((height - START - 14.0) / LINE).max(0.0) as usize + 1
}

/// A list with one line per row, for small windows.
pub fn lines(canvas: &mut Canvas, list: &List, w: f32, h: f32) {
    let pal = canvas.pal;
    panel(canvas, 0.0, 0.0, w, h, "", "");
    let taken = tabs(canvas, &list.tabs);
    let room = ((w - 16.0 - taken) / canvas.advance(14.0)) as usize;
    let right = if list.right.chars().count() > room && !list.typed { list.right.split("  ·  ").next().unwrap_or_default() } else { &list.right };
    canvas.right(w - 16.0, 17.0, 14.0, if list.typed { pal.ink } else { pal.ink2 }, right);
    canvas.left(16.0, 56.0, 15.0, pal.ink2, &list.message);
    let (first, second) = (canvas.advance(15.5), canvas.advance(14.5));
    for (index, row) in list.rows.iter().enumerate() {
        let y = START + LINE * index as f32;
        let chosen = list.chosen.is_some_and(|(chosen, _)| chosen == index);
        if let Some((_, focused)) = list.chosen.filter(|_| chosen) {
            canvas.rect(8.0, y - 13.0, w - 16.0, 26.0, if focused { pal.select } else { pal.kpi });
            canvas.rect(8.0, y - 13.0, 3.5, 26.0, if focused { pal.ink } else { pal.faint });
        }
        let strong = if chosen { pal.ink } else { pal.ink2 };
        match row {
            Row::Update { name, versions, risk, color, .. } => {
                let at = w * 0.34;
                canvas.left(20.0, y, 15.5, strong, &cut(name, at - 30.0, first));
                let room = ((w - 100.0 - at) / second) as usize;
                let full = format!("{}  →  {}", versions[0], versions[1]);
                canvas.left(at, y, 14.5, pal.ink2, &if full.chars().count() <= room && crate::page::upstream(&versions[0], &versions[1]).is_none() { full } else { crate::page::versions(&versions[0], &versions[1], room, list.apt) });
                canvas.right(w - 18.0, y, 14.5, *color, risk);
            }
            Row::Problem { name, kind, count, crash, own, .. } => {
                if *own {
                    canvas.rect(8.0, y - 13.0, 4.0, 26.0, pal.relation);
                }
                canvas.left(20.0, y, 15.5, if *own || chosen { pal.ink } else { pal.ink2 }, &cut(name, w * 0.55, first));
                canvas.left(w * 0.62, y, 14.5, pal.ink2, kind);
                canvas.right(w - 18.0, y, 15.5, if *crash { pal.teal } else { pal.ink }, count);
            }
            Row::Event { time, name, message, newest, .. } => {
                if let Some(problem) = newest {
                    canvas.dot((14.0, y), 2.6, if *problem { pal.teal } else { pal.ink2 }, 1.0);
                }
                let stamp = 20.0 + (stamp(&list.rows) + 1.5) * second;
                canvas.left(20.0, y, 14.5, pal.ink2, time);
                canvas.left(stamp, y, 14.5, if *newest == Some(true) { pal.teal } else { pal.ink }, &cut(name, 118.0, second));
                canvas.left(stamp + 128.0, y, 14.5, pal.ink2, &cut(message, w - 146.0 - stamp, second));
            }
        }
    }
}

/// The letters of the longest time among the events; those of earlier days show their date.
fn stamp(rows: &[Row]) -> f32 {
    rows.iter().map(|row| if let Row::Event { time, .. } = row { time.chars().count() } else { 0 }).max().unwrap_or(0) as f32
}

fn cut(text: &str, room: f32, advance: f32) -> String {
    crate::page::fit(text, (room / advance).max(1.0) as usize)
}

pub fn list(canvas: &mut Canvas, list: &List, w: f32, h: f32) {
    let pal = canvas.pal;
    if list.divided {
        canvas.line((w + 7.0, 8.0), (w + 7.0, h - 8.0), pal.grid, 1.0, 1.0);
    }
    panel(canvas, 0.0, 0.0, w, h, if list.tabs.is_empty() { list.title } else { "" }, "");
    tabs(canvas, &list.tabs);
    canvas.right(w - 16.0, if matches!(list.context, Context::Minutes(_)) { 18.0 } else { 17.0 }, 14.0, if list.typed { pal.ink } else { pal.ink2 }, &list.right);
    let wide = w / 876.0;
    let chart = (268.0 * wide, 346.0 * wide);
    match &list.context {
        Context::None => {}
        Context::Deps { name, needs, needed } => deps(canvas, w, name, needs, needed),
        Context::Days { days, dates } => axis(canvas, w, chart, *days, dates),
        Context::Minutes(bins) => minutes(canvas, w, bins),
    }
    canvas.line((16.0, 90.0), (w - 16.0, 90.0), pal.rule, 1.0, 1.0);
    let at = match list.rows.first() {
        Some(Row::Problem { .. }) => [16.0, chart.0, 658.0 * wide],
        Some(Row::Event { .. }) => {
            let stamp = (stamp(&list.rows) - 8.0).max(0.0) * canvas.advance(15.0);
            [28.0, 124.0 + stamp, 250.0 + stamp]
        }
        _ => [22.0, 218.0 * wide, 650.0 * wide],
    };
    if !list.rows.is_empty() {
        for (x, title) in at.iter().zip(&list.columns) {
            canvas.left(*x, 109.0, 12.5, pal.ink2, title);
        }
        canvas.right(w - 18.0, 109.0, 12.5, pal.ink2, &list.columns[3]);
    }
    canvas.line((16.0, 123.0), (w - 16.0, 123.0), pal.grid, 1.0, 1.0);
    canvas.left(at[0], FIRST, 15.0, pal.ink2, &list.message);
    for (index, row) in list.rows.iter().enumerate() {
        let y = FIRST + ROW * index as f32;
        if index > 0 {
            canvas.line((16.0, y - 24.0), (w - 16.0, y - 24.0), pal.grid, 1.0, 1.0);
        }
        let chosen = list.chosen.is_some_and(|(chosen, _)| chosen == index);
        if let Some((_, focused)) = list.chosen.filter(|_| chosen) {
            canvas.rect(8.0, y - 19.0, w - 16.0, 38.0, if focused { pal.select } else { pal.kpi });
            canvas.rect(8.0, y - 19.0, 3.5, 38.0, if focused { pal.ink } else { pal.faint });
        }
        let strong = if chosen { pal.ink } else { pal.ink2 };
        match row {
            Row::Update { name, versions, source, risk, color } => {
                let (first, second) = (canvas.advance(17.0), canvas.advance(15.5));
                canvas.left(22.0, y, 17.0, strong, &cut(name, at[1] - 30.0, first));
                let [old, new] = versions;
                let room = ((at[2] - at[1] - 10.0) / second) as usize;
                let full = format!("{old}  →  {new}");
                canvas.left(at[1], y, 15.5, pal.ink2, &if full.chars().count() <= room && crate::page::upstream(old, new).is_none() { full } else { crate::page::versions(old, new, room, list.apt) });
                canvas.left(at[2], y, 14.0, pal.ink2, source);
                canvas.right(w - 18.0, y, 15.0, *color, risk);
            }
            Row::Problem { name, days, kind, count, crash, own, hit } => {
                let color = if *crash { pal.teal } else { pal.ink2 };
                if *own {
                    canvas.rect(8.0, y - 19.0, 4.0, 38.0, pal.relation);
                }
                let advance = canvas.advance(16.0);
                canvas.left(20.0, y, 16.0, if *own || chosen { pal.ink } else { pal.ink2 }, &cut(name, chart.0 - 28.0, advance));
                let slot = chart.1 / days.len().max(1) as f32;
                let half = (slot * 0.5 - 3.0).min(8.0);
                for (day, step) in days.iter().enumerate() {
                    let x = chart.0 + slot * (day as f32 + 0.5);
                    match step.checked_sub(1) {
                        Some(step) => canvas.rect(x - half, y - half, 2.0 * half, 2.0 * half, blend(pal.page, color, SHADES[step])),
                        None => canvas.rect(x - 1.5, y - 1.5, 3.0, 3.0, pal.rule),
                    }
                    if *hit > 0 && day + 1 == days.len() {
                        canvas.dot((x, y - half - 5.0), 2.6 * f32::from(*hit) / f32::from(FULL), color, 1.0);
                    }
                }
                canvas.left(at[2], y, 14.5, pal.ink2, kind);
                canvas.right(w - 18.0, y, 17.5, if *crash { pal.teal } else { pal.ink }, count);
            }
            Row::Event { time, name, message, newest, hit } => {
                if let Some(problem) = newest {
                    canvas.dot((16.0, y), 3.0 + 1.2 * f32::from(*hit) / f32::from(FULL), if *problem { pal.teal } else { pal.ink2 }, 1.0);
                }
                let (second, third) = (canvas.advance(15.5), canvas.advance(15.0));
                canvas.left(at[0], y, 15.0, pal.ink2, time);
                canvas.left(at[1], y, 15.5, if *newest == Some(true) { pal.teal } else { pal.ink }, &cut(name, at[2] - at[1] - 8.0, second));
                canvas.left(at[2], y, 15.0, pal.ink2, &cut(message, w - 18.0 - at[2], third));
            }
        }
    }
}

/// How strongly a day shines, by its step.
pub const SHADES: [f32; 4] = [0.42, 0.6, 0.8, 1.0];
/// The records of a day that reach each step.
const DAY: [u64; 4] = [1, 2, 5, 15];

/// The step of a day with this many records; 0 is a day without any.
pub fn day_step(count: u64) -> usize {
    DAY.iter().filter(|least| count >= **least).count()
}

fn axis(canvas: &mut Canvas, w: f32, (left, span): (f32, f32), days: u16, dates: &[String; 3]) {
    let pal = canvas.pal;
    for (x, align, date) in [(left, 0.0, &dates[0]), (left + span * 0.5, 0.5, &dates[1]), (left + span, 1.0, &dates[2])] {
        canvas.text(x, 56.0, 12.5, pal.ink2, align, date);
    }
    canvas.line((left, 76.0), (left + span, 76.0), pal.rule, 1.0, 1.0);
    for day in 0..days {
        let x = left + span * (f32::from(day) + 0.5) / f32::from(days);
        canvas.line((x, 72.0), (x, 80.0), if day % 7 == 0 { pal.ink2 } else { pal.faint }, 1.0, 1.0);
    }
    let end = w - 18.0;
    let most = format!("{}+ a day", DAY[3]);
    canvas.right(end, 62.0, 12.5, pal.ink2, &most);
    let from = end - most.chars().count() as f32 * canvas.advance(12.5) - 68.0;
    for (step, shade) in SHADES.into_iter().enumerate() {
        canvas.rect(from + 15.0 * step as f32, 56.0, 12.0, 12.0, blend(pal.page, pal.ink2, shade));
    }
    canvas.right(from - 7.0, 62.0, 12.5, pal.ink2, &DAY[0].to_string());
}

fn minutes(canvas: &mut Canvas, w: f32, bins: &[(u16, bool)]) {
    let pal = canvas.pal;
    canvas.left(16.0, 62.0, 13.0, pal.ink2, "-20m");
    canvas.right(w - 16.0, 62.0, 13.0, pal.ink2, "now");
    let (left, span) = (86.0, w - 176.0);
    let pitch = span / bins.len().max(1) as f32;
    for (index, (height, newest)) in bins.iter().enumerate() {
        let tall = if *height > 0 { 6.0 + 24.0 * f32::from(*height) / f32::from(FULL) } else { 2.0 };
        canvas.rect(left + pitch * index as f32 + 3.0, 78.0 - tall, pitch - 6.0, tall, if *newest { pal.teal } else if *height > 0 { pal.ink2 } else { pal.rule });
    }
    canvas.line((left, 80.0), (left + span, 80.0), pal.rule, 1.0, 1.0);
}

/// What the selected update needs and what needs it: one block per package, the green ones are part of this update.
fn deps(canvas: &mut Canvas, w: f32, name: &str, needs: &Side, needed: &Side) {
    let pal = canvas.pal;
    let (middle, y1, y2) = (w * 0.5, 51.0, 76.0);
    let half = (name.chars().count() as f32 * 8.4 * 0.5 + 14.0).max(40.0);
    canvas.rect(middle - half, y1 - 11.0, half * 2.0, 22.0, pal.select);
    canvas.frame(middle - half, y1 - 11.0, half * 2.0, 22.0, pal.faint, 1.0);
    canvas.mid(middle, y1, 13.5, pal.ink, name);
    for (side, part) in [(-1.0_f32, needs), (1.0, needed)] {
        let start = middle + side * (half + 24.0);
        let tip = middle + side * (half + 12.0) + 2.5;
        canvas.poly(&[(tip - 5.0, y1 - 4.0), (tip, y1), (tip - 5.0, y1 + 4.0)], pal.ink2, 1.0, 1.3);
        let shown = part.count.min(DEP_BLOCKS);
        for index in 0..shown {
            let x = start + side * (index as f32 * 7.4 + 2.5);
            canvas.rect(x - 2.5, y1 - 6.0, 5.0, 12.0, if index < part.lit { pal.relation } else { pal.ink2 });
        }
        let end = start + side * (shown as f32 * 7.4 + 10.0);
        if side < 0.0 {
            canvas.right(end, y1, 13.5, pal.ink, &format!("needs {}", part.count));
        } else {
            canvas.left(end, y1, 13.5, pal.ink, &format!("needed by {}", part.count));
        }
    }
    let legend = w - 16.0;
    let mark = legend - 14.0 * canvas.advance(12.5) - 12.0;
    canvas.rect(mark, y2 - 5.0, 5.0, 10.0, pal.relation);
    canvas.right(legend, y2, 12.5, pal.ink2, "in this update");
    for (part, from, least, stop) in [(needs, 16.0, 16.0, middle - 30.0), (needed, middle + half + 20.0, middle + 30.0, legend - 134.0)] {
        let more = if part.count > 1 { format!("+{} more", part.count - 1).chars().count() as f32 * 7.7 } else { 0.0 };
        let first = part.names.first().map_or(0.0, |(name, _)| name.chars().count() as f32 * 7.7 + 12.0);
        let (mut x, mut shown) = (from.min(stop - first - more).max(least), 0u64);
        for (name, lit) in part.names.iter().take(3) {
            let name = if shown == 0 { cut(name, stop - more - 12.0 - x, 7.7) } else { name.clone() };
            let wide = name.chars().count() as f32 * 7.7 + 12.0;
            if shown > 0 && x + wide > stop - 40.0 {
                break;
            }
            canvas.left(x, y2, 12.5, if *lit { pal.relation } else { pal.ink2 }, &name);
            x += wide;
            shown += 1;
        }
        if part.count > shown && shown > 0 {
            canvas.left(x, y2, 12.5, pal.ink2, &format!("+{} more", part.count - shown));
        }
    }
}

/// The same neutral ink the disk cells and the memory bank use for "full".
pub fn filled(pal: &crate::palette::Palette) -> Color {
    gray(pal, 0.80)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_in_the_update_map_keep_clear_of_the_legend() {
        let pal = crate::palette::Palette::paper();
        let side = |name: &str, count: u64| Side { count, lit: 1, names: [name, "apt", "dpkg"].iter().take(count as usize).map(|name| (name.to_string(), true)).collect() };
        for w in (480..=900).step_by(20) {
            for name in ["apt", "libreoffice-calc", "libreoffice-sal-private-abi", "a-package-with-a-name-that-never-seems-to-end-at-all"] {
                for count in [1, 2, 3, 54] {
                    let mut canvas = Canvas::new(w, 100, 1.0, (0.0, 0.0), &pal).unwrap();
                    canvas.rect(0.0, 0.0, w as f32, 100.0, pal.page);
                    deps(&mut canvas, w as f32, "libreoffice-base-core", &side(name, count), &side(name, count));
                    let mark = w as f32 - 16.0 - 14.0 * canvas.advance(12.5) - 12.0;
                    let clear = |from: f32, to: f32| (from as u32..to as u32).all(|x| (70..84).all(|y| canvas.pixmap.pixel(x, y) == canvas.pixmap.pixel(1, 1)));
                    assert!(clear(mark - 8.0, mark - 1.0), "{w} {name} {count}");
                    assert!(clear(w as f32 * 0.5 - 6.0, w as f32 * 0.5 + 24.0), "{w} {name} {count}");
                }
            }
        }
    }

    #[test]
    fn more_records_a_day_never_shine_less() {
        assert_eq!([0, 1, 2, 4, 5, 14, 15, 900].map(day_step), [0, 1, 2, 2, 3, 3, 4, 4]);
        assert!(SHADES.is_sorted() && SHADES.len() == DAY.len());
    }

    #[test]
    fn the_middle_of_the_header_gives_way_to_its_sides() {
        let middle = "machine   /   Arch Linux   /   1,487 packages";
        assert_eq!(between(middle, 450.0, 10.0), middle);
        assert_eq!(between(middle, 440.0, 10.0), "machine   /   Arch Linux");
        assert_eq!(between(middle, 60.0, 10.0), "");
        assert_eq!(between(middle, -20.0, 10.0), "");
    }
}
