//! The page for terminals that show pictures: header, tiles, the eye between
//! the hardware panels, the lists and the keys. It is laid out in the units of
//! the design, 2720 by 1460, and scaled as a whole. More room makes the tiles
//! and lists wider and the lists longer. Less room makes the eye smaller and
//! the panels flatter, and below that only values and one list are left.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use ratatui::layout::Rect;
use ratatui::style::Color;
use tiny_skia::Pixmap;

use crate::app::{App, EventLine, Page, Pane, Severity, Source, Update};
use crate::canvas::{Canvas, Pt, smooth, wave};
use crate::eye::{HALF, Look, Wire, chamfer, lid};
use crate::hardware::{Fan, Hardware};
use crate::ink::Options;
use crate::motion::{Motion, Target};
use crate::page::{self, Placement, Scene, fit};
use crate::palette::Palette;
use crate::panels::{self, Panel};
use crate::tiles::{self, Bar, Bars, Context, Detail, FULL, Graph, Header, Keys, List, Meters, Row, Side, Tile, Value, day_step};

const WIDTH: f32 = 2720.0;
const HEIGHT: f32 = 1460.0;
const LEAST: f32 = 0.8;
const MINUTES: usize = 40;
const TILES_TOP: f32 = 58.0;
const TILES_FOOT: f32 = 208.0;
const PANELS_TOP: f32 = 258.0;
const PANELS_FOOT: f32 = 964.0;
const EYE: f32 = 611.0;
const LISTS_TOP: f32 = 1000.0;
/// The band of the panels at its flattest, and lists with four rows.
const BAND_LOW: f32 = 413.0;
const LISTS_LOW: f32 = 327.0;
/// The space above the lists, below them and between two places.
const ABOVE: f32 = 36.0;
const BELOW: f32 = 56.0;
const GAP: f32 = 14.0;
/// How far below its tile a wire turns to the eye.
const LANES: [f32; 6] = [34.0, 23.0, 12.0, 12.0, 23.0, 34.0];
/// Seconds the pulses of a quiet wire take, and how often one runs.
const PULSE: (f32, f32) = (1.3, 6.5);
/// The charts of the panels move this many times a second.
const SLIDE: f32 = 30.0;

type Space = (f32, f32, f32, f32);

/// Something on the page, in units from its upper left corner.
#[derive(Debug, Clone)]
pub enum Item {
    Header(Header, f32),
    Tile(Tile, Space),
    /// Only the frame of a tile or panel, for the picture beside it.
    Frame(Space),
    Panel { which: Panel, hardware: Arc<Hardware>, since: f32, focused: bool, space: Space },
    /// The pupil with the options in a small window: its centre, its radius and how far it is open.
    Pupil(Options, Pt, f32, f32),
    /// The values of a small window, in this many columns.
    Values(Vec<Value>, usize, Space),
    Lines(List, Space),
    Detail(Detail, Space),
    Wire(Wire),
    List(List, Space),
    Keys(Keys, f32, f32),
}

#[derive(Debug)]
pub struct Part {
    pub items: Vec<Item>,
    pub look: Option<Box<Look>>,
    /// Pixels per unit, for a cell of the given height.
    zoom: f32,
    corner: Pt,
    centre: Pt,
    /// How large the eye is, 1 on the whole page.
    eye: f32,
}

impl Part {
    pub fn fingerprint(&self, hasher: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        (self.zoom.to_bits(), self.eye.to_bits(), format!("{:?}{:?}", self.corner, self.centre)).hash(hasher);
        for item in &self.items {
            match item {
                Item::Panel { which, hardware, since, focused, space } => (which, hardware.version, since.to_bits(), focused, format!("{space:?}")).hash(hasher),
                other => format!("{other:?}").hash(hasher),
            }
        }
        if let Some(look) = &self.look {
            look.fingerprint(hasher);
        }
    }

    pub fn alive(&self) -> bool {
        self.look.is_some()
    }
}

pub fn paint(part: &Part, pal: &Palette, width: u32, height: u32, cell_height: f32) -> Option<Pixmap> {
    let scale = cell_height / 20.0 * part.zoom;
    let mut canvas = match &part.look {
        Some(look) => {
            let centre = ((part.centre.0 - part.corner.0) * scale, (part.centre.1 - part.corner.1) * scale);
            Canvas { pixmap: crate::eye::paint(look, pal, width, height, scale * part.eye, centre)?, pal, scale, origin: part.corner }
        }
        None => Canvas::page(width, height, scale, part.corner, pal)?,
    };
    for item in &part.items {
        match item {
            Item::Header(header, w) => tiles::header(&mut canvas, header, *w),
            Item::Tile(tile, (x, y, w, _)) => canvas.at_corner((*x, *y), |canvas| tiles::tile(canvas, tile, *w)),
            Item::Frame((x, y, w, h)) => canvas.at_corner((*x, *y), |canvas| tiles::frame(canvas, *w, *h)),
            Item::Panel { which, hardware, since, focused, space } => canvas.at_corner((space.0, space.1), |canvas| panels::paint(canvas, *which, hardware, *since, *focused, (space.2, space.3))),
            Item::Pupil(options, centre, radius, open) => crate::eye::pupil(&mut canvas, *centre, *radius, *open, options),
            Item::Values(values, columns, (x, y, w, _)) => canvas.at_corner((*x, *y), |canvas| tiles::values(canvas, values, *columns, *w)),
            Item::Lines(list, (x, y, w, h)) => canvas.at_corner((*x, *y), |canvas| tiles::lines(canvas, list, *w, *h)),
            Item::Detail(detail, (x, y, w, h)) => canvas.at_corner((*x, *y), |canvas| tiles::detail(canvas, detail, *w, *h)),
            Item::Wire(wire) => {
                let kept = (canvas.scale, canvas.origin);
                canvas.scale *= part.eye;
                canvas.origin = ((part.corner.0 - part.centre.0) / part.eye, (part.corner.1 - part.centre.1) / part.eye);
                crate::eye::conduct(&mut canvas, wire, part.look.as_ref().map_or((0.0, 0.0), |look| look.shift));
                (canvas.scale, canvas.origin) = kept;
            }
            Item::List(list, (x, y, w, h)) => canvas.at_corner((*x, *y), |canvas| tiles::list(canvas, list, *w, *h)),
            Item::Keys(keys, w, h) => tiles::keys(&mut canvas, keys, *w, *h),
        }
    }
    Some(canvas.pixmap)
}

pub struct Layout {
    zoom: f32,
    /// Units per cell.
    unit: Pt,
    area: Rect,
    size: Pt,
    tiles: Vec<Space>,
    panels: Vec<Space>,
    /// The places at the foot of the page; the one without a list is for the open window.
    lists: Vec<(Option<Pane>, Space)>,
    centre: Pt,
    eye: f32,
    /// The height of the panels with the eye between them.
    band: f32,
    /// The space below the last row of a list.
    rest: f32,
    /// The lists that share the last place, when there is no room for all.
    shared: Vec<Pane>,
    page: Page,
}

fn units(cell: (u16, u16)) -> f32 {
    20.0 * f32::from(cell.0.max(1)) / f32::from(cell.1.max(1))
}

pub fn shown(app: &App) -> Vec<Pane> {
    Pane::ALL.into_iter().filter(|pane| app.visible[pane.panel()]).collect()
}

/// A place for every list, and one for the open window when no list can make room for it.
fn places(app: &App, panes: &[Pane]) -> Vec<Option<Pane>> {
    let mut places: Vec<Option<Pane>> = panes.iter().copied().map(Some).collect();
    if app.overlay && places.len() < 2 {
        places.push(None);
    }
    places
}

/// The `index`th of `count` places beside each other.
fn spread(width: f32, index: usize, count: usize, y: f32, h: f32) -> Space {
    let pitch = (width - 64.0 + GAP) / count as f32;
    (32.0 + pitch * index as f32, y, pitch - GAP, h)
}

/// The smallest terminal for the page of pictures.
pub fn least(app: &App) -> (u16, u16) {
    (80, 24 - if app.visible[0] { 0 } else { 4 } - if shown(app).is_empty() { 9 } else { 0 })
}

/// How the page is laid out in this terminal, `None` when it is too small.
pub fn page(app: &App, area: Rect, cell: (u16, u16)) -> Option<Page> {
    layout(app, area, cell).map(|plan| plan.page)
}

