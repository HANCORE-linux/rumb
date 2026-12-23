//! Lines, letters and the words in the pupil, drawn with tiny-skia.

use std::ops::Range;
use std::sync::Arc;

use ratatui::style::Color;
use tiny_skia::{Color as SkColor, FillRule, LineCap, Mask, Paint, PathBuilder, Pixmap, Stroke, StrokeDash, Transform};

use crate::palette::{Palette, mix};
use crate::settings::RATES;

pub fn sk(color: Color, alpha: f32) -> SkColor {
    let a = (alpha.clamp(0.0, 1.0) * 255.0) as u8;
    match color {
        Color::Rgb(r, g, b) => SkColor::from_rgba8(r, g, b, a),
        _ => SkColor::from_rgba8(0, 0, 0, a),
    }
}

/// Small drawing helper bound to one pixmap; `mask` clips everything drawn.
pub struct Pen<'a> {
    pub pixmap: &'a mut Pixmap,
    pub unit: f32,
    pub mask: Option<Mask>,
}

impl Pen<'_> {
    pub fn stroke(&mut self, builder: PathBuilder, color: SkColor, width: f32, dash: Option<(f32, f32)>) {
        let Some(path) = builder.finish() else { return };
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let mut stroke = Stroke { width: width * self.unit, line_cap: LineCap::Butt, ..Stroke::default() };
        if let Some((on, off)) = dash {
            stroke.dash = StrokeDash::new(vec![on * self.unit, off * self.unit], 0.0);
        }
        self.pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), self.mask.as_ref());
    }

    pub fn line(&mut self, from: (f32, f32), to: (f32, f32), color: SkColor, width: f32) {
        let mut builder = PathBuilder::new();
        builder.move_to(from.0, from.1);
        builder.line_to(to.0, to.1);
        self.stroke(builder, color, width, None);
    }

    pub fn polyline(&mut self, points: &[(f32, f32)], color: SkColor, width: f32) {
        let mut builder = PathBuilder::new();
        for (index, (x, y)) in points.iter().enumerate() {
            if index == 0 {
                builder.move_to(*x, *y);
            } else {
                builder.line_to(*x, *y);
            }
        }
        self.stroke(builder, color, width, None);
    }

    pub fn circle(&mut self, x: f32, y: f32, radius: f32, color: SkColor, width: f32, dash: Option<(f32, f32)>) {
        let mut builder = PathBuilder::new();
        builder.push_circle(x, y, radius);
        self.stroke(builder, color, width, dash);
    }

    pub fn disc(&mut self, x: f32, y: f32, radius: f32, color: SkColor) {
        if let Some(path) = PathBuilder::from_circle(x, y, radius) {
            let mut paint = Paint::default();
            paint.set_color(color);
            paint.anti_alias = true;
            self.pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), self.mask.as_ref());
        }
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: SkColor, width: f32) {
        let mut builder = PathBuilder::new();
        builder.move_to(x, y);
        builder.line_to(x + w, y);
        builder.line_to(x + w, y + h);
        builder.line_to(x, y + h);
        builder.close();
        self.stroke(builder, color, width, None);
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: SkColor) {
        if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) {
            let mut paint = Paint::default();
            paint.set_color(color);
            self.pixmap.fill_rect(rect, &paint, Transform::identity(), self.mask.as_ref());
        }
    }

}

pub fn noise(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.0
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fiber {
    pub angle: f32,
    pub risk: u8,
}

#[derive(Debug, Hash, Clone, PartialEq)]
pub struct Options {
    pub theme: String,
    pub filter: String,
    pub position: usize,
    pub matches: usize,
    pub at_rate: bool,
    pub rate: u32,
    pub battery: bool,
}

#[derive(Clone)]
pub struct Rain {
    pub clock: f32,
    pub level: f32,
    pub text: Arc<Vec<char>>,
    pub before: Arc<Vec<char>>,
    pub feed: u64,
    pub previous: u64,
    pub switch: f32,
    pub tint: Option<(Color, f32)>,
    pub pupil: f32,
}

impl std::fmt::Debug for Rain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Rain({}, {}, {}, {}, {}, {:?}, {})", self.clock.to_bits(), self.level.to_bits(), self.feed, self.previous, self.switch.to_bits(), self.tint.map(|(color, strength)| (color, strength.to_bits())), self.pupil.to_bits())
    }
}

