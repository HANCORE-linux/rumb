use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use image::{DynamicImage, RgbaImage};
use ratatui::Frame;
use ratatui::crossterm::terminal::WindowSize;
use ratatui::layout::{Rect, Size};
use ratatui_image::picker::cap_parser::QueryStdioOptions;
use ratatui_image::picker::{Capability, Picker, ProtocolType};
use ratatui_image::protocol::Protocol;
use ratatui_image::protocol::kitty::Kitty;
use ratatui_image::protocol::sixel::Sixel;
use ratatui_image::{FontSize, Image, Resize};
use tiny_skia::{IntRect, Pixmap};

use crate::canvas::spare;
use crate::page::Scene;
use crate::stage::Part;
use crate::palette::Palette;
use crate::sixel::Encoder;

const MAX_PENDING: usize = 4;
/// The next picture of the eye waits while the one before is painted.
const AHEAD: usize = 2;
/// So many threads encode the pieces of a picture.
const ENCODERS: usize = 4;
pub const FRAME: Duration = Duration::from_micros(16_667);
/// The eye is sent in pieces of this many cells, and only those that changed.
const PIECE: (u16, u16) = (24, 8);

pub type Paint = Box<dyn FnOnce(u32, u32, f32) -> Option<Pixmap> + Send>;

pub struct Pictures {
    font: FontSize,
    slots: HashMap<Rect, Slot>,
    /// How many jobs of a picture are on their way.
    pending: HashMap<Rect, usize>,
    ids: HashMap<Rect, u32>,
    free: Vec<u32>,
    /// The eye has a painter of its own, so that nothing holds it up.
    eye: Sender<Job>,
    rest: Sender<Job>,
    done: Receiver<Done>,
}

struct Slot {
    key: u64,
    next: Instant,
    since: Instant,
    pieces: Vec<(Rect, Protocol)>,
}

struct Job {
    rect: Rect,
    font: FontSize,
    key: u64,
    pieces: Vec<(Rect, u32)>,
    /// Nothing of this picture is on the screen yet.
    fresh: bool,
    width: u32,
    height: u32,
    cell_height: f32,
    palette: Palette,
    paint: Paint,
}

struct Done {
    rect: Rect,
    font: FontSize,
    key: u64,
    cost: Duration,
    /// The pieces of the picture; `None` for one that did not change.
    pieces: Option<Vec<(Rect, Option<Protocol>)>>,
}

/// tmux says that it shows pictures and then loses parts of the page.
fn in_tmux(term: &str, program: &str) -> bool {
    term.starts_with("tmux") || term.starts_with("screen") || program == "tmux" && term != "xterm-kitty"
}

impl Pictures {
    pub fn query() -> Option<Self> {
        let [term, program] = ["TERM", "TERM_PROGRAM"].map(|name| std::env::var(name).unwrap_or_default());
        if in_tmux(&term, &program) {
            return None;
        }
        let picker = Picker::from_query_stdio_with_options(QueryStdioOptions { kitty_compression: true, ..QueryStdioOptions::default() }).ok()?;
        if picker.protocol_type() == ProtocolType::Halfblocks {
            return None;
        }
        Some(Self::start(picker))
    }

    fn start(picker: Picker) -> Self {
        let (outbox, done) = mpsc::channel();
        let font = picker.font_size();
        let eye = painter(picker.clone(), outbox.clone());
        let rest = painter(picker, outbox);
        Pictures { font, slots: HashMap::new(), pending: HashMap::new(), ids: HashMap::new(), free: Vec::new(), eye, rest, done }
    }

    /// A picture is being painted and not shown yet.
    pub fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn cell(&self) -> (u16, u16) {
        (self.font.width, self.font.height)
    }

    /// Follows the size of a character, which changes with the zoom of the terminal and
    /// the scale of the screen; true when the pictures have to be painted anew.
    pub fn follow(&mut self, window: &WindowSize) -> bool {
        let Some(font) = character(window).filter(|font| (font.width, font.height) != self.cell()) else { return false };
        self.font = font;
        self.slots.clear();
        true
    }