/// The page at the largest scale that fits, `None` when the terminal is too small for it.
pub fn layout(app: &App, area: Rect, cell: (u16, u16)) -> Option<Layout> {
    let (tiles, band) = (app.visible[0], app.visible[1]);
    let wide = units(cell);
    let zoom = (f32::from(area.width) * wide / WIDTH).min(f32::from(area.height) * 20.0 / HEIGHT);
    if zoom < LEAST {
        return compact(app, area, wide).or_else(|| lines(app, area, wide));
    }
    let places = places(app, &shown(app));
    let unit = (wide / zoom, 20.0 / zoom);
    let size = (f32::from(area.width) * unit.0, f32::from(area.height) * unit.1);
    let up = if tiles { 0.0 } else { TILES_FOOT - 50.0 };
    let down = if band { 0.0 } else { LISTS_TOP - PANELS_TOP };
    let top = LISTS_TOP - up - down;
    let free = if places.is_empty() { (size.1 - 50.0 - top).max(0.0) * 0.5 } else { 0.0 };
    let shift = free - up;
    Some(Layout {
        zoom,
        unit,
        area,
        size,
        tiles: (0..if tiles { 6 } else { 0 }).map(|index| spread(size.0, index, 6, TILES_TOP + free, 150.0)).collect(),
        panels: if band { panels_at(size.0, PANELS_TOP + shift, (panels::WIDE, panels::HIGH)) } else { Vec::new() },
        lists: places.iter().enumerate().map(|(index, pane)| (*pane, spread(size.0, index, places.len(), top, size.1 - BELOW - top))).collect(),
        centre: (size.0 * 0.5, EYE + shift),
        eye: 1.0,
        band: PANELS_FOOT - PANELS_TOP,
        rest: tiles::REST,
        shared: Vec::new(),
        page: Page::Eye,
    })
}

/// Two panels on each side of the page, one above the other.
fn panels_at(width: f32, top: f32, (w, h): Pt) -> Vec<Space> {
    [(32.0, 0.0), (32.0, 1.0), (width - 32.0 - w, 0.0), (width - 32.0 - w, 1.0)].map(|(x, row)| (x, top + row * (h + GAP), w, h)).to_vec()
}

/// The same page with a smaller eye between flatter panels and as many lists as fit beside each other.
fn compact(app: &App, area: Rect, wide: f32) -> Option<Layout> {
    let (tiles, band) = (app.visible[0], app.visible[1]);
    let mut panes = shown(app);
    let (across, down) = (f32::from(area.width) * wide, f32::from(area.height) * 20.0);
    let first = if tiles { PANELS_TOP } else { 100.0 };
    let open = if band { first + ABOVE } else if tiles { first - GAP } else { 72.0 };
    let foot = if panes.is_empty() && !app.overlay { BELOW } else { LISTS_LOW + BELOW };
    let need = open + foot + if band { BAND_LOW } else { 0.0 };
    let zoom = (across / 2100.0).min(down / (need + 60.0)).clamp(LEAST, 1.1);
    let size = (across / zoom, down / zoom);
    if size.0 < 1590.0 || size.1 < need {
        return None;
    }
    let room = (((size.0 - 50.0) / 760.0) as usize).clamp(1, 3);
    let mut shared = Vec::new();
    if panes.len() > room {
        shared = panes.split_off(room - 1);
        panes.push(open_one(app, &shared));
    }
    let places = places(app, &panes);
    let high = if band { (size.1 - open - foot).min(PANELS_FOOT - PANELS_TOP) } else { 0.0 };
    let free = if places.is_empty() { (size.1 - open - foot - high).max(0.0) * 0.5 } else { 0.0 };
    let top = open + high;
    let broad = (size.0 * 0.257).clamp(410.0, panels::WIDE);
    Some(Layout {
        zoom,
        unit: (wide / zoom, 20.0 / zoom),
        area,
        size,
        tiles: (0..if tiles { 6 } else { 0 }).map(|index| spread(size.0, index, 6, TILES_TOP + free, 150.0)).collect(),
        panels: if band { panels_at(size.0, first + free, (broad, (high - GAP) * 0.5)) } else { Vec::new() },
        lists: places.iter().enumerate().map(|(index, pane)| (*pane, spread(size.0, index, places.len(), top, size.1 - BELOW - top))).collect(),
        centre: (size.0 * 0.5, first + free + high * 0.5),
        eye: ((size.0 - 64.0 - 2.0 * broad - 30.0) / (2.0 * HALF)).min((high + 20.0) / 640.0).clamp(0.1, 1.0),
        band: high,
        rest: 30.0,
        shared,
        page: Page::Eye,
    })
}

/// The list that shows in a shared place.
pub fn open_one(app: &App, shared: &[Pane]) -> Pane {
    [app.focus, app.beside].into_iter().find(|pane| shared.contains(pane)).unwrap_or(shared[0])
}

/// Only the values and one list.
fn lines(app: &App, area: Rect, wide: f32) -> Option<Layout> {
    let (width, height) = least(app);
    if area.width < width || area.height < height {
        return None;
    }
    let zoom = (f32::from(area.width) * wide / 660.0).min(1.0);
    let size = (f32::from(area.width) * wide / zoom, f32::from(area.height) * 20.0 / zoom);
    let panels = app.visible[1] && size.1 >= if app.visible[0] { 590.0 } else { 510.0 };
    let (_, spots) = spots(app.visible[0], panels, size.0);
    let rows = spots.iter().map(|spot| spot.1 + 1).max().unwrap_or(0);
    let top = if rows > 0 { 72.0 + tiles::VALUE * rows as f32 } else { 66.0 };
    let shared = shown(app);
    Some(Layout {
        zoom,
        unit: (wide / zoom, 20.0 / zoom),
        area,
        size,
        tiles: Vec::new(),
        panels: Vec::new(),
        lists: if shared.is_empty() { Vec::new() } else { vec![(Some(open_one(app, &shared)), (32.0, top, size.0 - 64.0, size.1 - BELOW - top))] },
        centre: (0.0, 0.0),
        eye: 1.0,
        band: 0.0,
        rest: 0.0,
        shared,
        page: Page::Lines { panels },
    })
}

/// How many columns the values take in a small window, and the column and row of each.
pub fn spots(tiles: bool, panels: bool, width: f32) -> (usize, Vec<(usize, usize)>) {
    let broad = width >= 1000.0;
    let place = |count: usize, from: (usize, usize), rows: usize| (0..count).map(move |index| (from.0 + index / rows, from.1 + index % rows));
    match (tiles, panels) {
        (true, true) if broad => (3, place(6, (0, 0), 3).chain(place(4, (2, 0), 4)).collect()),
        (true, true) => (2, place(6, (0, 0), 3).chain(place(4, (0, 3), 2)).collect()),
        (true, false) if broad => (3, place(6, (0, 0), 2).collect()),
        (true, false) => (2, place(6, (0, 0), 3).collect()),
        (false, true) => (2, place(4, (0, 0), 2).collect()),
        (false, false) => (1, Vec::new()),
    }
}

pub const TABS: [&str; 3] = ["³  UPDATES", "⁴  PROBLEMS", "⁵  LIVE EVENTS"];

impl Layout {
    /// The cells from one point of the page to another, rounded outwards or inwards.
    fn cells(&self, from: Pt, to: Pt, outward: bool) -> Rect {
        let (low, high) = if outward { (f32::floor as fn(f32) -> f32, f32::ceil as fn(f32) -> f32) } else { (f32::ceil as fn(f32) -> f32, f32::floor as fn(f32) -> f32) };
        let at = |value: f32, unit: f32, round: fn(f32) -> f32, most: u16| (round(value / unit + if round(0.5) == 0.0 { 0.01 } else { -0.01 }).max(0.0) as u16).min(most);
        let (x, y) = (at(from.0, self.unit.0, low, self.area.width), at(from.1, self.unit.1, low, self.area.height));
        let (right, bottom) = (at(to.0, self.unit.0, high, self.area.width), at(to.1, self.unit.1, high, self.area.height));
        Rect::new(self.area.x + x, self.area.y + y, right.saturating_sub(x), bottom.saturating_sub(y))
    }

    /// The wires of every panel, in units around the centre of the eye.
    fn wires(&self) -> Vec<(Target, Vec<Pt>)> {
        let (cx, cy) = self.centre;
        let mut wires = Vec::new();
        if self.panels.is_empty() {
            return wires;
        }
        let e = self.eye;
        let docks = [(-296.0_f32, -34.0_f32), (-178.0, -18.0), (-58.0, 0.0), (58.0, 0.0), (178.0, 18.0), (296.0, 34.0)].map(|(rel, lean)| (rel * e, lean * e));
        let lid = |x: f32, dir: f32| lid(x / e, dir) * e;
        for (index, (space, (rel, lean))) in self.tiles.iter().zip(docks).enumerate() {
            let (from, top) = (space.0 + space.2 * 0.5 - cx, space.1 + space.3 - cy);
            let (lane, dock) = (top + LANES[index], (rel, lid(rel, -1.0)));
            let points = if lean == 0.0 { vec![(from, top), (from, lane), (dock.0, lane), dock] } else { vec![(from, top), (from, lane), (dock.0 + lean, lane), (dock.0 + lean, dock.1 - lean.abs()), dock] };
            wires.push((Target::Tile(index as u8), chamfer(&points, 14.0)));
        }
        for (index, space) in self.panels.iter().enumerate() {
            let side = if index < 2 { -1.0 } else { 1.0 };
            let edge = if index < 2 { space.0 + space.2 } else { space.0 } - cx;
            let middle = space.1 + space.3 * 0.5 - cy;
            let dock = (side * 446.0 * e, lid(446.0 * e, if index % 2 == 0 { -1.0 } else { 1.0 }));
            let knee = dock.0 + side * 44.0 * e;
            let turn = knee + side * (dock.1 - middle).abs();
            let points = if (turn - edge) * side > -20.0 {
                let half = (edge + knee) * 0.5;
                vec![(edge, middle), (half, middle), (half, dock.1), dock]
            } else {
                vec![(edge, middle), (turn, middle), (knee, dock.1), dock]
            };
            wires.push((Target::Part(index as u8), chamfer(&points, 22.0)));
        }
        let count = self.lists.len() as i32;
        for (index, (pane, space)) in self.lists.iter().enumerate() {
            let Some(pane) = pane else { continue };
            let side = (2 * index as i32 + 1 - count).signum() as f32;
            let (from, foot) = (space.0 + space.2 * 0.5 - cx, space.1 + 4.0 - cy);
            let dock = (side * 236.0 * e, lid(side * 236.0 * e, 1.0));
            let lane = foot - 22.0;
            let points = if side == 0.0 { vec![(from, foot), dock] } else { chamfer(&[(from, foot), (from, lane), (dock.0 + side * (lane - dock.1), lane), dock], 14.0) };
            wires.push((Target::List(pane.index() as u8), points));
        }
        for (_, points) in &mut wires {
            points.iter_mut().for_each(|point| *point = (point.0 / e, point.1 / e));
        }
        wires
    }
}

