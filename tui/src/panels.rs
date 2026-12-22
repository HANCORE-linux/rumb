//! The pictures around the eye: processor, memory, graphics and network.
//! Each panel is drawn in design units, 540 wide and 346 high.

use std::collections::VecDeque;

use crate::canvas::{Canvas, Pt, blend, gray, lerp, on_circle, smooth};
use crate::hardware::{Hardware, SPAN};

pub const WIDE: f32 = 540.0;
pub const HIGH: f32 = 346.0;
const GIB: f32 = 1_073_741_824.0;
const MIB: f32 = 1_048_576.0;
const RIDGES: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Panel {
    Cpu,
    Ram,
    Gpu,
    Net,
}

/// A part of the last 45 seconds: where it begins on the axis, and its values.
struct Series {
    from: f32,
    values: Vec<f32>,
}

impl Series {
    /// The span that ends `back` seconds before the newest value, as shares of `full`.
    /// While the next second runs, `since` moves the values from now into the past.
    fn new(values: &VecDeque<f32>, back: usize, full: f32, since: f32) -> Option<Self> {
        let end = values.len().checked_sub(back + 1)?;
        let first = end.saturating_sub(SPAN);
        let value = |index: usize| (values[index.min(values.len() - 1)] / full).clamp(0.0, 1.0);
        let mut part: Vec<f32> = (first..end).map(|index| lerp(value(index), value(index + 1), since)).collect();
        part.push(if end == 0 { value(0) } else { lerp(value(end - 1), value(end), eased(since)) });
        (part.len() > 1).then(|| Series { from: 1.0 - (part.len() - 1) as f32 / SPAN as f32, values: part })
    }

    fn at(&self, share: f32) -> f32 {
        let x = share.clamp(0.0, 1.0) * (self.values.len() - 1) as f32;
        let (i, u) = (x as usize, x.fract());
        let value = |index: usize| self.values[index.min(self.values.len() - 1)];
        let (a, b, c, d) = (value(i.saturating_sub(1)), value(i), value(i + 1), value(i + 2));
        (b + 0.5 * u * (c - a + u * (2.0 * a - 5.0 * b + 4.0 * c - d + u * (3.0 * (b - c) + d - a)))).clamp(0.0, 1.0)
    }

    /// The point of the curve at a share of its own length.
    fn point(&self, share: f32, left: f32, width: f32, base: f32, height: f32) -> Pt {
        (left + width * (self.from + (1.0 - self.from) * share), base - height * self.at(share))
    }

    fn last(&self) -> f32 {
        self.values.last().copied().unwrap_or(0.0)
    }
}

/// A new value takes half a second to arrive.
fn eased(since: f32) -> f32 {
    smooth(since / 0.46)
}

fn newest(values: &VecDeque<f32>, since: f32) -> Option<f32> {
    let last = *values.back()?;
    Some(lerp(values.get(values.len().wrapping_sub(2)).copied().unwrap_or(last), last, eased(since)))
}

pub fn corners(canvas: &mut Canvas, x: f32, y: f32, w: f32, h: f32, length: f32) {
    let color = canvas.pal.faint;
    for (cx, dx) in [(x, length), (x + w, -length)] {
        for (cy, dy) in [(y, length), (y + h, -length)] {
            canvas.line((cx, cy), (cx + dx, cy), color, 1.0, 1.2);
            canvas.line((cx, cy), (cx, cy + dy), color, 1.0, 1.2);
        }
    }
}

pub fn panel(canvas: &mut Canvas, x: f32, y: f32, w: f32, h: f32, title: &str, right: &str) {
    let pal = canvas.pal;
    canvas.line((x, y), (x + w, y), pal.rule, 1.0, 1.1);
    canvas.line((x, y + h), (x + w, y + h), pal.grid, 1.0, 1.0);
    corners(canvas, x, y, w, h, 7.0);
    canvas.line((x, y + 34.0), (x + w, y + 34.0), pal.grid, 1.0, 1.0);
    canvas.left(x + 16.0, y + 17.0, 15.0, pal.ink, title);
    canvas.right(x + w - 16.0, y + 17.0, 14.0, pal.ink2, right);
}

