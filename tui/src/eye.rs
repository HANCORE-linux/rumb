//! The eye in the middle of the page: a human iris in a white of turning
//! plates, and the wires that run from its lids to the panels.

use std::cell::{Cell, RefCell};
use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;
use std::thread;

use ratatui::style::Color;
use tiny_skia::{Color as SkColor, Paint, Pixmap, Rect, Transform};

use crate::canvas::{Canvas, Pt, blend, copy, gray, lerp, on_circle, smooth, spare, wave};
use crate::ink::{Atlas, Fiber, Glyphs, Mark, OptionLine, Options, Rain, breaks, brightness, fitting_atlas, noise, option_lines, pupil_inks, sized_atlas, sk, type_line, wrap};
use crate::palette::{Palette, mix};

/// Half the width of the eye and the depth of its upper and lower lid.
pub const HALF: f32 = 576.0;
const UPPER: f32 = 294.0;
const LOWER: f32 = 286.0;
/// The light of the lids reaches this far out.
const HALO: f32 = 46.0;
const IRIS: f32 = 262.0;
const RIM: f32 = 246.0;
const REST: f32 = 115.0;
/// Everything that turns with the iris stays inside this radius.
const DISC: f32 = 270.0;
/// How much light falls on the white, so that the iris stays in front.
const WHITE: f32 = 0.62;
/// Inner and outer radius, plates per ring and how far a ring turns with the iris.
const RINGS: [(f32, f32, usize, f32); 4] = [(287.0, 331.0, 16, 0.9), (337.0, 397.0, 18, -0.6), (403.0, 477.0, 20, 0.42), (483.0, 575.0, 22, -0.3)];

/// A plate that is open: its ring, its place in it, how far and which code runs behind it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hatch {
    pub ring: usize,
    pub index: i32,
    pub open: f32,
    pub seed: u32,
}

/// A wire from a panel to the lid, in design units around the centre of the eye.
#[derive(Debug, Clone, PartialEq)]
pub struct Wire {
    pub points: Vec<Pt>,
    pub color: Color,
    /// How strongly the eye looks along the wire, and how long already.
    pub active: f32,
    pub phase: f32,
    /// Where a quiet pulse towards the eye is, 0 to 1.
    pub pulse: Option<f32>,
}

#[derive(Debug, Default, Clone)]
pub struct Look {
    pub shift: Pt,
    pub turn: f32,
    pub pupil: f32,
    /// Seconds since the start, for everything that keeps moving.
    pub clock: f32,
    pub fibers: Vec<Fiber>,
    pub aim: Option<(Color, f32)>,
    pub hatches: Vec<Hatch>,
    pub wires: Vec<Wire>,
    pub code: Vec<(String, String, usize)>,
    pub typing: bool,
    pub scroll: f32,
    pub rain: Option<Rain>,
    pub options: Option<Options>,
    pub dilate: f32,
    /// How much larger the words are than the eye around them.
    pub enlarge: f32,
}

/// The edge of the lid above (`dir` -1) or below (1) the centre.
pub fn lid(x: f32, dir: f32) -> f32 {
    let far = (x.abs() / HALF).min(1.0);
    dir * if dir < 0.0 { UPPER } else { LOWER } * (1.0 - far * far).powf(1.18)
}

/// Turns of a ring of plates while the iris is turned by `turn` radians.
fn ring_turn(ring: usize, turn: f32) -> f32 {
    turn / TAU * 0.48 * RINGS[ring].3 + 0.013 * ring as f32
}

/// The plate of a ring that is at `place`, in turns from the top.
pub fn plate_at(ring: usize, place: f32, turn: f32) -> i32 {
    ((place - ring_turn(ring, turn)) * RINGS[ring].2 as f32 - 0.5).round() as i32
}

fn whole(x: f32) -> i32 {
    let cut = x as i32;
    if (cut as f32) > x { cut - 1 } else { cut }
}

fn part(x: f32) -> f32 {
    x - whole(x) as f32
}

/// What of the eye never changes at one size: the lids, their light and their shadow.
struct Shell {
    key: (u32, u32, u32, u32, u32),
    x: usize,
    y: usize,
    width: usize,
    /// Where the light of the lids begins and ends in a row, and where the eye is open.
    rows: Vec<(usize, usize)>,
    open: Vec<(usize, usize)>,
    /// Where nothing of the lids is seen, and where not even their shadow falls.
    wide: Vec<(usize, usize)>,
    bare: Vec<(usize, usize)>,
    pixels: Vec<[u16; 6]>,
    grain: Vec<i8>,
}

/// From here on the shadow of the lids is too weak to be seen.
const FULL: u16 = 65_270;
const OPEN: usize = 0;
const LIGHT: usize = 1;
const SEEN: usize = 2;
const SILK: usize = 3;
const WET: usize = 4;
const SHADE: usize = 5;

/// The longest part of a row where every pixel fits.
fn run(row: &[[u16; 6]], fits: fn(&[u16; 6]) -> bool) -> (usize, usize) {
    let (mut longest, mut start) = ((0, 0), 0);
    for (at, slot) in row.iter().enumerate() {
        if !fits(slot) {
            start = at + 1;
        } else if at + 1 - start > longest.1 - longest.0 {
            longest = (start, at + 1);
        }
    }
    longest
}

impl Shell {
    fn key(width: u32, height: u32, scale: f32, centre: Pt) -> (u32, u32, u32, u32, u32) {
        (width, height, scale.to_bits(), centre.0.to_bits(), centre.1.to_bits())
    }

    fn new(width: u32, height: u32, scale: f32, centre: Pt) -> Self {
        let x = (centre.0 - HALF * scale).floor().max(0.0) as usize;
        let y = (centre.1 - (UPPER + HALO) * scale).floor().max(0.0) as usize;
        let right = ((centre.0 + HALF * scale).ceil() as usize).min(width as usize).max(x);
        let bottom = ((centre.1 + (LOWER + HALO) * scale).ceil() as usize).min(height as usize).max(y);
        let wide = right - x;
        let columns: Vec<(f32, f32, f32, f32, f32, f32)> = (x..right)
            .map(|px| {
                let a = (px as f32 + 0.5 - centre.0) / scale;
                let lean = |dir: f32| {
                    let slope = (lid(a + 2.0, dir) - lid(a - 2.0, dir)) / 4.0;
                    1.0 / (1.0 + slope * slope).sqrt()
                };
                (a, lid(a, -1.0), lid(a, 1.0), lean(-1.0), lean(1.0), 1.0 - smooth((a.abs() - HALF * 0.62) / (HALF * 0.38)))
            })
            .collect();
        let pack = |value: f32| (value.clamp(0.0, 1.0) * 65535.0) as u16;
        let mut pixels = vec![[0u16; 6]; wide * (bottom - y)];
        let (mut rows, mut open) = (Vec::with_capacity(bottom - y), Vec::with_capacity(bottom - y));
        for (py, row) in (y..bottom).zip(pixels.chunks_mut(wide.max(1))) {
            let b = (py as f32 + 0.5 - centre.1) / scale;
            let (mut first, mut last) = (wide, 0);
            for (index, (slot, &(a, top, bottom, lean_top, lean_bottom, tip))) in row.iter_mut().zip(&columns).enumerate() {
                let (from_top, from_bottom) = ((b - top) * lean_top, (bottom - b) * lean_bottom);
                let inside = if a.abs() < HALF { from_top.min(from_bottom) } else { -60.0 };
                if inside < -HALO {
                    continue;
                }
                first = first.min(index);
                last = index + 1;
                let silk = |d: f32, gain: f32| gain * (0.56 * (-(d / 1.35).powi(2)).exp() + 0.17 * (-(d / 3.2).powi(2)).exp() + 0.085 / (1.0 + (d / 8.5).powi(2)) * smooth((HALO - d.abs()) / 30.0));
                let shade = 1.0 - 0.34 * (-from_top.max(0.0) / 20.0).exp() - 0.12 * (-from_bottom.max(0.0) / 12.0).exp();
                let depth = 1.0 - smooth(((a / HALF).hypot(b / 520.0) - 0.30) / 0.52);
                slot[OPEN] = pack(smooth((inside + 0.8) / 1.6));
                slot[LIGHT] = pack(0.27 * WHITE * (0.86 - 0.14 * a / HALF - 0.12 * (b / 290.0)) * shade * depth);
                slot[SEEN] = pack(smooth(inside / 7.0) * depth * lerp(WHITE, 1.0, 0.15));
                slot[SILK] = pack(tip * (silk(from_top, 1.0) + silk(from_bottom, 0.62)));
                slot[WET] = pack(0.11 * (-((from_bottom - 5.0) / 1.9).powi(2)).exp() * tip);
                slot[SHADE] = pack(shade);
            }
            rows.push((first.min(last), last));
            open.push(row.iter().position(|slot| slot[OPEN] > 0).map_or((0, 0), |start| (start, row.iter().rposition(|slot| slot[OPEN] > 0).map_or(start, |end| end + 1))));
        }
        let runs = |fits: fn(&[u16; 6]) -> bool| pixels.chunks(wide.max(1)).map(|row| run(row, fits)).collect();
        let (clear, bare) = (runs(|slot| slot[OPEN] == u16::MAX && slot[SILK] == 0), runs(|slot| slot[OPEN] == u16::MAX && slot[SILK] == 0 && slot[SHADE] > FULL));
        let grain = (0..wide * (bottom - y)).map(|at| ((part(52.982_918 * part(0.067_110_56 * (x + at % wide) as f32 + 0.005_837_15 * (y + at / wide) as f32)) - 0.5) * 0.9 * 128.0) as i8).collect();
        Shell { key: Self::key(width, height, scale, centre), x, y, width: wide, rows, open, wide: clear, bare, pixels, grain }
    }

    /// Closes the plates in these areas again.
    fn restore(&self, plates: &Pixmap, works: &mut Pixmap, areas: &[Area]) {
        for area in areas {
            let (from, to) = (area.0.saturating_sub(self.x).min(self.width), area.2.saturating_sub(self.x).min(self.width));
            for row in area.1.saturating_sub(self.y)..area.3.saturating_sub(self.y).min(self.rows.len()) {
                let line = (row * self.width + from) * 4..(row * self.width + to) * 4;
                works.data_mut()[line.clone()].copy_from_slice(&plates.data()[line]);
            }
        }
    }
}

thread_local! {
    static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) };
}

/// Red, green, blue and a spare lane, so that four values are worked out at once.
type Rgb = [f32; 4];

/// The page and ink of a palette with the steps between them.
struct Tones {
    steps: Vec<Rgb>,
    ink: Rgb,
    page: Rgb,
    glare: Rgb,
}