/// The part of the system that each panel stands for.
pub const PARTS: [usize; 4] = [0, 3, 1, 6];

/// The panel that stands for a part of the system: 0 processor, 1 memory, 2 graphics, 3 network.
pub fn panel_of(part: u8) -> u8 {
    [0, 2, 2, 1, 1, 0, 3].get(usize::from(part)).copied().unwrap_or(3)
}

fn on_stage(target: Target) -> Target {
    match target.folded() {
        Target::Part(part) => Target::Part(panel_of(part)),
        other => other,
    }
}

/// Seconds since the hardware was read last; without motion the charts stand still.
fn since_sample(app: &App, motion: &Motion, now: Instant) -> f32 {
    app.hardware_at.filter(|_| motion.enabled()).map_or(1.0, |at| now.saturating_duration_since(at).as_secs_f32().min(1.0))
}

pub fn keys_now(app: &App, pal: &Palette, now: Instant, room: f32) -> Keys {
    let status = page::status_now(app, now).map(|(message, ok)| (message.to_string(), if ok { pal.ok } else { pal.alert }));
    let room = (room as u16).saturating_sub(status.as_ref().map_or(0, |(message, _)| message.chars().count() as u16 + 3));
    let spans = page::key_words(app, pal, room).into_iter().map(|span| (span.content.into_owned(), span.style.fg.unwrap_or(pal.ink2))).collect();
    Keys { spans, status }
}

/// The wire as it lies at rest, for the pictures it only touches.
fn still(wire: &Wire) -> Wire {
    Wire { pulse: None, ..wire.clone() }
}

/// A picture in these cells of the page.
fn place(plan: &Layout, scene: &mut Scene, rect: Rect, items: Vec<Item>, look: Option<Box<Look>>) {
    if !rect.is_empty() {
        let corner = (f32::from(rect.x - plan.area.x) * plan.unit.0, f32::from(rect.y - plan.area.y) * plan.unit.1);
        scene.placements.push(Placement { rect, picture: Part { items, look, zoom: plan.zoom, corner, centre: plan.centre, eye: plan.eye } });
    }
}

pub fn draw(plan: &Layout, app: &App, motion: &Motion, pal: &Palette, now: Instant, scene: &mut Scene) {
    app.show_window();
    let waiting = motion.enabled() && app.finished_at.is_none();
    let held = |target: Target| motion.held(target, now) || (waiting && !page::delivered(app, target));
    if let Page::Lines { panels } = plan.page {
        draw_lines(plan, app, panels, &held, pal, now, scene);
        return;
    }
    let (w, h) = plan.size;
    let (look, wires) = if plan.panels.is_empty() { (Look::default(), Vec::new()) } else { gaze(plan, app, motion, pal, now) };
    let touching = |wanted: fn(&Target) -> bool| wires.iter().filter(move |(target, _)| wanted(target)).map(|(_, wire)| Item::Wire(still(wire)));

    let tiles: Vec<Item> = plan
        .tiles
        .iter()
        .enumerate()
        .map(|(index, space)| {
            let mut tile = tile(app, index, pal, now);
            if held(Target::Tile(index as u8)) {
                (tile.right, tile.big, tile.graph) = (String::new(), String::new(), Graph::None);
                tile.sub = "checking…".into();
            }
            tile.focused = app.tile == Some(index);
            tile.divided = index < 5;
            Item::Tile(tile, *space)
        })
        .collect();
    let tiles_foot = plan.tiles.first().map_or(54.0, |space| space.1 + space.3);
    let first = plan.panels.first().map(|space| space.1);
    let head = plan.cells((0.0, 0.0), (w, if first.is_some() && !plan.tiles.is_empty() { tiles_foot - 10.0 } else if first.is_some() { tiles_foot } else { tiles_foot + 8.0 }), true);
    let mut items = vec![Item::Header(header(app, pal), w)];
    items.extend(tiles);
    items.extend(touching(|target| matches!(target, Target::Tile(_))));
    place(plan, scene, head, items, None);

    let mut below = head.bottom();
    let mut tight = false;
    if let Some(first) = first {
        let foot = first + plan.band;
        let broad = plan.panels[0].2;
        let lists_top = plan.lists.first().map(|(_, space)| space.1);
        let row = |y: f32| plan.cells((0.0, 0.0), (w, y), false).bottom();
        let (upper, lower) = (row(first).max(below), plan.cells((0.0, 0.0), (w, foot - 5.0), true).bottom());
        let last = lists_top.map_or(plan.cells((0.0, 0.0), (w, foot + 8.0), true).bottom(), row);
        let top_of = |row: u16| f32::from(row - plan.area.y) * plan.unit.1;
        tight = last <= lower || lists_top.is_some_and(|top| top_of(last) < top - 16.0);
        let near = !plan.tiles.is_empty() && top_of(upper) < tiles_foot + LANES[0] + 2.0;
        let (left, right) = (plan.cells((0.0, 0.0), (32.0 + broad, h), false).right(), plan.cells((w - 32.0 - broad, 0.0), (w, h), false).x);
        let frames = || plan.panels.iter().map(|space| Item::Frame(*space));
        let part = |wanted: fn(&Target) -> bool| wires.iter().filter(move |(target, _)| wanted(target)).map(|(_, wire)| Item::Wire(wire.clone()));
        let (x, across) = (plan.area.x, plan.area.width);
        place(plan, scene, Rect::new(x, below, across, upper - below), plan.tiles.iter().map(|space| Item::Frame(*space)).chain(frames()).chain(part(|target| matches!(target, Target::Tile(_)))).collect(), None);
        let since = (since_sample(app, motion, now) * SLIDE).round() / SLIDE;
        for (side, rect) in [(0, Rect::new(x, upper, left - x, lower - upper)), (2, Rect::new(right, upper, x + across - right, lower - upper))] {
            let mut items: Vec<Item> = [Panel::Cpu, Panel::Ram, Panel::Gpu, Panel::Net]
                .into_iter()
                .zip(&plan.panels)
                .enumerate()
                .skip(side)
                .take(2)
                .map(|(index, (which, space))| Item::Panel { which, hardware: app.hardware.clone(), since, focused: app.part.is_some_and(|part| usize::from(panel_of(part as u8)) == index), space: *space })
                .collect();
            items.extend(wires.iter().filter(|(target, _)| matches!(target, Target::Part(part) if usize::from(*part) / 2 == side / 2) || (tight && matches!(target, Target::List(_))) || (near && matches!(target, Target::Tile(_)))).map(|(_, wire)| Item::Wire(still(wire))));
            place(plan, scene, rect, items, None);
        }
        let eye = Rect::new(left, upper, right - left, lower - upper);
        place(plan, scene, eye, frames().collect(), Some(Box::new(look)));
        place(plan, scene, Rect::new(x, lower, across, last - lower), frames().chain(plan.lists.iter().map(|(_, space)| Item::Frame(*space))).chain(part(|target| matches!(target, Target::List(_)))).collect(), None);
        below = last;
        scene.eye = Some(plan.cells((plan.centre.0 - HALF * plan.eye, plan.centre.1 - 300.0 * plan.eye), (plan.centre.0 + HALF * plan.eye, plan.centre.1 + 300.0 * plan.eye), true).intersection(eye));
    }

    let floor = plan.cells((0.0, 0.0), (w, h - 48.0), false).bottom();
    let edges: Vec<u16> = std::iter::once(plan.area.x).chain(plan.lists.iter().skip(1).map(|(_, space)| plan.cells((0.0, 0.0), (space.0 - 3.0, h), false).right())).chain([plan.area.right()]).collect();
    let window = window_place(plan, app);
    for (index, (pane, space)) in plan.lists.iter().enumerate() {
        let rect = Rect::new(edges[index], below, edges[index + 1] - edges[index], floor.saturating_sub(below));
        let rows = tiles::rows_in(space.3, plan.rest);
        let mut items = Vec::new();
        if let Some(detail) = (window == Some(index)).then_some(*space).and_then(|space| window_in(space, app, pal)) {
            items.push(Item::Detail(detail, *space));
            scene.overlay = Some(rect);
        }
        if let Some(pane) = pane {
            let list = list(app, *pane, rows, held(Target::List(pane.index() as u8)), pal, now);
            if items.is_empty() {
                let tabs = if index + 1 == plan.lists.len() { tabs(plan, *pane) } else { Vec::new() };
                items.push(Item::List(List { divided: index + 1 < plan.lists.len(), tabs, ..list }, *space));
            }
            scene.rows[pane.index()] = rows;
            scene.lists.push((*pane, plan.cells((space.0, space.1), (space.0 + space.2, space.1 + space.3), true)));
        }
        if index > 0 {
            items.push(Item::Frame(plan.lists[index - 1].1));
        }
        let own = |target: &Target| matches!(target, Target::List(list) if tight || pane.is_some_and(|pane| pane.index() as u8 == *list));
        items.extend(wires.iter().filter(|(target, _)| own(target)).map(|(_, wire)| Item::Wire(still(wire))));
        place(plan, scene, rect, items, None);
    }
    let keys = Rect::new(plan.area.x, floor, plan.area.width, plan.area.bottom() - floor);
    let mut items: Vec<Item> = plan.lists.iter().map(|(_, space)| Item::Frame(*space)).collect();
    items.push(Item::Keys(keys_now(app, pal, now, (w - 64.0) / 8.8), w, h));
    place(plan, scene, keys, items, None);
}