pub struct Atlas {
    size: u32,
    pub advance: u32,
    pub height: u32,
    pub ascent: u32,
    codes: Vec<u32>,
    data: &'static [u8],
}

impl Atlas {
    fn glyph(&self, ch: char) -> Option<&'static [u8]> {
        let index = self.codes.iter().position(|code| *code == ch as u32)?;
        let size = (self.advance * self.height) as usize;
        self.data.get(index * size..(index + 1) * size)
    }
}

fn atlases() -> &'static [Atlas] {
    static ATLASES: std::sync::OnceLock<Vec<Atlas>> = std::sync::OnceLock::new();
    ATLASES.get_or_init(|| {
        let mut unpacked = Vec::new();
        let _ = std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&include_bytes!("../assets/glyphs.bin")[..]), &mut unpacked);
        let bytes: &'static [u8] = unpacked.leak();
        let mut atlases = Vec::new();
        let mut at = 1usize;
        for _ in 0..bytes.first().copied().unwrap_or(0) {
            let Some(head) = bytes.get(at..at + 6) else { break };
            let (size, advance, height, ascent) = (u32::from(head[0]), u32::from(head[1]), u32::from(head[2]), u32::from(head[3]));
            let count = usize::from(u16::from_le_bytes([head[4], head[5]]));
            let codes: Vec<u32> = (0..count).filter_map(|k| bytes.get(at + 6 + 4 * k..at + 10 + 4 * k)).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let start = at + 6 + 4 * count;
            let end = start + (advance * height) as usize * count;
            let Some(data) = bytes.get(start..end) else { break };
            atlases.push(Atlas { size, advance, height, ascent, codes, data });
            at = end;
        }
        atlases
    })
}

pub fn sized_atlas(target: f32) -> Option<&'static Atlas> {
    atlases().iter().min_by(|a, b| (a.size as f32 - target).abs().total_cmp(&(b.size as f32 - target).abs()))
}

/// The largest letters up to this size that are not wider than `advance`.
pub fn fitting_atlas(most: f32, advance: f32) -> Option<&'static Atlas> {
    let fits = atlases().iter().filter(|atlas| atlas.size as f32 <= most + 0.5 && atlas.advance as f32 <= advance);
    fits.max_by_key(|atlas| atlas.size).or_else(|| atlases().iter().min_by_key(|atlas| atlas.size))
}

pub type Glyphs = Vec<(char, SkColor)>;

pub struct Break {
    end: usize,
    next: usize,
    level: u8,
}

pub fn breaks(chars: &[(char, SkColor)], split: Option<usize>) -> Vec<Break> {
    let mut out = Vec::new();
    for (i, (ch, _)) in chars.iter().enumerate() {
        if *ch == ' ' {
            if i > 0 && chars[i - 1].0 == ' ' {
                continue;
            }
            let next = chars[i..].iter().position(|(other, _)| *other != ' ').map_or(chars.len(), |gap| i + gap);
            let level = if Some(i) == split {
                0
            } else if i > 0 && chars[i - 1].0 == '›' {
                3
            } else if split.is_some_and(|split| i > split) {
                2
            } else {
                1
            };
            out.push(Break { end: i, next, level });
        } else if *ch == '/' && i > 0 && chars.get(i + 1).is_some_and(|(other, _)| *other != ' ') {
            out.push(Break { end: i + 1, next: i + 1, level: 1 });
        }
    }
    out
}

