use std::io::Write;

use ratatui::style::Color;
use tiny_skia::{IntRect, Pixmap};

use crate::palette::{Palette, mix};

pub struct Encoder {
    key: [u32; 18],
    colors: Vec<[u8; 3]>,
    lookup: Vec<u16>,
    /// The dots of every color in one band, empty between two bands.
    bits: Vec<u8>,
    tokens: Vec<Token>,
}

fn rgb(color: Color) -> [u8; 3] {
    match color {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => [0, 0, 0],
    }
}

fn key_of(pal: &Palette) -> [u32; 18] {
    let pack = |color: Color| {
        let [r, g, b] = rgb(color);
        u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)
    };
    [pal.page, pal.panel, pal.kpi, pal.bar, pal.bar_text, pal.ink, pal.ink2, pal.label, pal.faint, pal.rule, pal.grid, pal.teal, pal.select, pal.alert, pal.warn, pal.relation, pal.options, pal.eye].map(pack)
}

impl Encoder {
    pub fn new(pal: &Palette) -> Self {
        let grounds = [pal.page, mix(pal.page, pal.ink, 0.04), mix(pal.page, pal.ink, 0.09), pal.ink, pal.select, pal.kpi, pal.eye];
        let inks = [pal.ink, pal.ink2, pal.label, pal.faint, pal.rule, pal.grid, pal.alert, pal.warn, pal.teal, pal.relation];
        let mut colors: Vec<[u8; 3]> = Vec::new();
        let mut add = |color: Color| {
            let value = rgb(color);
            if !colors.contains(&value) {
                colors.push(value);
            }
        };
        for ground in grounds {
            add(ground);
        }
        for ink in inks {
            for step in 1..=20 {
                add(mix(pal.page, ink, f64::from(step) / 20.0));
            }
        }
        for ink in [pal.alert, pal.warn, pal.label, pal.ink, pal.teal] {
            for step in 1..=6 {
                add(mix(mix(pal.page, pal.ink, 0.09), ink, f64::from(step) / 7.0));
            }
        }
        for (a, b) in [(pal.alert, pal.ink), (pal.teal, pal.ink), (pal.warn, pal.ink)] {
            for step in 1..=4 {
                add(mix(a, b, f64::from(step) / 5.0));
            }
        }
        for step in 1..=10 {
            add(mix(pal.page, pal.options, f64::from(step) / 10.0));
        }
        colors.truncate(256);
        Encoder { key: key_of(pal), colors, lookup: vec![0; 1 << 18], bits: Vec::new(), tokens: Vec::new() }
    }

    pub fn fits(&self, pal: &Palette) -> bool {
        self.key == key_of(pal)
    }

    fn index(&mut self, cell: u32) -> u8 {
        match self.lookup[cell as usize] {
            0 => self.nearest(cell),
            known => (known - 1) as u8,
        }
    }

    #[cold]
    fn nearest(&mut self, cell: u32) -> u8 {
        let channel = |shift: u32| (((cell >> shift & 63) << 2) + 2) as i32;
        let (r, g, b) = (channel(12), channel(6), channel(0));
        let mut best = (0usize, i32::MAX);
        for (index, [pr, pg, pb]) in self.colors.iter().enumerate() {
            let (dr, dg, db) = (r - i32::from(*pr), g - i32::from(*pg), b - i32::from(*pb));
            let distance = 3 * dr * dr + 4 * dg * dg + 2 * db * db;
            if distance < best.1 {
                best = (index, distance);
            }
        }
        self.lookup[cell as usize] = best.0 as u16 + 1;
        best.0 as u8
    }

    /// Encodes one part of the picture.
    pub fn encode(&mut self, pixmap: &Pixmap, area: IntRect) -> String {
        let (width, height, left) = (area.width() as usize, area.height() as usize, area.left() as usize);
        let stride = width + BLOCK;
        let mut bits = std::mem::take(&mut self.bits);
        bits.resize(256 * stride, 0);
        let lines: Vec<&[[u8; 4]]> = pixmap.data().as_chunks::<4>().0.chunks(pixmap.width() as usize).skip(area.top() as usize).take(height).map(|line| &line[left..left + width]).collect();
        let mut tokens = std::mem::take(&mut self.tokens);
        tokens.extend((tokens.len()..=width).map(Token::new));
        let mut colors = vec![0u8; width];
        let mut cells = vec![0u32; width];
        let mut dots = Vec::with_capacity(width * height / 2);
        let mut present: Vec<u8> = Vec::with_capacity(64);
        let (mut seen, mut used) = ([false; 256], [false; 256]);
        for (band, lines) in lines.chunks(6).enumerate() {
            if band > 0 {
                dots.push(b'-');
            }
            for (row, line) in lines.iter().enumerate() {
                for (slot, pixel) in cells.iter_mut().zip(*line) {
                    *slot = cell(*pixel);
                }
                for (color, cell) in colors.iter_mut().zip(&cells) {
                    *color = self.index(*cell);
                }
                for color in &colors {
                    if !seen[usize::from(*color)] {
                        seen[usize::from(*color)] = true;
                        present.push(*color);
                    }
                }
                for (x, color) in colors.iter().enumerate() {
                    bits[usize::from(*color) * stride + x] |= 1 << row;
                }
            }
            for (number, color) in present.drain(..).enumerate() {
                let color = usize::from(color);
                (seen[color], used[color]) = (false, true);
                if number > 0 {
                    dots.push(b'$');
                }
                dots.push(b'#');
                decimal(&mut dots, color);
                let row = &mut bits[color * stride..(color + 1) * stride];
                runs(&mut dots, row, width, &tokens);
                row.fill(0);
            }
        }
        (self.bits, self.tokens) = (bits, tokens);
        let mut out = Vec::with_capacity(dots.len() + 4096);
        let _ = write!(out, "\x1bP0;1;0q\"1;1;{width};{height}");
        for (index, [r, g, b]) in self.colors.iter().enumerate() {
            if used[index] {
                let percent = |value: u8| (u32::from(value) * 100 + 127) / 255;
                let _ = write!(out, "#{index};2;{};{};{}", percent(*r), percent(*g), percent(*b));
            }
        }
        out.append(&mut dots);
        out.extend_from_slice(b"\x1b\\");
        String::from_utf8(out).unwrap_or_default()
    }
}