/// The names of the lists that share a place, with the open one.
fn tabs(plan: &Layout, open: Pane) -> Vec<(&'static str, bool)> {
    plan.shared.iter().map(|pane| (TABS[pane.index()], *pane == open)).collect()
}

/// The place that the open window takes: beside its row, or below its tile or panel, so that the eye stays free.
fn window_place(plan: &Layout, app: &App) -> Option<usize> {
    let last = plan.lists.len().checked_sub(1).filter(|_| app.overlay)?;
    Some(if let Some(tile) = app.tile.and_then(|tile| plan.tiles.get(tile)) {
        let middle = tile.0 + tile.2 * 0.5;
        plan.lists.iter().position(|(_, space)| middle < space.0 + space.2 + GAP * 0.5).unwrap_or(last)
    } else if let Some(part) = app.part {
        if panel_of(part as u8) < 2 { 0 } else { last }
    } else {
        let own = plan.lists.iter().position(|(pane, _)| *pane == Some(app.focus)).unwrap_or(0);
        if own < last { own + 1 } else { own.saturating_sub(1) }
    })
}

/// The open window for this space, with the facts that it has room for.
fn window_in(space: Space, app: &App, pal: &Palette) -> Option<Detail> {
    let mut detail = details(app, ((space.2 - 158.0) / 8.75) as usize, pal)?;
    detail.fit(space.3, app.window_row.get());
    app.window_more.set(detail.more);
    Some(detail)
}

pub fn details(app: &App, room: usize, pal: &Palette) -> Option<Detail> {
    if let Some(part) = app.part {
        return Some(panel_details(app, panel_of(part as u8), room, pal));
    }
    let (title, mut facts) = page::overlay_details(app, room, pal)?;
    let days = app.shown_days();
    if app.tile == Some(1) && !days.is_empty() {
        facts.drain(..days.len());
        for (name, value, color) in &mut facts {
            if name.starts_with("on ") {
                name.clear();
            }
            *color = if value.contains("× crash") { pal.teal } else { pal.ink };
        }
        let most = days.iter().map(|day| day.crashes + day.errors).max().unwrap_or(1).max(1);
        let part = |count: u64| share(count as f32 / most as f32);
        let bars: Vec<(String, u16, u16)> = days.iter().rev().map(|day| (day.date.get(5..).unwrap_or_default().to_string(), part(day.crashes + day.errors), part(day.crashes))).collect();
        let chosen = days.len() - 1 - app.chosen_day();
        let day = days[app.chosen_day()];
        let errors = page::counted(day.errors, "error", "errors");
        return Some(Detail {
            title: format!("PROBLEMS  ·  {}", bars[chosen].0),
            right: if app.crashes_known() { format!("{}  ·  {errors}", page::counted(day.crashes, "crash", "crashes")) } else { errors },
            facts,
            bars: Some(Bars { name: if app.crashes_known() { "CRASHES AND ERRORS PER DAY" } else { "ERRORS PER DAY" }, unit: format!("full bar = {}", page::thousands(most)), bars, chosen: Some(chosen) }),
            ..Detail::default()
        });
    }
    if app.tile.is_some() {
        return Some(Detail { title, facts, ..Detail::default() });
    }
    let listed: &[&str] = match app.page {
        Page::Eye => &["version", "source", "kind", "time"],
        Page::Text { wide: true, .. } => &["kind", "time"],
        _ => &[],
    };
    if !listed.is_empty() {
        let shortened = app.focus == Pane::Updates && app.visible_updates().get(app.lists[0].selected).is_some_and(|update| page::upstream(&update.old, &update.new).is_some());
        facts.retain(|(name, ..)| !listed.contains(&name.as_str()) || shortened && name == "version");
        for (name, value, _) in &mut facts {
            if name == "risk"
                && let Some((_, reason)) = value.split_once(" · ")
            {
                *value = reason.to_string();
            } else if name == "count"
                && let Some((_, since)) = value.split_once(" since ")
            {
                (*name, *value) = ("since".into(), since.to_string());
            }
        }
    }
    let right = format!("{} / {}", app.lists[app.focus.index()].selected + 1, page::thousands(app.rows(app.focus) as u64));
    Some(Detail { title, right, facts, ..Detail::default() })
}

/// What the window of a panel adds to it.
fn panel_details(app: &App, panel: u8, room: usize, pal: &Palette) -> Detail {
    let sample = &app.hardware.now;
    let line = |name: &str, value: Option<String>| value.map(|value| (name.to_string(), value, pal.ink));
    let mega = |clock: f32| format!("{} MHz", page::thousands(clock.round() as u64));
    match panel {
        0 => {
            let bars: Vec<_> = sample.threads.iter().enumerate().filter_map(|(thread, load)| Some((thread.to_string(), share((*load)? / 100.0), 0))).collect();
            Detail {
                title: "CPU  ·  KERNEL".into(),
                facts: page::kernel_facts(app, room, pal),
                bars: (!bars.is_empty()).then(|| Bars { name: "LOAD PER THREAD", unit: "0–100%".into(), bars, chosen: None }),
                ..Detail::default()
            }
        }
        1 => {
            let gib = |bytes: u64| format!("{:.1} GiB", bytes as f32 / 1_073_741_824.0);
            Detail {
                title: "RAM  ·  PROGRAMS".into(),
                meters: sample.programs.first().map(|(_, most)| Meters {
                    name: "LARGEST PROGRAMS",
                    unit: format!("full bar = {}", gib(*most)),
                    rows: sample.programs.iter().map(|(name, bytes)| (name.clone(), share(*bytes as f32 / *most as f32), gib(*bytes))).collect(),
                }),
                ..Detail::default()
            }
        }
        2 => {
            let mut facts = page::driver_facts(app, pal);
            if let Some(gpu) = &sample.gpu {
                facts.extend(line("driver", gpu.driver.clone().filter(|_| facts.is_empty())));
                facts.extend(line("core clock", gpu.core.map(|core| [Some(mega(core)), gpu.core_most.map(|most| format!("max {}", mega(most)))].into_iter().flatten().collect::<Vec<_>>().join("  ·  "))));
                facts.extend(line("memory clock", gpu.memory.map(mega)));
                facts.extend(line("fan", gpu.fan.map(|fan| match fan {
                    Fan::Percent(percent) => format!("{percent:.0}%"),
                    Fan::Rpm(turns) => format!("{} rpm", page::thousands(turns)),
                })));
                let video: Vec<String> = [("encoder", gpu.encoder), ("decoder", gpu.decoder)].into_iter().filter_map(|(name, load)| Some(format!("{name} {:.0}%", load?))).collect();
                facts.extend(line("video", Some(video.join("  ·  ")).filter(|video| !video.is_empty())));
            }
            Detail { title: "GPU  ·  DRIVER".into(), facts, ..Detail::default() }
        }
        _ => {
            let Some(net) = &sample.net else { return Detail { title: "NET".into(), ..Detail::default() } };
            let total = |bytes: u64| Some(format!("{}{}", page::bytes(bytes), if net.card { " since boot" } else { "" }));
            let packets = |count: Option<u64>| count.map(|count| page::counted(count, "packet", "packets"));
            Detail {
                title: format!("NET  ·  {}", net.name.to_uppercase()),
                facts: [line("received", total(net.received)), line("sent", total(net.sent)), line("dropped", packets(net.dropped)), line("errors", packets(net.errors))].into_iter().flatten().collect(),
                ..Detail::default()
            }
        }
    }
}

/// The window of a panel as text; other windows are the same on every page.
pub fn window_text(app: &App, pal: &Palette) -> Option<String> {
    let part = app.part?;
    let detail = panel_details(app, panel_of(part as u8), usize::MAX, pal);
    let loads = detail.bars.iter().flat_map(|chart| &chart.bars).map(|(thread, load, _)| (format!("thread {thread}"), format!("{:.0}%", f32::from(*load) / 10.0)));
    let programs = detail.meters.iter().flat_map(|chart| &chart.rows).map(|(name, _, value)| (name.clone(), value.clone()));
    let facts = detail.facts.into_iter().map(|(name, value, _)| (name, value)).chain(loads).chain(programs);
    Some(std::iter::once(detail.title).chain(facts.map(|(name, value)| format!("{name:<13} {value}").trim_end().to_string())).collect::<Vec<_>>().join("\n"))
}