fn floats(color: Color) -> Rgb {
    match color {
        Color::Rgb(r, g, b) => [f32::from(r), f32::from(g), f32::from(b), 255.0],
        _ => [0.0, 0.0, 0.0, 255.0],
    }
}

#[inline(always)]
fn mingle(a: Rgb, b: Rgb, share: f32) -> Rgb {
    let mut out = a;
    for k in 0..4 {
        out[k] += (b[k] - a[k]) * share;
    }
    out
}

#[inline(always)]
fn load(pixel: &[u8]) -> Rgb {
    [f32::from(pixel[0]), f32::from(pixel[1]), f32::from(pixel[2]), f32::from(pixel[3])]
}

/// The whole number below a finite value, which must fit.
#[inline(always)]
fn cut(value: f32) -> i32 {
    debug_assert!(value.abs() < 1e9);
    unsafe { value.to_int_unchecked() }
}

#[inline(always)]
fn store(value: Rgb, more: f32) -> [u8; 4] {
    let [r, g, b, _] = value.map(|channel| cut(channel + more) as u8);
    [r, g, b, u8::MAX]
}

impl Tones {
    fn new(pal: &Palette) -> Self {
        let (page, ink) = (floats(pal.page), floats(pal.ink));
        let steps = (0..=512).map(|step| mingle(page, ink, step as f32 / 512.0)).collect();
        Tones { steps, ink, page, glare: if brightness(pal.page) < brightness(pal.ink) { ink } else { page } }
    }

    #[inline(always)]
    fn at(&self, light: f32) -> Rgb {
        self.steps[cut(light.clamp(0.0, 1.0) * 512.0) as usize]
    }
}

impl Hatch {
    /// Inner and outer radius of the open plate, its middle and half its width in turns.
    fn gap(&self, held: Held) -> Option<(f32, f32, f32, f32)> {
        let &(inner, outer, count, _) = RINGS.get(self.ring)?;
        Some((inner + 3.0, outer - 3.0, (self.index as f32 + 0.5) / count as f32 + ring_turn(self.ring, held.turn), 0.39 / count as f32))
    }

    fn area(&self, held: Held, scale: f32, centre: Pt) -> Option<Area> {
        let (low, high, middle, half) = self.gap(held)?;
        let (mut from, mut to) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        for point in [low, high].into_iter().flat_map(|radius| (0..=8).map(move |step| on_circle(held.shift, radius, middle + half * (step as f32 / 4.0 - 1.0)))) {
            (from, to) = ((from.0.min(point.0), from.1.min(point.1)), (to.0.max(point.0), to.1.max(point.1)));
        }
        Some(area(centre, scale, (from.0, from.1, to.0, to.1)))
    }
}

/// The eye without its wires, as it was painted last.
struct Ball {
    key: (u32, u32, u32, u32, u32),
    palette: Palette,
    look: Look,
    /// Where the plates were when they were painted, without and with the open ones.
    held: Held,
    plates: Pixmap,
    works: Pixmap,
    pixmap: Pixmap,
}

/// A glance and a turn of the iris.
#[derive(Clone, Copy)]
struct Held {
    shift: Pt,
    turn: f32,
}

impl Held {
    /// How many pixels the plates are away from where they belong now.
    fn off(&self, look: &Look, scale: f32) -> f32 {
        ((self.shift.0 - look.shift.0).hypot(self.shift.1 - look.shift.1) + (self.turn - look.turn).abs() * 143.0) * scale
    }
}

/// The plates are painted anew when they are this many pixels off.
const LOOSE: f32 = 0.25;

/// A part of the picture in pixels: left, top, right and bottom.
type Area = (usize, usize, usize, usize);

fn area(centre: Pt, scale: f32, corners: (f32, f32, f32, f32)) -> Area {
    let edge = |value: f32| value.max(0.0) as usize;
    (edge(centre.0 + corners.0 * scale - 2.0), edge(centre.1 + corners.1 * scale - 2.0), edge(centre.0 + corners.2 * scale + 3.0), edge(centre.1 + corners.3 * scale + 3.0))
}

thread_local! {
    static BALL: RefCell<Option<Ball>> = const { RefCell::new(None) };
}

impl Look {
    /// Whether the eye looks different from `old`, apart from its wires.
    fn differs(&self, old: &Look) -> bool {
        (self.clock, self.shift, self.turn, self.pupil, self.dilate, self.scroll, self.typing) != (old.clock, old.shift, old.turn, old.pupil, old.dilate, old.scroll, old.typing)
            || self.hatches != old.hatches
            || self.aim != old.aim
            || self.fibers != old.fibers
            || self.options != old.options
            || self.code != old.code
    }
}

pub fn paint(look: &Look, pal: &Palette, width: u32, height: u32, scale: f32, centre: Pt) -> Option<Pixmap> {
    if scale <= 0.0 || ![scale, centre.0, centre.1, look.shift.0, look.shift.1, look.turn, look.pupil, look.clock, look.dilate].iter().all(|value| value.is_finite()) {
        return None;
    }
    let origin = (-centre.0 / scale, -centre.1 / scale);
    let key = Shell::key(width, height, scale, centre);
    let pixmap = BALL.with_borrow_mut(|slot| {
        if slot.as_ref().is_none_or(|ball| ball.key != key || ball.palette != *pal || look.differs(&ball.look)) {
            let before = slot.take().filter(|ball| ball.key == key && ball.palette == *pal);
            *slot = Some(ball(before, look, pal, width, height, scale, centre)?);
        }
        slot.as_ref().and_then(|ball| copy(&ball.pixmap))
    })?;
    let mut canvas = Canvas { pixmap, pal, scale, origin };
    for wire in &look.wires {
        conduct(&mut canvas, wire, look.shift);
    }
    Some(canvas.pixmap)
}

/// Paints the eye over the one from before. While the plates rest, only the iris and the
/// open plates change.
#[allow(clippy::too_many_arguments)]
fn ball(before: Option<Ball>, look: &Look, pal: &Palette, width: u32, height: u32, scale: f32, centre: Pt) -> Option<Ball> {
    let key = Shell::key(width, height, scale, centre);
    let whole = before.is_none();
    let rests = before.as_ref().is_some_and(|ball| ball.held.off(look, scale) < LOOSE);
    let held = before.as_ref().filter(|_| rests).map_or(Held { shift: look.shift, turn: look.turn }, |ball| ball.held);
    let mut changed = vec![(0, 0, usize::MAX, usize::MAX)];
    let (mut pixmap, old) = match before {
        Some(ball) if rests => {
            changed = [ball.look.shift, look.shift].iter().map(|at| area(centre, scale, (at.0 - DISC, at.1 - DISC, at.0 + DISC, at.1 + DISC))).collect();
            changed.extend(ball.look.hatches.iter().chain(&look.hatches).filter_map(|hatch| hatch.area(held, scale, centre)));
            (ball.pixmap, Some((ball.plates, ball.works)))
        }
        Some(ball) => {
            spare(ball.plates);
            spare(ball.works);
            (ball.pixmap, None)
        }
        None => (Canvas::page(width, height, scale, (0.0, 0.0), pal)?.pixmap, None),
    };
    SHELL.with_borrow_mut(|slot| {
        if slot.as_ref().is_none_or(|shell| shell.key != key) {
            *slot = Some(Shell::new(width, height, scale, centre));
        }
        let shell = slot.as_ref()?;
        let (white, iris) = thread::scope(|scope| {
            let open = scope.spawn(|| {
                let (plates, mut works) = match old {
                    Some((plates, mut works)) => {
                        shell.restore(&plates, &mut works, &changed[2..]);
                        (plates, works)
                    }
                    None => {
                        let plates = white(held, pal, shell, scale, centre)?;
                        (copy(&plates)?, plates)
                    }
                };
                if let Some(rain) = &look.rain {
                    let mut canvas = Canvas { pixmap: works, pal, scale, origin: ((shell.x as f32 - centre.0) / scale, (shell.y as f32 - centre.1) / scale) };
                    for hatch in &look.hatches {
                        behind(&mut canvas, hatch, rain, held, centre, (shell.x as f32, shell.y as f32));
                    }
                    works = canvas.pixmap;
                }
                Some((plates, works))
            });
            let iris = disc(look, pal, scale, centre);
            (open.join().ok().flatten(), iris)
        });
        let (plates, works) = white?;
        let iris = iris?;
        compose(&mut pixmap, shell, whole, &changed, &works, &iris, look, &Tones::new(pal), scale, centre);
        spare(iris.pixmap);
        Some(Ball { key, palette: *pal, look: look.clone(), held, plates, works, pixmap })
    })
}

/// A layer of the picture and where its first pixel lies.
struct Layer {
    pixmap: Pixmap,
    x: i32,
    y: i32,
}

fn layer<'a>(x: i32, y: i32, width: u32, height: u32, scale: f32, centre: Pt, pal: &'a Palette) -> Option<Canvas<'a>> {
    Canvas::new(width, height, scale, ((x as f32 - centre.0) / scale, (y as f32 - centre.1) / scale), pal)
}

/// How the light falls on the ball of the eye, from its middle to its edge.
fn roundness() -> &'static [(f32, f32)] {
    static ROUND: OnceLock<Vec<(f32, f32)>> = OnceLock::new();
    ROUND.get_or_init(|| {
        (0..=1024)
            .map(|step| {
                let round = (1.0 - step as f32 / 1024.0).max(0.0).sqrt();
                (round.powf(1.35), 1.12 * round.powf(0.8))
            })
            .collect()
    })
}

/// Direction, half the angle, radius, thickness and strength of the glints on the iris.
const GLINTS: [(f32, f32, f32, f32, f32); 3] = [(-2.28, 0.20, 160.0, 13.0, 0.60), (-1.93, 0.035, 160.0, 11.0, 0.28), (0.86, 0.30, 196.0, 5.0, 0.12)];

const UNIT: f32 = 1.0 / 65535.0;

/// One picture of the eye while its layers are laid over each other.
struct Mix<'a> {
    shell: &'a Shell,
    tones: &'a Tones,
    gear: &'a [[u8; 4]],
    lens: &'a [[u8; 4]],
    lens_size: (i32, i32),
    corner: (i32, i32),
    shift: Pt,
    round: &'a [(f32, f32)],
    /// For every column its distance from the centre, and its squares on the iris and on the ball.
    columns: Vec<(f32, f32, f32)>,
    /// The share of a value of 255.
    shares: [f32; 256],
    /// The directions of the glints, and the square of the cosine beyond which none is seen.
    sectors: [(f32, f32, f32); 3],
}

