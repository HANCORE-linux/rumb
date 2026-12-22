use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use ratatui::style::Color;

use crate::palette::{Palette, mix};

const BUNDLED: &str = include_str!("../themes.json");

pub struct Theme {
    pub palette: Palette,
    pub generation: u64,
    pub name: String,
    live: Option<Live>,
}

struct Live {
    colors: PathBuf,
    name: PathBuf,
    stamp: Option<(SystemTime, String, bool)>,
    checked: Instant,
}

impl Theme {
    fn fixed(name: &str, palette: Palette) -> Self {
        Theme { palette: readable_text(palette), generation: 0, name: name.to_string(), live: None }
    }

    pub fn switch(&mut self, name: &str) -> bool {
        let Ok(next) = pick(Some(name)) else { return false };
        let generation = self.generation + 1;
        *self = next;
        self.generation = generation;
        true
    }

    pub fn refresh(&mut self, now: Instant) -> bool {
        let Some(live) = &mut self.live else { return false };
        if now.saturating_duration_since(live.checked) < Duration::from_secs(1) {
            return false;
        }
        live.checked = now;
        let stamp = stamp(live);
        if stamp.is_none() || stamp == live.stamp {
            return false;
        }
        let Some(palette) = read_live(live) else { return false };
        live.stamp = stamp;
        self.palette = palette;
        self.generation += 1;
        true
    }
}

fn bundled() -> BTreeMap<String, HashMap<String, String>> {
    serde_json::from_str(BUNDLED).unwrap_or_default()
}

pub fn names() -> Vec<String> {
    let mut names: Vec<String> = std::iter::once("labra".to_string()).chain(bundled().into_keys()).collect();
    names.sort();
    names.dedup();
    names
}

pub fn choices() -> Vec<String> {
    let mut names = names();
    if current().is_some() {
        names.insert(0, "system".to_string());
    }
    names
}

pub fn matches(name: &str, filter: &str) -> bool {
    name.to_lowercase().contains(&filter.to_lowercase())
}

pub fn matching(filter: &str) -> Vec<String> {
    choices().into_iter().filter(|name| matches(name, filter)).collect()
}

pub fn pick(requested: Option<&str>) -> Result<Theme, String> {
    match requested {
        Some("system" | "omarchy") => live().ok_or_else(|| "no Omarchy theme found".to_string()),
        Some(name) => named(name).map(|palette| Theme::fixed(name, palette)).ok_or_else(|| format!("unknown theme: {name} (rumb --themes lists them)")),
        None => Ok(saved().and_then(|name| pick(Some(&name)).ok()).or_else(live).unwrap_or_else(|| Theme::fixed("labra", Palette::labra()))),
    }
}

fn saved_file() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|dir| dir.is_absolute()).or_else(|| home().map(|home| home.join(".config")))?;
    Some(config.join("rumb/theme"))
}

fn saved() -> Option<String> {
    let name = std::fs::read_to_string(saved_file()?).ok()?;
    Some(name.trim().to_string()).filter(|name| !name.is_empty())
}

pub fn save(name: &str) -> std::io::Result<()> {
    let file = saved_file().ok_or_else(|| std::io::Error::other("HOME is not set"))?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, format!("{name}\n"))
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from)
}

fn named(name: &str) -> Option<Palette> {
    match name {
        "labra" => Some(Palette::labra()),
        "paper" => Some(Palette::paper()),
        _ => bundled().get(name).and_then(derive),
    }
}

fn current() -> Option<PathBuf> {
    let home = home()?;
    [".local/state/omarchy/current", ".config/omarchy/current"].into_iter().map(|dir| home.join(dir)).find(|dir| dir.join("theme/colors.toml").is_file())
}

fn live() -> Option<Theme> {
    let current = current()?;
    let mut live = Live { colors: current.join("theme/colors.toml"), name: current.join("theme.name"), stamp: None, checked: Instant::now() };
    live.stamp = stamp(&live);
    let palette = read_live(&live)?;
    Some(Theme { palette, generation: 0, name: "system".to_string(), live: Some(live) })
}