/// The values of the tiles and panels as short lines, for a small window.
pub fn values(app: &App, panels: bool, columns: Vec<(usize, usize)>, held: &dyn Fn(Target) -> bool, pal: &Palette, now: Instant) -> Vec<Value> {
    let sample = &app.hardware.now;
    let gib = |bytes: u64| bytes as f32 / 1_073_741_824.0;
    let warm = |load: Option<f32>, temp: Option<f32>| load.map(|load| format!("{load:.0}%{}", temp.map(|temp| format!("  {temp:.0} °C")).unwrap_or_default()));
    let tiles = (0..if app.visible[0] { 6 } else { 0 }).map(|index| {
        let tile = tile(app, index, pal, now);
        (tile.title, if held(Target::Tile(index as u8)) { String::new() } else { tile.big }, tile.tone, app.tile == Some(index))
    });
    let hardware = [
        ("CPU", warm(sample.load, sample.cpu_temp)),
        ("RAM", sample.memory.map(|memory| format!("{:.1} of {} GiB", gib(memory.used()), panels::gib(gib(memory.total))))),
        ("GPU", sample.gpu.as_ref().and_then(|gpu| warm(gpu.load, gpu.temp))),
        ("NET", sample.net.as_ref().map(|net| format!("↓ {:.1}  ↑ {:.1} MiB/s", net.down / 1_048_576.0, net.up / 1_048_576.0))),
    ];
    let hardware = hardware.into_iter().enumerate().filter(|_| panels).map(|(index, (name, text))| (name, text.unwrap_or_default(), pal.ink, app.part.is_some_and(|part| usize::from(panel_of(part as u8)) == index)));
    tiles.chain(hardware).zip(columns).map(|((name, text, tone, focused), place)| Value { name, text, tone, focused, place }).collect()
}

fn options(app: &App) -> Options {
    let matches = crate::theme::matching(&app.theme_filter);
    let position = matches.iter().position(|name| *name == app.theme).map_or(0, |index| index + 1);
    Options { theme: app.theme.clone(), filter: app.theme_filter.clone(), position, matches: matches.len(), at_rate: app.at_rate, rate: app.rate, battery: app.hardware.now.battery }
}

fn draw_lines(plan: &Layout, app: &App, panels: bool, held: &dyn Fn(Target) -> bool, pal: &Palette, now: Instant, scene: &mut Scene) {
    let (w, h) = plan.size;
    let (x, across) = (plan.area.x, plan.area.width);
    let row = |y: f32| plan.cells((0.0, 0.0), (w, y), false).bottom();
    let mut head = header(app, pal);
    if w < 1250.0 {
        head.middle.clear();
    }
    let (upper, floor) = (row(60.0), row(h - 48.0));
    place(plan, scene, Rect::new(x, plan.area.y, across, upper - plan.area.y), vec![Item::Header(head, w)], None);
    let whole = (32.0, 66.0, w - 64.0, h - BELOW - 66.0);
    let dilation = app.dilation(now);
    let radius = (h * 0.31).min(150.0).min((h - 108.0) * 0.5 - 24.0).max(72.0);
    let pupil = (dilation > 0.0).then(|| Item::Pupil(options(app), (w * 0.5, h * 0.5 + 8.0), radius, dilation));
    let open = app.overlay.then_some(whole).and_then(|space| window_in(space, app, pal));
    let foot = if let Some(detail) = open {
        let rect = Rect::new(x, upper, across, floor - upper);
        scene.overlay = Some(rect);
        place(plan, scene, rect, vec![Item::Detail(detail, whole)], None);
        Some(whole)
    } else {
        let list_at = plan.lists.first().copied();
        let lower = list_at.map_or(floor, |(_, space)| row(space.1));
        let (columns, spots) = spots(app.visible[0], panels, w);
        let frame = list_at.map(|(_, space)| Item::Frame(space));
        place(plan, scene, Rect::new(x, upper, across, lower - upper), std::iter::once(Item::Values(values(app, panels, spots, held, pal, now), columns, (32.0, 60.0, w - 64.0, 0.0))).chain(frame).chain(pupil.clone()).collect(), None);
        if let Some((Some(pane), space)) = list_at {
            let rows = tiles::lines_in(space.3);
            let list = list(app, pane, rows, held(Target::List(pane.index() as u8)), pal, now);
            place(plan, scene, Rect::new(x, lower, across, floor - lower), std::iter::once(Item::Lines(List { tabs: tabs(plan, pane), ..list }, space)).chain(pupil).collect(), None);
            scene.rows[pane.index()] = rows;
            scene.lists.push((pane, plan.cells((space.0, space.1), (space.0 + space.2, space.1 + space.3), true)));
        }
        list_at.map(|(_, space)| space)
    };
    let keys = Item::Keys(keys_now(app, pal, now, (w - 64.0) / 8.8), w, h);
    place(plan, scene, Rect::new(x, floor, across, plan.area.bottom() - floor), foot.map(Item::Frame).into_iter().chain([keys]).collect(), None);
}

pub fn header(app: &App, pal: &Palette) -> Header {
    let mut middle = Vec::new();
    if let Some(anatomy) = &app.anatomy {
        let omarchy = if anatomy.omarchy.is_empty() { String::new() } else { format!("Omarchy {}", anatomy.omarchy) };
        middle.extend([anatomy.hostname.clone(), anatomy.os.clone(), omarchy].into_iter().filter(|part| !part.is_empty()));
        middle.push(format!("{} packages", page::thousands(anatomy.packages)));
    }
    let mut status = Vec::new();
    let mut live = None;
    if app.demo {
        status.push(("demo data".to_string(), pal.warn));
    }
    if let Some(error) = &app.error {
        status.push((format!("scan failed: {}", fit(error, 60)), pal.alert));
    }
    match (&app.scan_time, app.finished_at) {
        (_, None) => {
            let step = app.steps.last().filter(|step| step.ended.is_none()).map(|step| fit(&step.label, 40)).unwrap_or_default();
            status.push((format!("{step}…"), pal.ink2));
        }
        (Some(time), Some(done)) => {
            let seconds = app.steps.first().map_or(0.0, |first| done.saturating_duration_since(first.started).as_secs_f64());
            status.push((format!("scanned {}   ·   {seconds:.1} s", page::short_time(time)), pal.ink2));
        }
        (None, Some(_)) => status.push(("scanned".to_string(), pal.ink2)),
    }
    if app.finished_at.is_some() && !app.demo {
        let (text, color, dot) = if app.live_lost {
            ("live feed stopped", pal.alert, pal.alert)
        } else if app.transacting() {
            (if app.apt { "apt is running" } else { "pacman is running" }, pal.warn, pal.warn)
        } else {
            ("live", pal.ink, pal.ok)
        };
        status.push((text.to_string(), color));
        live = Some(dot);
    }
    Header { version: env!("CARGO_PKG_VERSION").to_string(), middle: middle.join("   /   "), status, live }
}

fn share(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * f32::from(FULL)).round() as u16
}

/// The date `day` days after 1970-01-01, as MM-DD.
fn month_day(day: i64) -> String {
    let shifted = day + 719_468;
    let of_era = shifted.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    format!("{:02}-{:02}", if month < 10 { month + 3 } else { month - 9 }, of_year - (153 * month + 2) / 5 + 1)
}

pub fn tile(app: &App, index: usize, pal: &Palette, now: Instant) -> Tile {
    let titles = ["PENDING", "PROBLEMS", "SINCE UPGRADE", if app.omarchy { "OMARCHY" } else { "OWNER HAS UPDATE" }, "DISK USAGE", "BEFORE UPDATE"];
    let mut tile = Tile { title: titles[index], right: String::new(), big: String::new(), tone: pal.ink, sub: "checking…".into(), graph: Graph::None, focused: false, divided: false };
    match index {
        0 if app.stage_done_at[0].is_some() => pending(app, &mut tile, pal),
        1 if app.stage_done_at[1].is_some() => problems(app, &mut tile, pal),
        2 if app.start_at.is_some() => since(app, &mut tile, now),
        3 if app.omarchy && app.stage_done_at[2].is_some() => omarchy(app, &mut tile, pal),
        3 if !app.omarchy && app.stage_done_at[0].is_some() && app.stage_done_at[1].is_some() => owners(app, &mut tile, pal),
        4 if app.preflight.is_some() || app.anatomy.is_some() => disk(app, &mut tile, pal),
        5 if app.finished_at.is_some() || !page::checks(app).is_empty() => before(app, &mut tile, pal),
        _ => {}
    }
    tile
}