    pub fn draw(&mut self, frame: &mut Frame, scene: Scene, palette: &Palette, generation: u64, now: Instant, painter: impl Fn(Part) -> Paint) {
        while let Ok(done) = self.done.try_recv() {
            if let Some(left) = self.pending.get_mut(&done.rect) {
                *left -= 1;
            }
            self.pending.retain(|_, left| *left > 0);
            if (done.font.width, done.font.height) != self.cell() {
                continue;
            }
            let mut old = self.slots.remove(&done.rect).map(|slot| slot.pieces).unwrap_or_default();
            let pieces = done.pieces.and_then(|pieces| {
                let kept = |rect: Rect, old: &mut Vec<(Rect, Protocol)>| old.iter().position(|(owner, _)| *owner == rect).map(|index| old.swap_remove(index).1);
                pieces.into_iter().map(|(rect, protocol)| Some((rect, protocol.or_else(|| kept(rect, &mut old))?))).collect::<Option<Vec<_>>>()
            });
            if let Some(pieces) = pieces {
                self.slots.insert(done.rect, Slot { key: done.key, next: now + if done.cost > FRAME * 5 / 4 { done.cost / 2 } else { Duration::ZERO }, since: now, pieces });
            }
        }
        let font = self.font;
        let mut placements: Vec<(Rect, u64, Option<Part>, Vec<Rect>)> = scene.placements.into_iter().map(|placement| {
            let key = fingerprint(&placement.picture, generation);
            let pieces = pieces(placement.rect);
            (placement.rect, key, Some(placement.picture), pieces)
        }).collect();
        let mut stale: Vec<usize> = (0..placements.len())
            .filter(|&index| {
                let (rect, key, picture, _) = &placements[index];
                let ahead = if picture.as_ref().is_some_and(Part::alive) { AHEAD } else { 1 };
                self.slots.get(rect).is_none_or(|slot| slot.key != *key && now >= slot.next) && self.pending.get(rect).is_none_or(|jobs| *jobs < ahead)
            })
            .collect();
        stale.sort_by_key(|&index| (!placements[index].2.as_ref().is_some_and(Part::alive), self.slots.get(&placements[index].0).map(|slot| slot.since)));
        let mut room = MAX_PENDING.saturating_sub(self.pending.values().sum());
        for index in stale {
            let (rect, key, picture, parts) = &mut placements[index];
            let Some(picture) = picture.take() else { continue };
            let jobs = if picture.alive() {
                self.eye.clone()
            } else if room > 0 {
                room -= 1;
                self.rest.clone()
            } else {
                continue;
            };
            let (width, height) = (u32::from(rect.width) * u32::from(font.width), u32::from(rect.height) * u32::from(font.height));
            let job = Job { rect: *rect, font, key: *key, pieces: parts.iter().map(|part| (*part, self.id(*part))).collect(), fresh: !self.slots.contains_key(rect), width, height, cell_height: f32::from(font.height), palette: *palette, paint: painter(picture) };
            if jobs.send(job).is_ok() {
                *self.pending.entry(*rect).or_default() += 1;
            }
        }
        let (mut shown, mut used) = (Vec::new(), Vec::new());
        for (rect, _, _, parts) in &placements {
            if self.pending.contains_key(rect) {
                used.extend_from_slice(parts);
            }
            if let Some(slot) = self.slots.get(rect) {
                for (part, protocol) in &slot.pieces {
                    frame.render_widget(Image::new(protocol), *part);
                    used.push(*part);
                }
                shown.push(*rect);
            }
        }
        self.slots.retain(|rect, _| shown.contains(rect));
        let free = &mut self.free;
        self.ids.retain(|rect, id| {
            let keep = used.contains(rect);
            if !keep {
                free.push(*id);
            }
            keep
        });
    }

    fn id(&mut self, rect: Rect) -> u32 {
        let next = (std::process::id() << 8) + (self.ids.len() + self.free.len()) as u32;
        *self.ids.entry(rect).or_insert_with(|| self.free.pop().unwrap_or(next))
    }
}