fn stamp(live: &Live) -> Option<(SystemTime, String, bool)> {
    let modified = std::fs::metadata(&live.colors).and_then(|meta| meta.modified()).ok()?;
    let name = std::fs::read_to_string(&live.name).unwrap_or_default().trim().to_string();
    Some((modified, name, live.colors.with_file_name("light.mode").is_file()))
}

fn read_live(live: &Live) -> Option<Palette> {
    if std::fs::read_to_string(&live.name).is_ok_and(|name| name.trim().eq_ignore_ascii_case("labra")) {
        return Some(readable_text(Palette::labra()));
    }
    let text = std::fs::read_to_string(&live.colors).ok()?;
    let light = live.colors.with_file_name("light.mode").is_file();
    derive(&resolve(parse(&text), light)).map(readable_text)
}

fn parse(text: &str) -> HashMap<String, String> {
    let mut colors = HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let key: String = key.chars().filter(|c| !matches!(c, '"' | '\'' | ' ' | '\t')).collect();
        if key.is_empty() || key.starts_with('#') {
            continue;
        }
        let value = match value.find(['"', '\'']) {
            Some(start) => {
                let rest = &value[start + 1..];
                rest[..rest.find(['"', '\'']).unwrap_or(rest.len())].to_string()
            }
            None => value.trim().to_string(),
        };
        colors.insert(key, value);
    }
    colors
}

fn resolve(mut c: HashMap<String, String>, light_file: bool) -> HashMap<String, String> {
    c.retain(|_, value| !value.is_empty());
    let alias = |c: &mut HashMap<String, String>, key: &str, from: &str| {
        if !c.contains_key(key)
            && let Some(value) = c.get(from).cloned()
        {
            c.insert(key.to_string(), value);
        }
    };
    for (key, short) in [
        ("background", "bg"),
        ("foreground", "fg"),
        ("lighter_background", "lighter_bg"),
        ("dark_foreground", "dark_fg"),
        ("light_foreground", "light_fg"),
        ("bright_foreground", "bright_fg"),
    ] {
        alias(&mut c, key, short);
    }
    alias(&mut c, "background", "color0");
    alias(&mut c, "foreground", "color7");
    for (key, from) in [("color0", "background"), ("color7", "foreground")] {
        if let Some(value) = c.get(from).cloned() {
            c.insert(key.to_string(), value);
        }
    }
    for (key, from) in [("red", "color1"), ("green", "color2"), ("yellow", "color3"), ("blue", "color4"), ("magenta", "color5"), ("cyan", "color6"), ("bright_red", "color9"), ("magenta", "purple")] {
        alias(&mut c, key, from);
    }
    for (key, chain) in [
        ("light_foreground", &["color7", "foreground"][..]),
        ("bright_foreground", &["color15", "foreground"]),
        ("lighter_background", &["color0", "background"]),
        ("dark_foreground", &["color8", "foreground"]),
        ("muted", &["color8", "dark_foreground"]),
        ("selection", &["selection_background", "color8", "color0", "background"]),
    ] {
        for from in chain {
            alias(&mut c, key, from);
        }
    }
    if !c.contains_key("mode") {
        let light = light_file
            || c.get("background").and_then(|value| hex(value)).is_some_and(|color| match color {
                Color::Rgb(r, g, b) => u32::from(r) + u32::from(g) + u32::from(b) > 382,
                _ => false,
            });
        let mode = c.get("theme_type").cloned().unwrap_or_else(|| if light { "light" } else { "dark" }.to_string());
        c.insert("mode".to_string(), mode);
    }
    c
}