fn pending(app: &App, tile: &mut Tile, pal: &Palette) {
    let total = app.updates.len();
    if total == 0 {
        (tile.big, tile.sub) = ("up to date".into(), "nothing to install".into());
        return;
    }
    let (high, medium) = (app.high(), app.medium());
    let low = total - high - medium;
    if app.download_bytes() > 0 {
        tile.right = page::bytes(app.download_bytes());
    }
    tile.big = page::counted(total as u64, "update", "updates");
    tile.sub = match app.security() {
        0 => format!("{high} high  ·  {medium} medium  ·  {low} low"),
        security => [(security, "security"), (high, "high"), (medium, "medium")].iter().filter(|(count, _)| *count > 0).map(|(count, name)| format!("{count} {name}")).collect::<Vec<_>>().join("  ·  "),
    };
    let unit = total.div_ceil(48).max(1);
    if unit > 1 {
        tile.right.push_str(&format!("  ·  1 bar ≤ {unit}"));
    }
    let kinds = [(high, pal.alert, 550), (medium, pal.warn, 396), (low, pal.ink2, 198)];
    let bars = kinds.into_iter().flat_map(|(count, color, height)| std::iter::repeat_n(Bar { height, color, cap: None }, count.div_ceil(unit))).collect();
    tile.graph = Graph::Bars { bars, gap: 4 };
}

fn problems(app: &App, tile: &mut Tile, pal: &Palette) {
    let mut days: Vec<(u64, u64)> = app.activity.iter().map(|day| (day.crashes, day.errors)).collect();
    if let Some(last) = days.last_mut() {
        last.1 += app.journal_live as u64;
    }
    let (crashes, errors) = days.iter().fold((0, 0), |sum, day| (sum.0 + day.0, sum.1 + day.1));
    let today = days.last().map_or(0, |day| day.0 + day.1);
    tile.right = page::counted(days.len() as u64, "day", "days");
    let errors = page::counted(errors, "error", "errors");
    if app.crashes_known() {
        tile.big = page::counted(crashes, "crash", "crashes");
        tile.sub = format!("{errors}  ·  {} today", page::thousands(today));
    } else {
        tile.big = errors;
        tile.sub = format!("{} today", page::thousands(today));
    }
    if crashes > 0 {
        tile.tone = pal.teal;
    }
    let peak = days.iter().map(|day| day.0 + day.1).max().unwrap_or(1).max(1) as f32;
    let bars = days
        .iter()
        .map(|&(crashes, errors)| {
            let total = crashes + errors;
            let height = share((total as f32 / peak).max(if total > 0 { 0.136 } else { 0.05 }));
            let share = f32::from(height) * crashes as f32 / total.max(1) as f32;
            let cap = (share >= 91.0).then(|| (share.max(160.0).min(f32::from(height)) as u16, pal.teal));
            Bar { height, color: if total > 0 { pal.ink2 } else { pal.rule }, cap }
        })
        .collect();
    tile.graph = Graph::Bars { bars, gap: 5 };
}

fn since(app: &App, tile: &mut Tile, now: Instant) {
    let (Some(last), Some(scan)) = (app.last_upgrade.as_deref(), app.scan_time.as_deref()) else {
        tile.sub = "no full upgrade logged".into();
        return;
    };
    let (Some(then), Some(read)) = (page::epoch(last), page::epoch(scan)) else { return };
    let live = app.start_at.map_or(0, |at| now.saturating_duration_since(at).as_secs() as i64);
    let elapsed = (read - then + live).max(0);
    let (days, hours, minutes) = (elapsed / 86400, elapsed % 86400 / 3600, elapsed % 3600 / 60);
    tile.right = last.get(5..16).unwrap_or_default().replace('T', " ");
    tile.big = if days > 0 {
        format!("{days} d  {hours} h")
    } else if hours > 0 {
        format!("{hours} h  {minutes:02} min")
    } else {
        format!("{minutes} min")
    };
    tile.sub = page::upgraded_that_day(app, last, scan).map(|count| format!("{} upgraded that day", page::thousands(count))).unwrap_or_default();
    let day = |iso: &str| iso.get(..10).and_then(|date| page::epoch(&format!("{date}T00:00:00"))).map(|secs| secs.div_euclid(86400));
    let (Some(first), Some(today)) = (day(last), day(scan)) else { return };
    let Some(counts) = app.anatomy.as_ref().map(|anatomy| &anatomy.upgrades_per_day).filter(|counts| !counts.is_empty()) else { return };
    let peak = counts.iter().copied().max().unwrap_or(1).max(1) as f32;
    tile.graph = Graph::Days {
        days: counts.iter().map(|count| if *count > 0 { share((*count as f32 / peak).sqrt()).max(1) } else { 0 }).collect(),
        from: month_day(today - counts.len() as i64 + 1),
        last: usize::try_from(today - first).ok().and_then(|back| counts.len().checked_sub(1 + back)),
    };
}

fn owners(app: &App, tile: &mut Tile, pal: &Palette) {
    let all = app.problems_by_count();
    let fixed = |problem: &&&crate::app::Problem| problem.status == "possibly-fixed";
    let names: Vec<&str> = all.iter().filter(fixed).map(|problem| problem.name()).collect();
    tile.right = format!("of {}", page::counted(all.len() as u64, "source", "sources"));
    tile.big = page::counted(names.len() as u64, "source", "sources");
    tile.sub = if names.is_empty() { "no owner has one".into() } else { fit(&names.join("  ·  "), 44) };
    let bars = all.iter().take(48).map(|problem| if fixed(&problem) { Bar { height: 500, color: pal.ink, cap: None } } else { Bar { height: 318, color: pal.rule, cap: None } }).collect();
    tile.graph = Graph::Bars { bars, gap: 5 };
}

fn omarchy(app: &App, tile: &mut Tile, pal: &Palette) {
    let Some(notes) = app.omarchy_notes.as_ref().filter(|notes| notes.releases > 0) else {
        let updating = app.updates.iter().any(|update| update.name == "omarchy" || update.name == "omarchy-dev");
        if app.omarchy_notes.is_some() {
            tile.sub = "release notes on the web".into();
        } else if updating {
            tile.sub = "release notes unavailable".into();
        } else {
            tile.big = "up to date".into();
            tile.sub = app.omarchy_rc.as_ref().map(|rc| rc.rows().into_iter().map(|(name, value, _)| format!("{name} {value}")).collect::<Vec<_>>().join("  ·  ")).unwrap_or_default();
            tile.sub = fit(&tile.sub, 46);
        }
        return;
    };
    tile.right = page::notes_origin(notes);
    tile.big = page::counted(notes.fixes, "fix", "fixes");
    tile.sub = format!("{}  ·  {} security", page::counted(notes.improvements, "improvement", "improvements"), notes.security);
    let unit = (notes.fixes + notes.improvements + notes.security).div_ceil(48).max(1);
    let kinds = [(notes.security, pal.warn, 550), (notes.fixes, pal.ink, 396), (notes.improvements, pal.ink2, 198)];
    let bars = kinds.into_iter().flat_map(|(count, color, height)| std::iter::repeat_n(Bar { height, color, cap: None }, count.div_ceil(unit) as usize)).collect();
    tile.graph = Graph::Bars { bars, gap: 4 };
}

fn disk(app: &App, tile: &mut Tile, pal: &Palette) {
    tile.sub.clear();
    if let Some(preflight) = &app.preflight {
        let used = if preflight.disk_total_bytes > 0 { preflight.disk_used_bytes as f32 / preflight.disk_total_bytes as f32 } else { 0.0 };
        tile.right = format!("{} free", page::bytes(preflight.free_bytes));
        tile.big = format!("{:.0}%", used * 100.0);
        if !preflight.free_ok {
            tile.tone = pal.alert;
        }
        let color = if preflight.free_ok { crate::tiles::filled(pal) } else { pal.alert };
        tile.graph = Graph::Disk { full: (used * f32::from(crate::tiles::DISK_CELLS)).round() as u16, total: page::bytes(preflight.disk_total_bytes), color };
    }
    if let Some(anatomy) = &app.anatomy {
        let (cache, unit) = page::bytes(anatomy.cache_bytes).split_once(' ').map(|(size, unit)| (size.to_string(), unit.to_string())).unwrap_or_default();
        let freeable = anatomy.cache_freeable_bytes.map(page::bytes).map(|size| format!(", {} freeable", size.strip_suffix(&format!(" {unit}")).unwrap_or(&size))).unwrap_or_default();
        tile.sub = format!("cache {cache} {unit}{freeable}  ·  {}", page::counted(anatomy.orphans, "orphan", "orphans"));
    }
}

fn before(app: &App, tile: &mut Tile, pal: &Palette) {
    let tone = |severity: Severity, neutral: Color| match severity {
        Severity::Bad => pal.alert,
        Severity::Warn => pal.warn,
        Severity::Ok => pal.ok,
        Severity::Neutral => neutral,
    };
    let checks = page::checks(app);
    tile.right = page::counted(checks.len() as u64, "check", "checks");
    let count = |list: Option<usize>, name: &str| list.map(|count| format!("{count} {name}"));
    let anatomy = app.anatomy.as_ref();
    let parts = [
        app.stage_done_at[2].filter(|_| app.news_checked).map(|_| format!("{} manual", app.manual())),
        count(anatomy.and_then(|anatomy| anatomy.stale_programs.as_ref()).map(Vec::len), "restart"),
        count(anatomy.and_then(|anatomy| anatomy.config_files.as_ref()).map(Vec::len), "config"),
    ];
    tile.sub = parts.into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    if app.finished_at.is_some() {
        let (verdict, severity) = app.verdict();
        (tile.big, tile.tone) = (verdict, tone(severity, pal.ink));
    }
    tile.graph = Graph::Bars { bars: checks.iter().map(|(_, _, severity)| Bar { height: 364, color: tone(*severity, pal.ink2), cap: None }).collect(), gap: 6 };
}