fn whole(canvas: &mut Canvas, size: Pt, title: &str, right: &str) {
    panel(canvas, 0.0, 0.0, size.0, size.1, title, right);
}

fn joined(parts: &[Option<String>]) -> String {
    parts.iter().flatten().map(String::as_str).collect::<Vec<_>>().join("  ·  ")
}

/// Whether there is room for the line below the chart.
fn footed(size: Pt) -> bool {
    size.1 >= 300.0
}

fn plot(canvas: &mut Canvas, size: Pt) -> (f32, f32, f32, f32) {
    let full = footed(size);
    let (x, y, w, h) = if full { (14.0, 94.0, size.0 - 28.0, size.1 - 138.0) } else { (14.0, 84.0, size.0 - 28.0, size.1 - 87.0) };
    let color = canvas.pal.grid;
    canvas.line((x, y), (x + w, y), color, 1.0, 1.0);
    if full {
        canvas.line((x, y + h), (x + w, y + h), color, 1.0, 1.0);
    }
    (x, y, w, h)
}

fn footer(canvas: &mut Canvas, size: Pt, left: &str, right: &str) {
    let pal = canvas.pal;
    if !footed(size) {
        return;
    }
    canvas.left(14.0, size.1 - 17.0, 13.0, pal.ink2, left);
    canvas.right(size.0 - 14.0, size.1 - 17.0, 13.0, pal.ink2, right);
}

fn footer_line(canvas: &mut Canvas, size: Pt) {
    let color = canvas.pal.grid;
    if footed(size) {
        canvas.line((14.0, size.1 - 34.0), (size.0 - 14.0, size.1 - 34.0), color, 1.0, 1.0);
    }
}

fn load_and_temp(canvas: &mut Canvas, size: Pt, load: Option<f32>, temp: Option<f32>) {
    let pal = canvas.pal;
    if let Some(load) = load {
        canvas.left(14.0, if footed(size) { 62.0 } else { 59.0 }, 30.0, pal.ink, &format!("{load:.0}%"));
        canvas.left(104.0, if footed(size) { 68.0 } else { 65.0 }, 13.5, pal.ink2, "load");
    }
    if let Some(temp) = temp {
        canvas.right(size.0 - 14.0, if footed(size) { 62.0 } else { 59.0 }, 24.0, pal.ink, &format!("{temp:.0} °C"));
        canvas.right(size.0 - 108.0, if footed(size) { 68.0 } else { 65.0 }, 13.5, pal.ink2, "temp");
    }
}

fn times(canvas: &mut Canvas, x: f32, w: f32, y: f32) {
    let color = canvas.pal.ink2;
    for (i, label) in ["-45s", "-30s", "-15s", "now"].iter().enumerate() {
        canvas.text(x + w * i as f32 / 3.0, y, 12.0, color, [0.0, 0.5, 0.5, 1.0][i], label);
    }
}

fn average_and_peak(values: &VecDeque<f32>) -> Option<(f32, f32)> {
    (!values.is_empty()).then(|| (values.iter().sum::<f32>() / values.len() as f32, values.iter().copied().fold(0.0, f32::max)))
}

pub fn paint(canvas: &mut Canvas, which: Panel, hardware: &Hardware, since: f32, focused: bool, size: Pt) {
    match which {
        Panel::Cpu => cpu(canvas, hardware, since, size),
        Panel::Ram => ram(canvas, hardware, size),
        Panel::Gpu => gpu(canvas, hardware, since, size),
        Panel::Net => net(canvas, hardware, since, size),
    }
    if focused {
        crate::tiles::focus(canvas, 0.0, 0.0, size.0, size.1);
    }
}