fn derive(c: &HashMap<String, String>) -> Option<Palette> {
    let color = |key: &str| c.get(key).and_then(|value| hex(value));
    let (page, ink) = (color("background")?, color("foreground")?);
    let dark = c.get("mode").is_none_or(|mode| mode != "light");
    let panel = if dark { mix(page, ink, 0.035) } else { mix(page, Color::Rgb(255, 255, 255), 0.35) };
    let ramp = |t: f64| mix(panel, ink, t);
    let theme_accent = color("accent").or(color("blue")).unwrap_or(ink);
    let (red, yellow) = (color("red").unwrap_or(theme_accent), color("yellow").unwrap_or(theme_accent));
    let signal = std::iter::once(theme_accent)
        .chain(["magenta", "blue", "cyan", "green"].into_iter().filter_map(color))
        .find(|candidate| apart(*candidate, red) && apart(*candidate, yellow))
        .unwrap_or(theme_accent);
    let ok = color("green").unwrap_or(ink);
    let signal = if signal == ok { unlike_ok(["magenta", "blue", "cyan"].into_iter().filter_map(color), ok, red, yellow).unwrap_or(signal) } else { signal };
    let accent = legible(signal, panel, ink);
    let relation = legible(ok, panel, ink);
    let taken = [red, yellow, ok, signal];
    let eye = ["cyan", "blue", "magenta"].into_iter().filter_map(color).find(|candidate| taken.iter().all(|other| apart(*candidate, *other) && candidate != other)).map_or(ramp(0.7), |candidate| legible(candidate, panel, ink));
    Some(Palette {
        page,
        panel,
        kpi: ramp(0.05),
        bar: ramp(0.095),
        bar_text: color("light_foreground").unwrap_or(ink),
        ink,
        ink2: ramp(0.7),
        label: ramp(0.51),
        faint: ramp(0.39),
        rule: ramp(0.24),
        grid: ramp(0.095),
        teal: accent,
        select: mix(page, ink, 0.12),
        alert: legible(red, panel, ink),
        warn: legible(yellow, panel, ink),
        relation,
        ok: relation,
        options: color("bright_red").unwrap_or_else(|| mix(red, Color::Rgb(255, 255, 255), 0.2)),
        eye,
    })
}

fn hex(value: &str) -> Option<Color> {
    let digits = value.strip_prefix('#')?;
    if digits.len() != 6 {
        return None;
    }
    let rgb = u32::from_str_radix(digits, 16).ok()?;
    Some(Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8))
}