/// The light on two neighbours in the white, which are lit alike.
struct Lit {
    near: usize,
    rgb: Rgb,
    clear: f32,
}

/// A row of the eye: its number, its place in the picture and its distance from the centre.
#[derive(Clone, Copy)]
struct Row {
    row: usize,
    y: usize,
    b: f32,
    across: f32,
}

impl Mix<'_> {
    /// Whether a glint of the iris may be here.
    fn shines(u: f32, v: f32) -> bool {
        let far = u * u + v * v;
        (v < 0.0 && u < 40.0 && far > 142.0 * 142.0 && far < 178.0 * 178.0) || (v > 0.0 && u > 0.0 && far > 189.0 * 189.0 && far < 203.0 * 203.0)
    }

    #[inline(always)]
    fn light(&self, still: &[u16; 6], square: f32, across: f32, limbus: f32) -> (Rgb, f32) {
        let (lit, clear) = self.round[cut((square + across).min(1.0) * 1024.0) as usize];
        (self.tones.at(lit * f32::from(still[LIGHT]) * UNIT * limbus + f32::from(still[WET]) * UNIT), clear)
    }

    /// Any pixel, with everything that may be there.
    fn pixel(&self, Row { row, y, b, across }: Row, column: usize, base: &mut Lit) -> [u8; 4] {
        let (shell, tones, (dx, dy)) = (self.shell, self.tones, self.shift);
        let spot = row * shell.width + column;
        let still = &shell.pixels[spot];
        let (a, square, ball) = self.columns[column];
        let (px, py) = ((shell.x + column) as i32 - self.corner.0, y as i32 - self.corner.1);
        let within = px >= 0 && py >= 0 && px < self.lens_size.0 && py < self.lens_size.1;
        if still[OPEN] == u16::MAX && still[SILK] == 0 && within {
            let lens = self.lens[(py * self.lens_size.0 + px) as usize];
            if lens[3] == u8::MAX && !Self::shines(a - dx * 0.62, b - dy * 0.5) {
                if still[SHADE] > FULL {
                    return lens;
                }
                return store(mingle(tones.page, load(&lens), f32::from(still[SHADE]) * UNIT), f32::from(shell.grain[spot]) / 128.0 + 0.5);
            }
        }
        let open = f32::from(still[OPEN]) * UNIT;
        let mut rgb = tones.page;
        if still[OPEN] > 0 {
            let v = b - dy;
            let far = square + v * v;
            if far > 244.0 * 244.0 {
                let near = spot & !1;
                if base.near != near || far < 246.0 * 246.0 {
                    let limbus = if far < 282.0 * 282.0 { 0.10 + 0.90 * smooth((far.sqrt() - 252.0) / 30.0) } else { 1.0 };
                    let (rgb, clear) = self.light(still, ball, across, limbus);
                    *base = Lit { near, rgb, clear };
                }
                rgb = self.plate(&self.gear[spot], still, base);
            }
            if far < DISC * DISC && within {
                let lens = self.lens[(py * self.lens_size.0 + px) as usize];
                let alpha = self.shares[usize::from(lens[3])];
                if alpha > 0.0 {
                    let shade = f32::from(still[SHADE]) * UNIT;
                    let flesh = load(&lens);
                    for k in 0..4 {
                        rgb[k] = rgb[k] * (1.0 - alpha) + flesh[k] * shade + tones.page[k] * alpha * (1.0 - shade);
                    }
                }
                let (u, v) = (a - dx * 0.62, b - dy * 0.5);
                if Self::shines(u, v) {
                    rgb = self.glint(rgb, u, v);
                }
            }
        }
        let silk = f32::from(still[SILK]) * UNIT;
        let grain = if still[OPEN] > 0 { f32::from(shell.grain[spot]) / 128.0 } else { 0.0 };
        store(mingle(mingle(tones.page, rgb, open), tones.ink, silk), grain + 0.5)
    }

    /// The iris where it hides everything behind it.
    fn flesh(&self, row: Row, columns: std::ops::Range<usize>, bare: (usize, usize), line: &mut [[u8; 4]], base: &mut Lit) {
        let (shell, page, (dx, dy)) = (self.shell, self.tones.page, self.shift);
        let start = row.row * shell.width;
        let at = ((row.y as i32 - self.corner.1) * self.lens_size.0 + (shell.x + columns.start) as i32 - self.corner.0) as usize;
        let v = row.b - dy * 0.5;
        for (column, lens) in columns.zip(&self.lens[at..]) {
            let u = self.columns[column].0 - dx * 0.62;
            if lens[3] < u8::MAX {
                line[column] = self.pixel(row, column, base);
                continue;
            }
            let shines = Self::shines(u, v);
            if !shines && (bare.0..bare.1).contains(&column) {
                line[column] = *lens;
                continue;
            }
            let shade = f32::from(shell.pixels[start + column][SHADE]) * UNIT;
            let grain = f32::from(shell.grain[start + column]) / 128.0 + 0.5;
            let flesh = load(lens);
            line[column] = if shines {
                let rgb = self.glint(std::array::from_fn(|k| flesh[k] * shade + page[k] * (1.0 - shade)), u, v);
                store(std::array::from_fn(|k| page[k] + (rgb[k] - page[k])), grain)
            } else {
                store(mingle(page, flesh, shade), grain)
            };
        }
    }

    fn glint(&self, mut rgb: Rgb, u: f32, v: f32) -> Rgb {
        let square = u * u + v * v;
        if self.sectors.iter().all(|(x, y, near)| { let along = u * x + v * y; along <= 0.0 || along * along < near * square }) {
            return rgb;
        }
        let (far, around) = (u.hypot(v), v.atan2(u));
        for (at, reach, radius, thick, power) in GLINTS {
            let beside = ((far - radius).abs() / thick - 0.30) / 0.95;
            if beside >= 1.0 {
                continue;
            }
            let glint = power * (1.0 - smooth(beside)) * (1.0 - smooth(((around - at).abs() - reach) * radius / 17.0 + 0.5));
            rgb = mingle(rgb, self.tones.glare, glint);
        }
        rgb
    }

    /// The plates over the light of the white.
    #[inline(always)]
    fn plate(&self, gear: &[u8; 4], still: &[u16; 6], base: &Lit) -> Rgb {
        let mut rgb = base.rgb;
        if gear[3] > 0 {
            let cut = self.shares[usize::from(gear[3])];
            let seen = (base.clear * f32::from(still[SHADE]) * UNIT).min(1.0) * f32::from(still[SEEN]) * UNIT;
            let plate = load(gear);
            for k in 0..4 {
                rgb[k] = rgb[k] * (1.0 - cut * seen) + plate[k] * seen;
            }
        }
        rgb
    }

    /// The white beside the iris; `LIDS` where the lids and their light are over it.
    fn white<const LIDS: bool>(&self, Row { row, b, across, .. }: Row, columns: std::ops::Range<usize>, line: &mut [[u8; 4]], base: &mut Lit) {
        let (shell, page, ink) = (self.shell, self.tones.page, self.tones.ink);
        let v = b - self.shift.1;
        let start = row * shell.width;
        let part = start + columns.start..start + columns.end;
        let under = shell.pixels[part.clone()].iter().zip(&shell.grain[part.clone()]).zip(&self.gear[part.clone()]);
        for (((slot, ((still, grain), gear)), (_, square, ball)), spot) in line[columns.clone()].iter_mut().zip(under).zip(&self.columns[columns]).zip(part) {
            if base.near != spot & !1 {
                let far = square + v * v;
                let limbus = if far < 282.0 * 282.0 { 0.10 + 0.90 * smooth((far.sqrt() - 252.0) / 30.0) } else { 1.0 };
                let (rgb, clear) = self.light(still, *ball, across, limbus);
                *base = Lit { near: spot & !1, rgb, clear };
            }
            let rgb = self.plate(gear, still, base);
            let rgb = if LIDS {
                mingle(mingle(page, rgb, f32::from(still[OPEN]) * UNIT), ink, f32::from(still[SILK]) * UNIT)
            } else {
                std::array::from_fn(|k| page[k] + (rgb[k] - page[k]))
            };
            *slot = store(rgb, f32::from(*grain) / 128.0 + 0.5);
        }
    }

    /// The columns where the iris may be seen, and where nothing but the iris is.
    fn iris(&self, y: usize, b: f32, scale: f32, centre: f32) -> ((usize, usize), (usize, usize)) {
        let v = b - self.shift.1;
        let columns = |radius: f32, more: f32| {
            let half = (radius * radius - v * v).max(0.0).sqrt() * scale + more;
            let middle = centre + self.shift.0 * scale - self.shell.x as f32;
            ((middle - half).max(0.0) as usize, ((middle + half).max(0.0) as usize).min(self.shell.width))
        };
        let py = y as i32 - self.corner.1;
        let seen = columns(DISC, 2.0);
        if v.abs() >= RIM - 1.0 || py < 0 || py >= self.lens_size.1 {
            return (if v.abs() > DISC + 2.0 { (seen.0, seen.0) } else { seen }, (seen.0, seen.0));
        }
        let (from, to) = columns(RIM, -2.0);
        (seen, if from < to { (from, to) } else { (seen.0, seen.0) })
    }
}

/// The columns of a row that changed, and whether the light starts anew there. The first two
/// areas are the iris before and now, so of the first one only what the second one leaves over
/// is painted.
fn strips(shell: &Shell, changed: &[Area], row: usize, from: usize, to: usize) -> impl Iterator<Item = (usize, usize, bool)> {
    let y = shell.y + row;
    let strip = move |area: &Area| if (area.1..area.3).contains(&y) { (from.max(area.0.saturating_sub(shell.x)), to.min(area.2.saturating_sub(shell.x)), false) } else { (0, 0, false) };
    let (first, mut second) = (strip(&changed[0]), changed.get(1).map_or((0, 0, false), strip));
    let (mut left, mut right) = (first, (0, 0, false));
    if second.0 < second.1 {
        left.1 = first.1.min(second.0);
        right = (first.0.max(second.1 - (row * shell.width + second.1) % 2), first.1, false);
        second.2 = first.1 > second.0 + 1;
    }
    [left, right, second].into_iter().chain(changed.iter().skip(2).map(strip)).filter(|strip| strip.0 < strip.1)
}