/// Where the eye looks, how far its pupil is open and what runs along the wires.
fn gaze(plan: &Layout, app: &App, motion: &Motion, pal: &Palette, now: Instant) -> (Look, Vec<(Target, Wire)>) {
    let clock = motion.seconds(now);
    let routes = plan.wires();
    let start_of = |target: Target| routes.iter().find(|(owner, _)| *owner == target).map(|(_, points)| points[0]);
    let signals: Vec<_> = motion.signals(now).into_iter().map(|signal| (on_stage(signal.target), signal)).collect();
    let chosen = motion.look(now).or_else(|| signals.iter().find(|(_, signal)| signal.inbound).or(signals.first()).map(|(_, signal)| signal.target.folded())).map(on_stage).filter(|target| start_of(*target).is_some());
    let aim = chosen.and_then(start_of).map_or((0.0, 0.0), |(x, y)| {
        let far = x.hypot(y).max(1.0);
        (x / far * 0.85, y / far * 0.85)
    });
    let aim = if motion.enabled() { motion.gaze(now, aim) } else { aim };
    let (current, since, previous, left) = motion.sight(now, chosen);
    let seconds = |from: Instant| now.saturating_duration_since(from).as_secs_f32();
    let tint = |kind: u8| match kind {
        2 => pal.alert,
        1 => pal.teal,
        _ => pal.ink,
    };
    let kind_of = |target: Target| signals.iter().filter(|(owner, _)| *owner == target).map(|(_, signal)| signal.kind).max();
    let wires: Vec<(Target, Wire)> = routes
        .iter()
        .enumerate()
        .map(|(index, (target, points))| {
            let sight = if current == Some(*target) {
                smooth(seconds(since) / 0.32)
            } else if previous == Some(*target) {
                1.0 - smooth(seconds(left) / 0.35)
            } else {
                0.0
            };
            let signal = signals.iter().filter(|(owner, _)| owner == target).map(|(_, signal)| signal.progress).fold(None, |most: Option<f32>, progress| Some(most.map_or(progress, |most| most.max(progress))));
            let carried = signal.map_or(0.0, |progress| 0.75 * smooth(progress.min(1.0 - progress) / 0.12));
            let (travel, every) = if matches!(target, Target::Part(_)) { PULSE } else { (PULSE.0, PULSE.1 * 2.0) };
            let at = (clock + index as f32 * 2.1).rem_euclid(every) / travel;
            let phase = signal.unwrap_or_else(|| (seconds(if current == Some(*target) { since } else { left }) / 1.3).min(1.0));
            let color = tint(kind_of(*target).unwrap_or(0));
            let active = sight.max(carried);
            (*target, Wire { points: points.clone(), color, active, phase: if active < 0.02 { 0.0 } else { phase }, pulse: (motion.enabled() && at < 1.0).then_some(at) })
        })
        .collect();

    let mut look = Look { clock, turn: motion.turn(), dilate: app.dilation(now), hatches: motion.hatches(now), wires: wires.iter().map(|(_, wire)| wire.clone()).collect(), ..Look::default() };
    look.shift = (aim.0 * 97.0, (aim.1 * 48.0).clamp(-20.0, 20.0));
    if motion.enabled() {
        let cycle = (clock / 13.0).fract();
        look.shift.0 += 3.8 * wave(2.0 * cycle) + 1.6 * wave(5.0 * cycle);
        look.shift.1 += 1.5 * wave(3.0 * cycle) - 0.9 * wave(4.0 * cycle);
        look.pupil = 4.2 * wave(3.0 * cycle - 0.08) + 2.0 * wave(5.0 * cycle + 0.18) + 4.0 - 5.8 * (aim.0.hypot(aim.1) / 0.85).min(1.0);
    }
    let free = 1.0 - look.dilate;
    look.shift = (look.shift.0 * free, look.shift.1 * free);
    look.pupil = look.pupil * free + 4.0 * look.dilate;
    look.enlarge = 1.0 / plan.eye - 1.0;
    look.fibers = page::fibers(app);
    look.aim = current.map(|target| (tint(kind_of(target).unwrap_or(0)), smooth((seconds(since) - 0.1) / 0.25) * free));
    (look.code, look.typing, look.scroll) = if motion.enabled() {
        motion.pupil(now)
    } else {
        let (log, typing) = page::eye_log(app);
        (log, typing, 0.0)
    };
    if look.dilate > 0.0 {
        look.options = Some(options(app));
    }
    if look.dilate >= 1.0 {
        (look.code, look.typing, look.scroll) = (Vec::new(), false, 0.0);
    }
    look.rain = motion.rain(now).map(|rain| page::rain(rain, pal));
    (look, wires)
}

fn deps(app: &App, update: Option<&&Update>) -> Context {
    let Some((update, deps)) = update.filter(|update| update.source != "snap").and_then(|update| Some((update, app.anatomy.as_ref()?.deps.get(&update.name)?))) else { return Context::None };
    let updating: HashSet<&str> = app.updates.iter().map(|update| update.name.as_str()).collect();
    let added: HashSet<&str> = deps.added.iter().map(String::as_str).collect();
    let side = |count: u64, names: &[String]| {
        let lit = |name: &str| updating.contains(name) || added.contains(name);
        let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
        names.sort_by_key(|name| (!added.contains(name), !updating.contains(name)));
        let count = count.max(names.len() as u64);
        Side { count, lit: names.iter().filter(|name| lit(name)).count() as u64, names: names.iter().take(3).map(|name| (if added.contains(name) { format!("{name} (new)") } else { (*name).to_string() }, lit(name))).collect() }
    };
    Context::Deps { name: update.name.clone(), needs: side(deps.depends, &deps.depends_on), needed: side(deps.required_by, &deps.required_names) }
}

fn seconds_of(clock: &str) -> Option<i64> {
    let mut parts = clock.split(':').map(|part| part.parse::<i64>().ok());
    Some(parts.next()?? * 3600 + parts.next()?? * 60 + parts.next()??)
}

/// Messages per 30 seconds of the last 20 minutes.
fn minutes(app: &App, events: &[&EventLine]) -> Context {
    let mut bins = vec![(0u32, false); MINUTES];
    let latest = events.first().and_then(|event| seconds_of(&event.clock));
    let now = if app.demo { latest } else { seconds_of(&crate::app::clock_now()) };
    let today = crate::app::today();
    for event in events {
        let Some(age) = now.zip(seconds_of(&event.clock)).map(|(now, then)| now - then + if !app.demo && event.day.len() >= 10 && event.day != today { 86400 } else { 0 }) else { continue };
        if let Some(bin) = usize::try_from(age / 30).ok().and_then(|back| (MINUTES - 1).checked_sub(back)) {
            bins[bin].0 += 1;
            bins[bin].1 |= bin == MINUTES - 1 && event.source == Source::Journal;
        }
    }
    let most = bins.iter().map(|bin| bin.0).max().unwrap_or(1).max(1) as f32;
    Context::Minutes(bins.into_iter().map(|(count, crash)| (if count > 0 { share(count as f32 / most).max(1) } else { 0 }, crash)).collect())
}