fn cpu(canvas: &mut Canvas, hardware: &Hardware, since: f32, size: Pt) {
    let pal = canvas.pal;
    let now = &hardware.now;
    let threads = (!now.threads.is_empty()).then(|| format!("{} threads", now.threads.len()));
    whole(canvas, size, "CPU", &joined(&[threads, now.ghz.map(|ghz| format!("{ghz:.2} GHz"))]));
    load_and_temp(canvas, size, newest(&hardware.load, since), now.cpu_temp);
    let (bx, by, bw, bh) = plot(canvas, size);
    let (gx, gy, gw, gh) = (bx + 10.0, by + 14.0, bw - 62.0, bh - 48.0);
    for s in 0..=4 {
        let y = gy + gh * s as f32 / 4.0;
        canvas.line((gx, y), (gx + gw, y), pal.grid, 1.0, 1.0);
    }
    for s in 0..=3 {
        let x = gx + gw * s as f32 / 3.0;
        canvas.line((x, gy), (x, gy + gh), pal.grid, 1.0, 1.0);
        canvas.line((x, gy + gh), (x, gy + gh + 4.0), pal.faint, 1.0, 1.0);
    }
    for (y, label) in [(gy + 4.0, "100%"), (gy + gh * 0.5, "50%"), (gy + gh - 2.0, "0%")].into_iter().filter(|(_, label)| gh >= 48.0 || *label != "50%") {
        canvas.right(bx + bw - 6.0, y, 12.0, pal.ink2, label);
    }
    if let Some(series) = Series::new(&hardware.load, 0, 100.0, since) {
        for j in 0..=8 {
            let f = j as f32 / 8.0;
            let point = |s: f32| series.point(s, gx, gw, gy + gh, 12.0 + (gh - 20.0) * f);
            let front = j == 8;
            canvas.curve(240, point, gray(pal, if front { 0.93 } else { 0.16 + 0.34 * f * f }), if front { 2.0 } else { 1.12 });
            if front {
                canvas.glow_dot(point(1.0), 3.6, pal.ink);
            }
        }
    }
    times(canvas, gx, gw, by + bh - 11.0);
    footer_line(canvas, size);
    let sums = average_and_peak(&hardware.load).map(|(average, peak)| format!("avg {average:.0}%  ·  peak {peak:.0}%"));
    footer(canvas, size, "contours  ·  load 0–100%", &sums.unwrap_or_default());
}

/// A size in GiB, without a decimal when it is a whole number.
pub fn gib(value: f32) -> String {
    if (value - value.round()).abs() < 0.05 { format!("{value:.0}") } else { format!("{value:.1}") }
}