#[allow(clippy::too_many_arguments)]
fn compose(target: &mut Pixmap, shell: &Shell, whole: bool, changed: &[Area], works: &Pixmap, iris: &Layer, look: &Look, tones: &Tones, scale: f32, centre: Pt) {
    let stride = target.width() as usize;
    let dx = look.shift.0;
    let mix = Mix {
        shell,
        tones,
        gear: works.data().as_chunks().0,
        lens: iris.pixmap.data().as_chunks().0,
        lens_size: (iris.pixmap.width() as i32, iris.pixmap.height() as i32),
        corner: (iris.x, iris.y),
        shift: look.shift,
        round: roundness(),
        columns: (0..shell.width)
            .map(|column| {
                let a = ((shell.x + column) as f32 + 0.5 - centre.0) / scale;
                let (u, ball) = (a - dx, (a - dx * 0.35) / (HALF * 1.02));
                (a, u * u, ball * ball)
            })
            .collect(),
        shares: std::array::from_fn(|value| value as f32 / 255.0),
        sectors: GLINTS.map(|(at, reach, radius, _, _)| (at.cos(), at.sin(), (reach + 8.5 / radius + 0.02).cos().powi(2))),
    };
    let draw = |first: usize, lines: &mut [u8]| {
        let mut base = Lit { near: usize::MAX, rgb: tones.page, clear: 0.0 };
        for (offset, line) in lines.as_chunks_mut::<4>().0.chunks_mut(stride).enumerate() {
            let row = first + offset;
            let y = shell.y + row;
            let b = (y as f32 + 0.5 - centre.1) / scale;
            let place = Row { row, y, b, across: (b / 430.0).powi(2) };
            let line = &mut line[shell.x..shell.x + shell.width];
            let (from, to) = if whole { shell.rows[row] } else { shell.open[row] };
            let (seen, only) = mix.iris(y, b, scale, centre.0);
            let (open, wide, bare) = (shell.open[row], shell.wide[row], shell.bare[row]);
            for (mut column, to, anew) in strips(shell, changed, row, from, to) {
                if anew {
                    base.near = usize::MAX;
                }
                while column < to {
                    if (open.0..open.1).contains(&column) && !(seen.0..seen.1).contains(&column) {
                        let end = to.min(open.1).min(if column < seen.0 { seen.0 } else { usize::MAX });
                        if (wide.0..wide.1).contains(&column) {
                            let end = end.min(wide.1);
                            mix.white::<false>(place, column..end, line, &mut base);
                            column = end;
                        } else {
                            let end = if column < wide.0 { end.min(wide.0) } else { end };
                            mix.white::<true>(place, column..end, line, &mut base);
                            column = end;
                        }
                        continue;
                    }
                    if (only.0.max(wide.0)..only.1.min(wide.1)).contains(&column) {
                        let end = to.min(only.1).min(wide.1);
                        mix.flesh(place, column..end, bare, line, &mut base);
                        column = end;
                        continue;
                    }
                    line[column] = mix.pixel(place, column, &mut base);
                    column += 1;
                }
            }
        }
    };
    let rows = shell.rows.len();
    let share = rows.div_ceil(threads()).max(1);
    let area = &mut target.data_mut()[shell.y * stride * 4..(shell.y + rows) * stride * 4];
    thread::scope(|scope| {
        for (index, lines) in area.chunks_mut(share * stride * 4).enumerate() {
            let draw = &draw;
            scope.spawn(move || draw(index * share, lines));
        }
    });
}

fn threads() -> usize {
    static COUNT: OnceLock<usize> = OnceLock::new();
    *COUNT.get_or_init(|| thread::available_parallelism().map_or(1, usize::from).clamp(1, 4))
}

/// The rings of plates around the iris, each turning against the next.
fn white(held: Held, pal: &Palette, shell: &Shell, scale: f32, centre: Pt) -> Option<Pixmap> {
    const STEPS: usize = 8;
    const SHADES: [f32; 5] = [0.085, 0.03, 0.06, 0.015, 0.05];
    let mut canvas = layer(shell.x as i32, shell.y as i32, shell.width as u32, shell.rows.len() as u32, scale, centre, pal)?;
    let ic = held.shift;
    let shown = |point: &Pt| point.0.abs() < HALF && point.1 > lid(point.0, -1.0) - 2.0 && point.1 < lid(point.0, 1.0) + 2.0 && (point.0 / HALF).hypot(point.1 / 520.0) < 0.80;
    canvas.ring(ic, 272.0, gray(pal, 0.46), 1.3);
    let ticks: Vec<[Pt; 2]> = (0..72)
        .map(|i| i as f32 / 72.0 + held.turn / TAU * 0.48 * 0.9)
        .map(|at| [on_circle(ic, 276.0, at), on_circle(ic, 282.0, at)])
        .filter(|tick| shown(&tick[0]))
        .collect();
    canvas.lines(ticks.iter().map(|tick| &tick[..]), gray(pal, 0.36), 1.6);
    let mut plates: [Vec<Vec<Pt>>; 5] = Default::default();
    let (mut rims, mut notches, mut rivets) = (Vec::new(), Vec::new(), Vec::new());
    for (ring, (inner, outer, count, _)) in RINGS.into_iter().enumerate() {
        let shift = ring_turn(ring, held.turn);
        let gap = 3.0 / inner / TAU;
        let cut = (outer - inner) * 0.30;
        let slant = cut / outer / TAU;
        for i in 0..count {
            let (from, to) = (i as f32 / count as f32 + shift + gap, (i as f32 + 1.0) / count as f32 + shift - gap);
            let along = |start: f32, end: f32, radius: f32| (0..=STEPS).map(move |step| on_circle(ic, radius, lerp(start, end, step as f32 / STEPS as f32)));
            let rim: Vec<Pt> = along(from, to - slant, outer).collect();
            let mut plate: Vec<Pt> = along(from, to, inner).collect();
            if !plate.iter().chain(&rim).any(shown) {
                continue;
            }
            plate.push(on_circle(ic, outer - cut, to));
            plate.extend(rim.iter().rev());
            plate.push(plate[0]);
            plates[(i * 3 + ring * 2) % 5].push(plate);
            rims.push(rim);
            match (i + ring) % 3 {
                0 => {
                    let middle = 0.5 * (inner + outer);
                    notches.extend((0..5).map(|notch| lerp(from, to, 0.24 + 0.085 * notch as f32)).map(|at| [on_circle(ic, middle - 6.0, at), on_circle(ic, middle + 6.0, at)]));
                }
                1 => rivets.push(on_circle(ic, inner + 9.0, lerp(from, to, 0.12))),
                _ => {}
            }
        }
    }
    for (plates, shade) in plates.iter().zip(SHADES) {
        canvas.solids(plates.iter().map(Vec::as_slice), pal.ink, shade);
    }
    canvas.lines(plates.iter().flatten().map(Vec::as_slice), gray(pal, 0.30), 1.1);
    canvas.lines(rims.iter().map(Vec::as_slice), gray(pal, 0.48), 1.3);
    canvas.lines(notches.iter().map(|notch| &notch[..]), gray(pal, 0.40), 1.5);
    for rivet in rivets {
        canvas.ring(rivet, 2.6, gray(pal, 0.44), 1.1);
    }
    Some(canvas.pixmap)
}

/// An open plate: its halves slide apart, and code from the feed runs behind it.
fn behind(canvas: &mut Canvas, hatch: &Hatch, rain: &Rain, held: Held, centre: Pt, origin: Pt) {
    let (pal, scale, ic) = (canvas.pal, canvas.scale, held.shift);
    let Some((low, high, middle, half)) = hatch.gap(held) else { return };
    let half = half * hatch.open;
    let Some(atlas) = sized_atlas(13.0 * scale) else { return };
    if rain.text.is_empty() || hatch.open < 0.02 {
        return;
    }
    let side = |radius: f32, start: f32, end: f32| (0..=8).map(move |step| on_circle(ic, radius, middle + lerp(start, end, step as f32 / 8.0)));
    let gap: Vec<Pt> = side(low, -half, half).chain(side(high, half, -half)).collect();
    canvas.solid(&gap, pal.page, 1.0);
    let clip = |x: f32, y: f32| {
        let (u, v) = ((x + origin.0 - centre.0) / scale - ic.0, (y + origin.1 - centre.1) / scale - ic.1);
        let far = u.hypot(v);
        let off = (u.atan2(-v) / TAU - middle + 0.5).rem_euclid(1.0) - 0.5;
        smooth(((half - off.abs()) * TAU * far).min(far - low).min(high - far) / 5.0)
    };
    let ends = |pick: fn(&Pt) -> f32| gap.iter().map(pick).fold((f32::MAX, f32::MIN), |found, value| (found.0.min(value), found.1.max(value)));
    let ((x0, x1), (y0, y1)) = (ends(|point| point.0), ends(|point| point.1));
    let area = ((x0 - canvas.origin.0) * scale, (y0 - canvas.origin.1) * scale, (x1 - canvas.origin.0) * scale, (y1 - canvas.origin.1) * scale);
    matrix(&mut canvas.pixmap, atlas, area, scale, rain, hatch.seed, 9.0, pal.ink, 1.0, &clip);
    for edge in [middle - half, middle + half] {
        canvas.line(on_circle(ic, low, edge), on_circle(ic, high, edge), gray(pal, 0.50), 1.0, 1.4);
    }
}

fn haze(x: f32, y: f32) -> f32 {
    let (i, j) = (whole(x), whole(y));
    let (s, t) = (smooth(x - i as f32), smooth(y - j as f32));
    let key = i.wrapping_mul(1523).wrapping_add(j.wrapping_mul(3121)) as u32;
    let at = |offset: u32| noise(key.wrapping_add(offset));
    lerp(lerp(at(0), at(1523), s), lerp(at(3121), at(4644), s), t) - 0.5
}

fn cloud(x: f32, y: f32) -> f32 {
    let (mut a, mut b, mut sum, mut weight) = (x, y, 0.0, 1.0);
    for _ in 0..6 {
        sum += haze(a, b) * weight;
        (a, b) = (a * 1.72 - b * 1.09 + 13.0, a * 1.09 + b * 1.72 + 8.0);
        weight *= 0.56;
    }
    sum
}

const TISSUE: usize = 640;

/// The tissue of the iris: folds, light and mist, once for every eye.
fn tissue() -> &'static [Rgb] {
    static FIELD: OnceLock<Vec<Rgb>> = OnceLock::new();
    FIELD.get_or_init(|| {
        (0..TISSUE * TISSUE)
            .map(|index| {
                let (a, b) = ((index % TISSUE) as f32 - 320.0, (index / TISSUE) as f32 - 320.0);
                let far = a.hypot(b);
                if !(65.0..310.0).contains(&far) {
                    return [0.0; 4];
                }
                let fold = cloud(a / far * 3.1 + 0.7 * far / IRIS, b / far * 3.1 - 0.7 * far / IRIS);
                let light = cloud(a / 55.0 + fold * 1.28, b / 55.0 + fold * 0.94);
                let mist = cloud(a / 15.0 + light * 1.5, b / 15.0 + light * 1.23);
                [23.0 * fold + 17.0 * light + 4.0 * mist, 0.5 * fold + 0.4 * light, 0.088 * light + 0.055 * mist, 0.0]
            })
            .collect()
    })
}