/// Paints and encodes the pictures it gets on a thread of its own.
fn painter(picker: Picker, outbox: Sender<Done>) -> Sender<Job> {
    let (jobs, inbox) = mpsc::channel::<Job>();
    thread::spawn(move || {
        let mut encoders: Vec<Encoder> = Vec::new();
        let mut sent: HashMap<Rect, HashMap<Rect, u64>> = HashMap::new();
        for job in inbox {
            let started = Instant::now();
            if job.fresh {
                sent.remove(&job.rect);
            }
            let pieces = (job.paint)(job.width, job.height, job.cell_height).map(|pixmap| {
                let before = sent.remove(&job.rect).unwrap_or_default();
                if picker.protocol_type() == ProtocolType::Sixel && (encoders.is_empty() || encoders.iter().any(|encoder| !encoder.fits(&job.palette))) {
                    encoders = (0..ENCODERS).map(|_| Encoder::new(&job.palette)).collect();
                }
                let piece = |encoder: Option<&mut Encoder>, rect: Rect, id: u32| {
                    let print = pixels(&pixmap, job.rect, rect, &job.palette)?;
                    if before.get(&rect) == Some(&print) {
                        return Some((rect, print, None));
                    }
                    let area = within(&pixmap, job.rect, rect)?;
                    let protocol = match encoder {
                        Some(encoder) => sixel(encoder, &pixmap, area, rect),
                        None => encode(&picker, &pixmap.clone_rect(area)?, rect, id)?,
                    };
                    Some((rect, print, Some(protocol)))
                };
                let share = job.pieces.len().div_ceil(ENCODERS).max(1);
                let mut encoders = encoders.iter_mut();
                let parts: Vec<(Rect, u64, Option<Protocol>)> = thread::scope(|scope| {
                    let workers: Vec<_> = job.pieces.chunks(share).map(|chunk| (chunk, encoders.next())).map(|(chunk, mut encoder)| {
                        let piece = &piece;
                        scope.spawn(move || chunk.iter().filter_map(|&(rect, id)| piece(encoder.as_deref_mut(), rect, id)).collect::<Vec<_>>())
                    }).collect();
                    workers.into_iter().filter_map(|worker| worker.join().ok()).flatten().collect()
                });
                spare(pixmap);
                sent.insert(job.rect, parts.iter().map(|(rect, print, _)| (*rect, *print)).collect());
                parts.into_iter().map(|(rect, _, protocol)| (rect, protocol)).collect()
            });
            if outbox.send(Done { rect: job.rect, font: job.font, key: job.key, cost: started.elapsed(), pieces }).is_err() {
                return;
            }
        }
    });
    jobs
}

/// The size of a character in pixels, when the terminal tells the exact size of its cells.
fn character(window: &WindowSize) -> Option<FontSize> {
    let whole = |pixels: u16, cells: u16| (cells > 0 && pixels > 0 && pixels.is_multiple_of(cells)).then(|| pixels / cells);
    Some(FontSize::new(whole(window.width, window.columns)?, whole(window.height, window.rows)?))
}

/// The cells of a picture in small pieces. No piece is a single column wide:
/// the terminal gets no new position for the cell right of it, and the picture there would slip.
fn pieces(rect: Rect) -> Vec<Rect> {
    let columns = rect.width.saturating_sub(2) / PIECE.0 + 1;
    let across = move |column: u16| if column + 1 == columns { rect.width - column * PIECE.0 } else { PIECE.0 };
    (0..rect.height.div_ceil(PIECE.1)).flat_map(|row| (0..columns).map(move |column| Rect::new(rect.x + column * PIECE.0, rect.y + row * PIECE.1, across(column), PIECE.1).intersection(rect))).collect()
}

fn within(pixmap: &Pixmap, whole: Rect, part: Rect) -> Option<IntRect> {
    let (width, height) = (pixmap.width() / u32::from(whole.width), pixmap.height() / u32::from(whole.height));
    IntRect::from_xywh((u32::from(part.x - whole.x) * width) as i32, (u32::from(part.y - whole.y) * height) as i32, u32::from(part.width) * width, u32::from(part.height) * height)
}