fn ram(canvas: &mut Canvas, hardware: &Hardware, size: Pt) {
    let pal = canvas.pal;
    let Some(memory) = hardware.now.memory else {
        whole(canvas, size, "RAM", "");
        return;
    };
    let gigs = |bytes: u64| bytes as f32 / GIB;
    let total = gigs(memory.total).max(0.001);
    let (active, buffers, free) = (gigs(memory.total.saturating_sub(memory.available)), gigs(memory.buffers), gigs(memory.free));
    let used = (total - free).max(active);
    let cache = (used - active - buffers).max(0.0);
    whole(canvas, size, "RAM", &format!("{} GiB total", gib(total)));
    canvas.left(14.0, if footed(size) { 62.0 } else { 59.0 }, 30.0, pal.ink, &format!("{used:.1} GiB"));
    canvas.right(size.0 - 14.0, if footed(size) { 62.0 } else { 59.0 }, 21.0, pal.ink2, &format!("{free:.1} GiB free"));
    let (bx, by, bw, bh) = plot(canvas, size);

    let swap = if memory.swap_total > 0 { memory.swap_used as f32 / memory.swap_total as f32 } else { 0.0 };
    let shares = [active / total, (active + cache) / total, used / total];
    let full = bh > 190.0;
    if full {
        let centre = (bx + 98.0, by + bh * 0.5);
        let (start, sweep) = (-0.375, 0.75);
        for k in 0..=4 {
            let turn = start + sweep * k as f32 / 4.0;
            canvas.line(on_circle(centre, 76.0, turn), on_circle(centre, 82.0, turn), pal.faint, 1.0, 1.2);
        }
        for i in 0..36 {
            let f = (i as f32 + 0.5) / 36.0;
            let color = [pal.ink, pal.ink2, pal.faint, pal.grid][shares.iter().filter(|share| f > **share).count()];
            canvas.line(on_circle(centre, 56.0, start + sweep * f), on_circle(centre, 72.0, start + sweep * f), color, 1.0, 4.3);
        }
        let edge = start + sweep * shares[2];
        canvas.line(on_circle(centre, 52.0, edge), on_circle(centre, 78.0, edge), pal.ink, 1.0, 1.7);
        canvas.glow_dot(on_circle(centre, 78.0, edge), 2.5, pal.ink);
        canvas.arc(centre, 44.0, start, start + sweep, pal.rule, 2.0);
        if swap > 0.0 {
            canvas.arc(centre, 44.0, start, start + sweep * swap.clamp(0.02, 1.0), pal.ink2, 2.8);
        }
        canvas.mid(centre.0, centre.1 - 7.0, 23.0, pal.ink, &format!("{:.0}%", 100.0 * shares[2]));
        canvas.mid(centre.0, centre.1 + 17.0, 11.5, pal.ink2, "used");
        canvas.mid(centre.0, centre.1 + 65.0, 11.0, pal.ink2, "RESERVE");
        canvas.line((bx + 198.0, by + 14.0), (bx + 198.0, by + bh - 14.0), pal.grid, 1.0, 1.0);
    }

    let (mx, my, mw) = if full { (bx + 214.0, by + 26.0, bw - 224.0) } else { (bx + 6.0, by + 28.0, bw - 12.0) };
    let (columns, rows) = if full { (16usize, 4usize) } else { (32, 2) };
    let cell = total / (columns * rows) as f32;
    if full {
        canvas.left(mx, by + 13.0, 11.5, pal.ink2, "MEMORY BANK");
    }
    let cell_name = if cell >= 0.995 { format!("{} GiB", gib(cell)) } else { format!("{:.0} MiB", cell * 1024.0) };
    canvas.right(mx + mw, by + 13.0, 11.5, pal.ink2, &format!("64 × {cell_name}"));
    let (cw, ch) = ((mw - 4.0 * (columns - 1) as f32) / columns as f32, 19.0);
    let cells = |amount: f32| (amount / cell).round() as usize;
    let limits = [cells(active), cells(active + cache), cells(used)];
    for index in 0..columns * rows {
        let (x, y) = (mx + (index % columns) as f32 * (cw + 4.0), my + (index / columns) as f32 * (ch + 5.0));
        match limits.iter().filter(|limit| index >= **limit).count() {
            0 => canvas.rect(x, y, cw, ch, gray(pal, 0.92)),
            1 => {
                canvas.rect(x, y, cw, ch, pal.ink2);
                canvas.rect(x + 2.0, y + 2.0, cw - 4.0, ch - 4.0, blend(pal.page, pal.ink2, 0.52));
            }
            2 => canvas.rect(x, y, cw, ch, pal.faint),
            _ => {
                canvas.rect(x, y, cw, ch, pal.grid);
                canvas.dot((x + cw * 0.5, y + ch * 0.5), 1.0, pal.rule, 1.0);
            }
        }
    }
    let ruler = my + rows as f32 * (ch + 5.0) + 4.0;
    let ruled = bh > 98.0;
    if ruled {
        canvas.line((mx, ruler), (mx + mw, ruler), pal.rule, 1.0, 1.0);
    }
    for i in (0..=4).filter(|_| ruled) {
        let share = i as f32 / 4.0;
        let x = mx + mw * share;
        canvas.line((x, ruler - 3.0), (x, ruler + 3.0), pal.faint, 1.0, 1.0);
        let unit = if i == 4 { "G" } else { "" };
        canvas.text(x, ruler + 14.0, 11.0, pal.ink2, [0.0, 0.5, 0.5, 0.5, 1.0][i], &format!("{}{unit}", gib(total * share)));
    }
    let legend = if full { by + 157.0 } else { by + 13.0 };
    canvas.rect(mx, legend - 4.0, 8.0, 8.0, pal.ink);
    canvas.left(mx + 13.0, legend, 11.5, pal.ink, &format!("active {active:.1}G"));
    canvas.rect(mx + 148.0, legend - 4.0, 8.0, 8.0, pal.ink2);
    canvas.left(mx + 161.0, legend, 11.5, pal.ink2, &format!("cache {:.1}G", cache + buffers));
    if memory.swap_total > 0 && (full || bh > 126.0) {
        let y = if full { by + 186.0 } else { ruler + 36.0 };
        canvas.left(mx, y, 11.5, pal.ink2, "SWAP");
        let (from, wide) = (mx + 46.0, (mw - 122.0 - 2.5 * 15.0) / 16.0);
        let lit = (swap * 16.0).ceil() as usize;
        for i in 0..16 {
            canvas.rect(from + i as f32 * (wide + 2.5), y - 5.0, wide, 10.0, if i < lit { pal.ink2 } else { pal.grid });
        }
        canvas.right(mx + mw, y, 11.5, pal.ink2, &format!("{:.1}/{} G", gigs(memory.swap_used), gib(gigs(memory.swap_total))));
    }
    footer_line(canvas, size);
    footer(canvas, size, "reserve ring  +  memory bank", &format!("buffers {buffers:.1} GiB"));
}