pub fn wrap(chars: &[(char, SkColor)], rooms: &[usize], breaks: &[Break], level: u8) -> (Vec<(usize, usize)>, bool) {
    let skip = |mut at: usize| {
        while at < chars.len() && chars[at].0 == ' ' {
            at += 1;
        }
        at
    };
    let mut spans = Vec::new();
    let mut start = skip(0);
    for &room in rooms {
        if start >= chars.len() {
            break;
        }
        if chars.len() - start <= room {
            spans.push((start, chars.len()));
            start = chars.len();
            break;
        }
        let limit = start + room;
        let best = breaks.iter().filter(|candidate| candidate.level <= level && candidate.end > start && candidate.end <= limit).map(|candidate| (candidate.end, candidate.next)).next_back();
        let (end, next) = match best {
            Some(found) => found,
            None if level >= 4 => (limit, limit),
            None => return (spans, false),
        };
        spans.push((start, end));
        start = skip(next);
    }
    (spans, start >= chars.len())
}

pub fn type_line(pixmap: &mut Pixmap, atlas: &Atlas, x: f32, baseline: f32, line: &[(char, SkColor)], clip: &dyn Fn(f32, f32) -> f32) {
    let (width, height) = (pixmap.width() as i32, pixmap.height() as i32);
    let data = pixmap.data_mut();
    let top = (baseline - atlas.ascent as f32).round() as i32;
    let mut left = x.round() as i32;
    for (ch, color) in line {
        let alpha = color.alpha();
        if alpha > 0.0
            && let Some(bitmap) = atlas.glyph(*ch)
        {
            for j in 0..atlas.height as i32 {
                let py = top + j;
                if py < 0 || py >= height {
                    continue;
                }
                for i in 0..atlas.advance as i32 {
                    let coverage = bitmap[(j as u32 * atlas.advance + i as u32) as usize];
                    let px = left + i;
                    if coverage == 0 || px < 0 || px >= width {
                        continue;
                    }
                    let keep = clip(px as f32 + 0.5, py as f32 + 0.5);
                    if keep <= 0.0 {
                        continue;
                    }
                    let a = f32::from(coverage) / 255.0 * alpha * keep.min(1.0);
                    let offset = ((py * width + px) * 4) as usize;
                    for (channel, source) in [color.red(), color.green(), color.blue()].into_iter().enumerate() {
                        let dst = f32::from(data[offset + channel]);
                        data[offset + channel] = (source * 255.0 * a + dst * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        left += atlas.advance as i32;
    }
}

pub fn pupil_inks(pal: &Palette) -> (Color, Color, Color) {
    if brightness(pal.page) < brightness(pal.ink) {
        (pal.page, pal.ink2, pal.ink)
    } else {
        (pal.ink, crate::theme::readable(mix(pal.ink, pal.page, 0.7), &[pal.ink], crate::theme::TEXT_CONTRAST, pal.page), pal.page)
    }
}

pub fn brightness(color: Color) -> f32 {
    match color {
        Color::Rgb(r, g, b) => 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b),
        _ => 0.0,
    }
}

/// How the chosen letters of an option stand out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Under,
    Filled,
}

/// A line of the options: its letters, their size, where it is in the pupil in parts of its radius, and the chosen letters.
pub struct OptionLine {
    pub text: String,
    pub size: f32,
    pub y: f32,
    pub chosen: Option<(Range<usize>, Mark)>,
}

pub fn option_lines(options: &Options) -> Vec<OptionLine> {
    const TABS: &str = "THEME   EYE";
    let line = |text: String, size: f32, y: f32| OptionLine { text, size, y, chosen: None };
    let tabs = OptionLine { chosen: Some((if options.at_rate { 8..11 } else { 0..5 }, Mark::Under)), ..line(TABS.into(), 16.0, -0.46) };
    if options.at_rate {
        let text = RATES.map(|rate| rate.to_string()).join("   ");
        let chosen = options.rate.to_string();
        let filled = text.find(&chosen).map(|at| (at..at + chosen.len(), Mark::Filled));
        let unit = if options.battery && options.rate > 30 { "fps · 30 on battery" } else { "fps" };
        return vec![tabs, OptionLine { chosen: filled, ..line(text, 27.0, 0.03) }, line(unit.into(), 15.0, 0.42)];
    }
    let name: String = if options.theme.chars().count() > 18 { options.theme.chars().take(17).chain(['…']).collect() } else { options.theme.clone() };
    let mut lines = vec![tabs, line(format!("← {name} →"), 27.0, 0.03)];
    if !options.filter.is_empty() {
        let typed = format!("filter {}▌", options.filter);
        let count = typed.chars().count();
        lines.push(line(if count > 22 { "filter …".chars().chain(typed.chars().skip(count - 14)).collect() } else { typed }, 15.0, 0.42));
        lines.push(line(if options.matches == 0 { "no match".into() } else { format!("{} of {}", options.position, options.matches) }, 13.0, 0.62));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_letters_of_the_pictures_cover_the_signs_on_the_page() {
        for sign in "›·…→↑↓≤≈×−°³⁴⁵".chars() {
            assert!(atlases().iter().all(|atlas| atlas.glyph(sign).is_some()), "{sign} is missing");
        }
    }

    fn options(filter: &str, position: usize, matches: usize) -> Options {
        Options { theme: "blackgold".into(), filter: filter.into(), position, matches, at_rate: false, rate: 60, battery: false }
    }

    fn texts(options: &Options) -> Vec<String> {
        option_lines(options).into_iter().map(|line| line.text).collect()
    }

    fn chosen(options: &Options) -> Vec<(String, Mark)> {
        option_lines(options).into_iter().filter_map(|line| line.chosen.map(|(range, mark)| (line.text.chars().skip(range.start).take(range.len()).collect(), mark))).collect()
    }

    #[test]
    fn the_pupil_options_show_the_filter_and_its_matches() {
        assert_eq!(texts(&options("", 12, 50)), ["THEME   EYE", "← blackgold →"]);
        assert_eq!(chosen(&options("", 12, 50)), [("THEME".to_string(), Mark::Under)]);
        assert_eq!(texts(&options("black", 1, 5)), ["THEME   EYE", "← blackgold →", "filter black▌", "1 of 5"]);
        assert_eq!(texts(&options("xyz", 0, 0))[3], "no match");
        let long = texts(&Options { theme: "a-theme-with-a-long-name".into(), ..options("a-filter-that-is-too-long", 1, 1) });
        assert_eq!(long[1..3], ["← a-theme-with-a-lo… →", "filter …t-is-too-long▌"]);
    }

    #[test]
    fn the_pupil_options_show_the_rates_and_the_chosen_one() {
        for rate in RATES {
            let options = Options { at_rate: true, rate, ..options("black", 1, 5) };
            assert_eq!(texts(&options), ["THEME   EYE", "15   30   60", "fps"]);
            assert_eq!(chosen(&options), [("EYE".to_string(), Mark::Under), (rate.to_string(), Mark::Filled)]);
        }
        let battery = |rate| texts(&Options { at_rate: true, rate, battery: true, ..options("", 12, 50) })[2].clone();
        assert_eq!(RATES.map(battery), ["fps", "fps", "fps · 30 on battery"]);
    }

    fn lines(text: &str, split: Option<usize>, rooms: &[usize]) -> Vec<String> {
        let chars: Vec<(char, SkColor)> = text.chars().map(|ch| (ch, SkColor::BLACK)).collect();
        let breaks = breaks(&chars, split);
        for level in 0..=4 {
            let (spans, complete) = wrap(&chars, rooms, &breaks, level);
            if complete {
                return spans.iter().map(|(start, end)| chars[*start..*end].iter().map(|(ch, _)| *ch).collect()).collect();
            }
        }
        Vec::new()
    }

    #[test]
    fn pupil_lines_break_between_words() {
        assert_eq!(lines("› systemctl --failed  1 units", Some(20), &[12, 12, 12]), ["› systemctl", "--failed", "1 units"]);
        assert_eq!(lines("› yay -Qua  2 aur", Some(10), &[12, 12]), ["› yay -Qua", "2 aur"]);
        assert_eq!(lines("› /sys/module/nvidia/version", None, &[16, 16]), ["› /sys/module/", "nvidia/version"]);
        assert_eq!(lines("› uname -r  7.2.5-3-omarchy", Some(10), &[30]), ["› uname -r  7.2.5-3-omarchy"]);
    }
}