/// The iris with its rim, the updates on it and the pupil.
fn disc(look: &Look, pal: &Palette, scale: f32, centre: Pt) -> Option<Layer> {
    let ic = (centre.0 + look.shift.0 * scale, centre.1 + look.shift.1 * scale);
    let (x, y) = ((ic.0 - DISC * scale).floor() as i32, (ic.1 - DISC * scale).floor() as i32);
    let size = (2.0 * DISC * scale).ceil() as u32 + 2;
    let mut canvas = layer(x, y, size, size, scale, centre, pal)?;
    let open = look.dilate.clamp(0.0, 1.0);
    let pupil = REST + IRIS * 0.10 * open + look.pupil;
    let (hole, _, _) = pupil_inks(pal);
    lens(&mut canvas.pixmap, (ic.0 - x as f32, ic.1 - y as f32), scale, pupil, look, &Tones::new(pal), floats(mix(hole, pal.options, f64::from(open))));

    let spot = look.shift;
    for fiber in &look.fibers {
        let at = (fiber.angle + look.turn) / TAU + 0.25;
        let (color, span, radius) = match fiber.risk {
            0 => (pal.alert, 0.015, 3.8),
            1 => (pal.warn, 0.009, 3.0),
            _ => (pal.ink2, 0.003, 1.7),
        };
        let node = on_circle(spot, 209.0, at);
        let trace: Vec<Pt> = (0..=18).map(|step| on_circle(spot, 209.0, at + span * (step as f32 / 9.0 - 1.0))).collect();
        canvas.poly(&trace, color, 0.82, 1.6);
        for halo in 1..=6 {
            canvas.dot(node, radius * halo as f32, color, 0.14 / halo as f32);
        }
        canvas.dot(node, radius, color, 1.0);
    }
    canvas.ring(spot, pupil + 3.0, gray(pal, 0.88), 1.86);
    canvas.ring(spot, pupil + 9.0, gray(pal, 0.50), 0.98);
    canvas.ring(spot, 209.0, gray(pal, 0.22), 1.0);
    canvas.ring(spot, 247.0, gray(pal, 0.46), 1.2);
    let turned = look.turn / TAU * 0.48;
    for (long, strength, end) in [(true, 0.78, 258.0), (false, 0.36, 253.0)] {
        let ticks: Vec<[Pt; 2]> = (0..120).filter(|i| (i % 10 == 0) == long).map(|i| i as f32 / 120.0 + turned * 0.16).map(|at| [on_circle(spot, 250.0, at), on_circle(spot, end, at)]).collect();
        canvas.lines(ticks.iter().map(|tick| &tick[..]), gray(pal, strength), 1.12);
    }
    for (from, length) in [(0.01, 0.07), (0.115, 0.032), (0.17, 0.126), (0.36, 0.09), (0.47, 0.05), (0.611, 0.113), (0.76, 0.04), (0.82, 0.144)] {
        canvas.arc(spot, 239.0, from + turned, from + turned + length, gray(pal, 0.59), 1.45);
    }
    if let Some((color, strength)) = look.aim.filter(|(_, strength)| *strength > 0.03) {
        let aim = look.shift.1.atan2(look.shift.0) / TAU + 0.25;
        canvas.arc(spot, 263.0, aim - 0.048, aim + 0.048, blend(pal.rule, color, strength), 2.4);
    }
    words(&mut canvas.pixmap, (ic.0 - x as f32, ic.1 - y as f32), scale, pupil, look, pal);
    Some(Layer { pixmap: canvas.pixmap, x, y })
}

thread_local! {
    static SAMPLES: Cell<Vec<Rgb>> = const { Cell::new(Vec::new()) };
}

/// So finely the light that only depends on the distance is worked out.
const RAYS: f32 = 8.0;

/// The tissue around the pupil, flowing slowly, and the light from the pupil's edge.
fn lens(pixmap: &mut Pixmap, ic: Pt, scale: f32, pupil: f32, look: &Look, tones: &Tones, hole: Rgb) {
    let field = tissue();
    let cycle = look.clock / 13.0;
    let (sin, cos) = (look.turn + 0.121 * wave(2.0 * cycle + 0.075) + 0.042 * wave(4.0 * cycle + 0.25)).sin_cos();
    let (sx, cx) = (TAU * 3.0 * cycle).sin_cos();
    let (sy, cy) = (TAU * 2.0 * cycle).sin_cos();
    let (sh, ch) = (TAU * 4.0 * cycle).sin_cos();
    let breath = 0.173 * (1.0 + 0.12 * wave(cycle * 2.0));
    let size = pixmap.width() as usize;
    let current = |a: f32, b: f32| -> [f32; 5] {
        let far = a.hypot(b).max(40.0);
        let (ax, by) = (a / far, b / far);
        let (x2, y2) = (ax * ax - by * by, 2.0 * ax * by);
        let tide = x2 * cx + y2 * sx;
        let swell = (ax * x2 - by * y2) * cy + (by * x2 + ax * y2) * sy;
        let eddy = ax * sh + by * ch;
        let d = (far - 163.0) / 52.0;
        let twist = (0.061 * tide + 0.038 * eddy - 0.092 * d * sy) / (1.0 + 0.48 * d * d);
        let shrink = 1.0 - 0.5 * twist * twist;
        let drawn = 4.3 * swell + 3.1 * eddy + 0.56 * look.pupil;
        let reach = 1.0 - drawn / far;
        let (tx, ty) = ((cos * shrink - sin * twist) * reach, (sin * shrink + cos * twist) * reach);
        let limb = (-0.4 * ax - 0.92 * by).max(0.0);
        [320.0 + a * tx + b * ty, 320.0 + b * tx - a * ty, 0.54 - 0.19 * ax - 0.32 * by + 0.16 * ax * by + 0.20 * tide - 0.14 * swell, drawn, limb * limb * limb]
    };
    let mesh = ((8.0 * scale) as usize).max(4);
    let knots = size / mesh + 2;
    let flow: Vec<[f32; 5]> = (0..knots * knots).map(|at| current(((at % knots * mesh) as f32 + 0.5 - ic.0) / scale, ((at / knots * mesh) as f32 + 0.5 - ic.1) / scale)).collect();
    let rays: Vec<(f32, f32)> = (0..=((RIM + 16.0) * RAYS) as usize)
        .map(|at| {
            let far = (at as f32 + 0.5) / RAYS;
            let (near, out) = ((far - pupil - 16.0) / 13.0, (far - IRIS) / 17.0);
            (0.031 + 0.085 / (1.0 + near * near), 0.43 * (out * 6.0).exp() + 0.16 * out.exp() + 0.045 * (out * 0.25).exp())
        })
        .collect();
    let flesh = |[u, v, light, drawn, limb]: [f32; 5], far: f32| -> Rgb {
        let (u, v) = (u.clamp(0.0, 638.0), v.clamp(0.0, 638.0));
        let (i, j) = (cut(u) as usize, cut(v) as usize);
        let (fu, fv) = (u - i as f32, v - j as f32);
        let at = j * TISSUE + i;
        let (over, under) = (&field[at..at + 2], &field[at + TISSUE..at + TISSUE + 2]);
        let [fold, tint, mist, _] = mingle(mingle(over[0], over[1], fu), mingle(under[0], under[1], fu), fv);
        let light = (light + 0.44 * tint).clamp(0.13, 1.12);
        let shell = far - drawn - 163.0 + fold;
        let ring = 1.0 / (1.0 + (shell / 15.0) * (shell / 15.0));
        let crest = 1.0 / (1.0 + (shell / 2.5) * (shell / 2.5));
        let (glow, sheen) = rays[cut(far * RAYS) as usize];
        tones.at((limb * sheen + glow + light * (0.058 + mist + 0.28 * ring + 0.17 * crest)).max(0.02))
    };
    let step = if scale >= 1.2 { 2 } else { 1 };
    let grid = size.div_ceil(step) + 1;
    let mut samples = SAMPLES.take();
    samples.resize(grid * grid, [0.0; 4]);
    let share = grid.div_ceil(threads()).max(1);
    let reach = (pupil - 4.0, RIM + 14.0);
    let sample = |first: usize, lines: &mut [Rgb]| {
        for (offset, line) in lines.chunks_mut(grid).enumerate() {
            let y = (first + offset) * step;
            let b = (y as f32 + 0.5 - ic.1) / scale;
            let (row, down) = ((y / mesh).min(knots - 2) * knots, (y % mesh) as f32 / mesh as f32);
            let bent: Vec<[f32; 5]> = (row..row + knots).map(|at| std::array::from_fn(|k| lerp(flow[at][k], flow[at + knots][k], down))).collect();
            for (x, slot) in line.iter_mut().enumerate() {
                let x = x * step;
                let a = (x as f32 + 0.5 - ic.0) / scale;
                let far = a * a + b * b;
                if far > reach.0 * reach.0 && far < reach.1 * reach.1 {
                    let (at, right) = ((x / mesh).min(knots - 2), (x % mesh) as f32 / mesh as f32);
                    let (left, next) = (&bent[at], &bent[at + 1]);
                    *slot = flesh(std::array::from_fn(|k| lerp(left[k], next[k], right)), far.sqrt());
                }
            }
        }
    };
    thread::scope(|scope| {
        for (index, lines) in samples.chunks_mut(share * grid).enumerate() {
            let sample = &sample;
            scope.spawn(move || sample(index * share, lines));
        }
    });
    let dark = (pupil - 17.0).max(0.0).powi(2);
    let plain = ((pupil + 28.5).powi(2), RIM * RIM);
    let still = [(hole[0] + 0.5) as u8, (hole[1] + 0.5) as u8, (hole[2] + 0.5) as u8, 255];
    let squares: Vec<f32> = (0..size).map(|x| ((x as f32 + 0.5 - ic.0) / scale).powi(2)).collect();
    let middle = (ic.0.max(0.0) as usize).min(size);
    let between = |samples: &[Rgb], at: usize, right: f32, down: f32| {
        mingle(mingle(samples[at], samples[at + 1], right), mingle(samples[at + grid], samples[at + grid + 1], right), down)
    };
    let draw = |first: usize, lines: &mut [u8]| {
        for (offset, line) in lines.chunks_mut(size * 4).enumerate() {
            let y = first + offset;
            let b = (y as f32 + 0.5 - ic.1) / scale;
            let line = line.as_chunks_mut::<4>().0;
            let within = |limit: f32| (squares[..middle].partition_point(|a| a + b * b >= limit), middle + squares[middle..].partition_point(|a| a + b * b < limit));
            let (row, down) = (y / step * grid, (y % step) as f32 / step as f32);
            let edge = |x: usize| {
                let far = (squares[x] + b * b).sqrt();
                let edge = ((far - pupil) * scale + 0.5).clamp(0.0, 1.0);
                let glow = breath * (1.0 - (far - pupil - 6.0).abs() / 22.0).max(0.0);
                let mut rgb = hole;
                if edge > 0.0 {
                    rgb = mingle(rgb, between(&samples, row + x / step, (x % step) as f32 / step as f32, down), edge);
                }
                let alpha = 1.0 - smooth((far - RIM) / 10.0);
                let lit = mingle(rgb, tones.ink, glow);
                let mut pixel = store(lit.map(|channel| channel * alpha), 0.5);
                pixel[3] = (alpha * 255.0 + 0.5) as u8;
                pixel
            };
            let flesh = |line: &mut [[u8; 4]], (from, to): (usize, usize)| {
                if step == 1 {
                    for (slot, sample) in line[from..to].iter_mut().zip(&samples[row + from..]) {
                        *slot = store(*sample, 0.5);
                    }
                    return;
                }
                let (over, under) = (&samples[row..row + grid], &samples[row + grid..row + 2 * grid]);
                let at = |x: usize| if down > 0.0 { mingle(over[x], under[x], down) } else { over[x] };
                for (x, slot) in (from..to).zip(&mut line[from..to]) {
                    *slot = store(if x % 2 == 0 { at(x / 2) } else if down > 0.0 { between(&samples, row + x / 2, 0.5, down) } else { mingle(over[x / 2], over[x / 2 + 1], 0.5) }, 0.5);
                }
            };
            let outer = within((RIM + 10.0) * (RIM + 10.0));
            let rim = within(plain.1);
            let inner = within(plain.0);
            let dark = within(dark);
            for x in (outer.0..rim.0.min(outer.1)).chain(rim.1.max(outer.0)..outer.1) {
                line[x] = edge(x);
            }
            if inner.0 < inner.1 {
                flesh(line, (rim.0, inner.0));
                flesh(line, (inner.1, rim.1));
                for x in (inner.0..dark.0.min(inner.1)).chain(dark.1.max(inner.0)..inner.1) {
                    line[x] = edge(x);
                }
                if dark.0 < dark.1 {
                    line[dark.0..dark.1].fill(still);
                }
            } else if rim.0 < rim.1 {
                flesh(line, rim);
            }
        }
    };
    let share = size.div_ceil(threads()).max(1);
    thread::scope(|scope| {
        for (index, lines) in pixmap.data_mut().chunks_mut(share * size * 4).enumerate() {
            let draw = &draw;
            scope.spawn(move || draw(index * share, lines));
        }
    });
    SAMPLES.set(samples);
}