/// A print of the pixels of one piece, to tell whether it has to be sent again.
fn pixels(pixmap: &Pixmap, whole: Rect, part: Rect, palette: &Palette) -> Option<u64> {
    const PRIME: u64 = 0x9e37_79b9_7f4a_7c15;
    let area = within(pixmap, whole, part)?;
    let mut hasher = DefaultHasher::new();
    format!("{:?}", palette.page).hash(&mut hasher);
    let mut lanes = [hasher.finish(), 1, 2, 3];
    let stride = pixmap.width() as usize * 4;
    for row in area.top() as usize..area.bottom() as usize {
        let line = &pixmap.data()[row * stride + area.left() as usize * 4..row * stride + area.right() as usize * 4];
        let (blocks, rest) = line.as_chunks::<32>();
        for block in blocks {
            for (lane, word) in lanes.iter_mut().zip(block.as_chunks::<8>().0) {
                *lane = (lane.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(PRIME);
            }
        }
        for byte in rest {
            lanes[0] = (lanes[0].rotate_left(5) ^ u64::from(*byte)).wrapping_mul(PRIME);
        }
    }
    lanes.hash(&mut hasher);
    Some(hasher.finish())
}

fn encode(picker: &Picker, pixmap: &Pixmap, rect: Rect, id: u32) -> Option<Protocol> {
    let pixels = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    let image = DynamicImage::ImageRgba8(RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixels)?);
    let size = Size::new(rect.width, rect.height);
    if picker.protocol_type() == ProtocolType::Kitty {
        let compress = picker.capabilities().contains(&Capability::KittyCompression);
        return Kitty::new(image, size, id, picker.tmux_detected(), compress).ok().map(Protocol::Kitty);
    }
    picker.new_protocol(image, size, Resize::Fit(None)).ok()
}

fn sixel(encoder: &mut Encoder, pixmap: &Pixmap, area: IntRect, rect: Rect) -> Protocol {
    let mut data = String::new();
    for row in 0..rect.height {
        if row > 0 {
            data.push_str("\x1b[1B");
        }
        data.push_str(&format!("\x1b[{}X", rect.width));
    }
    if rect.height > 1 {
        data.push_str(&format!("\x1b[{}A", rect.height - 1));
    }
    data.push_str(&encoder.encode(pixmap, area));
    Protocol::Sixel(Sixel { data, size: Size::new(rect.width, rect.height), is_tmux: false })
}