fn luminance(color: Color) -> f64 {
    let Color::Rgb(r, g, b) = color else { return 0.0 };
    let channel = |value: u8| {
        let s = f64::from(value) / 255.0;
        if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

fn hue_saturation(color: Color) -> (f64, f64) {
    let Color::Rgb(r, g, b) = color else { return (0.0, 0.0) };
    let (r, g, b) = (f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let delta = max - min;
    if delta == 0.0 {
        return (0.0, 0.0);
    }
    let saturation = delta / (1.0 - (max + min - 1.0).abs());
    let sector = if max == r {
        ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    (sector * 60.0, saturation)
}

/// A strong color for problems that nobody takes for ok, when the theme has one.
fn unlike_ok(colors: impl Iterator<Item = Color>, ok: Color, red: Color, yellow: Color) -> Option<Color> {
    let strong = |color: Color| hue_saturation(color).1 >= 0.2;
    let clear: Vec<Color> = colors.filter(|color| strong(*color) && strong(ok) && apart(*color, ok) && apart(*color, red)).collect();
    clear.iter().find(|color| apart(**color, yellow)).or(clear.first()).copied()
}

fn apart(a: Color, b: Color) -> bool {
    let ((hue_a, saturation_a), (hue_b, saturation_b)) = (hue_saturation(a), hue_saturation(b));
    let distance = (hue_a - hue_b).abs() % 360.0;
    saturation_a < 0.2 || saturation_b < 0.2 || distance.min(360.0 - distance) >= 20.0
}

fn contrast(a: Color, b: Color) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn legible(color: Color, against: Color, toward: Color) -> Color {
    (0..=10).map(|step| mix(color, toward, f64::from(step) / 10.0)).find(|candidate| contrast(*candidate, against) >= 3.0).unwrap_or(toward)
}

pub const TEXT_CONTRAST: f64 = 4.5;
const TEXT_STEP: f64 = 1.25;

fn worst_contrast(color: Color, backgrounds: &[Color]) -> f64 {
    backgrounds.iter().map(|background| contrast(color, *background)).fold(f64::INFINITY, f64::min)
}

pub fn readable(color: Color, backgrounds: &[Color], target: f64, toward: Color) -> Color {
    (0..=40).map(|step| mix(color, toward, f64::from(step) / 40.0)).find(|candidate| worst_contrast(*candidate, backgrounds) >= target).unwrap_or(toward)
}

fn readable_text(mut pal: Palette) -> Palette {
    pal.select = mix(pal.page, pal.ink, 0.12);
    let tiles = [pal.page, pal.panel, pal.kpi];
    let rows = [pal.page, pal.panel, pal.kpi, pal.select];
    pal.faint = readable(pal.faint, &tiles, TEXT_CONTRAST, pal.ink);
    pal.label = readable(pal.label, &tiles, (worst_contrast(pal.faint, &tiles) * TEXT_STEP).max(TEXT_CONTRAST), pal.ink);
    pal.ink2 = readable(pal.ink2, &tiles, (worst_contrast(pal.label, &tiles) * TEXT_STEP).max(TEXT_CONTRAST), pal.ink);
    pal.teal = readable(pal.teal, &rows, TEXT_CONTRAST, pal.ink);
    pal.alert = readable(pal.alert, &rows, TEXT_CONTRAST, pal.ink);
    pal.warn = readable(pal.warn, &rows, TEXT_CONTRAST, pal.ink);
    pal.ok = readable(pal.ok, &rows, TEXT_CONTRAST, pal.ink);
    pal.options = readable(pal.options, &[pal.page], TEXT_CONTRAST, pal.ink);
    let (white, black) = (Color::Rgb(255, 255, 255), Color::Rgb(0, 0, 0));
    let away = if contrast(white, pal.bar) >= contrast(black, pal.bar) { white } else { black };
    pal.bar_text = readable(pal.bar_text, &[pal.bar], TEXT_CONTRAST, away);
    pal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_mode_marker_counts_as_a_change() {
        let dir = std::env::temp_dir().join(format!("rumb-theme-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("theme")).unwrap();
        std::fs::write(dir.join("theme/colors.toml"), "background = \"#101010\"\nforeground = \"#e0e0e0\"\n").unwrap();
        std::fs::write(dir.join("theme.name"), "test\n").unwrap();
        let live = Live { colors: dir.join("theme/colors.toml"), name: dir.join("theme.name"), stamp: None, checked: Instant::now() };
        let before = stamp(&live);
        std::fs::write(dir.join("theme/light.mode"), "").unwrap();
        let after = stamp(&live);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_ne!(before, after);
    }

    #[test]
    fn every_bundled_theme_gives_a_palette() {
        let themes = bundled();
        assert!(themes.len() >= 49);
        assert!(["banish", "blackturq", "labra", "catppuccin", "solitude", "whitegold"].iter().all(|name| themes.contains_key(*name)));
        for (name, colors) in &themes {
            assert!(derive(colors).is_some(), "{name}");
        }
        for name in names() {
            assert!(named(&name).is_some(), "{name}");
        }
    }

    #[test]
    fn every_palette_keeps_text_readable_and_graded() {
        for name in names().into_iter().chain(["paper".to_string()]) {
            let pal = readable_text(named(&name).unwrap());
            let tiles = [pal.page, pal.panel, pal.kpi];
            let rows = [pal.page, pal.panel, pal.kpi, pal.select];
            let (faint, label, ink2) = (worst_contrast(pal.faint, &tiles), worst_contrast(pal.label, &tiles), worst_contrast(pal.ink2, &tiles));
            for (role, value) in [("faint", faint), ("label", label), ("ink2", ink2), ("teal", worst_contrast(pal.teal, &rows)), ("alert", worst_contrast(pal.alert, &rows)), ("warn", worst_contrast(pal.warn, &rows)), ("ok", worst_contrast(pal.ok, &rows)), ("page on options", contrast(pal.page, pal.options)), ("ink on select", contrast(pal.ink, pal.select)), ("bar_text", contrast(pal.bar_text, pal.bar))] {
                assert!(value >= TEXT_CONTRAST, "{name} {role} {value:.2}");
            }
            assert!(faint < label && label <= ink2, "{name}: {faint:.2} {label:.2} {ink2:.2}");
        }
    }

    #[test]
    fn the_pupil_code_stays_readable_in_every_theme() {
        for name in names().into_iter().chain(["paper".to_string()]) {
            let (fill, head, tail) = crate::ink::pupil_inks(&readable_text(named(&name).unwrap()));
            let (head, tail) = (contrast(head, fill), contrast(tail, fill));
            assert!(head >= TEXT_CONTRAST && tail >= TEXT_CONTRAST, "{name}: head {head:.2} tail {tail:.2}");
        }
    }

    #[test]
    fn problems_color_moves_away_from_red_and_yellow() {
        let colors = |accent: &str| -> HashMap<String, String> {
            [("background", "#232631"), ("foreground", "#e5d9d6"), ("accent", accent), ("red", "#cf8094"), ("yellow", "#ccc490"), ("magenta", "#c298d7")]
                .into_iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        };
        let shared = derive(&colors("#cf8094")).unwrap();
        assert!(apart(shared.teal, shared.alert) && apart(shared.teal, shared.warn));
        assert_eq!(shared.teal, legible(Color::Rgb(0xc2, 0x98, 0xd7), shared.panel, shared.ink));
        let own = derive(&colors("#86bed3")).unwrap();
        assert_eq!(own.teal, legible(Color::Rgb(0x86, 0xbe, 0xd3), own.panel, own.ink));
        for name in ["labra", "banish", "catppuccin"] {
            let theme = &bundled()[name];
            assert_eq!(derive(theme).unwrap().teal, legible(hex(&theme["accent"]).unwrap(), derive(theme).unwrap().panel, derive(theme).unwrap().ink), "{name}");
        }
    }

    #[test]
    fn problems_do_not_look_like_ok() {
        let themes = bundled();
        let source = |name: &str, key: &str| {
            let pal = derive(&themes[name]).unwrap();
            (pal.teal, legible(hex(&themes[name][key]).unwrap(), pal.panel, pal.ink))
        };
        for name in ["jade-horse", "oxocarbon"] {
            let (problem, magenta) = source(name, "magenta");
            assert_eq!(problem, magenta, "{name}");
        }
        for name in ["dos-moos", "greek-noir"] {
            let (problem, accent) = source(name, "accent");
            assert_eq!(problem, accent, "{name} has no other strong color");
        }
        let same: Vec<_> = themes.iter().filter(|(_, theme)| derive(theme).is_some_and(|pal| pal.teal == pal.ok)).map(|(name, _)| name.as_str()).collect();
        assert_eq!(same.len(), 2, "{same:?}");
    }

    #[test]
    fn the_eye_takes_a_free_color_of_the_theme() {
        let mut own = 0;
        for (name, theme) in bundled() {
            let pal = derive(&theme).unwrap();
            assert!(contrast(pal.eye, pal.panel) >= 3.0, "{name}");
            if pal.eye == mix(pal.panel, pal.ink, 0.7) {
                continue;
            }
            own += 1;
            let source = ["cyan", "blue", "magenta"].iter().filter_map(|key| theme.get(*key).and_then(|value| hex(value))).find(|color| legible(*color, pal.panel, pal.ink) == pal.eye);
            let source = source.unwrap_or_else(|| panic!("{name} takes no color of its own"));
            for key in ["red", "yellow", "green"] {
                if let Some(color) = theme.get(key).and_then(|value| hex(value)) {
                    assert!(apart(source, color) && source != color, "{name} {key}");
                }
            }
        }
        assert_eq!(own, 38);
        assert_eq!(derive(&bundled()["labra"]).unwrap().eye, Color::Rgb(0x7d, 0x7a, 0x56));
    }

    #[test]
    fn resolves_like_omarchy() {
        let ansi = resolve(parse("background = \"#101010\"\ncolor1 = '#aa0000'\ncolor8 = \"#555555\" # muted\n"), false);
        assert_eq!(ansi["red"], "#aa0000");
        assert!(!ansi.contains_key("bright_red"));
        assert_eq!(resolve(parse("color9 = \"#ff5555\"\n"), false)["bright_red"], "#ff5555");
        assert_eq!(ansi["muted"], "#555555");
        assert_eq!(ansi["dark_foreground"], "#555555");
        assert_eq!(ansi["mode"], "dark");
        let named = resolve(parse("background = \"#f0f0f0\"\nforeground = \"#202020\"\naccent = \"#3366cc\"\n"), false);
        assert_eq!(named["mode"], "light");
        assert_eq!(named["light_foreground"], "#202020");
        assert_eq!(named["lighter_background"], "#f0f0f0");
    }
}