/// The place of a color in the lookup, six bits for each channel.
fn cell(pixel: [u8; 4]) -> u32 {
    let pixel = u32::from_le_bytes(pixel);
    (pixel & 0xfc) << 10 | (pixel >> 4) & 0xfc0 | (pixel >> 18) & 0x3f
}

/// So many dots are compared at once.
const BLOCK: usize = 8;

/// How a run of some length is written: what stands before its symbol, where the symbol
/// goes and how long it is altogether.
#[derive(Clone, Copy)]
struct Token {
    before: u64,
    symbol: u64,
    length: usize,
}

impl Token {
    fn new(count: usize) -> Self {
        if count <= 3 {
            return Token { before: 0, symbol: 0x01_0101, length: count };
        }
        let mut text = vec![b'!'];
        decimal(&mut text, count);
        let mut before = [0; BLOCK];
        before[..text.len()].copy_from_slice(&text);
        Token { before: u64::from_le_bytes(before), symbol: 1 << (8 * text.len()), length: text.len() + 1 }
    }
}

/// Writes the dots of one color up to the last one; `row` is empty for one block after `width`.
fn runs(out: &mut Vec<u8>, row: &[u8], width: usize, tokens: &[Token]) {
    let mut x = 0;
    while x < width {
        let value = u64::from(row[x]);
        let same = value * 0x0101_0101_0101_0101;
        let mut end = x;
        while let Some(block) = row[end..].first_chunk() {
            let differs = u64::from_le_bytes(*block) ^ same;
            if differs != 0 {
                end += differs.trailing_zeros() as usize / 8;
                break;
            }
            end += BLOCK;
        }
        let end = end.min(width);
        if value == 0 && end == width {
            break;
        }
        let token = tokens[end - x];
        let length = out.len() + token.length;
        out.extend_from_slice(&(token.before | ((63 + value) * token.symbol)).to_le_bytes());
        out.truncate(length);
        x = end;
    }
}