/// The largest letters with which a line of the options stays inside the pupil.
fn option_atlas(line: &OptionLine, radius: f32, scale: f32, unit: f32) -> Option<&'static Atlas> {
    let off = (line.y * radius).abs() + 0.35 * line.size * unit;
    let wide = 2.0 * (radius * radius - off * off).max(0.0).sqrt() - 18.0 * scale;
    fitting_atlas(line.size * unit, wide / line.text.chars().count().max(1) as f32)
}

#[allow(clippy::too_many_arguments)]
fn option_words(pixmap: &mut Pixmap, ic: Pt, radius: f32, scale: f32, unit: f32, show: f32, options: &Options, pal: &Palette, clip: &dyn Fn(f32, f32) -> f32) {
    for line in option_lines(options) {
        let Some(atlas) = option_atlas(&line, radius, scale, unit) else { continue };
        let (wide, high) = (atlas.advance as f32, atlas.height as f32);
        let x = (ic.0 - line.text.chars().count() as f32 * wide / 2.0).round();
        let y = (ic.1 + line.y * radius).round();
        let half = (high * 0.62).round();
        let bar = line.chosen.as_ref().and_then(|(chosen, mark)| {
            let (pad, top, bottom) = match mark {
                Mark::Under => (0.0, y + half, y + half + (1.6 * unit).round().max(1.0)),
                Mark::Filled => ((wide * 0.6).round(), y - half, y + half),
            };
            Rect::from_ltrb(x + chosen.start as f32 * wide - pad, top, x + chosen.end as f32 * wide + pad, bottom)
        });
        if let Some(bar) = bar {
            let mut paint = Paint::default();
            paint.set_color(sk(pal.page, show));
            pixmap.fill_rect(bar, &paint, Transform::identity(), None);
        }
        let filled = |at: usize| line.chosen.as_ref().is_some_and(|(chosen, mark)| *mark == Mark::Filled && chosen.contains(&at));
        let chars: Glyphs = line.text.chars().enumerate().map(|(at, ch)| (ch, sk(if filled(at) { pal.options } else { pal.page }, show))).collect();
        type_line(pixmap, atlas, x, y + atlas.ascent as f32 - high * 0.5, &chars, clip);
    }
}

/// The open pupil with the options, for a window without the eye; `open` is how far it is, 0 to 1.
pub fn pupil(canvas: &mut Canvas, centre: Pt, radius: f32, open: f32, options: &Options) {
    let (pal, scale) = (canvas.pal, canvas.scale);
    let wide = radius * open;
    canvas.dot(centre, wide + 14.0 * open, pal.page, 1.0);
    canvas.ring(centre, wide + 9.0 * open, gray(pal, 0.50), 0.98);
    canvas.ring(centre, wide + 3.0 * open, gray(pal, 0.88), 1.86);
    canvas.dot(centre, wide, pal.options, 1.0);
    let ic = ((centre.0 - canvas.origin.0) * scale, (centre.1 - canvas.origin.1) * scale);
    let clip = |x: f32, y: f32| ((wide * scale - 2.0 * scale - (x - ic.0).hypot(y - ic.1)) / (5.0 * scale)).clamp(0.0, 1.0);
    let show = (open * 2.0 - 1.0).clamp(0.0, 1.0);
    if show > 0.0 {
        option_words(&mut canvas.pixmap, ic, radius * scale, scale, scale, show, options, pal, &clip);
    }
}

/// What the pupil shows: the log of the scan, the running code or the options.
fn words(pixmap: &mut Pixmap, ic: Pt, scale: f32, pupil: f32, look: &Look, pal: &Palette) {
    let Some(atlas) = sized_atlas(11.4 * scale * (1.0 + look.enlarge)) else { return };
    let open = look.dilate.clamp(0.0, 1.0);
    let (hide, show) = ((1.0 - open * 2.0).clamp(0.0, 1.0), (open * 2.0 - 1.0).clamp(0.0, 1.0));
    let radius = pupil * scale;
    let clip = |x: f32, y: f32| ((radius - 2.0 * scale - (x - ic.0).hypot(y - ic.1)) / (5.0 * scale)).clamp(0.0, 1.0);
    if let Some(rain) = look.rain.as_ref().filter(|rain| rain.pupil * hide > 0.0 && !rain.text.is_empty())
        && let Some(atlas) = sized_atlas(13.0 * scale)
    {
        let color = if brightness(pal.page) < brightness(pal.ink) { rain.tint.map_or(pal.ink, |(color, strength)| mix(pal.ink, color, f64::from(strength))) } else { pal.page };
        let area = (ic.0 - radius, ic.1 - radius, ic.0 + radius, ic.1 + radius);
        matrix(pixmap, atlas, area, scale, rain, 7, 14.0, color, 0.9 * rain.pupil * hide, &clip);
    }
    if let Some(options) = look.options.as_ref().filter(|_| show > 0.0) {
        option_words(pixmap, ic, radius, scale, scale * (1.0 + look.enlarge), show, options, pal, &clip);
    }
    let calm = (1.0 - look.rain.as_ref().map_or(0.0, |rain| rain.pupil)) * hide;
    if calm > 0.0 {
        log(pixmap, atlas, ic, scale, look, calm, pal, &clip);
    }
}