pub fn list(app: &App, pane: Pane, rows: usize, blank: bool, pal: &Palette, now: Instant) -> List {
    let focused = app.list_focused(pane);
    let state = &app.lists[pane.index()];
    let total = app.rows(pane);
    let selected = state.selected.min(total.saturating_sub(1));
    let events = app.visible_events();
    let days = app.activity.len();
    let latest = app.events.last();
    let hit = |name: Option<&str>| {
        let age = latest.filter(|event| event.source == Source::Journal && name.is_none_or(|name| event.ident == name)).map(|event| page::ms(now, event.at) as f32 / 1000.0);
        age.filter(|_| !app.skipped).map_or(0, |age| share(smooth(age / 0.14) * (1.0 - smooth((age - 0.33) / 0.38))))
    };
    let (title, columns, facts, context) = match pane {
        Pane::Updates => {
            let sources: Vec<String> = [("aur", "AUR"), ("snap", "Snap"), ("flatpak", "Flatpak"), ("mise", "mise")].iter().filter_map(|(source, name)| Some(app.source_updates(source)).filter(|count| *count > 0).map(|count| format!("{count} {name}"))).collect();
            ("³  UPDATES", ["PACKAGE", "VERSION", "SOURCE", "RISK"].map(str::to_string), sources.join(" · "), deps(app, app.visible_updates().get(selected)))
        }
        Pane::Problems => {
            let dates: Vec<&str> = app.activity.iter().filter_map(|day| day.date.get(5..10)).collect();
            let context = if dates.is_empty() { Context::None } else { Context::Days { days: days as u16, dates: [dates[0], dates[dates.len() / 2], dates[dates.len() - 1]].map(str::to_string) } };
            ("⁴  PROBLEMS", ["SOURCE".to_string(), "DAILY ACTIVITY".to_string(), "KIND".to_string(), counted_since(app)], if days > 0 { page::counted(days as u64, "day", "days") } else { String::new() }, context)
        }
        Pane::Events => {
            let state = match (app.live_feed(), app.follow) {
                (true, true) => Some("following"),
                (true, false) => Some("paused, Home follows"),
                _ => None,
            };
            let legend = (app.page == Page::Eye).then_some("1 bar = 30 s");
            ("⁵  LIVE EVENTS", ["TIME", "SOURCE", "MESSAGE", ""].map(str::to_string), state.into_iter().chain(legend).collect::<Vec<_>>().join("  ·  "), minutes(app, &events))
        }
    };
    let position = match pane {
        _ if total == 0 => String::new(),
        Pane::Problems if !focused => page::counted(total as u64, "source", "sources"),
        Pane::Events if !focused || app.follow => String::new(),
        _ => format!("{} / {}", selected + 1, page::thousands(total as u64)),
    };
    let facts = if blank { String::new() } else { facts };
    let editing = focused && app.editing;
    let typed = editing || !state.filter.is_empty();
    let right = if typed { format!("filter {}{}   {position}", fit(&state.filter, 24), if editing { "│" } else { "" }) } else { [position, facts].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("  ·  ") };
    let message = match pane {
        _ if blank => "checking…",
        _ if total > 0 => "",
        Pane::Updates => page::updates_message(app),
        _ if !state.filter.is_empty() => "no match",
        Pane::Problems if app.stage_done_at[1].is_none() => "reading crashes and the journal…",
        Pane::Problems => "none found",
        Pane::Events => "no errors in the journal yet",
    };
    let mut list = List { title, tabs: Vec::new(), right, typed, columns, context: if blank { Context::None } else { context }, rows: Vec::new(), message: message.to_string(), chosen: None, divided: false, apt: app.apt };
    if !message.is_empty() {
        return list;
    }
    let (start, stop) = page::window(selected, total, rows);
    list.chosen = (focused || pane == Pane::Updates).then_some((selected - start, focused));
    list.rows = match pane {
        Pane::Updates => app.visible_updates()[start..stop]
            .iter()
            .map(|update| Row::Update { name: update.name.clone(), versions: [update.old.clone(), update.new.clone()], source: update.origin().to_string(), risk: update.risk.clone(), color: [pal.alert, pal.warn, pal.ink2][usize::from(update.risk_rank().min(2))] })
            .collect(),
        Pane::Problems => {
            let related = app.visible_updates().get(app.lists[0].selected).map(|update| update.name.clone()).unwrap_or_default();
            let counts = activity(app);
            app.visible_problems()[start..stop]
                .iter()
                .map(|problem| {
                    let own = !related.is_empty() && problem.package == related;
                    Row::Problem {
                        name: problem.name().to_string(),
                        days: counts.get(&(problem.kind.clone(), problem.subject.clone())).map(|counts| counts.iter().map(|count| day_step(*count)).collect()).unwrap_or_default(),
                        kind: if problem.kind == "journal" { "error" } else { page::kind_label(&problem.kind) }.to_string(),
                        count: page::thousands(problem.count),
                        crash: problem.kind == "crash",
                        own,
                        hit: if own { hit(Some(problem.name())) } else { 0 },
                    }
                })
                .collect()
        }
        Pane::Events => {
            let today = crate::app::today();
            events[start..stop]
                .iter()
                .enumerate()
                .map(|(row, event)| {
                    let newest = start + row == 0;
                    Row::Event { time: page::event_stamp(event, &today), name: event.ident.clone(), message: event.message.clone(), newest: newest.then_some(event.source == Source::Journal), hit: if newest { hit(None) } else { 0 } }
                })
                .collect()
        }
    };
    list
}

/// What the problems are counted since: the last upgrade, a number of days or a date.
pub fn counted_since(app: &App) -> String {
    const DAY: i64 = 86_400;
    let Some(since) = app.since.as_deref() else { return "COUNT".into() };
    if app.last_upgrade.as_deref() == Some(since) {
        return "SINCE UPGRADE".into();
    }
    let passed = app.scan_time.as_deref().and_then(page::epoch).zip(page::epoch(since)).map(|(now, since)| now - since);
    match passed.map(|passed| ((passed + DAY / 2) / DAY, passed)) {
        Some((days, passed)) if days > 0 && (passed - days * DAY).abs() < 2 * 3_600 => page::counted(days as u64, "DAY", "DAYS"),
        _ => since.get(5..10).map_or("COUNT".into(), |date| format!("SINCE {date}")),
    }
}

type Activity = HashMap<(String, String), Vec<u64>>;

/// Records per day for every problem of the page.
fn activity(app: &App) -> Activity {
    let mut counts = Activity::new();
    for problem in &app.problems {
        let days = app.activity.iter().map(|day| day.sources.iter().filter(|source| source.subject == problem.subject && (source.kind == problem.kind || source.kind == "error" && problem.kind == "journal")).map(|source| source.count).sum()).collect();
        counts.insert((problem.kind.clone(), problem.subject.clone()), days);
    }
    counts
}

#[cfg(test)]
impl Layout {
    /// The wires that do not end on the edge of a lid.
    pub fn stray_wires(&self) -> Vec<(Target, Pt)> {
        let ends = self.wires().into_iter().filter_map(|(target, points)| points.last().map(|end| (target, *end)));
        ends.filter(|(_, end)| (end.1 - lid(end.0, end.1.signum())).abs() > 0.5).collect()
    }

    /// The places where a wire crosses a picture that does not draw it.
    pub fn loose_wires(&self, scene: &Scene) -> Vec<(Target, Pt)> {
        let mut loose = Vec::new();
        for (target, points) in self.wires() {
            for (from, to) in points.iter().zip(&points[1..]) {
                for step in 0..=20 {
                    let t = step as f32 / 20.0;
                    let (x, y) = (self.centre.0 + self.eye * (from.0 + (to.0 - from.0) * t), self.centre.1 + self.eye * (from.1 + (to.1 - from.1) * t));
                    let cell = (self.area.x + (x / self.unit.0) as u16, self.area.y + (y / self.unit.1) as u16);
                    let drawn = scene.placements.iter().any(|placement| {
                        let part = &placement.picture;
                        placement.rect.contains(cell.into()) && (part.look.is_some() || part.items.iter().any(|item| matches!(item, Item::Wire(wire) if wire.points == points)))
                    });
                    if !drawn {
                        loose.push((target, (x, y)));
                    }
                }
            }
        }
        loose
    }
}

#[cfg(test)]
impl Part {
    /// The words of this part, a line for each piece of it.
    pub fn words(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for item in &self.items {
            match item {
                Item::Header(header, _) => lines.push(format!("rumb {}   {}   {}", header.version, header.middle, header.status.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join("   "))),
                Item::Tile(tile, _) => lines.push(format!("{}   {}   {}   {}", tile.title, tile.right, tile.big, tile.sub)),
                Item::List(list, _) | Item::Lines(list, _) => {
                    lines.push(format!("{}   {}   {}", if list.tabs.is_empty() { list.title.to_string() } else { list.tabs.iter().map(|(name, _)| *name).collect::<Vec<_>>().join("   ") }, list.right, list.message));
                    lines.extend(list.rows.iter().map(|row| match row {
                        Row::Update { name, versions, source, risk, .. } => format!("{name}   {}   {}   {source}   {risk}", versions[0], versions[1]),
                        Row::Problem { name, kind, count, .. } => format!("{name}   {kind}   {count}"),
                        Row::Event { time, name, message, .. } => format!("{time}   {name}   {message}"),
                    }));
                }
                Item::Keys(keys, ..) => lines.push(keys.spans.iter().map(|(text, _)| text.as_str()).chain(keys.status.iter().map(|(text, _)| text.as_str())).collect()),
                Item::Values(values, ..) => lines.extend(values.iter().map(|value| format!("{}   {}", value.name, value.text))),
                Item::Detail(detail, _) => {
                    lines.push(format!("{}   {}", detail.title, detail.right));
                    lines.extend(detail.facts.iter().map(|(name, value, _)| format!("{name}   {value}")));
                    lines.extend(detail.bars.iter().map(|chart| format!("{}   {}   {}", chart.name, chart.unit, chart.bars.len())));
                    lines.extend(detail.meters.iter().map(|chart| format!("{}   {}", chart.name, chart.unit)));
                    lines.extend(detail.meters.iter().flat_map(|chart| &chart.rows).map(|(name, _, value)| format!("{name}   {value}")));
                    lines.extend((detail.more > 0).then(|| format!("↓ {} more", detail.more)));
                }
                Item::Pupil(options, ..) => lines.extend(crate::ink::option_lines(options).into_iter().map(|line| line.text)),
                Item::Frame(_) | Item::Panel { .. } | Item::Wire(_) => {}
            }
        }
        lines
    }
}

/// An empty picture for the tests of the painters, with or without the eye.
#[cfg(test)]
pub fn part(alive: bool) -> Part {
    Part { items: Vec::new(), look: alive.then(Box::default), zoom: 1.0, corner: (0.0, 0.0), centre: (0.0, 0.0), eye: 1.0 }
}