fn decimal(out: &mut Vec<u8>, value: usize) {
    let digit = |value: usize| b'0' + (value % 10) as u8;
    match value {
        0..10 => out.push(digit(value)),
        10..100 => out.extend_from_slice(&[digit(value / 10), digit(value)]),
        100..1000 => out.extend_from_slice(&[digit(value / 100), digit(value / 10), digit(value)]),
        _ => {
            let _ = write!(out, "{value}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(pixmap: &Pixmap) -> IntRect {
        IntRect::from_xywh(0, 0, pixmap.width(), pixmap.height()).unwrap()
    }

    #[test]
    fn a_part_is_encoded_like_a_picture_of_its_own() {
        let mut pixmap = Pixmap::new(20, 18).unwrap();
        for (at, pixel) in pixmap.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = [(at * 7 % 200) as u8, (at * 3 % 250) as u8, (at % 90) as u8, 255];
        }
        let area = IntRect::from_xywh(5, 4, 11, 13).unwrap();
        let own = pixmap.clone_rect(area).unwrap();
        let mut encoder = Encoder::new(&Palette::labra());
        assert_eq!(encoder.encode(&pixmap, area), encoder.encode(&own, whole(&own)));
    }

    #[test]
    fn encodes_every_pixel_once_per_band() {
        let pal = Palette::labra();
        let mut pixmap = Pixmap::new(13, 14).unwrap();
        pixmap.fill(tiny_skia::Color::from_rgba8(4, 7, 4, 255));
        let mut encoder = Encoder::new(&pal);
        let text = encoder.encode(&pixmap, whole(&pixmap));
        assert!(text.starts_with("\x1bP0;1;0q\"1;1;13;14"));
        assert!(text.ends_with("\x1b\\"));
        assert_eq!(text.matches('-').count(), 2);
        let again = encoder.encode(&pixmap, whole(&pixmap));
        assert_eq!(text, again);
    }

    fn decode(text: &str, width: usize, height: usize) -> Vec<u8> {
        let mut out = vec![u8::MAX; width * height];
        let bytes = text.as_bytes();
        let mut i = text.find('#').unwrap();
        let (mut x, mut band, mut color) = (0usize, 0usize, 0usize);
        let number = |i: &mut usize| {
            let start = *i;
            while *i < bytes.len() && bytes[*i].is_ascii_digit() {
                *i += 1;
            }
            text[start..*i].parse::<usize>().unwrap_or(0)
        };
        let mut paint = |x: usize, band: usize, color: usize, value: u8| {
            for bit in 0..6 {
                let y = band * 6 + bit;
                if value & (1 << bit) != 0 && x < width && y < height {
                    out[y * width + x] = color as u8;
                }
            }
        };
        while i < bytes.len() {
            match bytes[i] {
                0x1b => break,
                b'#' => {
                    i += 1;
                    color = number(&mut i);
                    while i < bytes.len() && (bytes[i] == b';' || bytes[i].is_ascii_digit()) {
                        i += 1;
                    }
                }
                b'!' => {
                    i += 1;
                    let count = number(&mut i);
                    for _ in 0..count {
                        paint(x, band, color, bytes[i] - 63);
                        x += 1;
                    }
                    i += 1;
                }
                b'$' => {
                    x = 0;
                    i += 1;
                }
                b'-' => {
                    x = 0;
                    band += 1;
                    i += 1;
                }
                value @ b'?'..=b'~' => {
                    paint(x, band, color, value - 63);
                    x += 1;
                    i += 1;
                }
                _ => i += 1,
            }
        }
        out
    }

    #[test]
    fn every_pixel_decodes_to_its_palette_entry() {
        let pal = Palette::labra();
        let mut encoder = Encoder::new(&pal);
        let (width, height) = (41usize, 23usize);
        let mut pixmap = Pixmap::new(width as u32, height as u32).unwrap();
        let tones = [pal.page, pal.ink, pal.alert, pal.warn, pal.teal, mix(pal.page, pal.ink, 0.3)];
        for (i, pixel) in pixmap.pixels_mut().iter_mut().enumerate() {
            let (x, y) = (i % width, i / width);
            let tone = if x == 0 || x == width - 1 {
                tones[(y / 4) % tones.len()]
            } else if (5..9).contains(&x) && (2..11).contains(&y) {
                tones[2]
            } else if (30..33).contains(&x) && y > 12 {
                tones[3 + (y % 3)]
            } else {
                tones[0]
            };
            let [r, g, b] = rgb(tone);
            *pixel = tiny_skia::PremultipliedColorU8::from_rgba(r, g, b, 255).unwrap();
        }
        let text = encoder.encode(&pixmap, whole(&pixmap));
        let decoded = decode(&text, width, height);
        for (i, pixel) in pixmap.pixels().iter().enumerate() {
            assert_eq!(decoded[i], encoder.index(cell([pixel.red(), pixel.green(), pixel.blue(), 255])), "pixel {i}");
        }
    }

    #[test]
    fn long_and_short_runs_keep_every_dot() {
        let pal = Palette::labra();
        let mut encoder = Encoder::new(&pal);
        let (width, height) = (1_237usize, 12usize);
        let mut pixmap = Pixmap::new(width as u32, height as u32).unwrap();
        let tones = [pal.page, pal.ink, pal.alert];
        for (i, pixel) in pixmap.pixels_mut().iter_mut().enumerate() {
            let (x, y) = (i % width, i / width);
            let tone = if y < 6 { usize::from(x == width - 1) } else { (x as f32).sqrt() as usize * (1 + y % 2) % 3 };
            let [r, g, b] = rgb(tones[tone]);
            *pixel = tiny_skia::PremultipliedColorU8::from_rgba(r, g, b, 255).unwrap();
        }
        let text = encoder.encode(&pixmap, whole(&pixmap));
        assert!(text.contains("!1236"));
        let decoded = decode(&text, width, height);
        for (i, pixel) in pixmap.pixels().iter().enumerate() {
            assert_eq!(decoded[i], encoder.index(cell([pixel.red(), pixel.green(), pixel.blue(), 255])), "pixel {i}");
        }
    }

    #[test]
    fn palette_holds_the_theme_colors() {
        for name in crate::theme::names() {
            let pal = crate::theme::pick(Some(&name)).unwrap().palette;
            let mut encoder = Encoder::new(&pal);
            for color in [pal.page, pal.ink, pal.alert, pal.warn, pal.teal, pal.relation, pal.options, pal.eye, pal.select, pal.kpi] {
                let [r, g, b] = rgb(color);
                let index = encoder.index(cell([r, g, b, 255]));
                let [pr, pg, pb] = encoder.colors[usize::from(index)];
                assert!(r.abs_diff(pr) <= 3 && g.abs_diff(pg) <= 3 && b.abs_diff(pb) <= 3, "{name} {color:?}");
            }
            assert!(encoder.colors.len() <= 256);
        }
    }
}
