//! The drawing surface of the dashboard pictures. Everything is given in the
//! units of the design, where a cell is 10 by 20, and scaled to real pixels.

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::sync::Mutex;

use ratatui::style::Color;
use tiny_skia::{FillRule, IntSize, Paint, PathBuilder, Pixmap, Transform};

use crate::ink::{Glyphs, Pen, sized_atlas, sk, type_line};
use crate::palette::{Palette, mix};

pub type Pt = (f32, f32);

pub fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub fn lerp(a: f32, b: f32, x: f32) -> f32 {
    a + (b - a) * x
}

pub fn wave(turns: f32) -> f32 {
    (TAU * turns).sin()
}

/// The point at `turn` full turns clockwise from the top of a circle.
pub fn on_circle(centre: Pt, radius: f32, turn: f32) -> Pt {
    let (sin, cos) = (turn * TAU).sin_cos();
    (centre.0 + sin * radius, centre.1 - cos * radius)
}

pub fn blend(a: Color, b: Color, share: f32) -> Color {
    mix(a, b, f64::from(share.clamp(0.0, 1.0)))
}

/// Neutral ink of the given strength on the page.
pub fn gray(pal: &Palette, strength: f32) -> Color {
    blend(pal.page, pal.ink, strength)
}

/// The memory of the last large pictures, for the next ones of the same size.
static SPARE: Mutex<VecDeque<Vec<u8>>> = Mutex::new(VecDeque::new());
const SPARES: usize = 6;

fn memory(length: usize) -> Option<Vec<u8>> {
    let mut spare = SPARE.lock().ok()?;
    let at = spare.iter().position(|data| data.len() == length)?;
    spare.remove(at)
}

/// An empty picture.
fn sheet(width: u32, height: u32) -> Option<Pixmap> {
    let Some(mut data) = memory(width as usize * height as usize * 4) else { return Pixmap::new(width, height) };
    data.fill(0);
    Pixmap::from_vec(data, IntSize::from_wh(width, height)?)
}

/// The same picture once more.
pub fn copy(pixmap: &Pixmap) -> Option<Pixmap> {
    let Some(mut data) = memory(pixmap.data().len()) else { return Some(pixmap.clone()) };
    data.copy_from_slice(pixmap.data());
    Pixmap::from_vec(data, IntSize::from_wh(pixmap.width(), pixmap.height())?)
}

/// Keeps the memory of a picture that nobody needs any more.
pub fn spare(pixmap: Pixmap) {
    if let Ok(mut spare) = SPARE.lock() {
        if spare.len() >= SPARES {
            spare.pop_front();
        }
        spare.push_back(pixmap.take());
    }
}

pub struct Canvas<'a> {
    pub pixmap: Pixmap,
    pub pal: &'a Palette,
    pub scale: f32,
    pub origin: Pt,
}

impl<'a> Canvas<'a> {
    pub fn new(width: u32, height: u32, scale: f32, origin: Pt, pal: &'a Palette) -> Option<Self> {
        Some(Canvas { pixmap: sheet(width, height)?, pal, scale, origin })
    }

    /// A canvas filled with the page, so that it needs no transparency.
    pub fn page(width: u32, height: u32, scale: f32, origin: Pt, pal: &'a Palette) -> Option<Self> {
        let mut canvas = Self::new(width, height, scale, origin, pal)?;
        canvas.pixmap.fill(sk(pal.page, 1.0));
        Some(canvas)
    }

    /// Draws with the corner of a panel as the origin.
    pub fn at_corner(&mut self, corner: Pt, draw: impl FnOnce(&mut Self)) {
        let kept = self.origin;
        self.origin = (kept.0 - corner.0, kept.1 - corner.1);
        draw(self);
        self.origin = kept;
    }

    /// How wide one character of this size is.
    pub fn advance(&self, size: f32) -> f32 {
        sized_atlas(size * self.scale - 0.01).map_or(size * 0.6, |atlas| atlas.advance as f32 / self.scale)
    }