fn fingerprint(picture: &Part, generation: u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    generation.hash(&mut hasher);
    picture.fingerprint(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::page::Placement;
    use crate::stage::part;

    fn painted(width: u32, height: u32, step: u64) -> Option<Pixmap> {
        let mut pixmap = Pixmap::new(width, height)?;
        pixmap.fill(tiny_skia::Color::from_rgba8(step as u8, 0, 0, 255));
        Some(pixmap)
    }

    #[test]
    fn tmux_gets_the_page_in_characters() {
        for (term, program, expected) in [
            ("tmux-256color", "tmux", true),
            ("xterm-256color", "tmux", true),
            ("tmux-256color", "", true),
            ("screen-256color", "", true),
            ("foot", "", false),
            ("xterm-256color", "", false),
            ("xterm-kitty", "tmux", false),
            ("xterm-ghostty", "ghostty", false),
        ] {
            assert_eq!(in_tmux(term, program), expected, "{term} {program}");
        }
    }

    #[test]
    fn the_pieces_cover_the_picture_and_none_is_one_column_wide() {
        for width in 2..=100 {
            let rect = Rect::new(3, 5, width, 19);
            let pieces = pieces(rect);
            assert_eq!(pieces.iter().map(|piece| piece.area()).sum::<u32>(), rect.area(), "{width}");
            assert!(pieces.iter().all(|piece| piece.width > 1 && rect.union(*piece) == rect), "{width}: {pieces:?}");
        }
    }

    #[test]
    fn kitty_pictures_reuse_their_image_ids() {
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Kitty);
        let mut pictures = Pictures::start(picker);
        let mut terminal = Terminal::new(TestBackend::new(40, 10)).unwrap();
        let (eye, panel, moved) = (Rect::new(1, 1, 12, 4), Rect::new(20, 1, 8, 3), Rect::new(20, 5, 8, 3));
        let pal = Palette::labra();
        let started = Instant::now();
        let mut sent: HashMap<Rect, Vec<u32>> = HashMap::new();
        for step in 0..9u64 {
            let rects = match step {
                0..3 => vec![eye, panel],
                3..6 => vec![eye],
                _ => vec![eye, moved],
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let scene = Scene { placements: rects.iter().map(|&rect| Placement { rect, picture: part(false) }).collect(), ..Scene::default() };
                terminal.draw(|frame| pictures.draw(frame, scene, &pal, step, started + Duration::from_secs(step), |_| Box::new(move |width: u32, height: u32, _: f32| painted(width, height, step)))).unwrap();
                for &rect in &rects {
                    let symbol = terminal.backend().buffer()[(rect.x, rect.y)].symbol();
                    sent.entry(rect).or_default().extend(symbol.split("q=2,i=").skip(1).filter_map(|rest| rest.split(',').next()?.parse::<u32>().ok()));
                }
                let key = fingerprint(&part(false), step);
                if rects.iter().all(|rect| pictures.slots.get(rect).is_some_and(|slot| slot.key == key)) {
                    break;
                }
                assert!(Instant::now() < deadline, "the pictures of step {step} were not drawn");
                thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(sent[&eye].len(), 9);
        assert!(sent[&eye].iter().all(|id| *id == sent[&eye][0]));
        assert_eq!((sent[&panel].len(), sent[&moved].len()), (3, 3));
        assert!(sent[&panel].iter().chain(&sent[&moved]).all(|id| *id == sent[&panel][0]));
        assert_ne!(sent[&eye][0], sent[&panel][0]);
        assert_eq!(pictures.ids.len() + pictures.free.len(), 2);
    }

    #[test]
    fn busy_panels_do_not_starve_the_eye() {
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Kitty);
        let mut pictures = Pictures::start(picker);
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        let panels: Vec<Rect> = (0..4).map(|k| Rect::new(1, 1 + 2 * k, 8, 2)).collect();
        let eye = Rect::new(20, 1, 30, 8);
        let pal = Palette::labra();
        let started = Instant::now();
        let mut seen = Vec::new();
        for step in 0..25u64 {
            let scene = Scene { placements: panels.iter().chain([&eye]).map(|&rect| Placement { rect, picture: part(false) }).collect(), ..Scene::default() };
            terminal.draw(|frame| pictures.draw(frame, scene, &pal, step, started + Duration::from_secs(step), |_| Box::new(|width: u32, height: u32, _: f32| Pixmap::new(width, height)))).unwrap();
            if let Some(slot) = pictures.slots.get(&eye)
                && seen.last() != Some(&slot.key)
            {
                seen.push(slot.key);
            }
            thread::sleep(Duration::from_millis(40));
        }
        assert!(seen.len() >= 4, "the eye was redrawn {} times in 25 busy frames", seen.len());
    }

    #[test]
    fn the_eye_keeps_its_frame_rate_while_panels_glow() {
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Kitty);
        let mut pictures = Pictures::start(picker);
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        let panels: Vec<Rect> = (0..7).map(|k| Rect::new(1, 1 + 2 * k, 8, 2)).collect();
        let eye = Rect::new(20, 1, 30, 8);
        let pal = Palette::labra();
        let started = Instant::now();
        let mut seen = Vec::new();
        for step in 0..25u64 {
            let mut placements: Vec<Placement> = panels.iter().map(|&rect| Placement { rect, picture: part(false) }).collect();
            placements.push(Placement { rect: eye, picture: part(true) });
            let scene = Scene { placements, ..Scene::default() };
            terminal.draw(|frame| pictures.draw(frame, scene, &pal, step, started + Duration::from_secs(step), |_| Box::new(|width: u32, height: u32, _: f32| Pixmap::new(width, height)))).unwrap();
            if let Some(slot) = pictures.slots.get(&eye)
                && seen.last() != Some(&slot.key)
            {
                seen.push(slot.key);
            }
            thread::sleep(Duration::from_millis(40));
        }
        assert!(seen.len() >= 20, "the eye was redrawn {} times in 25 frames with seven glowing panels", seen.len());
    }

    #[test]
    fn an_eye_slower_than_a_frame_does_not_wait_for_the_next() {
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Kitty);
        let mut pictures = Pictures::start(picker);
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        let eye = Rect::new(20, 1, 30, 8);
        let pal = Palette::labra();
        let mut seen = Vec::new();
        for step in 0..40u64 {
            let scene = Scene { placements: vec![Placement { rect: eye, picture: part(true) }], ..Scene::default() };
            let slow = |_| -> Paint {
                Box::new(|width: u32, height: u32, _: f32| {
                    thread::sleep(FRAME * 6 / 5);
                    Pixmap::new(width, height)
                })
            };
            terminal.draw(|frame| pictures.draw(frame, scene, &pal, step, Instant::now(), slow)).unwrap();
            if let Some(slot) = pictures.slots.get(&eye)
                && seen.last() != Some(&slot.key)
            {
                seen.push(slot.key);
            }
            thread::sleep(FRAME);
        }
        assert!(seen.len() >= 24, "the eye was shown {} times in 40 frames", seen.len());
    }
}