/// A bar of blocks that together stand for `full`.
fn blocks(canvas: &mut Canvas, (x, y, w): (f32, f32, f32), count: usize, gap: f32, value: f32, full: f32) {
    let pal = canvas.pal;
    let wide = (w - gap * (count - 1) as f32) / count as f32;
    let units = (value / full.max(0.001)).clamp(0.0, 1.0) * count as f32;
    for k in 0..count {
        let left = x + k as f32 * (wide + gap);
        canvas.rect(left, y, wide, 15.0, pal.grid);
        let part = units - k as f32;
        if part >= 1.0 {
            canvas.rect(left, y, wide, 15.0, pal.ink2);
        } else if part > 0.08 {
            canvas.rect(left, y, (wide * part).max(2.5), 15.0, pal.ink);
        }
    }
}

fn gauge_axis(canvas: &mut Canvas, x: f32, y: f32, w: f32, full: f32, unit: &str) {
    let color = canvas.pal.faint;
    canvas.left(x, y, 10.5, color, "0");
    canvas.mid(x + w * 0.5, y, 10.5, color, &gib(full * 0.5));
    canvas.right(x + w, y, 10.5, color, &format!("{}{unit}", gib(full)));
}

fn gpu(canvas: &mut Canvas, hardware: &Hardware, since: f32, size: Pt) {
    let pal = canvas.pal;
    let Some(gpu) = &hardware.now.gpu else {
        whole(canvas, size, "GPU", "");
        return;
    };
    let vram = gpu.vram.map(|(used, total)| (used as f32 / GIB, total as f32 / GIB)).filter(|(_, total)| *total > 0.0);
    whole(canvas, size, "GPU", &joined(&[vram.map(|(_, total)| format!("{} GiB", gib(total))), gpu.cap.map(|cap| format!("{cap:.0} W cap"))]));
    load_and_temp(canvas, size, gpu.load.and(newest(&hardware.gpu, since)), gpu.temp);
    let (bx, by, bw, bh) = plot(canvas, size);
    let full = bh > 190.0;
    let (gx, gy, gw, gh) = (bx + 12.0, by + 30.0, bw - 220.0, bh - 60.0);
    canvas.left(gx, by + 14.0, 11.5, pal.ink2, "CORE LOAD");
    canvas.right(gx + gw, by + 14.0, 11.0, pal.faint, "100%");
    for (y, color) in [(gy, pal.grid), (gy + gh * 0.5, pal.grid), (gy + gh, pal.rule)] {
        canvas.line((gx, y), (gx + gw, y), color, 1.0, 1.0);
    }
    const BARS: usize = 24;
    let (step, bar) = (gw / BARS as f32, gw / BARS as f32 - 4.0);
    let series = Series::new(&hardware.gpu, 0, 100.0, since);
    for column in 0..BARS {
        let x = gx + column as f32 * step + 1.5;
        canvas.rect(x, gy, bar, gh, blend(pal.page, pal.grid, 0.55));
        let second = column * SPAN / (BARS - 1);
        let Some((values, index)) = series.as_ref().and_then(|series| Some((&series.values, second.checked_sub(SPAN + 1 - series.values.len())?))) else { continue };
        let load = values[index];
        let peak = values[index.saturating_sub(3)..(index + 3).min(values.len())].iter().copied().fold(load, f32::max);
        let high = (gh * load).max(2.0);
        canvas.rect(x, gy + gh - high, bar, high, if column + 2 >= BARS { pal.ink } else { pal.ink2 });
        canvas.rect(x, gy + gh * (1.0 - peak), bar, 2.4, pal.ink);
    }
    for (x, align, color, label) in [(gx, 0.0, pal.faint, "-45s"), (gx + gw * 25.0 / 45.0, 0.5, pal.faint, "-20s"), (gx + gw, 1.0, pal.ink2, "now")] {
        canvas.text(x, by + bh - 15.0, 11.0, color, align, label);
    }
    let divider = bx + bw - 194.0;
    canvas.line((divider, by + 12.0), (divider, by + bh - 12.0), pal.grid, 1.0, 1.0);
    let (rx, rw) = (divider + 14.0, bx + bw - 26.0 - divider);
    let mut per_cell = None;
    if let Some((used, total)) = vram {
        let count = [1.0, 2.0, 4.0, 8.0].iter().map(|size| (total / size).round() as usize).find(|count| *count <= 24).unwrap_or(24).max(1);
        per_cell = (total >= 1.0).then(|| format!("{} GiB/cell", gib(total / count as f32)));
        canvas.left(rx, by + 18.0, 11.5, pal.ink2, "VRAM");
        canvas.right(rx + rw, by + 18.0, 12.5, pal.ink, &format!("{used:.1}/{}G", gib(total)));
        blocks(canvas, (rx, by + 32.0, rw), count, if count > 12 { 2.0 } else { 3.0 }, used, total);
        if bh > 134.0 {
            gauge_axis(canvas, rx, by + 57.0, rw, total, "G");
        }
    }
    let low = if bh > 134.0 { by + 84.0 } else { by + 18.0 + (bh - 48.0).min(48.0) };
    if let Some(watts) = gpu.watts {
        canvas.left(rx, low, 11.5, pal.ink2, "POWER");
        canvas.right(rx + rw, low, 12.5, pal.ink, &format!("{watts:.0} W"));
        if let Some(cap) = gpu.cap {
            blocks(canvas, (rx, low + 14.0, rw), 10, 3.5, watts, cap);
            if bh > 134.0 {
                gauge_axis(canvas, rx, low + 39.0, rw, cap, "W");
            }
        }
    }
    if let Some((average, peak)) = average_and_peak(&hardware.gpu).filter(|_| full) {
        canvas.line((rx, by + 142.0), (rx + rw, by + 142.0), pal.grid, 1.0, 1.0);
        for (y, name, value) in [(by + 160.0, "avg load", average), (by + 183.0, "peak 45s", peak)] {
            canvas.left(rx, y, 12.0, pal.ink2, name);
            canvas.right(rx + rw, y, 13.0, pal.ink, &format!("{value:.0}%"));
        }
    }
    footer(canvas, size, "peak-hold + gauges", &joined(&[Some("core 0–100%".into()), per_cell]));
}