    fn pen(&mut self) -> Pen<'_> {
        Pen { pixmap: &mut self.pixmap, unit: self.scale, mask: None }
    }

    fn at(&self, point: Pt) -> Pt {
        ((point.0 - self.origin.0) * self.scale, (point.1 - self.origin.1) * self.scale)
    }

    pub fn line(&mut self, from: Pt, to: Pt, color: Color, alpha: f32, width: f32) {
        let (from, to) = (self.at(from), self.at(to));
        self.pen().line(from, to, sk(color, alpha), width);
    }

    pub fn poly(&mut self, points: &[Pt], color: Color, alpha: f32, width: f32) {
        let points: Vec<Pt> = points.iter().map(|point| self.at(*point)).collect();
        self.pen().polyline(&points, sk(color, alpha), width);
    }

    pub fn curve(&mut self, steps: usize, point: impl Fn(f32) -> Pt, color: Color, width: f32) {
        let points: Vec<Pt> = (0..=steps).map(|i| point(i as f32 / steps as f32)).collect();
        self.poly(&points, color, 1.0, width);
    }

    /// Many lines of one color in one go.
    pub fn lines<'p>(&mut self, lines: impl IntoIterator<Item = &'p [Pt]>, color: Color, width: f32) {
        let builder = self.trail(lines, false);
        self.pen().stroke(builder, sk(color, 1.0), width, None);
    }

    fn trail<'p>(&self, lines: impl IntoIterator<Item = &'p [Pt]>, closed: bool) -> PathBuilder {
        let mut builder = PathBuilder::new();
        for line in lines {
            for (index, point) in line.iter().enumerate() {
                let (x, y) = self.at(*point);
                if index == 0 {
                    builder.move_to(x, y);
                } else {
                    builder.line_to(x, y);
                }
            }
            if closed {
                builder.close();
            }
        }
        builder
    }

    pub fn solid(&mut self, points: &[Pt], color: Color, alpha: f32) {
        self.solids([points], color, alpha);
    }

    /// Many shapes of one color in one go; they must not overlap.
    pub fn solids<'p>(&mut self, shapes: impl IntoIterator<Item = &'p [Pt]>, color: Color, alpha: f32) {
        let builder = self.trail(shapes, true);
        if let Some(path) = builder.finish() {
            let mut paint = Paint::default();
            paint.set_color(sk(color, alpha));
            paint.anti_alias = true;
            self.pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        let (from, to) = (self.at((x, y)), self.at((x + w, y + h)));
        self.pen().fill_rect(from.0, from.1, to.0 - from.0, to.1 - from.1, sk(color, 1.0));
    }

    pub fn frame(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color, width: f32) {
        let (from, to) = (self.at((x, y)), self.at((x + w, y + h)));
        self.pen().rect(from.0, from.1, to.0 - from.0, to.1 - from.1, sk(color, 1.0), width);
    }

    pub fn dot(&mut self, centre: Pt, radius: f32, color: Color, alpha: f32) {
        let (x, y) = self.at(centre);
        let radius = radius * self.scale;
        self.pen().disc(x, y, radius, sk(color, alpha));
    }

    pub fn glow_dot(&mut self, centre: Pt, radius: f32, color: Color) {
        for step in 1..=12 {
            let far = step as f32 / 12.0;
            self.dot(centre, radius * (1.0 + 8.0 * far), color, 0.12 * (1.0 - far).powi(3));
        }
        self.dot(centre, radius, color, 1.0);
    }

    pub fn ring(&mut self, centre: Pt, radius: f32, color: Color, width: f32) {
        let (x, y) = self.at(centre);
        let radius = radius * self.scale;
        self.pen().circle(x, y, radius, sk(color, 1.0), width, None);
    }

    pub fn arc(&mut self, centre: Pt, radius: f32, from: f32, to: f32, color: Color, width: f32) {
        let steps = (((to - from).abs() * radius * 2.0) as usize).max(3);
        let points: Vec<Pt> = (0..=steps).map(|i| on_circle(centre, radius, lerp(from, to, i as f32 / steps as f32))).collect();
        self.poly(&points, color, 1.0, width);
    }

    /// Text of the given size, centred on `y`; `align` 0 starts, 0.5 centres and 1 ends at `x`.
    pub fn text(&mut self, x: f32, y: f32, size: f32, color: Color, align: f32, value: &str) {
        let Some(atlas) = sized_atlas(size * self.scale - 0.01) else { return };
        let (x, y) = self.at((x, y));
        let line: Glyphs = value.chars().map(|ch| (ch, sk(color, 1.0))).collect();
        type_line(&mut self.pixmap, atlas, x - align * atlas.advance as f32 * line.len() as f32, y + atlas.ascent as f32 - atlas.height as f32 * 0.5, &line, &|_, _| 1.0);
    }

    pub fn left(&mut self, x: f32, y: f32, size: f32, color: Color, value: &str) {
        self.text(x, y, size, color, 0.0, value);
    }

    pub fn right(&mut self, x: f32, y: f32, size: f32, color: Color, value: &str) {
        self.text(x, y, size, color, 1.0, value);
    }

    pub fn mid(&mut self, x: f32, y: f32, size: f32, color: Color, value: &str) {
        self.text(x, y, size, color, 0.5, value);
    }
}