/// Code from the feed falling in columns: behind the plates, and in the pupil while the feed is quiet.
#[allow(clippy::too_many_arguments)]
fn matrix(pixmap: &mut Pixmap, atlas: &Atlas, area: (f32, f32, f32, f32), scale: f32, rain: &Rain, seed: u32, stretch: f32, color: Color, strength: f32, clip: &dyn Fn(f32, f32) -> f32) {
    let (wide, tall) = (atlas.advance as f32 + (3.0 * scale).round(), (13.0 * scale).round().max(6.0));
    let (columns, rows) = (((area.2 - area.0) / wide).ceil() as u32 + 1, ((area.3 - area.1) / tall).ceil() as u32 + 1);
    for column in 0..columns {
        let key = seed.wrapping_mul(131).wrapping_add(column).wrapping_mul(17);
        let speed = 0.75 + 0.6 * noise(key.wrapping_add(5));
        let period = (stretch * (1.0 + 0.5 * noise(key.wrapping_add(7)))).floor();
        let phase = noise(key.wrapping_add(11)) * period;
        for row in 0..rows {
            let passed = rain.clock * speed + phase - row as f32;
            let drop = (passed / period).floor();
            let age = passed - drop * period;
            let fade = 1.0 - age / (period * 0.85);
            if fade <= 0.0 {
                continue;
            }
            let source = if (drop * period - phase) / speed < rain.switch && !rain.before.is_empty() { &rain.before } else { &rain.text };
            let from = key.wrapping_mul(7919) ^ (drop as i32 as u32).wrapping_mul(104_729);
            let ch = source[(from as usize % source.len() + row as usize) % source.len()];
            let tone = if age < 1.0 { 1.0 } else { 0.72 * fade };
            type_line(pixmap, atlas, area.0 + column as f32 * wide, area.1 + (row as f32 + 1.0) * tall, &[(ch, sk(color, tone * strength))], clip);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn log(pixmap: &mut Pixmap, atlas: &Atlas, ic: Pt, scale: f32, look: &Look, calm: f32, pal: &Palette, clip: &dyn Fn(f32, f32) -> f32) {
    let (_, head_tone, tail_tone) = pupil_inks(pal);
    let rest = REST * scale;
    let (line_height, advance) = (atlas.height as f32 - 1.0, atlas.advance as f32);
    let mut rows: Vec<(f32, usize)> = Vec::new();
    let mut baseline = ic.1 + rest * 0.56;
    while baseline - atlas.ascent as f32 > ic.1 - rest + 3.0 * scale {
        let middle = baseline - atlas.ascent as f32 / 2.0;
        let chord = (rest * rest - (middle - ic.1).powi(2)).max(0.0).sqrt();
        let room = ((2.0 * chord - 18.0 * scale) / advance).floor().max(0.0) as usize;
        if room >= 3 {
            rows.push((baseline, room));
        }
        baseline -= line_height;
    }
    let count = look.code.len();
    let mut placed: Vec<(usize, usize, Glyphs)> = Vec::new();
    let (mut slot, mut newest) = (0usize, 1usize);
    for (index, (head, tail, shown)) in look.code.iter().rev().enumerate() {
        if slot >= rows.len() {
            break;
        }
        let fade = if index == 0 { 1.0 } else { (0.82 - 0.12 * index as f32).max(0.26) } * calm;
        let mut chars: Glyphs = head.chars().map(|ch| (ch, sk(head_tone, fade))).collect();
        let split = (!tail.is_empty()).then_some(chars.len());
        if !tail.is_empty() {
            chars.extend("  ".chars().chain(tail.chars()).map(|ch| (ch, sk(tail_tone, fade))));
        }
        if chars.len() > 34 {
            let tone = chars[33].1;
            chars.truncate(33);
            chars.push(('…', tone));
        }
        let visible = (*shown).min(chars.len());
        for item in chars.iter_mut().skip(visible) {
            item.1 = SkColor::TRANSPARENT;
        }
        let cursor = (index == 0 && look.typing).then_some(visible);
        let gaps = breaks(&chars, split);
        let top = if index == 0 { 4 } else { 2 };
        let fitted = (1..=rows.len() - slot).find_map(|used| {
            let rooms: Vec<usize> = (slot..slot + used).rev().map(|k| rows[k].1).collect();
            (0..=top).find_map(|level| {
                let (spans, complete) = wrap(&chars, &rooms, &gaps, level);
                (complete || (level == 4 && slot + used == rows.len() && count > 0)).then_some((used, spans))
            })
        });
        let Some((used, spans)) = fitted else { break };
        for (k, (start, end)) in (slot..slot + used).rev().zip(spans.iter().copied()) {
            let mut line: Glyphs = chars[start..end].to_vec();
            match cursor {
                Some(at) if (start..end).contains(&at) => line[at - start] = ('▌', sk(tail_tone, calm)),
                Some(at) if at == chars.len() && end == chars.len() => line.push(('▌', sk(tail_tone, calm))),
                _ => {}
            }
            placed.push((k, end - start, line));
        }
        if slot == 0 {
            newest = used;
        }
        slot += used;
    }
    let shift = look.scroll.clamp(0.0, 1.0) * newest as f32 * line_height;
    for (row, span, line) in &placed {
        type_line(pixmap, atlas, (ic.0 - *span as f32 * advance / 2.0).round(), rows[*row].0 + shift, line, clip);
    }
}

fn length(points: &[Pt]) -> f32 {
    points.windows(2).map(|pair| (pair[1].0 - pair[0].0).hypot(pair[1].1 - pair[0].1)).sum()
}

fn along(points: &[Pt], mut distance: f32) -> Pt {
    if distance <= 0.0 {
        return points[0];
    }
    for pair in points.windows(2) {
        let step = (pair[1].0 - pair[0].0).hypot(pair[1].1 - pair[0].1);
        if distance <= step && step > 0.0 {
            let share = distance / step;
            return (lerp(pair[0].0, pair[1].0, share), lerp(pair[0].1, pair[1].1, share));
        }
        distance -= step;
    }
    points[points.len() - 1]
}

/// Corners cut at 45 degrees, `cut` long.
pub fn chamfer(points: &[Pt], cut: f32) -> Vec<Pt> {
    let mut out = Vec::with_capacity(points.len() * 2);
    for (index, corner) in points.iter().enumerate() {
        if index == 0 || index + 1 == points.len() {
            out.push(*corner);
            continue;
        }
        let (before, after) = (points[index - 1], points[index + 1]);
        let (back, on) = ((before.0 - corner.0, before.1 - corner.1), (after.0 - corner.0, after.1 - corner.1));
        let (first, second) = (back.0.hypot(back.1), on.0.hypot(on.1));
        let cut = cut.min(first * 0.42).min(second * 0.42);
        if cut > 1.5 {
            out.push((corner.0 + back.0 / first * cut, corner.1 + back.1 / first * cut));
            out.push((corner.0 + on.0 / second * cut, corner.1 + on.1 / second * cut));
        } else {
            out.push(*corner);
        }
    }
    out
}

/// The light of the lid gathers where a wire melts into it.
fn bloom(canvas: &mut Canvas, x: f32, dir: f32, span: f32, color: Color, strength: f32) {
    const STEPS: usize = 28;
    let at = |step: usize| {
        let x = x + (step as f32 / STEPS as f32 * 2.0 - 1.0) * span;
        (x, lid(x.clamp(2.0 - HALF, HALF - 2.0), dir))
    };
    for step in 0..STEPS {
        let share = ((step as f32 + 0.5) / STEPS as f32 * PI).sin().powf(1.65) * strength;
        if share > 0.015 {
            for (alpha, width) in [(0.24, 9.5), (0.52, 3.6), (0.88, 1.45)] {
                canvas.line(at(step), at(step + 1), color, share * alpha, width);
            }
        }
    }
}

/// How far a wire goes before it melts into the lid.
fn stem(total: f32) -> f32 {
    (total - 34.0).max(total * 0.42)
}

/// A quiet wire in a picture of one size, once drawn and then laid over the picture.
struct Quiet {
    points: Vec<Pt>,
    palette: Palette,
    scale: f32,
    origin: Pt,
    size: (u32, u32),
    pixels: Vec<(u32, [u8; 4])>,
}

thread_local! {
    static QUIET: RefCell<Vec<Quiet>> = const { RefCell::new(Vec::new()) };
}

/// Lays the quiet wire over the picture.
fn rest(canvas: &mut Canvas, wire: &Wire) {
    let size = (canvas.pixmap.width(), canvas.pixmap.height());
    QUIET.with_borrow_mut(|kept| {
        let known = kept.iter().position(|quiet| quiet.size == size && quiet.scale == canvas.scale && quiet.origin == canvas.origin && quiet.points == wire.points && quiet.palette == *canvas.pal);
        let at = known.unwrap_or_else(|| {
            if kept.len() >= 96 {
                kept.clear();
            }
            kept.push(Quiet { points: wire.points.clone(), palette: *canvas.pal, scale: canvas.scale, origin: canvas.origin, size, pixels: alone(canvas, wire).unwrap_or_default() });
            kept.len() - 1
        });
        let data = canvas.pixmap.data_mut().as_chunks_mut::<4>().0;
        for (place, over) in &kept[at].pixels {
            let under = &mut data[*place as usize];
            let left = 255 - u32::from(over[3]);
            for (under, over) in under.iter_mut().zip(over) {
                *under = over.saturating_add(((u32::from(*under) * left + 127) / 255) as u8);
            }
        }
    });
}

/// The pixels of a quiet wire on nothing.
fn alone(canvas: &Canvas, wire: &Wire) -> Option<Vec<(u32, [u8; 4])>> {
    let (wide, high) = (canvas.pixmap.width(), canvas.pixmap.height());
    let (mut from, mut to) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
    for point in &wire.points {
        (from, to) = ((from.0.min(point.0), from.1.min(point.1)), (to.0.max(point.0), to.1.max(point.1)));
    }
    let edge = |value: f32, origin: f32, most: u32| ((value - origin) * canvas.scale).clamp(0.0, most as f32) as u32;
    let (x, y) = (edge(from.0 - 40.0, canvas.origin.0, wide), edge(from.1 - 40.0, canvas.origin.1, high));
    let (right, bottom) = (edge(to.0 + 42.0, canvas.origin.0, wide), edge(to.1 + 42.0, canvas.origin.1, high));
    if right <= x || bottom <= y {
        return None;
    }
    let origin = (canvas.origin.0 + x as f32 / canvas.scale, canvas.origin.1 + y as f32 / canvas.scale);
    let mut own = Canvas::new(right - x, bottom - y, canvas.scale, origin, canvas.pal)?;
    string(&mut own, wire, (0.0, 0.0));
    let across = right - x;
    Some(own.pixmap.data().as_chunks::<4>().0.iter().enumerate().filter(|(_, pixel)| pixel[3] > 0).map(|(at, pixel)| ((y + at as u32 / across) * wide + x + at as u32 % across, *pixel)).collect())
}

pub fn conduct(canvas: &mut Canvas, wire: &Wire, iris: Pt) {
    let total = length(&wire.points);
    if wire.points.len() < 2 || total < 2.0 {
        return;
    }
    if wire.active < 0.02 {
        rest(canvas, wire);
    } else {
        string(canvas, wire, iris);
    }
    pulse(canvas, wire);
}

/// Draws the wire itself and what runs along it while the eye looks there.
fn string(canvas: &mut Canvas, wire: &Wire, iris: Pt) {
    let pal = canvas.pal;
    let (points, active) = (&wire.points, wire.active);
    let total = length(points);
    let base = blend(pal.rule, pal.faint, 0.30);
    let color = if active > 0.02 { blend(base, wire.color, active * 0.68) } else { base };
    let width = 1.65 + active * 0.68;
    let (start, dock) = (points[0], points[points.len() - 1]);
    let dir = if dock.1 < 0.0 { -1.0 } else { 1.0 };

    let stem = stem(total);
    let mut line = vec![start];
    let mut passed = 0.0;
    for pair in points.windows(2) {
        let step = (pair[1].0 - pair[0].0).hypot(pair[1].1 - pair[0].1);
        if passed + step >= stem {
            break;
        }
        passed += step;
        line.push(pair[1]);
    }
    let anchor = along(points, stem);
    line.push(anchor);
    let (glow, haze) = if active > 0.05 { (wire.color, 0.09 + active * 0.14) } else { (pal.ink2, 0.09) };
    canvas.poly(&line, glow, haze, 4.2 + active * 1.4);
    canvas.poly(&line, color, 1.0, width);
    canvas.dot(start, 2.7 + active * 1.1, if active > 0.05 { blend(pal.faint, wire.color, active) } else { pal.faint }, 1.0);
    for step in 0..16 {
        let (near, far) = (step as f32 / 16.0, (step + 1) as f32 / 16.0);
        let middle = 0.5 * (near + far);
        let point = |share: f32| (lerp(anchor.0, dock.0, share), lerp(anchor.1, dock.1, share));
        canvas.line(point(near), point(far), glow, (0.10 + 0.16 * (middle * PI).sin()) * (1.0 + active * 1.4), lerp(4.2, 10.5, middle));
        let core = 1.0 - smooth((middle - 0.18) / 0.82);
        if core > 0.02 {
            canvas.line(point(near), point(far), color, core, width * (0.45 + 0.55 * core));
        }
    }
    bloom(canvas, dock.0, dir, 26.0, glow, 0.34 + active * 0.45);

    if active > 0.04 {
        sightline(canvas, wire, iris, dock, dir);
    }
    if active > 0.02 {
        packets(canvas, wire, total, stem, color);
    }
}

/// The quiet pulse of a wire on its way to the eye.
fn pulse(canvas: &mut Canvas, wire: &Wire) {
    let (pal, points, active) = (canvas.pal, &wire.points, wire.active);
    let base = blend(pal.rule, pal.faint, 0.30);
    let total = length(points);
    let stem = stem(total);
    if let Some(at) = wire.pulse.filter(|at| active < 0.2 && (0.0..1.0).contains(at)) {
        let head = total * (0.65 * at + 0.35 * smooth(at));
        let fade = smooth(at / 0.12) * (1.0 - smooth((at - 0.84) / 0.16)) * 0.55;
        for step in 0..18 {
            let (back, front) = (head - (1.0 - step as f32 / 18.0) * 48.0, head - (1.0 - (step + 1) as f32 / 18.0) * 48.0);
            if front > 0.0 && back < stem + 10.0 {
                let share = (step + 1) as f32 / 18.0;
                canvas.line(along(points, back), along(points, front.min(stem + 10.0)), blend(base, pal.ink, share * share * fade), 1.0, 2.0);
            }
        }
        if head < stem + 6.0 {
            canvas.dot(along(points, head), 2.3 * fade, pal.ink, 1.0);
        }
    }
}

/// The thread of light from the rim of the iris to the wire it looks along.
fn sightline(canvas: &mut Canvas, wire: &Wire, iris: Pt, dock: Pt, dir: f32) {
    let (dx, dy) = (dock.0 - iris.0, dock.1 - iris.1);
    let far = dx.hypot(dy).max(1.0);
    if far <= 263.0 {
        return;
    }
    let rim = (iris.0 + dx / far * 263.0, iris.1 + dy / far * 263.0);
    bloom(canvas, dock.0, dir, 48.0, wire.color, wire.active * 0.92);
    for step in 0..18 {
        let (near, far) = (step as f32 / 18.0, (step + 1) as f32 / 18.0);
        let middle = 0.5 * (near + far);
        let ends = smooth(middle / 0.16) * smooth((1.0 - middle) / 0.18);
        let point = |share: f32| (lerp(rim.0, dock.0, share), lerp(rim.1, dock.1, share));
        canvas.line(point(near), point(far), wire.color, (0.14 + 0.16 * ends) * wire.active, 5.6);
        canvas.line(point(near), point(far), wire.color, (0.35 + 0.58 * ends) * wire.active, 1.45);
    }
}

fn packets(canvas: &mut Canvas, wire: &Wire, total: f32, stem: f32, base: Color) {
    let (pal, points, active) = (canvas.pal, &wire.points, wire.active);
    for burst in 0..3 {
        let at = (wire.phase * 1.924 - burst as f32 * 0.36).clamp(0.0, 1.0);
        if at <= 0.0 || at >= 1.0 {
            continue;
        }
        let head = total * (1.0 - (0.65 * at + 0.35 * smooth(at)));
        let fade = smooth(at / 0.12) * (1.0 - smooth((at - 0.88) / 0.12)) * (0.45 + 0.55 * active);
        for part in 0..4 {
            let distance = head + part as f32 * 13.5;
            if distance <= 2.0 || distance >= stem + 8.0 {
                continue;
            }
            let (here, next) = (along(points, distance), along(points, distance - 3.0));
            let (dx, dy) = (next.0 - here.0, next.1 - here.1);
            let step = dx.hypot(dy).max(0.001);
            let (dx, dy) = (dx / step * 4.4, dy / step * 4.4);
            let emerge = smooth((stem + 8.0 - distance) / 14.0);
            canvas.line((here.0 - dx, here.1 - dy), (here.0 + dx, here.1 + dy), blend(base, wire.color, (1.0 - part as f32 * 0.22) * fade * emerge), 1.0, 3.1);
            if part == 0 {
                canvas.glow_dot(here, 3.2 * fade * emerge, wire.color);
            }
        }
    }
    canvas.ring(points[0], 4.2 + 9.0 * active, blend(pal.page, wire.color, active * 0.7), 1.35);
    canvas.glow_dot(points[0], 2.6 + 1.8 * active, wire.color);
}

impl Look {
    pub fn fingerprint(&self, hasher: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        format!("{self:?}").hash(hasher);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn wires() -> Vec<Wire> {
        let up = |x: f32, lane: f32, rel: f32, lean: f32| {
            let dock = (rel, lid(rel, -1.0));
            chamfer(&[(x, -403.0), (x, lane), (rel + lean, lane), (rel + lean, dock.1 - lean.abs()), dock], 14.0)
        };
        [(-1112.5, -369.0, -296.0, -34.0), (-667.5, -380.0, -178.0, -18.0), (667.5, -380.0, 178.0, 18.0), (1112.5, -369.0, 296.0, 34.0)].into_iter().map(|(x, lane, rel, lean)| Wire { points: up(x, lane, rel, lean), color: Palette::labra().alert, active: 0.0, phase: 0.0, pulse: Some(0.4) }).collect()
    }

    #[test]
    fn the_eye_follows_every_moment_and_leaves_the_wires_to_themselves() {
        let still = Look { clock: 4.0, ..Default::default() };
        assert!(!Look { wires: wires(), ..still.clone() }.differs(&still));
        for moved in [Look { clock: 4.033, ..still.clone() }, Look { shift: (0.2, 0.0), ..still.clone() }, Look { dilate: 0.2, ..still.clone() }, Look { code: vec![("df /".into(), String::new(), 2)], ..still.clone() }] {
            assert!(moved.differs(&still));
        }
    }

    #[test]
    fn the_options_stay_inside_the_pupil() {
        let options = |theme: &str, filter: &str, at_rate| Options { theme: theme.into(), filter: filter.into(), position: 12, matches: 51, at_rate, rate: 60, battery: true };
        for (scale, eye) in [(1.05, 1.0), (1.05, 0.55), (0.8, 0.7), (1.6, 1.0)] {
            let (radius, unit) = ((REST + IRIS * 0.10) * scale * eye, scale);
            for options in [options("labra", "", false), options("catppuccin-latte", "catppuccin-latte", false), options("a-theme-with-a-very-long-name", "a-filter-that-is-far-too-long", false), options("labra", "", true)] {
                let mut below = f32::MIN;
                for line in option_lines(&options) {
                    let atlas = option_atlas(&line, radius, scale * eye, unit).unwrap();
                    let (half, high) = (line.text.chars().count() as f32 * atlas.advance as f32 / 2.0, atlas.ascent as f32 * 0.4);
                    let y = line.y * radius;
                    assert!(half.hypot(y.abs() + high) < radius, "{} leaves the pupil at {scale} {eye}", line.text);
                    assert!(y - high > below, "{} touches the line above at {scale} {eye}", line.text);
                    below = y + if line.chosen.is_some() { atlas.height as f32 * 0.62 + 1.6 * unit } else { high };
                }
            }
        }
    }

    #[test]
    fn a_drifting_eye_looks_like_one_painted_at_once() {
        let look = |step: usize| Look {
            shift: (20.0 + step as f32 * 0.09, 4.0),
            turn: 0.12,
            clock: 4.0 + step as f32 / 60.0,
            hatches: vec![Hatch { ring: step / 6, index: 11, open: 1.0 - (step % 6) as f32 / 6.0, seed: 3 }],
            wires: wires(),
            rain: Some(Rain { clock: 1.0, level: 1.0, text: std::sync::Arc::new("pacman".chars().collect()), before: Default::default(), feed: 1, previous: 0, switch: 1.0, tint: None, pupil: 1.0 }),
            ..Default::default()
        };
        let sheet = |look: &Look| paint(look, &Palette::labra(), 800, 440, 0.6, (400.0, 220.0)).unwrap();
        for step in 0..12 {
            let drifted = sheet(&look(step));
            let fresh = thread::scope(|scope| scope.spawn(|| sheet(&look(step))).join().unwrap());
            let off = drifted.data().iter().zip(fresh.data()).filter(|(a, b)| a.abs_diff(**b) > 24).count();
            assert!(off < 200, "{off} values are off after {step} steps");
        }
    }

    #[test]
    fn eye_sheet() {
        let Some(dir) = std::env::var_os("RUMB_EYE") else { return };
        let pal = Palette::labra();
        let look = Look {
            shift: (74.0, 12.0),
            turn: 0.12,
            pupil: 1.0,
            clock: 4.8,
            fibers: (0..14).map(|k| Fiber { angle: k as f32 / 14.0 * TAU, risk: (k / 3).min(2) as u8 }).collect(),
            aim: Some((pal.teal, 1.0)),
            hatches: vec![Hatch { ring: 0, index: 11, open: 1.0, seed: 3 }, Hatch { ring: 1, index: 13, open: 0.6, seed: 9 }],
            wires: wires(),
            code: vec![("› df /".into(), "183 GiB available".into(), 40), ("kernel".into(), "nvme0: I/O 41 QID 3 timeout".into(), 60)],
            rain: Some(Rain { clock: 3.0, level: 0.3, text: std::sync::Arc::new("hyprland 0.55.2 crash_total:42 ".chars().collect()), before: Default::default(), feed: 0, previous: 0, switch: 0.0, tint: None, pupil: 0.0 }),
            ..Default::default()
        };
        let (mut costs, mut picture) = (Vec::new(), None);
        for _ in 0..40 {
            let started = Instant::now();
            picture = paint(&look, &pal, 1576, 792, 1.0, (788.0, 403.0));
            costs.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        costs.sort_by(f64::total_cmp);
        eprintln!("eye median {:.1} ms, first {:.1} ms", costs[20], costs[39]);
        picture.unwrap().save_png(std::path::Path::new(&dir).join("eye.png")).unwrap();
    }
}