/// The full scale of a rate: the next 1, 2 or 5 step above the highest value, in bytes per second.
fn scale_of(values: &VecDeque<f32>) -> f32 {
    let most = values.iter().copied().fold(0.0, f32::max) / MIB;
    let mut step = 0.1;
    loop {
        for factor in [1.0, 2.0, 5.0] {
            if most <= step * factor {
                return step * factor * MIB;
            }
        }
        step *= 10.0;
    }
}

fn scale_name(scale: f32) -> String {
    let mib = scale / MIB;
    if mib >= 1.0 { format!("{mib:.0}M") } else { format!("{mib:.1}M") }
}

fn net(canvas: &mut Canvas, hardware: &Hardware, since: f32, size: Pt) {
    let pal = canvas.pal;
    let Some(net) = &hardware.now.net else {
        whole(canvas, size, "NET", "");
        return;
    };
    let speed = net.megabits.map(|megabits| if megabits >= 1000 { format!("{} Gbps", gib(megabits as f32 / 1000.0)) } else { format!("{megabits} Mbps") });
    whole(canvas, size, "NET", &joined(&[Some(net.name.clone()), speed]));
    canvas.left(14.0, if footed(size) { 62.0 } else { 59.0 }, 28.0, pal.ink, &format!("↓ {:.1} MiB/s", newest(&hardware.down, since).unwrap_or(0.0) / MIB));
    canvas.right(size.0 - 14.0, if footed(size) { 62.0 } else { 59.0 }, 21.0, pal.ink2, &format!("↑ {:.1} MiB/s", newest(&hardware.up, since).unwrap_or(0.0) / MIB));
    let (bx, by, bw, bh) = plot(canvas, size);
    let (gx, gw, edge) = (bx + 10.0, bw - 62.0, bx + bw - 6.0);
    let (top, zero, foot) = (by + 14.0, by + 14.0 + (bh - 48.0) * 0.625, by + bh - 34.0);
    for i in 0..=3 {
        let x = gx + gw * i as f32 / 3.0;
        canvas.line((x, top), (x, foot), pal.grid, 1.0, 1.0);
        canvas.line((x, foot), (x, foot + 4.0), pal.faint, 1.0, 1.0);
    }
    canvas.line((gx, top), (gx + gw, top), pal.grid, 1.0, 1.0);
    canvas.line((gx, foot), (gx + gw, foot), pal.grid, 1.0, 1.0);

    let (down_scale, up_scale) = (scale_of(&hardware.down), scale_of(&hardware.up));
    let step = 9.0 * (bh - 48.0) / 160.0;
    let reach = zero - top - step * (RIDGES - 1) as f32;
    for j in (0..RIDGES).rev() {
        let Some(series) = Series::new(&hardware.down, j * SPAN, down_scale, since) else { continue };
        let base = zero - 2.0 - step * j as f32;
        let ridge: Vec<Pt> = (0..=240).map(|i| series.point(i as f32 / 240.0, gx, gw, base, reach - 2.0)).collect();
        let mut body = ridge.clone();
        body.extend([(gx + gw, zero), (ridge[0].0, zero)]);
        canvas.solid(&body, pal.page, 1.0);
        let near = 1.0 - j as f32 / RIDGES as f32;
        if j == 0 {
            canvas.poly(&ridge, pal.ink, 0.10, 6.0);
        }
        canvas.poly(&ridge, gray(pal, 0.18 + 0.75 * near.powi(3)), 1.0, if j == 0 { 2.1 } else { 1.35 });
    }
    canvas.line((gx, zero), (gx + gw, zero), pal.rule, 1.0, 1.2);
    if let Some(series) = Series::new(&hardware.down, 0, down_scale, since) {
        canvas.glow_dot((gx + gw, zero - 2.0 - (reach - 2.0) * series.last()), 3.6, pal.ink);
    }
    if let Some(series) = Series::new(&hardware.up, 0, up_scale, since) {
        for j in 0..=5 {
            let f = j as f32 / 5.0;
            let point = |s: f32| series.point(s, gx, gw, zero + 3.0, -(foot - zero - 3.0) * (0.07 + 0.93 * f));
            if j == 5 {
                let line: Vec<Pt> = (0..=240).map(|i| point(i as f32 / 240.0)).collect();
                canvas.poly(&line, pal.ink, 0.066, 6.0);
                canvas.poly(&line, gray(pal, 0.61), 1.0, 2.0);
                canvas.glow_dot(point(1.0), 2.76, pal.ink);
            } else {
                canvas.curve(240, point, gray(pal, (0.15 + 0.38 * f * f) * 0.66), 1.12);
            }
        }
    }
    for y in [zero - reach, foot] {
        canvas.line((gx + gw, y), (gx + gw + 5.0, y), pal.faint, 1.0, 1.0);
    }
    let scales = bh > 160.0;
    for (y, color, label) in [(zero - reach, pal.ink2, scale_name(down_scale)), (zero - 16.0, pal.ink, "↓ RX".into()), (zero + 16.0, pal.ink2, "↑ TX".into()), (foot - 2.0, pal.ink2, scale_name(up_scale))].into_iter().enumerate().filter(|(index, _)| scales || index % 3 > 0).map(|(_, label)| label) {
        canvas.right(edge, y, 12.0, color, &label);
    }
    times(canvas, gx, gw, by + bh - 11.0);
    footer_line(canvas, size);
    let highest = |values: &VecDeque<f32>| values.iter().rev().take(SPAN + 1).copied().fold(0.0, f32::max) / MIB;
    footer(canvas, size, "each line 45 s older", &format!("peak  ↓ {:.1}  ·  ↑ {:.1} MiB/s", highest(&hardware.down), highest(&hardware.up)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{Sample, demo};
    use crate::palette::Palette;

    fn picture(which: Panel, hardware: &Hardware) -> tiny_skia::Pixmap {
        let pal = Palette::labra();
        let mut canvas = Canvas::page(WIDE as u32, HIGH as u32, 1.0, (0.0, 0.0), &pal).unwrap();
        paint(&mut canvas, which, hardware, 1.0, false, (WIDE, HIGH));
        canvas.pixmap
    }

    #[test]
    fn a_panel_without_values_and_with_few_values_paints() {
        let mut hardware = Hardware::default();
        for which in [Panel::Cpu, Panel::Ram, Panel::Gpu, Panel::Net] {
            picture(which, &hardware);
        }
        hardware.push(Sample::default());
        for second in 0..3 {
            hardware.push(demo(second));
            for which in [Panel::Cpu, Panel::Ram, Panel::Gpu, Panel::Net] {
                picture(which, &hardware);
            }
        }
    }

    #[test]
    fn a_short_history_starts_where_it_began_and_ends_now() {
        let series = Series::new(&VecDeque::from([10.0, 20.0, 30.0]), 0, 100.0, 0.46).unwrap();
        assert!((series.from - (1.0 - 2.0 / SPAN as f32)).abs() < 1e-6);
        assert_eq!((series.at(1.0), series.last()), (0.3, 0.3));
        assert!((series.at(0.0) - 0.146).abs() < 1e-4);
        assert!(Series::new(&VecDeque::from([10.0]), 0, 100.0, 1.0).is_none());
        assert!(Series::new(&VecDeque::from([10.0, 20.0]), 5, 100.0, 1.0).is_none());
    }

    #[test]
    fn the_rate_scale_is_the_next_round_step() {
        let scale = |mib: f32| scale_name(scale_of(&VecDeque::from([mib * MIB])));
        assert_eq!([scale(0.0), scale(0.3), scale(1.0), scale(33.5), scale(120.0)], ["0.1M", "0.5M", "1M", "50M", "200M"]);
    }

    #[test]
    fn panel_sheet() {
        let Some(dir) = std::env::var_os("RUMB_PANELS_SHEET") else { return };
        let dir = std::path::PathBuf::from(dir);
        let hardware = Hardware::demo();
        for which in [Panel::Cpu, Panel::Ram, Panel::Gpu, Panel::Net] {
            let started = std::time::Instant::now();
            for _ in 0..20 {
                picture(which, &hardware);
            }
            eprintln!("{which:?} {:.2} ms", started.elapsed().as_secs_f64() * 50.0);
            picture(which, &hardware).save_png(dir.join(format!("{which:?}.png"))).unwrap();
        }
    }
}
