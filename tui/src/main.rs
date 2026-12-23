mod app;
mod canvas;
mod export;
mod eye;
mod hardware;
mod ink;
mod motion;
mod page;
mod plain;
mod panels;
mod palette;
mod pictures;
mod settings;
mod sixel;
mod source;
mod stage;
mod theme;
mod tiles;
mod window;

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};

use app::{App, Pane};
use motion::Motion;
use source::{Msg, Scan};
use theme::Theme;

static SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(signal: libc::c_int) {
    SIGNAL.store(signal, Ordering::Relaxed);
}

fn catch_signals() {
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        unsafe { libc::signal(signal, handler) };
    }
}

fn watch_terminal() {
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_millis(200));
        let mut input = libc::pollfd { fd: 0, events: 0, revents: 0 };
        let ready = unsafe { libc::poll(&mut input, 1, 0) };
        if ready > 0 && input.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            source::terminate_scan();
            std::process::exit(129);
        }
    });
}

/// The time on the page. It stands still while nobody sees the window, so that everything goes on where it stopped.
#[derive(Default)]
struct Clock {
    behind: Duration,
    stopped: Option<Instant>,
}

impl Clock {
    fn at(&self, real: Instant) -> Instant {
        self.stopped.unwrap_or_else(|| real.checked_sub(self.behind).unwrap_or(real))
    }

    fn now(&self) -> Instant {
        self.at(Instant::now())
    }

    fn stop(&mut self, real: Instant) {
        self.stopped = Some(self.at(real));
    }

    fn go_on(&mut self, real: Instant) {
        self.behind = self.behind(real);
        self.stopped = None;
    }

    fn behind(&self, real: Instant) -> Duration {
        self.stopped.map_or(self.behind, |at| real.saturating_duration_since(at))
    }
}

const USAGE: &str = "rumb — Track software health. Spot trouble early.

Usage: rumb [--demo] [--no-anim] [--theme <name>] [--since <time>] [--no-aur]

  --demo          Play bundled demo data instead of checking this system
  --no-anim       Show the results without animation
  --theme <name>  Colors to use; by default the theme chosen with esc, else
                  the current Omarchy theme, live, and labra without Omarchy
  --themes        List the theme names: the official Omarchy themes and the
                  HANCORE themes
  --version       Print the version
  --since <time>  Passed on to rumb-scan
  --no-aur        Passed on to rumb-scan

Keys: 1-5 show or hide the instruments, the eye with the hardware, the updates,
the problems and the live events; tab and shift+tab move the focus between the
instruments, the hardware and the lists; left/right selects an instrument or a
part of the hardware; up/down, PgUp/PgDn and Home/End select a row; enter opens
the selection; / filters the focused list; j shows the journal of the selected
problem; c copies the text of the open window; e exports a Markdown report to
~/rumb-exports; esc closes or clears, and with nothing open shows the options in
the eye: tab moves between the theme and the frames per second of the eye,
left/right change them, typing filters the themes, and rumb remembers both;
r rescans; q quits.

The dashboard needs a terminal of at least 80x24; a smaller one shows the size
it needs. A terminal that cannot show pictures gets the page in characters,
without the eye and its options. Without a terminal (or with NO_COLOR set) rumb
prints the plain text report instead.";

struct Options {
    demo: bool,
    no_anim: bool,
    theme: Option<String>,
    args: Vec<String>,
}

fn print_and_exit(text: &str) -> ! {
    let _ = writeln!(io::stdout(), "{text}");
    std::process::exit(0);
}

fn parse_args() -> Result<Options, String> {
    let mut options = Options { demo: false, no_anim: false, theme: None, args: Vec::new() };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => options.demo = true,
            "--no-anim" => options.no_anim = true,
            "--no-aur" => options.args.push(arg),
            "--theme" => options.theme = Some(args.next().ok_or("--theme needs a name")?),
            "--themes" => print_and_exit(&theme::choices().join("\n")),
            "-V" | "--version" => print_and_exit(&format!("rumb {}", env!("CARGO_PKG_VERSION"))),
            "--since" => {
                let value = args.next().ok_or("--since needs a value")?;
                options.args.push(arg);
                options.args.push(value);
            }
            "-h" | "--help" => print_and_exit(USAGE),
            other => return Err(format!("Unknown option: {other}")),
        }
    }
    Ok(options)
}

/// The pictures are painted by short-lived threads; one shared pool of memory keeps them small.
fn share_memory() {
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
    }
}

fn main() -> ExitCode {
    share_memory();
    let options = match parse_args() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}\n\n{USAGE}");
            return ExitCode::from(1);
        }
    };

    let script = source::find_script();
    if !options.demo && script.is_none() {
        eprintln!("rumb-scan not found; set RUMB_SCAN to its path");
        return ExitCode::from(1);
    }

    let requested = options.theme.clone().or_else(|| std::env::var("RUMB_THEME").ok()).or_else(|| std::env::var("RUMB_PALETTE").ok());
    let mut theme = match theme::pick(requested.as_deref()) {
        Ok(theme) => theme,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(1);
        }
    };

    let interactive = io::stdout().is_terminal() && io::stdin().is_terminal();
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());

    if !interactive || no_color {
        if options.demo {
            eprintln!("--demo needs an interactive terminal without NO_COLOR");
            return ExitCode::from(1);
        }
        let script = script.expect("checked above");
        return match Command::new(&script).args(&options.args).status() {
            Ok(status) => ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8),
            Err(error) => {
                eprintln!("Could not run {}: {error}", script.display());
                ExitCode::from(1)
            }
        };
    }

    let default_hook = std::panic::take_hook();
    let mut terminal = ratatui::init();
    std::panic::set_hook(Box::new(move |info| {
        let _ = ratatui::try_restore();
        default_hook(info);
    }));
    catch_signals();
    watch_terminal();
    let mut pictures = pictures::Pictures::query();
    let result = run(&mut terminal, &options, script, &mut theme, &mut pictures);
    let _ = ratatui::try_restore();

    let signal = SIGNAL.load(Ordering::Relaxed);
    if signal != 0 {
        return ExitCode::from((128 + signal).clamp(0, 255) as u8);
    }
    match result {
        Ok(true) => ExitCode::from(1),
        Ok(false) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "{error}");
            ExitCode::from(1)
        }
    }
}

fn start_source(options: &Options, script: Option<&PathBuf>) -> io::Result<(Option<Scan>, Receiver<Msg>)> {
    if options.demo {
        return Ok((None, source::spawn_demo()));
    }
    let script = script.expect("checked in main");
    let (scan, rx) = source::spawn_script(script, &options.args)?;
    Ok((Some(scan), rx))
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Nothing,
    Quit,
    Rescan,
    Export,
    Copy,
    CopyCommand,
    CopyLink,
    Theme(bool),
    ThemeFilter,
    Rate(bool),
}

fn on_key(app: &mut App, key: KeyEvent, page: [usize; 3], now: Instant) -> Action {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Action::Quit;
    }
    if app.options {
        app.options_used = now;
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => app.at_rate = !app.at_rate,
            KeyCode::Left | KeyCode::Right if app.at_rate => return Action::Rate(key.code == KeyCode::Right),
            KeyCode::Left => return Action::Theme(false),
            KeyCode::Right => return Action::Theme(true),
            KeyCode::Esc if !app.at_rate && !app.theme_filter.is_empty() => app.theme_filter.clear(),
            KeyCode::Esc => app.toggle_options(now),
            KeyCode::Backspace => {
                app.at_rate = false;
                app.theme_filter.pop();
                return Action::ThemeFilter;
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.at_rate = false;
                app.theme_filter.push(ch);
                return Action::ThemeFilter;
            }
            _ => {}
        }
        return Action::Nothing;
    }
    let focus = app.focus;
    let list = focus.index();
    if app.editing {
        match key.code {
            KeyCode::Esc => {
                app.lists[list].filter.clear();
                app.editing = false;
            }
            KeyCode::Enter => app.editing = false,
            KeyCode::Backspace => {
                app.lists[list].filter.pop();
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => app.lists[list].filter.push(ch),
            _ => return Action::Nothing,
        }
        app.select(focus, 0);
        return Action::Nothing;
    }
    if app.tile.is_some() {
        match key.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Char('e') => return Action::Export,
            KeyCode::Char('c') if app.overlay => return Action::Copy,
            KeyCode::Char('r') if app.finished_at.is_some() => return Action::Rescan,
            KeyCode::Esc if app.overlay => app.overlay = false,
            KeyCode::Esc if app.options_fit() => app.toggle_options(now),
            KeyCode::Left => app.move_tile(false),
            KeyCode::Right => app.move_tile(true),
            KeyCode::Tab => app.cycle_focus(true),
            KeyCode::BackTab => app.cycle_focus(false),
            KeyCode::Enter if app.overlay && app.tile == Some(4) && app.cache_command() => return Action::CopyCommand,
            KeyCode::Enter if app.overlay && app.tile == Some(3) && app.omarchy_link().is_some() => return Action::CopyLink,
            KeyCode::Up if app.overlay && app.tile == Some(1) => app.move_day(false),
            KeyCode::Down if app.overlay && app.tile == Some(1) => app.move_day(true),
            KeyCode::PageUp | KeyCode::Up if app.overlay => app.scroll_window(false),
            KeyCode::PageDown | KeyCode::Down if app.overlay => app.scroll_window(true),
            KeyCode::Enter => {
                app.overlay = true;
                app.day = None;
            }
            KeyCode::Char(digit @ '1'..='5') => {
                app.toggle(digit as usize - '1' as usize);
                app.overlay = false;
            }
            _ => {}
        }
        return Action::Nothing;
    }
    if app.part.is_some() {
        match key.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Char('e') => return Action::Export,
            KeyCode::Char('c') if app.overlay => return Action::Copy,
            KeyCode::Char('r') if app.finished_at.is_some() => return Action::Rescan,
            KeyCode::Esc if app.overlay => app.overlay = false,
            KeyCode::Esc if app.options_fit() => app.toggle_options(now),
            KeyCode::Left => app.move_part(false),
            KeyCode::Right => app.move_part(true),
            KeyCode::Tab => app.cycle_focus(true),
            KeyCode::BackTab => app.cycle_focus(false),
            KeyCode::PageUp | KeyCode::Up if app.overlay => app.scroll_window(false),
            KeyCode::PageDown | KeyCode::Down if app.overlay => app.scroll_window(true),
            KeyCode::Enter => app.overlay = true,
            KeyCode::Char(digit @ '1'..='5') => {
                app.toggle(digit as usize - '1' as usize);
                app.overlay = false;
            }
            _ => {}
        }
        return Action::Nothing;
    }
    let selected = app.lists[list].selected as isize;
    let step = page[list].max(1) as isize;
    let shown = app.visible[focus.panel()];
    match key.code {
        KeyCode::Char('q') => return Action::Quit,
        KeyCode::Char('e') => return Action::Export,
        KeyCode::Char('c') if app.overlay => return Action::Copy,
        KeyCode::Char('r') if app.finished_at.is_some() => return Action::Rescan,
        KeyCode::Esc if app.overlay => app.overlay = false,
        KeyCode::Esc if !app.lists[list].filter.is_empty() => {
            app.lists[list].filter.clear();
            app.select(focus, 0);
        }
        KeyCode::Esc if app.options_fit() => app.toggle_options(now),
        KeyCode::Tab => app.cycle_focus(true),
        KeyCode::BackTab => app.cycle_focus(false),
        KeyCode::Char(digit @ '1'..='5') => {
            app.toggle(digit as usize - '1' as usize);
            app.overlay = false;
        }
        KeyCode::Down => app.select(focus, selected + 1),
        KeyCode::Up => app.select(focus, selected - 1),
        KeyCode::PageDown if app.overlay => app.scroll_window(true),
        KeyCode::PageUp if app.overlay => app.scroll_window(false),
        KeyCode::PageDown => app.select(focus, selected + step),
        KeyCode::PageUp => app.select(focus, selected - step),
        KeyCode::Home => app.select(focus, 0),
        KeyCode::End => app.select(focus, isize::MAX),
        KeyCode::Enter if shown && app.rows(focus) > 0 => app.overlay = true,
        KeyCode::Char('/' | 'f') if shown => {
            app.overlay = false;
            app.editing = true;
        }
        KeyCode::Char('j') if shown && focus == Pane::Problems => {
            if let Some(name) = app.visible_problems().get(app.lists[list].selected).map(|problem| problem.name().to_string()) {
                app.lists[Pane::Events.index()].filter = name;
                app.visible[Pane::Events.panel()] = true;
                app.focus = Pane::Events;
                app.overlay = false;
                app.select(Pane::Events, 0);
            }
        }
        _ => {}
    }
    Action::Nothing
}

fn step_theme(theme: &mut Theme, forward: bool, filter: &str) {
    let choices = theme::matching(filter);
    let count = choices.len();
    let index = choices.iter().position(|name| *name == theme.name);
    for step in 1..=count {
        let next = match index {
            Some(index) => (index + if forward { step } else { count - step }) % count,
            None if forward => step - 1,
            None => count - step,
        };
        if Some(next) != index && theme.switch(&choices[next]) {
            return;
        }
    }
}

fn filter_theme(theme: &mut Theme, filter: &str) {
    if theme::matches(&theme.name, filter) {
        return;
    }
    for name in theme::matching(filter) {
        if theme.switch(&name) {
            return;
        }
    }
}

fn tilde(path: &std::path::Path) -> String {
    let text = path.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && text.starts_with(&home) => format!("~{}", &text[home.len()..]),
        _ => text,
    }
}

/// Waits for the terminal, but no longer than until the window is seen again.
fn wait(timeout: Duration, seen: &AtomicBool) -> io::Result<bool> {
    let end = Instant::now() + timeout;
    while !seen.load(Ordering::Relaxed) {
        let left = end.saturating_duration_since(Instant::now());
        if event::poll(left.min(Duration::from_millis(25)))? {
            return Ok(true);
        }
        if left.is_zero() {
            break;
        }
    }
    Ok(false)
}

fn run(terminal: &mut DefaultTerminal, options: &Options, script: Option<PathBuf>, theme: &mut Theme, pictures: &mut Option<pictures::Pictures>) -> io::Result<bool> {
    let (mut child, mut rx) = start_source(options, script.as_ref())?;
    let animate = !options.no_anim && pictures.is_some();
    let mut app = App::new(options.demo, animate, Instant::now());
    app.pictures = pictures.is_some();
    app.theme.clone_from(&theme.name);
    app.rate = settings::rate(settings::saved("fps").as_deref());
    let mut motion = Motion::new(animate, Instant::now());
    let programs = std::sync::Arc::new(AtomicBool::new(false));
    let samples = hardware::watch(options.demo, programs.clone());
    if options.demo {
        app.hardware = std::sync::Arc::new(hardware::Hardware::demo());
    }
    let mut source_open = true;
    let mut rows = [10; 3];
    let mut last_frame = Instant::now();
    let mut next_frame = last_frame;
    let (copy_done, copies) = std::sync::mpsc::channel();
    let mut copying = 0;
    let mut clock = Clock::default();
    let mut behind = Duration::ZERO;
    let seen = if animate { window::watch() } else { std::sync::Arc::new(AtomicBool::new(true)) };

    loop {
        if SIGNAL.load(Ordering::Relaxed) != 0 {
            break;
        }
        let real = Instant::now();
        let away = !seen.load(Ordering::Relaxed) && app.finished_at.is_some();
        if away && clock.stopped.is_none() {
            clock.stop(real);
        } else if !away && clock.stopped.is_some() {
            clock.go_on(real);
        }
        let now = clock.at(real);
        motion.leave(away);
        while source_open {
            match rx.try_recv() {
                Ok(Msg::Event(event, raw)) => motion.push(event, &raw, &mut app, now),
                Ok(Msg::Invalid) => {}
                Ok(Msg::Eof { stderr }) => {
                    source_open = false;
                    let status = child.as_mut().and_then(Scan::exited);
                    if child.is_some() && app.finished_at.is_some() {
                        app.live_lost = true;
                    }
                    if app.finished_at.is_none() {
                        let detail = stderr
                            .lines()
                            .find(|line| !line.trim().is_empty())
                            .map(str::to_string)
                            .or_else(|| status.map(|status| format!("exited with {status}")))
                            .unwrap_or_else(|| "the scan stopped unexpectedly".into());
                        app.fail(detail, now);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    source_open = false;
                    app.fail("the scan stopped unexpectedly".into(), now);
                }
            }
        }
        while let Ok(sample) = samples.try_recv() {
            std::sync::Arc::make_mut(&mut app.hardware).push(sample);
            app.hardware_at = clock.stopped.is_none().then_some(now);
        }
        while let Ok((copied, result)) = copies.try_recv() {
            copying -= 1;
            app.status = Some(match result {
                Ok(()) => (copied, true, now),
                Err(error) => (format!("copy failed: {error}"), false, now),
            });
        }

        let late = clock.behind(real);
        app.start_at = app.start_at.and_then(|at| at.checked_sub(late - behind));
        behind = late;

        theme.refresh(real);
        app.leave_options(now);
        motion.step(&mut app, now, now.saturating_duration_since(last_frame).as_secs_f32());
        last_frame = now;
        if let (Some(pictures), Ok(window)) = (pictures.as_mut(), ratatui::crossterm::terminal::window_size())
            && pictures.follow(&window)
        {
            terminal.clear()?;
        }
        let cell = pictures.as_ref().map_or((10, 21), pictures::Pictures::cell);
        let size = terminal.size()?;
        app.fit_page(page::page_for(&app, size.width, size.height, cell));
        programs.store(app.overlay && app.part.is_some_and(|part| stage::panel_of(part as u8) == 1), Ordering::Relaxed);
        execute!(io::stdout(), BeginSynchronizedUpdate)?;
        let drawn = terminal.draw(|frame| {
            let scene = page::draw(frame, &app, &motion, &theme.palette, now, cell);
            rows = scene.rows;
            if let Some(pictures) = pictures.as_mut() {
                let pal = theme.palette;
                pictures.draw(frame, scene, &pal, theme.generation, real, |picture| Box::new(move |width, height, cell_height| stage::paint(&picture, &pal, width, height, cell_height)));
            }
        });
        execute!(io::stdout(), EndSynchronizedUpdate)?;
        drawn?;

        let timeout = if clock.stopped.is_some() {
            if pictures.as_ref().is_some_and(pictures::Pictures::waiting) { pictures::FRAME } else { Duration::from_millis(500) }
        } else if page::moving(&app, &motion, now) {
            let frame = pictures::FRAME * (60 / app.frame_rate());
            if real >= next_frame {
                next_frame = (next_frame + frame).max(Instant::now());
            }
            next_frame.saturating_duration_since(Instant::now())
        } else if app.finished_at.is_none() || copying > 0 {
            Duration::from_millis(100)
        } else {
            motion.wake(now).map_or(Duration::from_millis(500), |wake| wake.clamp(Duration::from_millis(10), Duration::from_millis(500)))
        };

        let ready = if clock.stopped.is_some() { wait(timeout, &seen)? } else { event::poll(timeout)? };
        if !ready {
            continue;
        }
        let before = (app.focus, app.lists[app.focus.index()].selected, app.tile, app.part);
        let event = event::read()?;
        if clock.stopped.is_some() && matches!(event, TermEvent::Key(_)) {
            seen.store(true, Ordering::Relaxed);
            clock.go_on(Instant::now());
        }
        match event {
            TermEvent::Key(key) if key.kind == KeyEventKind::Press => match on_key(&mut app, key, rows, clock.now()) {
                Action::Nothing => {
                    if (app.focus, app.lists[app.focus.index()].selected, app.tile, app.part) != before {
                        motion.select(&app, clock.now());
                    }
                }
                Action::Quit => break,
                Action::Rescan => {
                    drop(child.take());
                    (child, rx) = start_source(options, script.as_ref())?;
                    motion = Motion::new(animate, clock.now());
                    let mut fresh = App::new(options.demo, animate, clock.now());
                    fresh.visible = app.visible;
                    fresh.focus = app.focus;
                    fresh.pictures = app.pictures;
                    fresh.beside = app.beside;
                    fresh.hardware = app.hardware.clone();
                    fresh.hardware_at = app.hardware_at;
                    fresh.theme.clone_from(&theme.name);
                    fresh.rate = app.rate;
                    for (list, old) in fresh.lists.iter_mut().zip(&app.lists) {
                        list.filter.clone_from(&old.filter);
                    }
                    app = fresh;
                    source_open = true;
                }
                Action::Export => {
                    let result = export::dir().ok_or_else(|| io::Error::other("HOME is not set")).and_then(|dir| export::write(&app, &dir, &app::local_stamp()));
                    app.status = Some(match result {
                        Ok(path) => (format!("exported {}", tilde(&path)), true, clock.now()),
                        Err(error) => (format!("export failed: {error}"), false, clock.now()),
                    });
                }
                action @ (Action::Theme(_) | Action::ThemeFilter) => {
                    match action {
                        Action::Theme(forward) => step_theme(theme, forward, &app.theme_filter),
                        _ => filter_theme(theme, &app.theme_filter),
                    }
                    app.theme.clone_from(&theme.name);
                    if let Err(error) = settings::save("theme", &theme.name) {
                        app.status = Some((format!("theme not saved: {error}"), false, clock.now()));
                    }
                }
                Action::Rate(forward) => {
                    app.rate = settings::step_rate(app.rate, forward);
                    if let Err(error) = settings::save("fps", &app.rate.to_string()) {
                        app.status = Some((format!("frame rate not saved: {error}"), false, clock.now()));
                    }
                }
                Action::CopyCommand => {
                    let done = copy_done.clone();
                    let command = app.cache_clean();
                    std::thread::spawn(move || done.send((format!("copied {command}"), export::copy(command.to_string()))));
                    copying += 1;
                }
                Action::CopyLink => {
                    if let Some(link) = app.omarchy_link() {
                        let done = copy_done.clone();
                        std::thread::spawn(move || done.send((format!("copied {link}"), export::copy(link))));
                        copying += 1;
                    }
                }
                Action::Copy => {
                    if let Some(text) = page::overlay_text(&app, &theme.palette) {
                        let lines = text.lines().count();
                        let (copied, done) = (format!("copied {} {}", page::thousands(lines as u64), if lines == 1 { "line" } else { "lines" }), copy_done.clone());
                        std::thread::spawn(move || done.send((copied, export::copy(text))));
                        copying += 1;
                    }
                }
            },
            TermEvent::Resize(..) => {}
            _ => {}
        }
    }

    drop(child);
    Ok(app.error.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Page;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::{Color, Modifier};
    use serde_json::{Value, json};

    fn demo_events() -> Vec<(u64, source::Event)> {
        let mut at = 0;
        let recorded = std::env::var_os("RUMB_EVENTS").map(|path| std::fs::read_to_string(path).expect("readable RUMB_EVENTS file"));
        recorded
            .as_deref()
            .unwrap_or(include_str!("../demo.ndjson"))
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let value: Value = serde_json::from_str(line).unwrap();
                at += value["_delay"].as_u64().unwrap_or(0);
                (at, serde_json::from_str(line).unwrap())
            })
            .collect()
    }

    fn hex(color: Color) -> Value {
        match color {
            Color::Rgb(r, g, b) => json!(format!("#{r:02x}{g:02x}{b:02x}")),
            _ => Value::Null,
        }
    }

    /// Renders the demo at `at_ms` and writes the cell grid as JSON plus every
    /// image as PNG, for the mockup renderer.
    fn dump(dir: &std::path::Path, name: &str, width: u16, height: u16, at_ms: u64, animate: bool, setup: impl Fn(&mut App)) {
        let requested = std::env::var("RUMB_THEME").or_else(|_| std::env::var("RUMB_PALETTE")).unwrap_or_else(|_| "paper".into());
        let pal = theme::pick(Some(&requested)).expect("known theme").palette;
        let started = Instant::now();
        let mut app = App::new(std::env::var_os("RUMB_EVENTS").is_none(), animate, started);
        for (time, event) in demo_events() {
            if time <= at_ms {
                app.apply(event, started + Duration::from_millis(time));
            }
        }
        setup(&mut app);
        let now = started + Duration::from_millis(at_ms);
        write_frame(dir, name, (width, height), &app, &Motion::new(false, started), &pal, now, (10, 21));
    }

    #[allow(clippy::too_many_arguments)]
    fn write_frame(dir: &std::path::Path, name: &str, size: (u16, u16), app: &App, motion: &Motion, pal: &palette::Palette, now: Instant, cell: (u16, u16)) {
        let (width, height) = size;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut scene = None;
        terminal.draw(|frame| scene = Some(page::draw(frame, app, motion, pal, now, cell))).unwrap();
        let scene = scene.unwrap();

        let buffer = terminal.backend().buffer();
        let mut rows = Vec::new();
        for y in 0..height {
            let mut runs: Vec<Value> = Vec::new();
            let mut current: Option<(String, Value, Value, bool)> = None;
            for x in 0..width {
                let cell = &buffer[(x, y)];
                let key = (hex(cell.fg), hex(cell.bg), cell.modifier.contains(Modifier::BOLD));
                match &mut current {
                    Some((text, fg, bg, bold)) if (fg.clone(), bg.clone(), *bold) == key => text.push_str(cell.symbol()),
                    _ => {
                        if let Some((text, fg, bg, bold)) = current.take() {
                            runs.push(json!([text, fg, bg, bold]));
                        }
                        current = Some((cell.symbol().to_string(), key.0, key.1, key.2));
                    }
                }
            }
            if let Some((text, fg, bg, bold)) = current {
                runs.push(json!([text, fg, bg, bold]));
            }
            rows.push(Value::Array(runs));
        }

        let (cell_w, cell_h) = (u32::from(cell.0), u32::from(cell.1));
        let mut images = Vec::new();
        for (index, placement) in scene.placements.iter().filter(|_| app.pictures).enumerate() {
            let (w, h) = (u32::from(placement.rect.width) * cell_w, u32::from(placement.rect.height) * cell_h);
            let pixmap = stage::paint(&placement.picture, pal, w, h, cell_h as f32).or_else(|| tiny_skia::Pixmap::new(w, h)).unwrap();
            let file = format!("{name}-image-{index}.png");
            pixmap.save_png(dir.join(&file)).unwrap();
            images.push(json!({"x": placement.rect.x, "y": placement.rect.y, "png": file}));
        }

        let frame = json!({
            "width": width,
            "height": height,
            "cell": [cell_w, cell_h],
            "bg": hex(pal.page),
            "fg": hex(pal.ink),
            "rows": rows,
            "images": images,
        });
        std::fs::write(dir.join(format!("{name}.json")), frame.to_string()).unwrap();
    }

    /// The page in characters below the size of the whole stage; `page` shows what the terminal gets.
    /// The page in characters.
    fn render(app: &App, width: u16, height: u16) -> (ratatui::buffer::Buffer, page::Scene) {
        let mut app = app.clone();
        app.pictures = false;
        app.fit_page(page::page_for(&app, width, height, (10, 21)));
        page(&app, width, height)
    }

    fn page(app: &App, width: u16, height: u16) -> (ratatui::buffer::Buffer, page::Scene) {
        let pal = palette::Palette::paper();
        let now = app.started + Duration::from_secs(60);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut scene = None;
        terminal.draw(|frame| scene = Some(page::draw(frame, app, &Motion::new(false, now), &pal, now, (10, 21)))).unwrap();
        (terminal.backend().buffer().clone(), scene.unwrap())
    }

    fn rows_of(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
        (0..buffer.area.height).map(|y| (0..buffer.area.width).map(|x| buffer[(x, y)].symbol()).collect()).collect()
    }

    /// Every word of the open window, page after page.
    fn paged(app: &App, width: u16, height: u16) -> String {
        let mut app = app.clone();
        app.pictures = false;
        app.fit_page(page::page_for(&app, width, height, (10, 21)));
        let mut lines = Vec::new();
        loop {
            let (buffer, scene) = page(&app, width, height);
            let at = scene.overlay.expect("an open window");
            lines.extend((at.y..at.bottom()).map(|y| (at.x..at.right()).map(|x| buffer[(x, y)].symbol()).collect::<String>()));
            if app.window_more.get() == 0 {
                return lines.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
            }
            app.scroll_window(true);
        }
    }

    fn screen(app: &App, width: u16, height: u16) -> Vec<String> {
        rows_of(&render(app, width, height).0)
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn press(app: &mut App, codes: &[KeyCode]) -> Action {
        let mut last = Action::Nothing;
        for code in codes {
            last = on_key(app, key(*code), [10; 3], Instant::now());
        }
        last
    }

    fn typed(text: &str) -> Vec<KeyCode> {
        text.chars().map(KeyCode::Char).collect()
    }

    fn stage_parts(app: &App, width: u16, height: u16) -> Vec<(ratatui::layout::Rect, stage::Part)> {
        let (_, scene) = page(app, width, height);
        scene.placements.into_iter().map(|placement| (placement.rect, placement.picture)).collect()
    }

    #[test]
    fn the_new_page_covers_the_window_without_gaps_or_overlaps() {
        let mut app = demo_at(30_000);
        for visible in [[true; 5], [true, true, false, false, false], [false, true, true, true, true], [true, false, true, false, true], [false, false, false, true, false]] {
            app.visible = visible;
            for (width, height) in [(254u16, 60u16), (271, 73), (284, 68), (358, 85), (419, 97), (382, 68), (80, 24), (100, 30), (130, 36), (173, 55), (207, 47), (211, 68), (211, 97), (250, 58)] {
                let parts = stage_parts(&app, width, height);
                let mut seen = vec![0u8; usize::from(width) * usize::from(height)];
                for (rect, _) in &parts {
                    assert!(rect.right() <= width && rect.bottom() <= height, "{visible:?} {width}x{height} {rect:?}");
                    for cell in rect.positions() {
                        seen[usize::from(cell.y) * usize::from(width) + usize::from(cell.x)] += 1;
                    }
                }
                assert!(seen.iter().all(|count| *count <= 1), "{visible:?} {width}x{height}: pictures overlap");
                if visible[1] && visible[2..].iter().any(|on| *on) && width >= 173 {
                    assert!(seen.iter().all(|count| *count == 1), "{visible:?} {width}x{height}: a gap in the page");
                }
            }
        }
    }

    #[test]
    fn every_wire_is_drawn_from_its_port_to_the_eye() {
        let mut app = demo_at(30_000);
        for visible in [[true; 5], [false, true, true, true, true], [true, true, true, false, false], [true, true, false, false, false]] {
            app.visible = visible;
            for (width, height) in (176..=420).step_by(7).flat_map(|width| [56, 59, 63, 68, 71, 74, 80, 97].map(|height| (width, height))) {
                let area = ratatui::layout::Rect::new(0, 0, width, height);
                let Some(plan) = stage::layout(&app, area, (10, 21)) else { panic!("{width}x{height}") };
                let (_, scene) = page(&app, width, height);
                let loose = plan.loose_wires(&scene);
                assert!(loose.is_empty(), "{visible:?} {width}x{height}: {loose:?}");
                let astray = plan.stray_wires();
                assert!(astray.is_empty(), "{visible:?} {width}x{height}: {astray:?}");
            }
        }
    }

    /// The last line of the page, in pictures or in characters.
    fn page_keys(app: &App, width: u16, height: u16) -> String {
        if app.pictures { stage_parts(app, width, height).last().and_then(|(_, part)| part.words().pop()).unwrap_or_default() } else { screen(app, width, height).pop().unwrap_or_default() }
    }

    fn page_words(app: &mut App, width: u16, height: u16) -> Vec<String> {
        app.fit_page(page::page_for(app, width, height, (10, 21)));
        stage_parts(app, width, height).iter().flat_map(|(_, part)| part.words()).collect()
    }

    #[test]
    fn lists_that_do_not_fit_share_a_place_and_the_focused_one_shows() {
        let mut app = demo_at(30_000);
        for (width, height) in [(211, 68), (130, 36), (80, 24)] {
            app.focus = Pane::Updates;
            app.beside = Pane::Problems;
            let shared = page_words(&mut app, width, height);
            assert!(shared.iter().any(|line| line.contains("⁴  PROBLEMS   ⁵  LIVE EVENTS")), "{width}x{height}: {shared:#?}");
            assert!(shared.iter().any(|line| line.contains("0.55.2-1   0.56.0-1")), "{width}x{height}: the updates show");
            press(&mut app, &[KeyCode::Tab, KeyCode::Tab]);
            assert_eq!(app.focus, Pane::Events);
            assert!(page_words(&mut app, width, height).iter().any(|line| line.contains("chromium   ERROR:gpu_init")), "{width}x{height}: the events show");
        }
        app.focus = Pane::Updates;
        assert!(page_words(&mut app, 211, 68).iter().any(|line| line.contains("chromium   ERROR:gpu_init")), "the events stay when the focus goes back");
    }

    #[test]
    fn a_small_window_shows_the_values_as_lines_and_its_window_alone() {
        let mut app = demo_at(30_000);
        app.hardware = std::sync::Arc::new(hardware::Hardware::demo());
        let words = page_words(&mut app, 100, 30);
        for line in ["PENDING   14 updates", "DISK USAGE   61%"] {
            assert!(words.iter().any(|shown| shown == line), "{line:?} missing in {words:#?}");
        }
        assert!(words.iter().any(|line| line.starts_with("GPU   ") && line.ends_with("°C")), "{words:#?}");
        assert!(!page_words(&mut app, 80, 24).iter().any(|line| line.starts_with("GPU   ")));
        app.focus = Pane::Events;
        assert!(!page_words(&mut app, 100, 30).iter().any(|line| line.contains("1 bar = ")), "a legend without its bars");
        app.focus = Pane::Updates;
        press(&mut app, &[KeyCode::Enter]);
        let words = page_words(&mut app, 80, 24);
        assert!(words.iter().any(|line| line.starts_with("hyprland   1 / 14")) && words.iter().any(|line| line == "version   0.55.2-1 → 0.56.0-1"), "{words:#?}");
        assert!(!words.iter().any(|line| line.contains("PENDING") || line.contains("LIVE EVENTS")), "{words:#?}");
        press(&mut app, &[KeyCode::Esc]);
        assert!(!app.overlay && !app.options);
    }

    #[test]
    fn a_long_window_can_be_paged_through() {
        let mut app = demo_at(30_000);
        app.enter_tiles();
        press(&mut app, &[KeyCode::Left, KeyCode::Enter]);
        assert_eq!(app.tile, Some(5));
        let first = page_words(&mut app, 80, 24);
        let more = app.window_more.get();
        assert!(more > 0 && first.iter().any(|line| line == &format!("↓ {more} more")), "{first:#?}");
        assert!(page_words(&mut app, 80, 24).iter().any(|line| line.contains("PgUp/PgDn page")));
        press(&mut app, &[KeyCode::PageDown]);
        let second = page_words(&mut app, 80, 24);
        assert!(app.window_more.get() < more && second[2] != first[2], "{second:#?}");
        press(&mut app, &[KeyCode::PageUp]);
        assert_eq!(page_words(&mut app, 80, 24)[..3], first[..3]);
        press(&mut app, &[KeyCode::PageDown, KeyCode::Right]);
        page_words(&mut app, 80, 24);
        assert_eq!(app.window_row.get(), 0, "the next window starts at its first line");
    }

    #[test]
    fn the_windows_of_the_panels_show_what_the_panels_do_not() {
        let mut app = demo_at(30_000);
        app.hardware = std::sync::Arc::new(hardware::Hardware::demo());
        app.enter_band();
        app.overlay = true;
        let facts: [&[&str]; 4] = [
            &["CPU  ·  KERNEL   ", "running   ", "LOAD PER THREAD   0–100%   16"],
            &["RAM  ·  PROGRAMS   ", "LARGEST PROGRAMS   full bar = 4.2 GiB", "chromium   4.2 GiB"],
            &["GPU  ·  DRIVER   ", "memory clock   9,501 MHz", "fan   38%", "video   encoder 0%  ·  decoder 12%"],
            &["NET  ·  ENP4S0   ", "dropped   0 packets", "errors   0 packets"],
        ];
        for facts in facts {
            let words = page_words(&mut app, 211, 68);
            for fact in facts {
                assert!(words.iter().any(|line| line.starts_with(fact)), "{fact:?} missing in {words:#?}");
            }
            press(&mut app, &[KeyCode::Right]);
        }
        assert_eq!(app.part, Some(0), "four panels, then the first again");
        press(&mut app, &[KeyCode::Right]);
        page_words(&mut app, 211, 68);
        assert_eq!(window(&app)[..2], ["RAM  ·  PROGRAMS", "chromium      4.2 GiB"], "the copy is the window that is open");
    }

    #[test]
    fn readings_that_are_missing_leave_no_line() {
        let mut app = demo_at(30_000);
        let mut sample = hardware::demo(1);
        sample.threads.clear();
        sample.programs.clear();
        sample.gpu = Some(hardware::Gpu { driver: Some("amdgpu".into()), core: Some(600.0), core_most: Some(2520.0), fan: Some(hardware::Fan::Rpm(0)), ..Default::default() });
        app.health.nvidia = None;
        std::sync::Arc::make_mut(&mut app.hardware).push(sample);
        app.enter_band();
        app.overlay = true;
        assert!(!page_words(&mut app, 211, 68).iter().any(|line| line.contains("LOAD PER THREAD")));
        press(&mut app, &[KeyCode::Right]);
        assert!(!page_words(&mut app, 211, 68).iter().any(|line| line.contains("LARGEST PROGRAMS")));
        press(&mut app, &[KeyCode::Right]);
        page_words(&mut app, 211, 68);
        assert_eq!(window(&app), ["GPU  ·  DRIVER", "driver        amdgpu", "core clock    600 MHz  ·  max 2,520 MHz", "fan           0 rpm"]);
    }

    #[test]
    fn an_open_window_survives_every_size() {
        let mut app = demo_at(30_000);
        app.enter_band();
        press(&mut app, &[KeyCode::Right, KeyCode::Right, KeyCode::Enter]);
        let part = app.part;
        for (width, height) in [(419, 97), (211, 68), (100, 30), (80, 24), (211, 68)] {
            assert!(page_words(&mut app, width, height).iter().any(|line| line.starts_with("GPU  ·  DRIVER")), "{width}x{height}");
            assert_eq!((app.overlay, app.part), (true, part));
        }
        page_words(&mut app, 80, 24);
        press(&mut app, &[KeyCode::Esc]);
        page_words(&mut app, 80, 24);
        assert_eq!(app.part, None, "no focus on a panel that the page does not show");
    }

    #[test]
    fn the_new_page_shows_the_facts_of_every_panel() {
        let app = demo_at(30_000);
        for (width, height) in [(254, 60), (419, 97)] {
            let words = stage_parts(&app, width, height).iter().flat_map(|(_, part)| part.words()).collect::<Vec<_>>();
            for fact in ["PENDING   390 MiB   14 updates   2 high  ·  3 medium  ·  9 low", "SINCE UPGRADE   10-03 21:10   14 d  2 h", "DISK USAGE   183 GiB free   61%   cache 4.2 GiB, 1.8 freeable  ·  4 orphans", "BEFORE UPDATE   8 checks   REVIEW FIRST", "³  UPDATES   1 / 14  ·  2 AUR · 2 Flatpak · 2 mise", "hyprland   0.55.2-1   0.56.0-1   repo   high", "dbus-broker-launch   error   151", "following  ·  1 bar = 30 s"] {
                assert!(words.iter().any(|line| line.contains(fact)), "{fact:?} missing at {width}x{height}: {words:#?}");
            }
            assert!(words.iter().any(|line| line == "12345 show/hide   ·   Tab focus   ·   ↑↓ select   ·   Enter open   ·   / filter   ·   Esc options   ·   r rescan   ·   q quit"), "{words:#?}");
        }
    }

    #[test]
    fn a_window_over_the_new_page_leaves_the_rest_running() {
        let mut app = demo_at(30_000);
        for (tile, part) in (0..6).map(|tile| (Some(tile), None)).chain((0..7).map(|part| (None, Some(part)))) {
            (app.tile, app.part, app.overlay) = (tile, part, true);
            for (width, height) in [(284, 68), (211, 68), (173, 55)] {
                let (_, scene) = page(&app, width, height);
                let window = scene.overlay.expect("a detail window");
                let eye = scene.eye.expect("the eye");
                assert!(scene.placements.iter().any(|placement| placement.picture.alive()), "the eye stays with {tile:?} {part:?}");
                assert!(!window.intersects(eye), "{tile:?} {part:?} {width}x{height}: {window:?} covers the eye {eye:?}");
            }
        }
    }

    #[test]
    fn small_terminal_shows_needed_size() {
        let pal = palette::Palette::paper();
        let app = App::new(true, false, Instant::now());
        for (width, height) in [(79, 24), (80, 23), (60, 20)] {
            let (buffer, scene) = render(&app, width, height);
            let rows = rows_of(&buffer);
            let (x, y) = find(&rows, &format!("Width = {width} Height = {height}")).expect("current size shown");
            assert!(find(&rows, "Terminal size too small:").is_some(), "{width}x{height}");
            assert!(find(&rows, "Width = 80 Height = 24").is_some(), "{width}x{height}");
            assert!(scene.placements.is_empty(), "{width}x{height}");
            assert_eq!(buffer[(x + 8, y)].fg, if width < 80 { pal.alert } else { pal.ink }, "{width}x{height}");
            assert_eq!(buffer[(x + 20, y)].fg, if height < 24 { pal.alert } else { pal.ink }, "{width}x{height}");
        }
        render(&app, 20, 1);
        render(&app, 1, 1);
        assert!(find(&screen(&app, 80, 24), "Terminal size too small:").is_none());
    }

    #[test]
    fn with_pictures_the_page_fits_down_to_the_size_of_a_classic_terminal() {
        let mut app = demo_at(30_000);
        for (width, height, needed) in [(79u16, 24u16, "Width = 80 Height = 24"), (80, 23, "Width = 80 Height = 24")] {
            assert_eq!(page::page_for(&app, width, height, (10, 21)), None);
            let (buffer, _) = page(&app, width, height);
            assert!(buffer.content().iter().map(|cell| cell.symbol()).collect::<String>().contains(needed), "{width}x{height}");
        }
        for (width, height, shown) in [(80, 24, Page::Lines { panels: false }), (120, 40, Page::Lines { panels: true }), (175, 55, Page::Eye), (211, 68, Page::Eye), (419, 97, Page::Eye)] {
            assert_eq!(page::page_for(&app, width, height, (9, 21)), Some(shown), "{width}x{height}");
        }
        app.pictures = false;
        for (width, height, shown) in [(79, 24, None), (80, 24, Some((false, false))), (100, 30, Some((false, true))), (149, 60, Some((false, true))), (150, 38, Some((false, true))), (150, 39, Some((true, true)))] {
            assert_eq!(page::page_for(&app, width, height, (10, 21)), shown.map(|(wide, panels)| Page::Text { wide, panels }), "{width}x{height}");
        }
    }

    #[test]
    fn hidden_panels_lower_the_needed_size() {
        let mut app = App::new(true, false, Instant::now());
        for (visible, height) in [([true; 5], 24), ([false, true, true, true, true], 20), ([true, true, false, false, false], 15), ([false, true, false, false, false], 11)] {
            app.visible = visible;
            assert_eq!(stage::least(&app), (80, height));
            for pictures in [true, false] {
                app.pictures = pictures;
                assert!(page::page_for(&app, 80, height, (10, 21)).is_some() && page::page_for(&app, 80, height - 1, (10, 21)).is_none(), "{visible:?}");
            }
        }
    }

    fn crowded_app(now: Instant) -> App {
        let mut app = App::new(true, false, now);
        for (_, event) in demo_events() {
            app.apply(event, now);
        }
        let long = |i: usize| format!("pkg-{i:03}-with-a-rather-long-name");
        let updates: Vec<Value> = (0..500)
            .map(|i| {
                let (source, risk) = (if i % 7 == 0 { "aur" } else { "repo" }, ["high", "medium", "low"][i % 3]);
                json!({"name": long(i), "old": "1.0-1", "new": "2.0-1", "source": source, "bump": "major", "risk": risk,
                    "reason": "critical package, major version jump", "download_bytes": 1000 * i, "installed_delta_bytes": 10 * i})
            })
            .collect();
        let mut problems: Vec<Value> = (0..60)
            .map(|i| {
                json!({"kind": "failed-unit", "subject": format!("unit-{i}.service"), "count": 1, "package": long(0),
                    "status": "possibly-fixed", "update": format!("{} 1.0-1 -> 2.0-1", long(0))})
            })
            .collect();
        problems.extend((0..60).map(|i| json!({"kind": "journal", "subject": format!("/usr/bin/tool-{i}"), "count": i + 1, "package": format!("tool-{i}"), "status": "no-update", "update": ""})));
        let news: Vec<Value> = (0..40)
            .map(|i| json!({"date": "2026-10-01", "title": format!("News item {i} with a rather long title that needs truncation"), "link": "https://archlinux.org/news/x/", "manual_intervention": i % 5 == 0}))
            .collect();
        app.apply(source::Event::Stage { stage: "updates".into(), data: json!({"updates": updates, "update_check_errors": []}) }, now);
        app.apply(source::Event::Stage { stage: "problems".into(), data: json!({"problems": problems, "activity": []}) }, now);
        app.apply(source::Event::Stage { stage: "news".into(), data: json!({"news": news, "news_check_failed": false}) }, now);
        app.apply(source::Event::Activity { line: "transaction started".into() }, now);
        for i in 450..500 {
            app.apply(source::Event::Activity { line: format!("upgraded {} (1.0-1 -> 2.0-1)", long(i)) }, now);
        }
        for i in 0..300 {
            app.apply(source::Event::Journal { time: "12:00:00".into(), day: String::new(), ident: format!("ident-{i}"), program: String::new(), message: "x".repeat(300), priority: String::new(), unit: String::new(), package: String::new() }, now);
        }
        app
    }

    #[test]
    fn crowded_data_never_panics() {
        let now = Instant::now();
        let mut app = crowded_app(now);
        let draws = |app: &App, width: u16, height: u16| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop((render(app, width, height), page(app, width, height))))).is_ok();
        let mut failures = Vec::new();
        for (width, height) in [(80, 24), (150, 44), (200, 60)] {
            for mask in 0..32u8 {
                for focus in Pane::ALL {
                    for (overlay, editing) in [(false, false), (true, false), (false, true)] {
                        for selected in [0, 10_000] {
                            for filter in ["", "pkg-4", "zzz"] {
                                app.visible = std::array::from_fn(|panel| mask & (1 << panel) != 0);
                                app.focus = focus;
                                app.overlay = overlay;
                                app.editing = editing;
                                for list in &mut app.lists {
                                    list.filter = filter.into();
                                    list.selected = selected;
                                }
                                if !draws(&app, width, height) {
                                    failures.push(format!("{width}x{height} mask {mask:05b} {focus:?} overlay {overlay} editing {editing} selected {selected} filter {filter:?}"));
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(failures.is_empty(), "panicked: {failures:#?}");
        for list in &mut app.lists {
            list.filter.clear();
            list.selected = 0;
        }
        app.editing = false;
        for (width, height) in [(80, 24), (150, 44), (200, 60), (150, 17), (80, 11)] {
            for mask in 0..32u8 {
                app.visible = std::array::from_fn(|panel| mask & (1 << panel) != 0);
                for overlay in [false, true] {
                    app.overlay = overlay;
                    for stop in 0..10usize {
                        (app.tile, app.part) = if stop < 6 { (Some(stop), None) } else { (None, Some(stage::PARTS[stop - 6])) };
                        if !draws(&app, width, height) {
                            failures.push(format!("{width}x{height} mask {mask:05b} overlay {overlay} tile {:?} part {:?}", app.tile, app.part));
                        }
                    }
                }
            }
        }
        assert!(failures.is_empty(), "panicked: {failures:#?}");
    }

    #[test]
    fn list_scrolls_to_the_selection_and_shows_its_position() {
        let mut app = crowded_app(Instant::now());
        for selected in [0usize, 300, 449] {
            app.select(Pane::Updates, selected as isize);
            let name = app.visible_updates()[selected].name[..7].to_string();
            let rows = screen(&app, 150, 44);
            assert!(rows.iter().any(|row| row.contains(&name)), "selection {selected} not listed");
            assert!(rows.iter().any(|row| row.contains(&format!("{} / 450", selected + 1))), "no position for {selected}");
        }
    }

    #[test]
    fn keys_move_filter_open_and_never_quit_on_escape() {
        let mut app = crowded_app(Instant::now());
        assert_eq!(press(&mut app, &[KeyCode::Esc, KeyCode::Esc]), Action::Nothing);
        press(&mut app, &[KeyCode::Down, KeyCode::Down, KeyCode::PageDown]);
        assert_eq!(app.lists[0].selected, 12);
        press(&mut app, &[KeyCode::End]);
        assert_eq!(app.lists[0].selected, 449);
        press(&mut app, &[KeyCode::Down, KeyCode::Home, KeyCode::Up]);
        assert_eq!(app.lists[0].selected, 0);
        assert_eq!((app.part, app.tile, app.focus), (None, None, Pane::Updates));

        press(&mut app, &[KeyCode::Char('/')]);
        assert!(app.editing);
        press(&mut app, &typed("pkg-04"));
        assert_eq!(press(&mut app, &[KeyCode::Char('q'), KeyCode::Backspace, KeyCode::Enter]), Action::Nothing);
        assert!(!app.editing);
        assert_eq!(app.lists[0].filter, "pkg-04");
        assert_eq!(app.rows(Pane::Updates), 10);
        assert!(screen(&app, 150, 44).iter().any(|row| row.contains("UPDATES") && row.contains("1 / 10")));

        press(&mut app, &[KeyCode::Enter]);
        assert!(app.overlay);
        press(&mut app, &[KeyCode::Esc]);
        assert!(!app.overlay);
        assert_eq!(app.lists[0].filter, "pkg-04");
        press(&mut app, &[KeyCode::Esc]);
        assert!(app.lists[0].filter.is_empty());
        assert_eq!(press(&mut app, &[KeyCode::Esc]), Action::Nothing);
        assert!(app.options);
        assert_eq!(press(&mut app, &[KeyCode::Esc]), Action::Nothing);
        assert!(!app.options);

        press(&mut app, &[KeyCode::Char('3')]);
        assert!(!app.visible[2]);
        assert_eq!(app.focus, Pane::Problems);
        press(&mut app, &[KeyCode::Tab]);
        assert_eq!(app.focus, Pane::Events);
        press(&mut app, &[KeyCode::BackTab]);
        assert_eq!(app.focus, Pane::Problems);

        let name = app.visible_problems()[0].name().to_string();
        press(&mut app, &[KeyCode::Char('j')]);
        assert_eq!(app.focus, Pane::Events);
        assert_eq!(app.lists[2].filter, name);

        assert_eq!(press(&mut app, &[KeyCode::Char('e')]), Action::Export);
        assert_eq!(press(&mut app, &[KeyCode::Char('r')]), Action::Rescan);
        assert_eq!(press(&mut app, &[KeyCode::Char('q')]), Action::Quit);
        assert_eq!(on_key(&mut app, KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL), [10; 3], Instant::now()), Action::Quit);
    }

    #[test]
    fn escape_opens_the_options_in_the_eye() {
        let now = Instant::now();
        let mut app = crowded_app(now);
        let keys = |app: &mut App| page_words(app, 211, 68).last().unwrap().clone();
        assert!(keys(&mut app).ends_with("Esc options   ·   r rescan   ·   q quit"), "{}", keys(&mut app));
        press(&mut app, &[KeyCode::Esc]);
        assert!(app.options);
        assert_eq!(keys(&mut app), "type to filter   ·   Tab select   ·   ←→ change   ·   Esc close");
        assert_eq!(press(&mut app, &[KeyCode::Char('3'), KeyCode::Down, KeyCode::Char('q')]), Action::ThemeFilter);
        assert!(app.visible[2] && app.lists[0].selected == 0);
        assert_eq!(app.theme_filter, "3q");
        assert_eq!(keys(&mut app), "type to filter   ·   Tab select   ·   ←→ change   ·   Esc clear");
        assert_eq!(press(&mut app, &[KeyCode::Backspace]), Action::ThemeFilter);
        assert_eq!(app.theme_filter, "3");
        assert_eq!(press(&mut app, &[KeyCode::Left]), Action::Theme(false));
        assert_eq!(press(&mut app, &[KeyCode::Right]), Action::Theme(true));
        press(&mut app, &[KeyCode::Esc]);
        assert!(app.options && app.theme_filter.is_empty());
        assert_eq!(press(&mut app, &[KeyCode::Tab, KeyCode::Left]), Action::Rate(false));
        assert_eq!(press(&mut app, &[KeyCode::Right]), Action::Rate(true));
        assert_eq!(press(&mut app, &[KeyCode::BackTab, KeyCode::Right]), Action::Theme(true));
        assert_eq!(press(&mut app, &[KeyCode::Tab, KeyCode::Char('l'), KeyCode::Right]), Action::Theme(true));
        press(&mut app, &[KeyCode::Tab]);
        assert_eq!(keys(&mut app), "type to filter   ·   Tab select   ·   ←→ change   ·   Esc close");
        press(&mut app, &[KeyCode::Esc]);
        assert!(!app.options && !app.at_rate && app.theme_filter.is_empty());

        app.lists[0].filter = "pkg".into();
        assert!(!keys(&mut app).contains("Esc options"));
        press(&mut app, &[KeyCode::Esc]);
        assert!(!app.options && app.lists[0].filter.is_empty());
        press(&mut app, &[KeyCode::Enter, KeyCode::Esc]);
        assert!(!app.options && !app.overlay);
        press(&mut app, &[KeyCode::BackTab, KeyCode::BackTab, KeyCode::Esc]);
        assert!(app.tile.is_some() && app.options);
        press(&mut app, &[KeyCode::Esc]);

        for hide in [|app: &mut App| app.pictures = false, |app: &mut App| app.visible[1] = false] {
            let mut app = crowded_app(now);
            hide(&mut app);
            app.fit_page(page::page_for(&app, 211, 68, (10, 21)));
            assert!(!page_keys(&app, 211, 68).contains("Esc options"));
            press(&mut app, &[KeyCode::Esc]);
            assert!(!app.options);
        }
    }

    #[test]
    fn typed_letters_pick_and_step_through_the_matching_themes() {
        assert_eq!(theme::matching("BLACK"), ["blackgold", "blackmoney", "blackturq", "matte-black", "vantablack"]);
        let mut theme = theme::pick(Some("labra")).unwrap();
        filter_theme(&mut theme, "black");
        assert_eq!(theme.name, "blackgold");
        step_theme(&mut theme, true, "black");
        assert_eq!(theme.name, "blackmoney");
        step_theme(&mut theme, false, "black");
        step_theme(&mut theme, false, "black");
        assert_eq!(theme.name, "vantablack");
        filter_theme(&mut theme, "anta");
        assert_eq!(theme.name, "vantablack");
        filter_theme(&mut theme, "xyz");
        step_theme(&mut theme, true, "xyz");
        assert_eq!(theme.name, "vantablack");
    }

    #[test]
    fn a_window_too_small_for_the_page_keeps_the_options_shut() {
        let now = Instant::now();
        let mut app = crowded_app(now);
        assert!(page::page_for(&app, 60, 20, (10, 21)).is_none());
        app.fit_page(page::page_for(&app, 60, 20, (10, 21)));
        assert!(screen(&app, 60, 20).iter().any(|row| row.contains("Terminal size too small:")));
        assert_eq!(press(&mut app, &[KeyCode::Esc]), Action::Nothing);
        assert!(!app.options);
        assert_eq!(press(&mut app, &[KeyCode::Char('q')]), Action::Quit);

        app.fit_page(page::page_for(&app, 170, 50, (10, 21)));
        press(&mut app, &[KeyCode::Esc]);
        assert!(app.options);
        app.fit_page(page::page_for(&app, 60, 20, (10, 21)));
        assert!(!app.options && app.dilation(now) == 0.0);
        assert_eq!(press(&mut app, &[KeyCode::Char('q')]), Action::Quit);
        app.fit_page(page::page_for(&app, 170, 50, (10, 21)));
        assert!(!app.options && page_keys(&app, 170, 50).contains("Esc options"));
    }

    #[test]
    fn a_small_window_opens_the_options_in_a_pupil_of_its_own() {
        let mut app = demo_at(30_000);
        app.fit_page(page::page_for(&app, 80, 24, (10, 21)));
        for focus in [Pane::Updates, Pane::Problems, Pane::Events] {
            app.focus = focus;
            let words = page_words(&mut app, 80, 24);
            assert!(words.last().unwrap().contains("Esc options") && words.last().unwrap().contains("q quit"), "{:?}", words.last());
        }
        assert!(!page_words(&mut app, 80, 24).contains(&"THEME   EYE".to_string()));
        press(&mut app, &[KeyCode::Esc, KeyCode::Char('n'), KeyCode::Char('o')]);
        app.skipped = true;
        for (width, height) in [(80, 24), (120, 40), (150, 30)] {
            let words = page_words(&mut app, width, height);
            assert!(words.contains(&"THEME   EYE".to_string()) && words.contains(&"filter no▌".to_string()), "{width}x{height}: {words:?}");
            assert!(words.last().unwrap().contains("type to filter") && words.last().unwrap().contains("Esc clear"));
        }
        app.fit_page(page::page_for(&app, 358, 97, (10, 21)));
        assert!(app.options && app.eye_shown());
        app.fit_page(page::page_for(&app, 80, 24, (10, 21)));
        press(&mut app, &[KeyCode::Esc, KeyCode::Esc]);
        assert!(!app.options && !page_words(&mut app, 80, 24).contains(&"THEME   EYE".to_string()));
        app.visible = [false, true, false, false, false];
        app.fit_page(page::page_for(&app, 80, 11, (10, 21)));
        press(&mut app, &[KeyCode::Esc]);
        assert!(page_words(&mut app, 80, 11).contains(&"THEME   EYE".to_string()));
    }

    #[test]
    fn the_rate_of_the_eye_is_the_chosen_one_and_lower_on_battery() {
        assert_eq!([None, Some("30"), Some("15"), Some("0"), Some("120"), Some("fast")].map(settings::rate), [60, 30, 15, 60, 60, 60]);
        assert_eq!([60, 30, 15].map(|rate| (settings::step_rate(rate, false), settings::step_rate(rate, true))), [(30, 15), (15, 60), (60, 30)]);
        let mut app = App::new(true, true, Instant::now());
        app.page = Page::Eye;
        for (rate, battery) in [(60, 30), (30, 30), (15, 15)] {
            app.rate = rate;
            std::sync::Arc::make_mut(&mut app.hardware).now.battery = false;
            assert_eq!(app.frame_rate(), rate);
            std::sync::Arc::make_mut(&mut app.hardware).now.battery = true;
            assert_eq!(app.frame_rate(), battery);
        }
    }

    #[test]
    fn the_options_close_when_nobody_chooses() {
        let mut app = App::new(true, false, Instant::now());
        press(&mut app, &[KeyCode::Esc]);
        let opened = app.options_used;
        app.leave_options(opened + Duration::from_millis(9_900));
        assert!(app.options);
        press(&mut app, &[KeyCode::Char('l')]);
        assert!(app.options_used > opened && app.theme_filter == "l");
        app.leave_options(app.options_used + Duration::from_millis(9_900));
        assert!(app.options);
        app.leave_options(app.options_used + Duration::from_secs(10));
        assert!(!app.options && app.theme_filter.is_empty());
        app.leave_options(app.options_used + Duration::from_secs(60));
        assert!(!app.options);
    }

    #[test]
    fn the_pupil_opens_and_closes_in_one_calm_motion() {
        let now = Instant::now();
        let mut app = App::new(true, true, now);
        assert_eq!(app.dilation(now), 0.0);
        app.toggle_options(now);
        let at = |ms: u64| app.dilation(now + Duration::from_millis(ms));
        let opening: Vec<f32> = (0..=12).map(|step| at(step * 30)).collect();
        assert!(opening.windows(2).all(|pair| pair[1] >= pair[0]) && opening[0] == 0.0 && at(360) == 1.0, "{opening:?}");
        assert!(app.dilating(now + Duration::from_millis(300)) && !app.dilating(now + Duration::from_millis(400)));
        let half = at(180);
        app.toggle_options(now + Duration::from_millis(180));
        assert!((app.dilation(now + Duration::from_millis(180)) - half).abs() < 1e-6);
        assert_eq!(app.dilation(now + Duration::from_millis(540)), 0.0);
        let mut still = App::new(true, false, now);
        still.toggle_options(now);
        assert_eq!(still.dilation(now), 1.0);
    }

    #[test]
    fn update_details_use_the_rows_of_every_window() {
        let app = demo_detail("hyprland");
        for (width, height) in [(80, 24), (170, 50), (271, 58)] {
            let (buffer, scene) = render(&app, width, height);
            let rect = scene.overlay.expect("window shown");
            let rows: Vec<String> = (rect.y..rect.bottom()).map(|y| (rect.x..rect.right()).map(|x| buffer[(x, y)].symbol()).collect()).collect();
            assert!(rows[0].starts_with("hyprland") && rows[0].ends_with("1 / 14") && rows[1].starts_with("━━━━━━━━─"), "{rows:#?}");
            for label in ["source", "may fix", "rollback", "updating too", "new deps", "depends on"] {
                assert!(rows.iter().any(|row| row.starts_with(label)), "{label} missing: {rows:#?}");
            }
            assert!(rows.iter().all(|row| !row.contains(['│', '┌'])), "{rows:#?}");
        }
    }

    #[test]
    fn a_selection_is_a_glance_not_a_stare() {
        let now = Instant::now();
        let mut app = crowded_app(now);
        let mut motion = Motion::new(true, now);
        app.focus = Pane::Problems;
        motion.select(&app, now);
        motion.step(&mut app, now + Duration::from_millis(200), 0.2);
        assert_eq!(motion.look(now + Duration::from_millis(400)), Some(motion::Target::List(1)));
        assert_eq!(motion.look(now + Duration::from_secs(3)), None);
    }

    #[test]
    fn the_clock_goes_on_where_it_stopped() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut clock = Clock::default();
        assert_eq!(clock.at(at(5)), at(5));
        clock.stop(at(10));
        assert_eq!((clock.at(at(70)), clock.behind(at(70))), (at(10), Duration::from_secs(60)));
        clock.go_on(at(100));
        assert_eq!((clock.at(at(101)), clock.behind(at(101))), (at(11), Duration::from_secs(90)));
        clock.stop(at(110));
        clock.go_on(at(120));
        assert_eq!(clock.at(at(121)), at(21));
    }

    #[test]
    fn events_nobody_sees_go_straight_to_the_list_and_leave_the_eye_alone() {
        let started = Instant::now();
        let mut app = App::new(false, true, started);
        app.pictures = true;
        let mut motion = Motion::new(true, started);
        let mut stream = demo_events().into_iter().peekable();
        let last = demo_events().last().unwrap().0;
        let mut now = started;
        for frame in 0..=(last + 3_000) / 33 {
            now = started + Duration::from_millis(frame * 33);
            while let Some((_, event)) = stream.next_if(|(time, _)| *time <= frame * 33) {
                motion.push(event, "raw", &mut app, now);
            }
            motion.step(&mut app, now, 0.033);
        }
        assert!(app.finished_at.is_some());
        let eye = |app: &App, motion: &Motion| {
            let mut terminal = Terminal::new(TestBackend::new(211, 68)).unwrap();
            let mut eye = None;
            terminal.draw(|frame| eye = page::draw(frame, app, motion, &palette::Palette::labra(), now, (10, 21)).placements.into_iter().map(|placement| placement.picture).find(stage::Part::alive)).unwrap();
            let mut print = std::hash::DefaultHasher::new();
            eye.expect("the eye is drawn").fingerprint(&mut print);
            std::hash::Hasher::finish(&print)
        };
        let journal = |message: &str| serde_json::from_value(json!({"event": "journal", "time": "23:59:59", "day": "2026-10-17", "ident": "kernel", "message": message, "priority": "3"})).unwrap();
        let events = app.events.len();
        motion.push(journal("before"), "raw", &mut app, now);
        motion.step(&mut app, now, 0.0);
        assert_eq!(app.events.len(), events);
        motion.leave(true);
        motion.push(journal("after"), "raw", &mut app, now);
        assert_eq!(app.events.iter().rev().take(2).map(|event| event.message.as_str()).collect::<Vec<_>>(), ["after", "before"]);
        let before = eye(&app, &motion);
        motion.push(journal("last"), "raw", &mut app, now);
        motion.leave(false);
        motion.step(&mut app, now, 0.0);
        assert_eq!(eye(&app, &motion), before);
        assert!(page::moving(&app, &motion, now));
    }

    #[test]
    fn choosing_a_part_turns_the_eye_to_it() {
        let now = Instant::now();
        let mut app = crowded_app(now);
        let mut motion = Motion::new(true, now);
        app.part = Some(1);
        motion.select(&app, now);
        assert_eq!(motion.look(now + Duration::from_millis(300)), Some(motion::Target::Part(1)));
        assert_eq!(motion.look(now + Duration::from_secs(3)), None);
        app.part = None;
        motion.select(&app, now + Duration::from_millis(400));
        assert_eq!(motion.look(now + Duration::from_millis(600)), Some(motion::Target::List(0)));
    }

    #[test]
    fn the_iris_shows_only_risk_colours() {
        let now = Instant::now();
        let mut app = App::new(true, false, now);
        for (time, event) in demo_events().into_iter().filter(|(time, _)| *time <= 8_500) {
            app.apply(event, now + Duration::from_millis(time));
        }
        assert!(app.problems.iter().any(|problem| problem.status == "possibly-fixed" && app.updates.iter().any(|update| update.name == problem.package)));
        let pal = palette::Palette::paper();
        let (rect, eye) = stage_parts(&app, 211, 68).into_iter().find(|(_, part)| part.alive()).expect("the eye is drawn");
        let pixmap = stage::paint(&eye, &pal, u32::from(rect.width) * 10, u32::from(rect.height) * 21, 21.0).expect("the eye paints");
        let Color::Rgb(r, g, b) = pal.teal else { panic!("the accent is not rgb") };
        let accent = pixmap.pixels().iter().map(|pixel| pixel.demultiply()).filter(|pixel| pixel.red().abs_diff(r) <= 30 && pixel.green().abs_diff(g) <= 30 && pixel.blue().abs_diff(b) <= 30).count();
        assert_eq!(accent, 0);
    }

    #[test]
    fn the_header_names_the_running_version() {
        let now = Instant::now();
        let version = env!("CARGO_PKG_VERSION");
        let empty = App::new(true, false, now);
        let header = screen(&empty, 170, 50)[0].clone();
        assert!(header.contains(&format!("rumb  {version}")) && !header.contains("machine"), "{header}");
        let mut app = App::new(true, false, now);
        for (time, event) in demo_events() {
            app.apply(event, now + Duration::from_millis(time));
        }
        let header = screen(&app, 170, 50)[0].clone();
        assert!(header.contains(&format!("rumb  {version}     machine   /   Arch Linux")), "{header}");
    }

    #[test]
    fn one_to_three_plates_open_at_a_time() {
        let now = Instant::now();
        let mut app = App::new(true, true, now);
        let mut motion = Motion::new(true, now);
        let mut most = std::collections::BTreeSet::new();
        let mut open = 0;
        for frame in 1..=30 * 180 {
            let at = now + Duration::from_millis(frame * 1000 / 30);
            motion.step(&mut app, at, 1.0 / 30.0);
            let hatches = motion.hatches(at);
            assert!(hatches.iter().all(|hatch| (0.0..=1.0).contains(&hatch.open)), "{hatches:?}");
            if hatches.is_empty() && open > 0 {
                most.insert(std::mem::take(&mut open));
            }
            open = open.max(hatches.len());
        }
        assert_eq!(most.into_iter().collect::<Vec<_>>(), [1, 2, 3]);
        assert!(Motion::new(false, now).hatches(now + Duration::from_secs(9)).is_empty());
    }

    #[test]
    fn a_quiet_feed_keeps_the_eye_alive() {
        let now = Instant::now();
        let mut app = crowded_app(now);
        let mut motion = Motion::new(true, now);
        let start = source::Event::Start { last_upgrade: None, problems_since: "2026-10-21T20:00:00+02:00".into(), now: None, omarchy: false, last_upgraded: Vec::new(), manager: String::new() };
        motion.push(start, r#"{"event":"start","problems_since":"2026-10-21T20:00:00+02:00"}"#, &mut app, now);
        let mut looked = Vec::new();
        for frame in 1..=30 * 24 {
            let at = now + Duration::from_millis(frame * 1000 / 30);
            motion.step(&mut app, at, 1.0 / 30.0);
            if let Some(target) = motion.look(at)
                && looked.last() != Some(&target)
            {
                looked.push(target);
            }
        }
        let rain = motion.rain(now + Duration::from_secs(24)).expect("the white of the eye keeps its code");
        assert!(rain.level > 0.1);
        assert_eq!(rain.pupil, 1.0);
        assert!(looked.len() >= 3, "the eye looked at {looked:?} in a quiet feed");
    }

    #[test]
    fn keys_reach_the_instrument_tiles() {
        let mut app = crowded_app(Instant::now());
        press(&mut app, &[KeyCode::BackTab, KeyCode::BackTab]);
        assert_eq!(app.tile, Some(0));
        press(&mut app, &[KeyCode::Right, KeyCode::Right]);
        assert_eq!(app.tile, Some(2));
        press(&mut app, &[KeyCode::Left, KeyCode::Left, KeyCode::Left]);
        assert_eq!(app.tile, Some(5));
        press(&mut app, &[KeyCode::Enter]);
        assert!(app.overlay);
        assert!(screen(&app, 150, 44).iter().any(|row| row.contains("BEFORE YOU UPDATE")));
        press(&mut app, &[KeyCode::Esc]);
        assert!(!app.overlay);
        assert_eq!(app.tile, Some(5));
        press(&mut app, &[KeyCode::Tab]);
        assert_eq!((app.tile, app.part), (None, Some(0)));
        press(&mut app, &[KeyCode::Tab]);
        assert_eq!((app.tile, app.part, app.focus), (None, None, Pane::Updates));
        press(&mut app, &[KeyCode::BackTab, KeyCode::BackTab]);
        assert_eq!(app.tile, Some(5));
        press(&mut app, &[KeyCode::Char('1')]);
        assert_eq!(app.tile, None);
        press(&mut app, &[KeyCode::BackTab]);
        assert_eq!((app.tile, app.part), (None, Some(0)));
        press(&mut app, &[KeyCode::BackTab]);
        assert_eq!((app.tile, app.part, app.focus), (None, None, Pane::Events));
    }

    #[test]
    fn arrow_keys_never_leave_the_focused_panel() {
        let mut app = crowded_app(Instant::now());
        for _ in 0..5 {
            let stop = (app.tile.is_some(), app.part.is_some(), app.focus);
            for code in [KeyCode::Up, KeyCode::Down, KeyCode::Left, KeyCode::Right, KeyCode::PageDown, KeyCode::End, KeyCode::PageUp, KeyCode::Home, KeyCode::Up, KeyCode::Esc] {
                press(&mut app, &[code]);
                assert_eq!((app.tile.is_some(), app.part.is_some(), app.focus), stop, "{code:?} left {stop:?}");
            }
            press(&mut app, &[KeyCode::Tab]);
        }
    }

    fn done(label: &str, value: Value) -> source::Event {
        source::Event::Done { label: label.into(), value }
    }

    fn stage(name: &str, data: Value) -> source::Event {
        source::Event::Stage { stage: name.into(), data }
    }

    fn find(rows: &[String], text: &str) -> Option<(u16, u16)> {
        rows.iter().enumerate().find_map(|(y, row)| row.find(text).map(|at| (row[..at].chars().count() as u16, y as u16)))
    }

    fn system_app(now: Instant) -> App {
        let gib = 1024 * 1024 * 1024u64;
        let mut app = App::new(false, false, now);
        app.apply(done("reading the running kernel", json!({"running": "7.2.5-3-omarchy", "installed": "7.2.5-3", "package": "linux-omarchy", "uptime_seconds": 2_188_986, "reboot_pending": false})), now);
        app.apply(done("reading the loaded nvidia module", json!({"loaded": "610.57.04", "installed": "610.57.04-1"})), now);
        app.apply(done("reading the running Hyprland", json!({"running": "0.56.2", "installed": "0.56.2-2"})), now);
        let updates = json!([
            {"name": "linux-omarchy", "old": "7.2.5-3", "new": "7.2.8-9", "source": "repo", "bump": "patch", "risk": "medium", "reason": "critical package", "download_bytes": 6 * gib, "installed_delta_bytes": gib / 2},
            {"name": "nvidia-utils", "old": "610.57.04-1", "new": "615.78.08-1", "source": "repo", "bump": "major", "risk": "high", "reason": "critical package, major version jump", "download_bytes": gib, "installed_delta_bytes": 0},
            {"name": "netwatch-tui", "old": "0.4.0-1", "new": "0.5.0-1", "source": "aur", "bump": "minor", "risk": "low"}
        ]);
        app.apply(stage("updates", json!({"updates": updates})), now);
        app.apply(stage("problems", json!({"problems": [
            {"kind": "journal", "subject": "/usr/bin/conmon", "count": 1915, "package": "conmon", "status": "no-update"},
            {"kind": "journal", "subject": "hancore", "count": 3, "package": "", "status": "unknown-owner"}
        ], "activity": [], "config_errors": 0})), now);
        app.apply(stage("anatomy", json!({"packages": 1342, "explicit": 300, "orphans": 12, "cache_bytes": 1000, "kernel_running": "7.2.5-3-omarchy", "kernel_installed": "7.2.5-3", "kernel_package": "linux-omarchy", "hostname": "box"})), now);
        app.apply(stage("preflight", json!({"free_bytes": 167 * gib, "free_ok": true, "snapper_configured": true, "snapshot_before_update": true, "snapshot_by": "omarchy-update", "disk_total_bytes": 465 * gib, "disk_used_bytes": 289 * gib})), now);
        app.apply(source::Event::Result {}, now);
        app
    }

    #[test]
    fn the_focus_underlines_its_tile_its_panel_or_its_list() {
        let pal = palette::Palette::paper();
        let mut app = demo_at(30_000);
        let lit = |app: &App| {
            let (buffer, _) = render(app, 170, 50);
            let rows = rows_of(&buffer);
            (0..50u16).flat_map(|y| (0..170u16).map(move |x| (x, y))).filter(|cell| buffer[*cell].symbol() == "━").inspect(|cell| assert_eq!(buffer[*cell].fg, pal.ink)).map(|(_, y)| rows[usize::from(y)].clone()).collect::<std::collections::HashSet<_>>().len()
        };
        assert_eq!(lit(&app), 1);
        app.enter_tiles();
        assert_eq!(lit(&app), 1);
        assert!(render(&app, 170, 50).0[(2, 1)].symbol() == "━");
        app.enter_band();
        assert_eq!(lit(&app), 1);
        app.leave_band();
        app.focus = Pane::Events;
        assert_eq!(lit(&app), 1);
    }

    #[test]
    fn the_count_of_the_problems_says_since_when() {
        let heading = |upgrade: Option<&str>, since: &str| {
            let now = Instant::now();
            let mut app = App::new(false, false, now);
            assert_eq!(stage::counted_since(&app), "COUNT");
            app.apply(source::Event::Start { last_upgrade: upgrade.map(str::to_string), problems_since: since.into(), now: Some("2026-10-28T09:00:03+01:00".into()), omarchy: false, last_upgraded: Vec::new(), manager: String::new() }, now);
            stage::counted_since(&app)
        };
        let upgrade = "2026-10-20T21:10:00+02:00";
        assert_eq!(heading(Some(upgrade), upgrade), "SINCE UPGRADE");
        assert_eq!(heading(None, "2026-10-21T09:00:00+02:00"), "7 DAYS");
        assert_eq!(heading(Some(upgrade), "2026-10-27T09:00:00+01:00"), "1 DAY");
        assert_eq!(heading(Some(upgrade), "2026-10-15T00:00:00+02:00"), "SINCE 10-15");
        assert_eq!(heading(None, "2026-10-28T08:59:00+01:00"), "SINCE 10-28");
    }

    #[test]
    fn before_you_update_says_what_really_happens() {
        let now = Instant::now();
        let mut app = system_app(now);
        app.tile = Some(5);
        app.overlay = true;
        let rows = window(&app);
        for line in ["omarchy-update takes one first · pacman -Syu takes none", "after this update · kernel 7.2.5-3 → 7.2.8-9 · nvidia 610.57 → 615.78", "167 GiB available · ≈ 7.5 GiB needed", "nvidia-utils  610.57.04 → 615.78.08 · critical package, major version jump"] {
            assert!(find(&rows, line).is_some(), "missing {line:?}");
        }
    }

    #[test]
    fn space_needed_is_download_plus_growth() {
        let now = Instant::now();
        let mut app = system_app(now);
        assert_eq!(app.space_needed(), 7 * 1024 * 1024 * 1024 + 512 * 1024 * 1024);
        assert_eq!(app.space_severity(), Some(app::Severity::Ok));
        if let Some(preflight) = app.preflight.as_mut() {
            preflight.free_bytes = 7 * 1024 * 1024 * 1024;
        }
        assert_eq!(app.space_severity(), Some(app::Severity::Bad));
        for update in &mut app.updates {
            update.installed_delta_bytes = Some(-(1 << 40));
        }
        assert_eq!(app.space_needed(), 7 * 1024 * 1024 * 1024);
    }

    #[test]
    fn windows_open_beside_what_they_explain() {
        let mut app = crowded_app(Instant::now());
        let at = |app: &App| {
            let (buffer, scene) = render(app, 170, 50);
            let window = scene.overlay.expect("a window");
            let list = scene.lists.iter().position(|(_, rect)| *rect == window).expect("the window takes a list");
            (list, rows_of(&buffer)[usize::from(window.y)].chars().skip(usize::from(window.x)).take(usize::from(window.width)).collect::<String>())
        };
        app.overlay = true;
        for (focus, list) in [(Pane::Updates, 1), (Pane::Problems, 2), (Pane::Events, 1)] {
            app.focus = focus;
            assert_eq!(at(&app).0, list, "{focus:?}");
        }
        app.focus = Pane::Problems;
        app.select(Pane::Problems, 3);
        app.overlay = true;
        let name = app.visible_problems()[3].name().to_string();
        assert!(at(&app).1.starts_with(&name), "{name}: {:?}", at(&app));
        for (tile, list) in [(0, 0), (1, 0), (2, 1), (3, 1), (4, 2), (5, 2)] {
            app.tile = Some(tile);
            assert_eq!(at(&app).0, list, "tile {tile}");
        }
        app.tile = None;
        for (part, list) in stage::PARTS.into_iter().zip([0, 0, 2, 2]) {
            app.part = Some(part);
            assert_eq!(at(&app).0, list, "part {part}");
        }
    }

    #[test]
    fn a_reboot_omarchy_asks_for_counts_as_pending() {
        let mut app = demo_at(60_000);
        app.anatomy.as_mut().unwrap().reboot_pending = false;
        app.tile = Some(5);
        app.overlay = true;
        let quiet = window(&app);
        assert!(!quiet.iter().any(|line| line.contains("requested by Omarchy")), "{quiet:?}");
        app.anatomy.as_mut().unwrap().reboot_requested = true;
        let lines = window(&app);
        assert!(lines.iter().any(|line| line.contains("pending · requested by Omarchy")), "{lines:?}");
        app.tile = None;
        app.part = Some(0);
        let lines = window(&app);
        assert!(lines.iter().any(|line| line.contains("reboot") && line.contains("pending · requested by Omarchy")), "{lines:?}");
    }

    #[test]
    fn windows_stay_where_they_open() {
        let sizes = [(271, 58), (170, 50), (150, 44), (80, 24)];
        let place = |app: &App, w: u16, h: u16| render(app, w, h).1.overlay.expect("window drawn");
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        let source = |k: usize| json!({"kind": "journal", "subject": format!("/usr/bin/tool-{k}"), "count": 1, "package": ""});
        let change = |k: usize| json!({"action": "upgraded", "name": format!("pkg-{k}"), "version": "1.0 -> 2.0"});
        let day = |date: &str, sources: usize, changes: usize| json!({"date": date, "crashes": 0, "errors": 1, "sources": (0..sources).map(source).collect::<Vec<_>>(), "changes": (0..changes).map(change).collect::<Vec<_>>()});
        app.apply(stage("problems", json!({"problems": [], "activity": [day("2026-10-01", 1, 0), day("2026-10-02", 9, 12), day("2026-10-03", 2, 1), day("2026-10-04", 5, 3), day("2026-10-05", 0, 0)]})), now);
        app.tile = Some(1);
        app.overlay = true;
        for (w, h) in sizes {
            let rects: Vec<_> = (0..app.shown_days().len()).map(|k| { app.day = Some(k); place(&app, w, h) }).collect();
            assert!(rects.windows(2).all(|pair| pair[0] == pair[1]), "{w}x{h}: {rects:?}");
        }
        let mut app = demo_at(60_000);
        for pane in Pane::ALL {
            app.focus = pane;
            for (w, h) in sizes {
                let rects: Vec<_> = (0..app.rows(pane) as isize).map(|row| { app.select(pane, row); app.overlay = true; place(&app, w, h) }).collect();
                assert!(rects.windows(2).all(|pair| pair[0] == pair[1]), "{pane:?} {w}x{h}: {rects:?}");
            }
        }
    }

    #[test]
    fn events_from_earlier_days_show_their_date() {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        app.apply(source::Event::Journal { time: "13:45:10".into(), day: "2000-01-02".into(), ident: "earlier".into(), program: String::new(), message: "old".into(), priority: String::new(), unit: String::new(), package: String::new() }, now);
        app.apply(source::Event::Journal { time: "14:00:00".into(), day: app::today(), ident: "today".into(), program: String::new(), message: "new".into(), priority: String::new(), unit: String::new(), package: String::new() }, now);
        let rows = screen(&app, 150, 44);
        assert!(find(&rows, "01-02 13:45").is_some());
        assert!(find(&rows, "14:00:00").is_some());
        assert!(!rows.iter().any(|row| row.contains("following")), "the feed is not live yet");
        app.apply(source::Event::Result {}, now);
        assert!(screen(&app, 150, 44).iter().any(|row| row.contains("LIVE EVENTS") && row.contains("following")));
    }

    #[test]
    fn problems_without_an_owner_belong_to_other() {
        use app::{Subsystem, problem_part};
        assert_eq!(problem_part("journal", "hancore", ""), Subsystem::Apps);
        assert_eq!(problem_part("config", "Hyprland config errors", ""), Subsystem::Compositor);
        assert_eq!(problem_part("journal", "kernel", ""), Subsystem::Kernel);
        assert_eq!(problem_part("crash", "/usr/bin/Hyprland", "hyprland"), Subsystem::Compositor);
        assert_eq!(Subsystem::Apps.label(), "other");
    }

    #[test]
    fn the_eye_sits_in_the_middle_of_the_room_of_hidden_lists() {
        let mut app = crowded_app(Instant::now());
        let eye = |app: &App| page(app, 358, 85).1.eye.expect("eye drawn");
        let middle = |eye: ratatui::layout::Rect| f32::from(eye.y) + f32::from(eye.height) / 2.0;
        let beside = eye(&app);
        app.visible = [true, true, false, false, false];
        let alone = eye(&app);
        assert!(alone.width.abs_diff(beside.width) <= 1 && alone.height.abs_diff(beside.height) <= 1, "{beside:?} {alone:?}");
        assert!(middle(alone) > middle(beside) + 5.0 && alone.bottom() < 83, "{beside:?} {alone:?}");
    }

    #[test]
    fn the_panels_are_a_stop_between_tiles_and_lists() {
        let mut app = crowded_app(Instant::now());
        press(&mut app, &[KeyCode::BackTab]);
        assert_eq!(app.part, Some(stage::PARTS[0]));
        assert!(screen(&app, 220, 55).iter().any(|row| row.contains("←→ part")));
        press(&mut app, &[KeyCode::Left]);
        assert_eq!(app.part, Some(stage::PARTS[3]));
        press(&mut app, &[KeyCode::Right, KeyCode::Right]);
        assert_eq!(app.part, Some(stage::PARTS[1]));
        press(&mut app, &[KeyCode::Enter]);
        assert!(app.overlay);
        assert!(screen(&app, 220, 55).iter().any(|row| row.contains("RAM · PROGRAMS")));
        press(&mut app, &[KeyCode::Right]);
        assert_eq!((app.overlay, app.part), (true, Some(stage::PARTS[2])));
        press(&mut app, &[KeyCode::Esc]);
        assert_eq!((app.overlay, app.part), (false, Some(stage::PARTS[2])));
        press(&mut app, &[KeyCode::Tab]);
        assert_eq!((app.part, app.focus), (None, Pane::Updates));
        press(&mut app, &[KeyCode::BackTab, KeyCode::BackTab, KeyCode::Tab]);
        assert_eq!((app.tile, app.part), (None, Some(stage::PARTS[2])));
        press(&mut app, &[KeyCode::Char('2')]);
        assert_eq!(app.part, None);
    }

    #[test]
    fn the_kernel_window_names_the_reboot_this_update_brings() {
        let now = Instant::now();
        let mut app = system_app(now);
        app.part = Some(0);
        app.overlay = true;
        let lines = window(&app);
        assert_eq!(lines[0], "CPU  ·  KERNEL");
        assert!(lines.iter().any(|line| line.contains("after this update · kernel 7.2.5-3 → 7.2.8-9")), "{lines:?}");
    }

    #[test]
    fn problem_windows_say_only_what_is_known() {
        let now = Instant::now();
        let mut app = system_app(now);
        app.focus = Pane::Problems;
        app.select(Pane::Problems, 1);
        app.overlay = true;
        let rows = screen(&app, 220, 55);
        assert!(find(&rows, "the journal has no program path for it").is_some());
        assert!(window(&app).contains(&"kind          error".to_string()));
        for gone in ["owner         unknown", "not a verified fix"] {
            assert!(!rows.iter().any(|row| row.contains(gone)), "{gone} shown");
        }
        assert!(rows.iter().any(|row| row.contains("j journal") && row.contains("c copy") && row.contains("r rescan")));
    }

    #[test]
    fn c_copies_the_open_window_as_text_in_one_piece() {
        let pal = palette::Palette::labra();
        let started = Instant::now();
        let mut app = App::new(true, false, started);
        for (time, event) in demo_events() {
            if time <= 30_000 {
                app.apply(event, started + Duration::from_millis(time));
            }
        }
        app.focus = Pane::Problems;
        app.select(Pane::Problems, 0);
        assert_eq!(press(&mut app, &[KeyCode::Char('c')]), Action::Nothing);
        assert_eq!(page::overlay_text(&app, &pal), None);
        app.overlay = true;
        assert_eq!(press(&mut app, &[KeyCode::Char('c')]), Action::Copy);
        assert_eq!(
            page::overlay_text(&app, &pal).unwrap().lines().collect::<Vec<_>>(),
            [
                "dbus-broker-launch",
                "subject       /usr/bin/dbus-broker-launch",
                "kind          error",
                "count         151 since 10-03 21:10",
                "last          10-17 23:38",
                "first seen    10-03",
                "message       Activation request for 'org.freedesktop.home1' failed: The systemd unit 'dbus-org.freedesktop.home1.service' could not be found.",
                "owner         dbus-broker",
                "status        no update pending for the owner",
            ]
        );
        app.focus = Pane::Updates;
        app.select(Pane::Updates, 0);
        let text = page::overlay_text(&app, &pal).unwrap();
        for line in ["risk          high · critical package, minor version jump", "may fix       42 × crash · /usr/bin/Hyprland", "updating too  quickshell, mesa", "new deps      hyprwire"] {
            assert!(text.lines().any(|row| row == line), "{line} missing in\n{text}");
        }
        assert!(text.lines().any(|row| row.starts_with("depends on    24 · aquamarine, cairo, ") && !row.contains("more")), "{text}");
        app.overlay = false;
        app.tile = Some(5);
        assert_eq!(press(&mut app, &[KeyCode::Char('c')]), Action::Nothing);
        app.overlay = true;
        assert_eq!(press(&mut app, &[KeyCode::Char('c')]), Action::Copy);
        assert!(page::overlay_text(&app, &pal).unwrap().starts_with("BEFORE YOU UPDATE\nrisk          2 high\n"));
        app.tile = None;
        app.part = Some(0);
        assert_eq!(press(&mut app, &[KeyCode::Char('c')]), Action::Copy);
        assert!(page::overlay_text(&app, &pal).unwrap().starts_with("CPU  ·  KERNEL\nrunning       6.17.2-arch1-1\n"));
    }

    #[test]
    fn j_finds_journal_lines_by_program_when_the_identifier_differs() {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        app.apply(source::Event::Stage { stage: "problems".into(), data: json!({"problems": [{"kind": "journal", "subject": "/usr/bin/conmon", "count": 1915, "package": "conmon", "status": "no-update"}], "activity": []}) }, now);
        app.apply(source::Event::Journal { time: "14:17:39".into(), day: String::new(), ident: "peaceful_golick".into(), program: "conmon".into(), message: "Compiling rumb".into(), priority: String::new(), unit: String::new(), package: String::new() }, now);
        app.apply(source::Event::Journal { time: "14:17:40".into(), day: String::new(), ident: "playerctld".into(), program: "playerctld".into(), message: "lost the bus".into(), priority: String::new(), unit: String::new(), package: String::new() }, now);
        app.visible = [true; 5];
        app.focus = Pane::Problems;
        press(&mut app, &[KeyCode::Char('j')]);
        assert_eq!(app.focus, Pane::Events);
        let shown: Vec<&str> = app.visible_events().iter().map(|event| event.ident.as_str()).collect();
        assert_eq!(shown, vec!["peaceful_golick"]);
    }

    #[test]
    fn a_live_journal_event_shows_its_priority_and_unit() {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        app.apply(source::Event::Journal { time: "14:20:00".into(), day: String::new(), ident: "bluetoothd".into(), program: "bluetoothd".into(), message: "Failed to set mode".into(), priority: "2".into(), unit: "bluetooth.service".into(), package: String::new() }, now);
        app.visible = [false, false, false, false, true];
        app.focus = Pane::Events;
        app.overlay = true;
        let rows = screen(&app, 170, 50);
        let row = |label: &str| rows.iter().find(|row| row.trim_start_matches(['│', ' ']).starts_with(label)).cloned().unwrap_or_default();
        assert!(row("source").contains("journal"), "{rows:#?}");
        assert!(row("priority").contains("critical"));
        assert!(row("unit").contains("bluetooth.service"));
        assert!(!rows.iter().any(|row| row.contains("priority error or higher")));
    }

    #[test]
    fn a_journal_problem_shows_its_newest_message() {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        app.apply(source::Event::Stage { stage: "problems".into(), data: json!({"problems": [{"kind": "journal", "subject": "/usr/lib/bluetooth/bluetoothd", "count": 36, "package": "bluez", "status": "no-update", "last": "10-17 23:52", "message": "src/adapter.c: Failed to clear UUIDs: Busy (0x0a)"}], "activity": []}) }, now);
        app.visible = [false, false, false, true, false];
        app.focus = Pane::Problems;
        app.overlay = true;
        let rows = screen(&app, 170, 50);
        assert!(rows.iter().any(|row| row.contains("last") && row.contains("10-17 23:52")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("message") && row.contains("src/adapter.c: Failed to clear UUIDs: Busy (0x0a)")));
    }

    fn demo_detail(name: &str) -> App {
        let now = Instant::now();
        let mut app = App::new(true, false, now);
        for (time, event) in demo_events() {
            if time <= 26_000 {
                app.apply(event, now + Duration::from_millis(time));
            }
        }
        app.focus = Pane::Updates;
        let index = app.visible_updates().iter().position(|update| update.name == name).unwrap();
        app.select(Pane::Updates, index as isize);
        app.overlay = true;
        app
    }

    #[test]
    fn an_update_shows_the_dependencies_of_its_new_version() {
        let lines = window(&demo_detail("hyprland"));
        for line in ["updating too  quickshell, mesa", "new deps      hyprwire", "dropped deps  libxcursor"] {
            assert!(lines.iter().any(|shown| shown == line), "{line:?} missing in {lines:?}");
        }
        let depends = &lines[line_at(&lines, "depends on")];
        assert!(depends.starts_with("depends on    24 · aquamarine, cairo, glslang"), "{depends}");
        assert!(!depends.contains("hyprwire") && !depends.contains("mesa"), "a name listed above is not repeated: {depends}");
        assert_eq!(lines.join("\n").matches("libxcursor").count(), 1);
        let mut app = demo_detail("hyprland");
        app.pictures = false;
        let rows = screen(&app, 271, 60);
        assert!(rows.iter().any(|row| row.contains("depends on    24 · aquamarine, cairo, glslang, hyprcursor, hyprgraphics, hyprlang, + 16 more")), "{rows:#?}");
        let (x, y) = find(&rows, "required by   11 · hypridle").unwrap();
        assert!(rows[usize::from(y) + 1][..].chars().skip(usize::from(x) + 14).collect::<String>().starts_with("hyprpolkitagent, "), "the second row of names sits under the first");
    }

    #[test]
    fn a_new_dependency_with_a_problem_keeps_the_problem_colour() {
        let app = demo_detail("quickshell");
        assert!(window(&app).iter().any(|line| line == "new deps      bluez · 36 × error · /usr/lib/bluetooth/bluetoothd"));
        let (buffer, _) = render(&app, 170, 50);
        let rows: Vec<String> = (0..50u16).map(|y| (0..170u16).map(|x| buffer[(x, y)].symbol()).collect()).collect();
        let at = find(&rows, "bluez ·").expect("bluez is listed as a new dependency");
        assert_eq!(buffer[at].fg, palette::Palette::paper().teal);
    }

    #[test]
    fn scan_results_show_as_soon_as_they_arrive() {
        let start = Instant::now();
        let mut app = App::new(false, true, start);
        let mut motion = Motion::new(true, start);
        let mut at = 0;
        for line in include_str!("../demo.ndjson").lines().filter(|line| !line.trim().is_empty()) {
            let value: Value = serde_json::from_str(line).unwrap();
            at += value["_delay"].as_u64().unwrap_or(0);
            let now = start + Duration::from_millis(at);
            motion.push(serde_json::from_str(line).unwrap(), line, &mut app, now);
            motion.step(&mut app, now, 0.0);
            if value["event"] == "stage" {
                match value["stage"].as_str() {
                    Some("updates") => assert!(!app.updates.is_empty(), "no updates right after they arrived at {at} ms"),
                    Some("anatomy") => assert!(app.anatomy.is_some(), "no dependencies right after they arrived at {at} ms"),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn lists_are_held_only_while_their_data_flies() {
        let start = Instant::now();
        let mut app = App::new(false, true, start);
        let mut motion = Motion::new(true, start);
        let mut at = 0;
        let mut last_updates = 0;
        for line in include_str!("../demo.ndjson").lines().filter(|line| !line.trim().is_empty()) {
            let value: Value = serde_json::from_str(line).unwrap();
            at += value["_delay"].as_u64().unwrap_or(0);
            let now = start + Duration::from_millis(at);
            motion.push(serde_json::from_str(line).unwrap(), line, &mut app, now);
            motion.step(&mut app, now, 0.0);
            if value["event"] == "stage" && value["stage"] == "updates" {
                last_updates = at;
            }
        }
        let later = start + Duration::from_millis(last_updates + 1000);
        motion.step(&mut app, later, 1.0);
        assert!(!motion.held(motion::Target::List(Pane::Updates.index() as u8), later), "the updates list still waits a second after the recheck after the demo's pacman transaction");

        let mut app = App::new(false, true, start);
        let mut motion = Motion::new(true, start);
        let mut at = 0;
        let mut first = None;
        for line in include_str!("../demo.ndjson").lines().filter(|line| !line.trim().is_empty()) {
            let value: Value = serde_json::from_str(line).unwrap();
            at += value["_delay"].as_u64().unwrap_or(0);
            let now = start + Duration::from_millis(at);
            first.get_or_insert_with(|| line.to_string());
            motion.push(serde_json::from_str(line).unwrap(), line, &mut app, now);
            motion.step(&mut app, now, 0.0);
            if value["line"] == "transaction completed" {
                let recheck = first.clone().unwrap();
                motion.push(serde_json::from_str(&recheck).unwrap(), &recheck, &mut app, now);
                let later = now + Duration::from_millis(1000);
                motion.step(&mut app, later, 1.0);
                assert!(!motion.held(motion::Target::Tile(2), later), "SINCE UPGRADE still waits a second after a recheck starts behind the transaction's lines");
                return;
            }
        }
        panic!("the demo has no pacman transaction");
    }

    #[test]
    fn each_scan_result_is_revealed_once() {
        let start = Instant::now();
        let mut app = App::new(false, true, start);
        let mut motion = Motion::new(true, start);
        let mut stream = Vec::new();
        let mut at = 0;
        for line in include_str!("../demo.ndjson").lines().filter(|line| !line.trim().is_empty()) {
            let value: Value = serde_json::from_str(line).unwrap();
            at += value["_delay"].as_u64().unwrap_or(0);
            stream.push((at, line));
        }
        let (mut next, mut first) = (0, [None; 4]);
        for millis in (0..22_000).step_by(33) {
            let now = start + Duration::from_millis(millis);
            while next < stream.len() && stream[next].0 <= millis {
                motion.push(serde_json::from_str(stream[next].1).unwrap(), stream[next].1, &mut app, now);
                next += 1;
            }
            motion.step(&mut app, now, 0.033);
            for (index, stamp) in app.stage_done_at.into_iter().enumerate() {
                if let Some(stamp) = stamp {
                    assert_eq!(*first[index].get_or_insert(stamp), stamp, "stage {index} was revealed again at {millis} ms");
                }
            }
        }
        assert!(first.iter().all(Option::is_some));
    }

    #[test]
    fn paused_events_keep_the_selected_line_when_new_ones_arrive() {
        let now = Instant::now();
        let mut app = crowded_app(now);
        app.focus = Pane::Events;
        press(&mut app, &[KeyCode::Down, KeyCode::Down]);
        assert!(!app.follow);
        let chosen = app.visible_events()[2].ident.clone();
        app.apply(source::Event::Journal { time: "12:00:01".into(), day: String::new(), ident: "late".into(), program: String::new(), message: "boom".into(), priority: String::new(), unit: String::new(), package: String::new() }, now);
        assert_eq!(app.visible_events()[app.lists[2].selected].ident, chosen);
        app.lists[2].filter = "ident-1".into();
        app.select(Pane::Events, 1);
        let chosen = app.visible_events()[1].ident.clone();
        app.apply(source::Event::Journal { time: "12:00:02".into(), day: String::new(), ident: "other".into(), program: String::new(), message: "boom".into(), priority: String::new(), unit: String::new(), package: String::new() }, now);
        assert_eq!(app.visible_events()[app.lists[2].selected].ident, chosen);
        press(&mut app, &[KeyCode::Home]);
        assert!(app.follow);
    }

    #[test]
    fn live_journal_lines_count_until_the_next_problem_stage() {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        app.apply(source::Event::Stage { stage: "problems".into(), data: json!({"problems": [], "activity": []}) }, now);
        app.apply(source::Event::Result {}, now);
        for _ in 0..3 {
            app.apply(source::Event::Journal { time: "12:00:00".into(), day: String::new(), ident: "x".into(), program: String::new(), message: "y".into(), priority: String::new(), unit: String::new(), package: String::new() }, now);
        }
        assert_eq!(app.journal_live, 3);
        app.apply(source::Event::Stage { stage: "problems".into(), data: json!({"problems": [], "activity": []}) }, now);
        assert_eq!(app.journal_live, 0);
    }

    #[test]
    fn export_writes_a_private_markdown_report_without_control_characters() {
        use std::os::unix::fs::PermissionsExt;
        let now = Instant::now();
        let mut app = crowded_app(now);
        app.apply(source::Event::Journal { time: "12:00:03".into(), day: String::new(), ident: "evil|ident".into(), program: String::new(), message: "red \u{1b}[31mtext\u{7}".into(), priority: String::new(), unit: String::new(), package: String::new() }, now);
        let dir = std::env::temp_dir().join(format!("rumb-export-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = export::write(&app, &dir, "20261019-120000").unwrap();
        let second = export::write(&app, &dir, "20261019-120000").unwrap();
        assert_eq!(first.file_name().unwrap(), "rumb-20261019-120000.md");
        assert_eq!(second.file_name().unwrap(), "rumb-20261019-120000-1.md");
        assert_eq!(std::fs::metadata(&first).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o077, 0);
        let text = std::fs::read_to_string(&first).unwrap();
        for part in ["# rumb report", "## Updates (450)", "## Problems (120)", "## Disk and packages", "## Live events", "pkg-000-with-a-rather-long-name", "freeable with paccache -rk1"] {
            assert!(text.contains(part), "missing {part}");
        }
        assert!(!text.chars().any(|ch| ch.is_control() && ch != '\n'), "control character in the report");
        assert!(text.contains("red  [31mtext "));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_real_upgrades_count_as_applied() {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        let update = |name: &str| json!({"name": name, "old": "1.0-1", "new": "2.0-1", "source": "repo", "risk": "low"});
        app.apply(source::Event::Stage { stage: "updates".into(), data: json!({"updates": [update("kept"), update("newer"), update("gone"), update("back")]}) }, now);
        for line in ["reinstalled kept (1.0-1)", "upgraded newer (1.0-1 -> 2.1-1)", "removed gone (1.0-1)", "downgraded back (1.0-1 -> 0.9-1)"] {
            app.apply(source::Event::Activity { line: line.into() }, now);
        }
        let pending: Vec<&str> = app.updates.iter().map(|u| u.name.as_str()).collect();
        let applied: Vec<(&str, &str)> = app.applied.iter().map(|(u, _)| (u.name.as_str(), u.new.as_str())).collect();
        assert_eq!(pending, ["kept", "back"]);
        assert_eq!(applied, [("newer", "2.1-1")]);
        assert_eq!(app.events.iter().filter(|event| event.source == app::Source::Pacman).count(), 4);
    }

    #[test]
    fn unreadable_stage_data_fails_the_scan_with_its_reason() {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        app.apply(source::Event::Stage { stage: "updates".into(), data: json!({"updates": [{"name": "broken"}]}) }, now);
        assert_eq!(app.verdict().0, "SCAN FAILED");
        let error = app.error.clone().unwrap_or_default();
        assert!(error.contains("updates"), "{error}");
        app.error = Some("Missing required command: checkupdates".into());
        assert!(screen(&app, 170, 50).iter().any(|row| row.contains("Missing required command: checkupdates")));
    }

    #[test]
    fn journal_lines_without_a_program_still_load() {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        let line = json!({"time": "20:29:22", "day": "2026-10-21", "ident": "kernel", "program": null, "message": "virt/tdx: TDX not supported by the host platform"});
        app.apply(source::Event::Stage { stage: "anatomy".into(), data: json!({"packages": 1, "explicit": 1, "orphans": 0, "cache_bytes": 0, "kernel_running": "7.2.8-10-omarchy", "journal": [line]}) }, now);
        assert_eq!(app.error, None);
        assert_eq!(app.anatomy.as_ref().map(|anatomy| anatomy.journal[0].program.as_str()), Some(""));
        let live: source::Event = serde_json::from_str(r#"{"event": "journal", "time": "20:29:24", "ident": "kernel", "program": null, "message": "Bluetooth: hci0: Reading supported features failed (-16)"}"#).unwrap();
        assert!(matches!(live, source::Event::Journal { ref program, .. } if program.is_empty()));
    }

    #[test]
    fn a_window_in_characters_shows_every_fact_at_every_size() {
        let mut app = demo_at(30_000);
        app.hardware = std::sync::Arc::new(hardware::Hardware::demo());
        app.pictures = false;
        app.overlay = true;
        let squeezed = |text: &str| text.split_whitespace().collect::<String>();
        let stops = (0..6).map(|tile| (Some(tile), None, Pane::Updates)).chain(stage::PARTS.into_iter().map(|part| (None, Some(part), Pane::Updates))).chain(Pane::ALL.into_iter().map(|pane| (None, None, pane)));
        for (tile, part, pane) in stops {
            (app.tile, app.part, app.focus) = (tile, part, pane);
            for (width, height) in [(80, 24), (100, 30), (150, 44), (170, 50), (271, 58)] {
                app.fit_page(page::page_for(&app, width, height, (10, 21)));
                let shown = squeezed(&paged(&app, width, height));
                assert!(!shown.contains('…'), "{tile:?} {part:?} {pane:?} {width}x{height}: {shown}");
                let detail = stage::details(&app, usize::MAX, &palette::Palette::paper()).expect("a window");
                for (name, value, _) in &detail.facts {
                    let gone = name == "version" || value.contains(", ");
                    assert!(gone || shown.contains(&squeezed(value)), "{tile:?} {part:?} {pane:?} {width}x{height}: {name} {value:?} missing in {shown}");
                }
                assert!(screen(&app, width, height).last().unwrap().contains("Esc close"), "{width}x{height}");
            }
        }
    }

    #[test]
    fn the_page_in_characters_names_only_keys_that_work() {
        let mut app = demo_at(30_000);
        for width in 80..=200 {
            for focus in Pane::ALL {
                app.focus = focus;
                let keys = screen(&app, width, 40).pop().unwrap();
                assert!(keys.contains("q quit") && !keys.contains("options"), "{width}: {keys}");
            }
        }
    }

    #[test]
    fn nothing_in_the_page_in_characters_runs_into_its_neighbour() {
        let mut app = crowded_app(Instant::now());
        app.hardware = std::sync::Arc::new(hardware::Hardware::demo());
        for width in (150..=260).step_by(7) {
            let (buffer, scene) = render(&app, width, 50);
            let rows = rows_of(&buffer);
            for (_, at) in scene.lists.iter().skip(1) {
                for y in at.y..at.bottom() {
                    let gap: String = rows[usize::from(y)].chars().skip(usize::from(at.x) - 3).take(3).collect();
                    assert!([" │ ", " │▏"].contains(&gap.as_str()) || gap.starts_with(" │"), "{width}: {gap:?} at row {y}");
                }
            }
        }
    }

    #[test]
    fn a_terminal_without_pictures_shows_the_same_values() {
        let mut app = demo_at(30_000);
        app.hardware = std::sync::Arc::new(hardware::Hardware::demo());
        for (width, height) in [(80, 24), (100, 30), (170, 50), (358, 85)] {
            let (buffer, scene) = render(&app, width, height);
            let rows = rows_of(&buffer);
            assert!(scene.placements.is_empty());
            for value in ["14 updates", "51 crashes", "14 d  2 h", "3 sources", "61%", "REVIEW FIRST", "0.55.2-1 → 0.56.0-1"] {
                assert!(find(&rows, value).is_some(), "{value:?} missing at {width}x{height}: {rows:#?}");
            }
            assert_eq!(["CPU", "RAM", "GPU", "NET"].iter().filter(|name| find(&rows, &format!("{name}  ")).is_some()).count(), if height > 24 { 4 } else { 0 }, "{width}x{height}");
            assert!(!rows.iter().any(|row| row.contains("::") || row.contains('┌')), "{rows:#?}");
        }
    }

    #[test]
    fn a_later_start_moves_the_window_but_not_the_intro() {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        let start = |since: &str| source::Event::Start { last_upgrade: Some(since.into()), problems_since: since.into(), now: None, omarchy: false, last_upgraded: Vec::new(), manager: String::new() };
        app.apply(start("2026-10-01T10:00:00+02:00"), now);
        let first = app.start_at;
        app.apply(start("2026-10-19T12:00:00+02:00"), now + Duration::from_secs(90));
        assert_eq!(app.start_at, first);
        assert_eq!(app.since.as_deref(), Some("2026-10-19T12:00:00+02:00"));
        assert_eq!(app.last_upgrade.as_deref(), Some("2026-10-19T12:00:00+02:00"));
    }

    #[test]
    fn mockup_frames() {
        let Some(dir) = std::env::var_os("RUMB_DUMP") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        dump(&dir, "page", 170, 50, 8_500, false, |_| {});
        dump(&dir, "page-after-upgrade", 170, 50, 30_000, false, |_| {});
        dump(&dir, "page-small", 150, 44, 8_500, false, |_| {});
        dump(&dir, "page-working", 170, 50, 3_000, true, |_| {});
        dump(&dir, "page-overlay", 170, 50, 8_500, false, |app| {
            app.focus = Pane::Problems;
            app.overlay = true;
        });
        dump(&dir, "page-filter", 170, 50, 8_500, false, |app| {
            app.focus = Pane::Events;
            app.editing = true;
            app.lists[2].filter = "kernel".into();
        });
        dump(&dir, "page-lists", 170, 50, 8_500, false, |app| app.visible = [false, false, true, true, true]);
    }

    #[test]
    fn motion_frames() {
        let Some(dir) = std::env::var_os("RUMB_VIDEO") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fps = 30u64;
        let number = |name: &str, default: u64| std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(default);
        let size = (number("RUMB_COLUMNS", 170) as u16, number("RUMB_ROWS", 50) as u16);
        let cell = (number("RUMB_CELL_WIDTH", 10) as u16, number("RUMB_CELL_HEIGHT", 21) as u16);
        let mut theme = theme::pick(Some(&std::env::var("RUMB_THEME").unwrap_or_else(|_| "labra".into()))).expect("known theme");
        let recorded = std::env::var_os("RUMB_EVENTS").map(|path| std::fs::read_to_string(path).expect("readable RUMB_EVENTS file"));
        let mut at = 0u64;
        let stream: Vec<(u64, String)> = recorded
            .as_deref()
            .unwrap_or(include_str!("../demo.ndjson"))
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let value: Value = serde_json::from_str(line).unwrap();
                at += value["_delay"].as_u64().unwrap_or(0);
                (at, line.to_string())
            })
            .collect();
        let selections: Vec<(u64, usize)> = std::env::var("RUMB_SELECT").ok().map(|text| text.split(',').filter_map(|pair| pair.split_once(':')).filter_map(|(time, row)| Some((time.parse().ok()?, row.parse().ok()?))).collect()).unwrap_or_default();
        let keys: Vec<(u64, KeyCode)> = std::env::var("RUMB_KEYS")
            .ok()
            .map(|text| {
                text.split(',')
                    .filter_map(|pair| pair.split_once(':'))
                    .filter_map(|(time, name)| {
                        let code = match name {
                            "esc" => KeyCode::Esc,
                            "left" => KeyCode::Left,
                            "right" => KeyCode::Right,
                            "enter" => KeyCode::Enter,
                            "tab" => KeyCode::Tab,
                            "backtab" => KeyCode::BackTab,
                            "up" => KeyCode::Up,
                            "down" => KeyCode::Down,
                            other => KeyCode::Char(other.chars().next()?),
                        };
                        Some((time.parse().ok()?, code))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let only: Option<Vec<u64>> = std::env::var("RUMB_ONLY").ok().map(|text| text.split(',').filter_map(|frame| frame.trim().parse().ok()).collect());
        let started = Instant::now();
        let mut app = App::new(false, true, started);
        app.theme.clone_from(&theme.name);
        app.pictures = std::env::var_os("RUMB_NO_PICTURES").is_none();
        app.hardware = std::sync::Arc::new(hardware::Hardware::demo());
        if let Ok(panels) = std::env::var("RUMB_PANELS") {
            for (index, on) in panels.chars().enumerate().take(app.visible.len()) {
                app.visible[index] = on == '1';
            }
        }
        let mut motion = Motion::new(true, started);
        let (mut next, mut chosen, mut pressed, mut last) = (0usize, 0usize, 0usize, started);
        let mut costs: Vec<f64> = Vec::new();
        for frame in 0..=number("RUMB_SECONDS", 40) * fps {
            let millis = frame * 1000 / fps;
            let now = started + Duration::from_millis(millis);
            while next < stream.len() && stream[next].0 <= millis {
                let raw = &stream[next].1;
                motion.push(serde_json::from_str(raw).unwrap(), raw, &mut app, now);
                next += 1;
            }
            while chosen < selections.len() && selections[chosen].0 <= millis {
                app.focus = Pane::Updates;
                app.select(Pane::Updates, selections[chosen].1 as isize);
                motion.select(&app, now);
                chosen += 1;
            }
            while pressed < keys.len() && keys[pressed].0 <= millis {
                let before = (app.focus, app.lists[app.focus.index()].selected, app.tile, app.part);
                match on_key(&mut app, key(keys[pressed].1), [10; 3], now) {
                    Action::Theme(forward) => {
                        step_theme(&mut theme, forward, &app.theme_filter);
                        app.theme.clone_from(&theme.name);
                    }
                    Action::ThemeFilter => {
                        filter_theme(&mut theme, &app.theme_filter);
                        app.theme.clone_from(&theme.name);
                    }
                    Action::CopyCommand => app.status = Some((format!("copied {}", page::CACHE_COMMAND), true, now)),
                    Action::CopyLink => app.status = Some((format!("copied {}", app.omarchy_link().unwrap_or_default()), true, now)),
                    _ if (app.focus, app.lists[app.focus.index()].selected, app.tile, app.part) != before => motion.select(&app, now),
                    _ => {}
                }
                pressed += 1;
            }
            motion.step(&mut app, now, now.saturating_duration_since(last).as_secs_f32());
            last = now;
            app.fit_page(page::page_for(&app, size.0, size.1, cell));
            if only.as_ref().is_none_or(|only| only.contains(&frame)) {
                let begun = Instant::now();
                write_frame(&dir, &format!("video-{frame:04}"), size, &app, &motion, &theme.palette, now, cell);
                costs.push(begun.elapsed().as_secs_f64() * 1000.0);
            } else {
                let mut terminal = Terminal::new(TestBackend::new(size.0, size.1)).unwrap();
                terminal.draw(|f| drop(page::draw(f, &app, &motion, &theme.palette, now, cell))).unwrap();
            }
        }
        costs.sort_by(f64::total_cmp);
        println!("frames written {} median {:.1} ms", costs.len(), costs.get(costs.len() / 2).copied().unwrap_or(0.0));
    }

    fn demo_at(millis: u64) -> App {
        let now = Instant::now();
        let mut app = App::new(true, false, now);
        for (time, event) in demo_events() {
            if time <= millis {
                app.apply(event, now + Duration::from_millis(time));
            }
        }
        app
    }

    fn window(app: &App) -> Vec<String> {
        page::overlay_text(app, &palette::Palette::paper()).unwrap().lines().map(str::to_string).collect()
    }

    fn apt_app(crash_reports: &str) -> App {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        let start = json!({"event": "start", "last_upgrade": "2026-11-01T20:00:00+01:00", "problems_since": "2026-11-01T20:00:00+01:00", "omarchy": false, "last_upgraded": [], "manager": "apt"});
        app.apply(serde_json::from_value(start).unwrap(), now);
        app.apply(stage("updates", json!({"updates": [
            {"name": "firefox", "old": "154.0-1", "new": "162.0.1-1", "source": "snap", "bump": "major", "risk": "medium", "reason": "major version jump"},
            {"name": "libgbm1", "old": "26.0.8-1ubuntu0.3", "new": "26.2.4-1ubuntu1~26.04.1", "source": "repo", "bump": "minor", "risk": "high", "reason": "critical package, minor version jump", "download_bytes": 1000, "installed_delta_bytes": 10},
        ], "checked": ["repo", "snap"]})), now);
        app.apply(stage("problems", json!({"problems": [], "activity": [], "crash_reports": crash_reports})), now);
        app.apply(stage("anatomy", json!({"packages": 1513, "explicit": 90, "orphans": 7, "kernel_running": "7.0.0-56-generic", "cache_bytes": 399654, "cache_freeable_bytes": 399654, "repos": {"local": 3},
            "deps": {"firefox": {"depends": 2, "required_by": 0, "depends_on": ["debconf", "snapd"]}}})), now);
        app.apply(stage("news", json!({"news": [], "news_check_failed": false, "news_checked": false, "omarchy_notes": null, "omarchy_rc": null})), now);
        app
    }

    #[test]
    fn ubuntu_and_debian_read_their_own_commands() {
        let app = apt_app("apport");
        let log: Vec<String> = page::eye_log(&app).0.into_iter().map(|line| format!("{line:?}")).collect();
        let log = log.join("\n");
        for command in ["history.log", "apt full-upgrade -s", "snap refresh --list", "ls /var/crash", "dpkg-query -W", "du *.deb"] {
            assert!(log.contains(command), "{command} missing in {log}");
        }
        for command in ["pacman", "checkupdates", "yay", "coredumpctl", "paccache", "archlinux"] {
            assert!(!log.contains(command), "{command} in {log}");
        }
        assert!(!format!("{:?}", page::eye_log(&apt_app("none")).0).contains("/var/crash"));
        assert!(format!("{:?}", page::eye_log(&apt_app("coredumpctl")).0).contains("coredumpctl list"));
        assert!(!page::checks(&app).iter().any(|(name, ..)| *name == "news"), "news nobody read are no check");
    }

    #[test]
    fn a_snap_names_its_own_commands_and_not_the_package_of_the_same_name() {
        let mut app = apt_app("none");
        app.overlay = true;
        let snap = app.visible_updates().iter().position(|update| update.source == "snap").unwrap();
        app.select(Pane::Updates, snap as isize);
        let lines = window(&app);
        line_at(&lines, "snap refresh firefox");
        line_at(&lines, "snap revert firefox");
        assert!(!lines.iter().any(|line| line.contains("debconf")), "{lines:?}");
        app.tile = Some(4);
        let lines = window(&app);
        line_at(&lines, "apt-get clean");
        assert!(!lines.iter().any(|line| line.contains("paccache")), "{lines:?}");
    }

    #[test]
    fn security_updates_are_counted_named_and_found() {
        let now = Instant::now();
        let pal = palette::Palette::paper();
        let update = |name: &str, risk: &str, security: bool| json!({"name": name, "old": "1.0-1", "new": "1.1-1", "source": "repo", "bump": "minor", "risk": risk, "security": security});
        let mut app = apt_app("apport");
        assert_eq!(stage::tile(&app, 0, &pal, now).sub, "1 high  ·  1 medium  ·  0 low");
        app.tile = Some(0);
        app.overlay = true;
        assert!(!window(&app).iter().any(|line| line.starts_with("security")));
        app.apply(stage("updates", json!({"updates": [update("aaa", "low", false), update("openssl", "low", true), update("systemd", "high", false), update("curl", "medium", true)], "checked": ["repo"]})), now);
        assert_eq!(stage::tile(&app, 0, &pal, now).sub, "2 security  ·  1 high  ·  1 medium");
        assert_eq!(app.sorted_updates().iter().map(|update| update.name.as_str()).collect::<Vec<_>>(), ["systemd", "curl", "openssl", "aaa"]);
        let mut calm = apt_app("apport");
        calm.apply(stage("updates", json!({"updates": [update("curl", "medium", true), update("openssl", "low", true)], "checked": ["repo"]})), now);
        assert_eq!(stage::tile(&calm, 0, &pal, now).sub, "2 security  ·  1 medium");
        let lines = window(&app);
        assert!(line_at(&lines, "2 · curl, openssl") < line_at(&lines, "systemd"), "{lines:?}");
        app.lists[0].filter = "security".into();
        assert_eq!(app.visible_updates().iter().map(|update| update.origin()).collect::<Vec<_>>(), ["security", "security"]);
    }

    #[test]
    fn a_new_ubuntu_kernel_is_not_called_a_rebuild() {
        let now = Instant::now();
        let kernel = |app: &mut App| {
            app.apply(stage("problems", json!({"crash_reports": "apport",
                "problems": [{"kind": "journal", "subject": "kernel", "count": 1, "package": "linux-image-generic", "status": "possibly-fixed", "update": "linux-image-generic 7.0.0-30.30 -> 7.0.0-56.56"}],
                "activity": [{"date": "2026-12-23", "crashes": 0, "errors": 1, "sources": [{"kind": "journal", "subject": "kernel", "count": 1}],
                    "changes": [{"action": "upgraded", "name": "linux-libc-dev", "version": "7.0.0-30.30 -> 7.0.0-56.56", "time": "14:21", "cached": "none"}]}]})), now);
            app.tile = Some(1);
            app.overlay = true;
            window(app).join("\n")
        };
        let ubuntu = kernel(&mut apt_app("apport"));
        assert!(ubuntu.contains("linux-libc-dev  7.0.0-30.30 → 7.0.0-56.56"), "{ubuntu}");
        assert!(ubuntu.contains("linux-image-generic → 7.0.0-56.56"), "{ubuntu}");
        let arch = kernel(&mut App::new(false, false, now));
        assert!(arch.contains("linux-libc-dev  7.0.0 rebuild") && arch.contains("linux-image-generic → 7.0.0\n"), "{arch}");
    }

    #[test]
    fn crashes_nobody_collects_are_not_counted_as_zero() {
        let pal = palette::Palette::paper();
        let shown = |crash_reports: &str| {
            let now = Instant::now();
            let mut app = apt_app(crash_reports);
            app.apply(stage("problems", json!({"problems": [], "crash_reports": crash_reports, "activity": [{"date": "2026-12-23", "crashes": 0, "errors": 2,
                "sources": [{"kind": "journal", "subject": "/usr/bin/app", "count": 2}], "changes": []}]})), now);
            let tile = stage::tile(&app, 1, &pal, now);
            app.tile = Some(1);
            app.overlay = true;
            let detail = stage::details(&app, usize::MAX, &pal).expect("a window");
            (tile.big, tile.sub, detail.right, detail.bars.expect("bars").name, window(&app).join("\n"))
        };
        let (big, sub, right, name, copied) = shown("none");
        assert_eq!((big.as_str(), sub.as_str(), right.as_str(), name), ("2 errors", "2 today", "2 errors", "ERRORS PER DAY"));
        assert!(!copied.contains("crash"), "{copied}");
        for known in ["", "coredumpctl", "apport"] {
            let (big, sub, right, name, copied) = shown(known);
            assert_eq!((big.as_str(), sub.as_str(), right.as_str(), name), ("0 crashes", "2 errors  ·  2 today", "0 crashes  ·  2 errors", "CRASHES AND ERRORS PER DAY"));
            assert!(copied.contains("0 crashes · 2 errors"), "{copied}");
        }
    }

    fn line_at(lines: &[String], text: &str) -> usize {
        lines.iter().position(|line| line.contains(text)).unwrap_or_else(|| panic!("{text:?} missing in {lines:?}"))
    }

    fn rc_app(rc: Value) -> App {
        let now = Instant::now();
        let mut app = App::new(false, false, now);
        app.apply(source::Event::Start { last_upgrade: None, problems_since: "2026-11-01T20:00:00+01:00".into(), now: None, omarchy: true, last_upgraded: Vec::new(), manager: String::new() }, now);
        app.apply(stage("updates", json!({"updates": []})), now);
        app.apply(stage("news", json!({"news": [], "news_check_failed": false, "omarchy_notes": null, "omarchy_rc": rc})), now);
        app.tile = Some(3);
        app.overlay = true;
        app
    }

    #[test]
    fn the_omarchy_tile_shows_what_switching_to_the_rc_channel_brings() {
        let mut app = rc_app(json!({"version": "4.5.0rc3", "packages": [
            {"name": "omarchy", "old": "4.0.6-1", "new": "4.5.0rc3-1"},
            {"name": "omarchy-speedtest", "old": "", "new": "0.2.1-1"}
        ], "breaking": ["The boot menu stays out of the way now.", "Calculator: Super + Ctrl + Q is now Super + Shift + Q."],
            "deprecations": ["Remove Lazydocker from new installs"], "more": 221, "keys": 11, "keys_taken": ["Super + Q (Clear clipboard)"]}));
        let rows = app.omarchy_rc.as_ref().unwrap().rows();
        assert_eq!(rows.iter().map(|(name, value, _)| format!("{name} {value}")).collect::<Vec<_>>(), ["rc 4.5.0rc3", "packages 2", "changes 2", "keys taken 1"]);
        assert_eq!(rows.iter().map(|row| row.2).collect::<Vec<_>>(), [app::Severity::Neutral, app::Severity::Neutral, app::Severity::Warn, app::Severity::Warn]);
        let lines = window(&app);
        assert!(lines[line_at(&lines, "rc 4.5.0rc3")].ends_with("release candidate · switch with omarchy-channel-set rc"));
        assert!(lines[line_at(&lines, "packages")].ends_with("omarchy  4.0.6 → 4.5.0rc3"));
        assert!(lines[line_at(&lines, "omarchy-speedtest")].ends_with("omarchy-speedtest 0.2.1 · new"));
        assert!(lines[line_at(&lines, "changes")].ends_with("The boot menu stays out of the way now."));
        assert!(lines[line_at(&lines, "keys  ")].ends_with("1 of the 11 new default keys already bound: Super + Q (Clear clipboard)"));
        assert!(lines[line_at(&lines, "deprecated")].ends_with("Remove Lazydocker from new installs"));
        assert!(lines.last().unwrap().ends_with("+ 221 more in the release notes"));
        app.overlay = false;
        let rows = screen(&app, 170, 50);
        assert!(find(&rows, "4.5.0rc3").is_some(), "{rows:#?}");
    }

    #[test]
    fn a_long_rc_window_keeps_every_warning_readable() {
        let packages = |count: usize| Value::Array((0..count).map(|i| json!({"name": format!("pkg-{i:02}"), "old": "1.0-1", "new": "1.1-1"})).collect());
        let taken = ["Super + Ctrl + N (Network)", "Super + Alt + Comma (Dismiss last notification)", "Super + Shift + T (Activity)"];
        let mut app = rc_app(json!({"version": "4.5.0rc3", "packages": packages(40), "breaking": ["The boot menu stays out of the way now."],
            "deprecations": ["Replace the old screen recorder with a new one that records every monitor and asks before it starts recording"], "more": 3, "keys": 11, "keys_taken": taken}));
        let lines = window(&app);
        assert!(lines.iter().any(|line| line.ends_with("pkg-07  1.0 → 1.1")) && !lines.iter().any(|line| line.contains("pkg-08")), "{lines:?}");
        assert!(lines.iter().any(|line| line.ends_with("+ 32 more packages")), "{lines:?}");
        for (w, h) in [(271, 60), (170, 50)] {
            let rows = paged(&app, w, h);
            for text in ["The boot menu stays out of the way now.", "already bound", "Super + Shift + T (Activity)", "starts recording", "+ 3 more in the release notes"] {
                assert!(rows.contains(text), "{w}x{h}: missing {text}\n{rows}");
            }
        }
        app.omarchy_rc.as_mut().unwrap().packages.truncate(9);
        let lines = window(&app);
        assert!(lines.iter().any(|line| line.ends_with("pkg-08  1.0 → 1.1")) && !lines.iter().any(|line| line.contains("more packages")), "{lines:?}");
        for (taken, text) in [(json!([]), "the new default key is not bound yet"), (json!(["Super + Q (Clear clipboard)"]), "the new default key is already bound: Super + Q (Clear clipboard)")] {
            let one = rc_app(json!({"version": "4.5.0rc3", "packages": [], "breaking": [], "keys": 1, "keys_taken": taken}));
            assert!(window(&one).iter().any(|line| line.ends_with(text)), "{text}");
        }
    }

    fn notes_app(notes: Value) -> App {
        let mut app = rc_app(Value::Null);
        app.apply(stage("news", json!({"news": [], "news_check_failed": false, "omarchy_notes": notes, "omarchy_rc": null})), Instant::now());
        app
    }

    #[test]
    fn a_release_without_notes_shows_those_of_its_newest_rc() {
        let mut breaking: Vec<String> = (0..11).map(|k| if k % 2 == 0 { format!("Change {k}: Super + Ctrl + Q is now Super + Shift + Q.") } else { format!("Change {k}: Super + Ctrl + T is now Super + Shift + T, and Super + Ctrl + T opens themes.") }).collect();
        breaking[0] = "The boot menu stays out of the way now. ".repeat(11) + "Tap any key.";
        let deprecations: Vec<String> = (0..7).map(|k| format!("Replace old tool {k}")).collect();
        let security: Vec<String> = (0..12).map(|k| format!("Harden part {k}")).collect();
        let fixes: Vec<String> = (0..12).map(|k| format!("Fix part {k}")).collect();
        let mut app = notes_app(json!({"releases": 1, "fixes": 91, "improvements": 58, "security": 13, "final": "4.5.0", "link": "https://omarchy.org/news/2026/11/omarchy-4-5/",
            "per_release": [{"tag": "4.5.0-rc3", "fixes": 91, "improvements": 58, "security": 13}], "titles": fixes, "security_titles": security,
            "breaking": breaking, "deprecations": deprecations, "more": 221, "keys": 11, "keys_taken": []}));
        for (w, h) in [(271, 58), (220, 55), (170, 50), (150, 44)] {
            let rows = paged(&app, w, h);
            for text in ["newest release candidate · 4.5.0 lists its", "https://omarchy.org/news/2026/11/omarchy-4-5/", "Tap any key.", "Change 10:", "none of the 11 new default keys is bound yet", "Replace old tool 4", "+ 223 more in the release notes"] {
                assert!(rows.contains(text) || rows.replace(' ', "").contains(text), "{w}x{h}: missing {text}\n{rows}");
            }
            assert!(!rows.contains('…'), "{w}x{h}\n{rows}");
            assert!(screen(&app, w, h).last().unwrap().contains("Enter copy link"), "{w}x{h}");
            assert!(!rows.contains("Replace old tool 5") && !rows.contains("Harden part 0") && !rows.contains("Fix part 0"), "{w}x{h}\n{rows}");
        }
        app.overlay = false;
        let rows = screen(&app, 271, 58);
        for text in ["from 4.5.0-rc3", "91 fixes"] {
            assert!(find(&rows, text).is_some(), "missing {text}\n{rows:#?}");
        }
    }

    #[test]
    fn the_link_of_the_release_notes_can_be_copied() {
        let link = "https://omarchy.org/news/2026/11/omarchy-4-5/";
        let mut app = notes_app(json!({"releases": 0, "fixes": 0, "improvements": 0, "security": 0, "link": link}));
        assert!(window(&app).iter().any(|line| line.ends_with(link)), "{:?}", window(&app));
        for (w, h) in [(271, 60), (170, 50), (150, 44)] {
            assert!(screen(&app, w, h).last().unwrap().contains("Enter copy link"), "{w}x{h}");
        }
        assert_eq!(press(&mut app, &[KeyCode::Enter]), Action::CopyLink);
        assert!(app.overlay);
        app.status = Some((format!("copied {link}"), true, app.started + Duration::from_secs(60)));
        for (w, h) in [(271, 60), (220, 55), (170, 50), (150, 44)] {
            assert!(screen(&app, w, h).last().unwrap().contains(&format!("copied {link}")), "{w}x{h}");
        }
        app.status = None;
        app.overlay = false;
        for (w, h) in [(271, 60), (170, 50)] {
            let rows = screen(&app, w, h).join("\n");
            assert!(rows.contains("release notes on the web") && !rows.contains("release notes unavailable"), "{w}x{h}\n{rows}");
        }
        app.overlay = true;
        app.omarchy_notes.as_mut().unwrap().link = None;
        assert_ne!(press(&mut app, &[KeyCode::Enter]), Action::CopyLink);
        let mut other = notes_app(json!({"releases": 0, "fixes": 0, "improvements": 0, "security": 0, "link": link}));
        other.omarchy = false;
        assert_ne!(press(&mut other, &[KeyCode::Enter]), Action::CopyLink);
    }

    #[test]
    fn an_omarchy_that_is_up_to_date_links_its_release() {
        let mut app = rc_app(Value::Null);
        let page = |version: &str| format!("https://github.com/omacom/omarchy/releases/tag/{version}");
        app.anatomy = demo_at(60_000).anatomy;
        app.anatomy.as_mut().unwrap().omarchy = "4.5.0".to_string();
        let lines = window(&app);
        assert!(lines.iter().any(|line| line.ends_with("4.5.0 up to date")), "{lines:?}");
        assert!(lines.iter().any(|line| line.ends_with(&page("v4.5.0"))), "{lines:?}");
        for (w, h) in [(271, 60), (150, 44)] {
            assert!(paged(&app, w, h).replace(' ', "").contains(&page("v4.5.0")), "{w}x{h}");
            assert!(screen(&app, w, h).last().unwrap().contains("Enter copy link"), "{w}x{h}");
        }
        assert_eq!(app.omarchy_link(), Some(page("v4.5.0")));
        assert_eq!(press(&mut app, &[KeyCode::Enter]), Action::CopyLink);
        let versions = |app: &mut App, version: &str| {
            app.anatomy.as_mut().unwrap().omarchy = version.to_string();
            app.omarchy_release_page()
        };
        assert_eq!(versions(&mut app, "4.5.0rc3"), Some(page("v4.5.0-rc3")));
        for other in ["dev (abc1234)", "dev", "", "4.5.0rc", "rc3", "4.5.0.r12.gabc"] {
            assert_eq!(versions(&mut app, other), None, "{other}");
        }
        versions(&mut app, "dev (abc1234)");
        let lines = window(&app);
        assert!(lines.iter().any(|line| line.ends_with("dev (abc1234) up to date")) && !lines.iter().any(|line| line.contains("release notes")), "{lines:?}");
        assert_eq!(app.omarchy_link(), None);
        versions(&mut app, "4.5.0");
        app.updates = serde_json::from_value(json!([{"name": "omarchy", "old": "4.5.0-1", "new": "4.5.1-1", "source": "repo", "bump": "patch", "risk": "high", "reason": ""}])).unwrap();
        assert_eq!(app.omarchy_link(), None);
    }

    #[test]
    fn notes_of_several_releases_count_as_several() {
        let mut app = notes_app(json!({"releases": 2, "fixes": 93, "improvements": 58, "security": 13, "final": "4.5.0", "per_release": [{"tag": "4.5.1", "fixes": 2, "improvements": 0, "security": 0}, {"tag": "4.5.0-rc3", "fixes": 91, "improvements": 58, "security": 13}], "breaking": ["The boot menu stays out of the way now."], "deprecations": [], "more": 223, "keys": 0, "keys_taken": null}));
        app.overlay = false;
        let rows = screen(&app, 271, 60).join("\n");
        assert!(rows.contains("in 2 releases") && !rows.contains("from 4.5"), "{rows}");
    }

    #[test]
    fn the_mac_boot_chain_belongs_to_the_base() {
        for name in ["m1n1", "uboot-asahi", "omarchy-mac-boot"] {
            assert_eq!(app::Subsystem::of(name), app::Subsystem::Base, "{name}");
        }
        assert_eq!(app::Subsystem::of("omarchy-hyprland-titlebars"), app::Subsystem::Compositor);
        assert_eq!(app::Subsystem::of("omarchy"), app::Subsystem::Shell);
        assert_eq!(app::Subsystem::of("linux-asahi"), app::Subsystem::Kernel);
    }

    #[test]
    fn a_release_with_its_own_notes_lists_its_fixes() {
        let mut app = notes_app(json!({"releases": 1, "fixes": 2, "improvements": 0, "security": 0, "per_release": [{"tag": "4.0.6", "fixes": 2, "improvements": 0, "security": 0}], "titles": ["Fix one"], "breaking": [], "deprecations": [], "more": 2, "keys": 0, "keys_taken": null}));
        let lines = window(&app);
        for text in ["2 fixes", "Fix one", "+ 1 more in the release notes"] {
            assert!(lines.iter().any(|line| line.contains(text)), "missing {text}: {lines:?}");
        }
        assert!(!lines.iter().any(|line| line.contains("source") || line.contains("changes") || line.contains("keys  ")), "{lines:?}");
        app.overlay = false;
        let rows = screen(&app, 271, 58).join("\n");
        assert!(rows.contains("in 1 release") && rows.contains("2 fixes") && !rows.contains("keys taken"), "{rows}");
    }

    #[test]
    fn deprecations_that_do_not_fit_count_as_more() {
        let deprecations: Vec<String> = (0..7).map(|k| format!("Replace old tool {k}")).collect();
        let app = notes_app(json!({"releases": 1, "fixes": 1, "improvements": 0, "security": 0, "per_release": [{"tag": "4.0.6", "fixes": 1, "improvements": 0, "security": 0}], "titles": ["Fix one"], "breaking": [], "deprecations": deprecations, "more": 0, "keys": 0, "keys_taken": null}));
        let lines = window(&app);
        assert!(lines.iter().any(|line| line.contains("Replace old tool 4")) && !lines.iter().any(|line| line.contains("Replace old tool 5")), "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("+ 2 more in the release notes")), "{lines:?}");
    }

    #[test]
    fn rc_values_that_are_not_known_stay_out_of_the_omarchy_tile() {
        let app = rc_app(json!({"version": "4.5.0rc3", "packages": [{"name": "omarchy", "old": "4.0.6-1", "new": "4.5.0rc3-1"}], "breaking": null, "keys": 0, "keys_taken": null}));
        let rows = app.omarchy_rc.as_ref().unwrap().rows();
        assert_eq!(rows.iter().map(|(name, _, _)| *name).collect::<Vec<_>>(), ["rc", "packages"]);
        let lines = window(&app);
        assert!(lines[line_at(&lines, "release notes")].ends_with("unavailable"));
        assert!(!lines.iter().any(|line| line.contains("keys  ") || line.contains("changes")), "{lines:?}");
        let free = rc_app(json!({"version": "4.5.0rc3", "packages": [], "breaking": [], "keys": 11, "keys_taken": []}));
        let rows = free.omarchy_rc.as_ref().unwrap().rows();
        assert_eq!(rows.iter().map(|(name, value, severity)| (*name, value.as_str(), *severity)).collect::<Vec<_>>()[2..], [("changes", "0", app::Severity::Neutral), ("keys taken", "0", app::Severity::Ok)]);
        assert!(window(&free).iter().any(|line| line.ends_with("none of the 11 new default keys is bound yet")));
    }

    #[test]
    fn the_owner_window_says_how_risky_the_update_is_that_may_fix_a_problem() {
        let mut app = demo_at(30_000);
        app.tile = Some(3);
        app.overlay = true;
        let lines = window(&app);
        assert!(lines[line_at(&lines, "hyprland  0.55.2")].ends_with("hyprland  0.55.2 → 0.56.0 · high risk · critical package, minor version jump"));
        assert!(lines[line_at(&lines, "linux  6.17.2")].ends_with("linux  6.17.2.arch1 → 6.17.4.arch1 · medium risk · critical package"));
        assert!(!lines.iter().any(|line| line.contains("->")), "{lines:?}");
    }

    #[test]
    fn since_upgrade_lists_the_upgraded_packages_with_problems_first() {
        let mut app = demo_at(30_000);
        app.tile = Some(2);
        app.overlay = true;
        let lines = window(&app);
        let (hyprland, linux, chromium, mesa) = (line_at(&lines, "hyprland  0.55.1"), line_at(&lines, "linux  6.17.1"), line_at(&lines, "chromium  141.0.7390.37"), line_at(&lines, "mesa  1:25.2.3"));
        assert!(lines[hyprland].starts_with("with problems") && lines[hyprland].ends_with("· 42 × crash"));
        assert!(lines[linux].ends_with("· 31 × error") && lines[chromium].ends_with("· 7 × crash"));
        assert!(hyprland < linux && linux < chromium && chromium < mesa && lines[mesa].starts_with("others"));
    }

    #[test]
    fn the_disk_window_offers_the_cache_command_and_enter_copies_it() {
        let mut app = demo_at(30_000);
        app.tile = Some(4);
        app.overlay = true;
        assert!(window(&app).contains(&format!("free cache    {} · frees 1.8 GiB", page::CACHE_COMMAND)));
        assert!(screen(&app, 271, 60).last().unwrap().contains("Enter copy command"));
        assert_eq!(press(&mut app, &[KeyCode::Enter]), Action::CopyCommand);
        assert!(app.overlay);
        app.tile = Some(3);
        assert_eq!(press(&mut app, &[KeyCode::Enter]), Action::Nothing);
    }

    #[test]
    fn the_pending_window_names_the_risky_updates_and_what_they_may_fix() {
        let mut app = demo_at(30_000);
        app.tile = Some(0);
        app.overlay = true;
        let lines = window(&app);
        for line in ["high          hyprland  0.55.2 → 0.56.0 · critical package, minor version jump · may fix 42 × crash", "low           mesa  1:25.2.4 rebuild · critical package, rebuild · may fix 7 × crash", "              8 · ffmpeg, firefox, node, org.gimp.GIMP, org.gtk.Gtk3theme.adw-gtk3, python, spotify, yay", "AUR           2 · yay, spotify · built locally", "Flatpak       2 · org.gimp.GIMP, org.gtk.Gtk3theme.adw-gtk3", "mise          2 · node, python"] {
            assert!(lines.iter().any(|shown| shown == line), "{line:?} missing in {lines:?}");
        }
        assert!(!lines.iter().any(|line| line.starts_with("largest")));
    }

    #[test]
    fn before_you_update_names_news_about_a_pending_update_and_the_snapshot_fix() {
        let mut app = demo_at(30_000);
        app.news.push(app::News { date: "2026-10-15".into(), title: "hyprland 0.56 needs a config change".into(), link: String::new(), manual_intervention: true });
        app.tile = Some(5);
        app.overlay = true;
        let lines = window(&app);
        assert!(lines[line_at(&lines, "10-15  hyprland 0.56")].ends_with("hyprland 0.56 needs a config change · affects pending hyprland"));
        assert!(lines[line_at(&lines, "mkinitcpio 43")].ends_with("mkinitcpio 43 requires manual intervention (demo)"));
        assert!(lines[line_at(&lines, "snapshot")].ends_with("snapper set up, no pacman hook · snap-pac adds one before each pacman transaction"));
    }

    #[test]
    fn a_problem_window_says_which_update_may_fix_it() {
        let mut app = demo_at(30_000);
        app.focus = Pane::Problems;
        app.overlay = true;
        for (kind, subject, line) in [("crash", "/usr/bin/Hyprland", "the owner has an update: hyprland 0.55.2 → 0.56.0"), ("config", "Hyprland config errors", "a configuration error, no package can fix it")] {
            let index = app.visible_problems().iter().position(|problem| problem.kind == kind && problem.subject == subject).unwrap();
            app.select(Pane::Problems, index as isize);
            let lines = window(&app);
            assert!(lines.iter().any(|shown| shown.contains(line)), "{line:?} missing in {lines:?}");
        }
    }

    #[test]
    fn an_event_window_shows_the_problem_behind_the_line() {
        let mut app = demo_at(40_000);
        app.focus = Pane::Events;
        let pick = |app: &App, text: &str| app.visible_events().iter().position(|event| event.message.contains(text)).unwrap() as isize;
        let index = pick(&app, "Failed to connect to the bus");
        app.select(Pane::Events, index);
        app.overlay = true;
        let lines = window(&app);
        assert!(lines.contains(&"problem       7 × crash · /usr/lib/chromium/chromium since 10-03".to_string()), "{lines:?}");
        assert!(lines[line_at(&lines, "problem ") + 1].ends_with("chromium → 142.0.7444.59"));
        let index = pick(&app, "upgraded linux");
        app.select(Pane::Events, index);
        assert!(window(&app).contains(&"its problems  31 × error · kernel since 10-03".to_string()));
    }

    #[test]
    fn the_day_window_picks_a_day_and_shows_its_programs_and_pacman_changes() {
        let mut app = demo_at(30_000);
        app.tile = Some(1);
        app.overlay = true;
        let chosen = |app: &App| app.shown_days()[app.chosen_day()].date.clone();
        assert_eq!(app.shown_days().len(), 15);
        assert_eq!(chosen(&app), "2026-10-12");
        assert!(window(&app).contains(&"on 10-12      11 × crash · Hyprland · hyprland → 0.56.0".to_string()), "{:?}", window(&app));
        assert!(screen(&app, 271, 60).last().unwrap().contains("↑↓ day"));
        press(&mut app, &[KeyCode::Down]);
        assert_eq!(chosen(&app), "2026-10-11");
        for _ in 0..20 {
            press(&mut app, &[KeyCode::Down]);
        }
        assert_eq!(chosen(&app), "2026-10-03");
        let lines = window(&app);
        assert_eq!(lines[line_at(&lines, "pacman ")], "pacman        upgraded linux  6.17.1.arch1 → 6.17.2.arch1");
        press(&mut app, &[KeyCode::Enter]);
        assert_eq!(chosen(&app), "2026-10-12");
    }

    #[test]
    fn a_day_names_the_owner_of_programs_that_are_no_problem_now() {
        let mut app = demo_at(30_000);
        app.tile = Some(1);
        app.overlay = true;
        let day = app.shown_days()[app.chosen_day()].date.clone();
        let activity = app.activity.iter_mut().find(|activity| activity.date == day).unwrap();
        for (subject, package) in [("/usr/bin/gone", "gone"), ("/usr/lib/libva-helper", "mesa"), ("/opt/tool/bin/tool", "")] {
            activity.sources.push(crate::app::DaySource { kind: "error".into(), subject: subject.into(), count: 1, package: package.into(), first: String::new() });
        }
        let lines = window(&app);
        for line in ["1 × error · gone · gone · no update pending", "1 × error · libva-helper · mesa → 1:25.2.4", "1 × error · tool"] {
            assert!(lines.iter().any(|shown| shown.ends_with(line)), "{line:?} missing in {lines:?}");
        }
    }

    #[test]
    fn a_journal_line_without_a_problem_names_its_owner() {
        let mut app = demo_at(30_000);
        app.focus = Pane::Events;
        let index = |app: &App, ident: &str| app.visible_events().iter().position(|event| event.ident == ident).unwrap() as isize;
        app.select(Pane::Events, index(&app, "systemd"));
        app.overlay = true;
        let lines = window(&app);
        assert!(lines.contains(&"owner         systemd · no update pending".to_string()), "{lines:?}");
        app.select(Pane::Events, index(&app, "chromium"));
        let lines = window(&app);
        assert!(!lines.iter().any(|line| line.starts_with("owner")), "a line with a problem names its owner under the problem: {lines:?}");
    }

    #[test]
    fn a_crash_names_the_package_of_the_library_it_happened_in() {
        let mut app = demo_at(30_000);
        app.focus = Pane::Problems;
        let index = |app: &App, subject: &str| app.visible_problems().iter().position(|problem| problem.subject == subject).unwrap() as isize;
        app.select(Pane::Problems, index(&app, "/usr/lib/chromium/chromium"));
        app.overlay = true;
        assert!(window(&app).contains(&"library       libgallium-25.2.4-arch1.1.so · mesa → 1:25.2.4".to_string()), "{:?}", window(&app));
        app.select(Pane::Problems, index(&app, "/usr/bin/nautilus"));
        assert!(window(&app).contains(&"library       libglib-2.0.so.0 · glib2 · no update pending".to_string()), "{:?}", window(&app));
    }

    #[test]
    fn a_problem_window_says_when_it_first_showed_and_what_changed_before() {
        let mut app = demo_at(30_000);
        app.focus = Pane::Problems;
        let index = app.visible_problems().iter().position(|problem| problem.subject == "/usr/bin/Hyprland").unwrap();
        app.select(Pane::Problems, index as isize);
        app.overlay = true;
        let lines = window(&app);
        assert!(lines.contains(&"first seen    10-04".to_string()), "{lines:?}");
        assert!(lines.contains(&"owner changed 10-03 · upgraded hyprland  0.55.1 → 0.55.2".to_string()));
    }

    #[test]
    fn an_old_dependency_with_a_problem_is_not_marked_as_a_risk_of_the_update() {
        let mut app = demo_detail("quickshell");
        app.anatomy.as_mut().unwrap().deps.get_mut("quickshell").unwrap().depends_on.insert(0, "dbus-broker".into());
        let (buffer, scene) = render(&app, 170, 50);
        let window = scene.overlay.expect("a detail window");
        let rows: Vec<String> = (window.y..window.bottom()).map(|y| (window.x..window.right()).map(|x| buffer[(x, y)].symbol()).collect()).collect();
        let at = |text: &str| find(&rows, text).map(|(x, y)| (window.x + x, window.y + y)).unwrap_or_else(|| panic!("{text} missing in the window"));
        assert_ne!(buffer[at("dbus-broker")].fg, palette::Palette::paper().teal);
        assert_eq!(buffer[at("bluez ·")].fg, palette::Palette::paper().teal);
    }

    #[test]
    fn an_update_nothing_requires_says_so() {
        let lines = window(&demo_detail("spotify"));
        assert!(lines.iter().any(|line| line == "required by   nothing"), "{lines:?}");
        assert!(lines.iter().any(|line| line.starts_with("depends on    8 · alsa-lib, ")), "{lines:?}");
    }

    #[test]
    fn a_crash_inside_a_library_names_the_update_of_its_package() {
        let app = demo_detail("mesa");
        let lines = window(&app);
        assert!(lines.iter().any(|line| line == "may fix       7 × crash · /usr/lib/chromium/chromium · crashed in libgallium-25.2.4-arch1.1.so"), "{lines:?}");
        let wayland = demo_detail("hyprland");
        assert!(!window(&wayland).iter().any(|line| line.contains("crashed in")), "wayland has no update, so the Hyprland crash stays with hyprland");
    }

    #[test]
    fn rollback_says_whether_the_installed_version_is_in_a_package_cache() {
        let line = |name: &str| window(&demo_detail(name)).into_iter().find(|line| line.starts_with("rollback"));
        assert_eq!(line("hyprland").as_deref(), Some("rollback      0.55.2-1 in the pacman cache"));
        assert_eq!(line("yay").as_deref(), Some("rollback      12.5.2-1 in the yay cache"));
        assert_eq!(line("spotify").as_deref(), Some("rollback      1:1.2.74-1 not in a package cache"));
        let mut unchecked = demo_detail("hyprland");
        unchecked.anatomy.as_mut().unwrap().cached = None;
        assert!(!window(&unchecked).iter().any(|line| line.starts_with("rollback")), "an older scanner did not look, so the row stays empty");
    }

    #[test]
    fn flatpak_and_mise_updates_name_the_command_that_installs_them() {
        let node = window(&demo_detail("node"));
        for line in ["version       24.10.0 → 24.11.1", "jump          minor", "source        mise", "update with   mise upgrade node"] {
            assert!(node.iter().any(|shown| shown == line), "{line:?} missing in {node:?}");
        }
        let theme = window(&demo_detail("org.gtk.Gtk3theme.adw-gtk3"));
        for line in ["commit        72df3f2c3bbb → 8c2aa97f8aa5", "source        flatpak", "update with   flatpak update org.gtk.Gtk3theme.adw-gtk3"] {
            assert!(theme.iter().any(|shown| shown == line), "{line:?} missing in {theme:?}");
        }
        for lines in [&node, &theme] {
            assert!(!lines.iter().any(|line| line.starts_with("rollback")), "{lines:?}");
        }
        assert!(!theme.iter().any(|line| line.starts_with("jump") || line.starts_with("version")), "{theme:?}");
        assert!(!window(&demo_detail("hyprland")).iter().any(|line| line.starts_with("update with")));
    }

    #[test]
    fn the_updates_title_counts_the_updates_without_a_download_size() {
        let mut app = demo_at(30_000);
        assert_eq!(app.checked_sources, ["repo", "aur", "flatpak", "mise"]);
        assert!(find(&screen(&app, 271, 58), "1 / 14 · 2 AUR · 2 Flatpak · 2 mise").is_some());
        let mut older = App::new(true, false, Instant::now());
        older.apply(stage("updates", json!({"updates": [{"name": "yay", "old": "12.5.2-1", "new": "12.5.3-1", "source": "aur", "bump": "patch", "risk": "low"}]})), Instant::now());
        assert!(older.checked_sources.is_empty(), "an older scanner sends no checked sources");
        app.select(Pane::Updates, 9);
        let rows = screen(&app, 80, 24);
        assert!(find(&rows, "10 / 14").is_some() && find(&rows, "AUR").is_none(), "{rows:#?}");
    }

    #[test]
    fn the_update_list_says_why_it_is_empty() {
        let mut app = App::new(true, false, Instant::now());
        app.apply(stage("updates", json!({"updates": []})), Instant::now());
        let mut filtered = demo_at(30_000);
        filtered.lists[0].filter = "zzz".into();
        for (width, height) in [(99, 35), (170, 50)] {
            assert!(find(&screen(&app, width, height), "nothing pending").is_some());
            assert!(find(&screen(&filtered, width, height), "no match").is_some());
        }
    }

    #[test]
    fn the_eye_lists_the_flatpak_and_mise_checks_it_ran() {
        let lines = |app: &App| page::eye_log(app).0.into_iter().map(|(head, tail, _)| format!("{head}  {tail}")).collect::<Vec<_>>();
        let demo = lines(&demo_at(30_000));
        for line in ["› checkupdates  8 updates", "› yay -Qua  2 aur", "› flatpak remote-ls --updates  2 updates", "› mise outdated  2 updates"] {
            assert!(demo.iter().any(|shown| shown == line), "{line:?} missing in {demo:?}");
        }
        let mut older = App::new(true, false, Instant::now());
        older.apply(stage("updates", json!({"updates": []})), Instant::now());
        assert!(!lines(&older).iter().any(|line| line.contains("flatpak") || line.contains("mise")), "an older scanner did not check them");
    }

    #[test]
    fn the_checks_name_programs_to_restart_and_config_files_that_wait() {
        let mut app = demo_at(30_000);
        app.tile = Some(5);
        app.overlay = true;
        let lines = window(&app);
        for line in [
            "restart       3 programs still run replaced files · nautilus, pipewire, wireplumber",
            "              libsystemd.so.0.41.0 · systemd-libs · in 3 programs",
            "              10-15  /etc/pacman.conf.pacnew · pacman · 91 changed lines",
            "              05-09  /etc/sddm.conf.d/10-wayland.conf.pacsave",
        ] {
            assert!(lines.iter().any(|shown| shown == line), "{line:?} missing in {lines:?}");
        }
        assert!(lines.iter().any(|line| line.starts_with("configs       5 config files wait: new versions (.pacnew) and saved old ones (.pacsave)")), "{lines:?}");
        let anatomy = app.anatomy.as_mut().unwrap();
        anatomy.stale_programs = Some(Vec::new());
        anatomy.config_files.as_mut().unwrap().retain(|file| file.path.ends_with(".pacnew"));
        anatomy.config_files.as_mut().unwrap().truncate(1);
        let lines = window(&app);
        assert!(lines.iter().any(|line| line == "restart       no program runs replaced files"), "{lines:?}");
        assert!(lines.iter().any(|line| line == "configs       1 config file waits: new versions (.pacnew) · merge with pacdiff"), "{lines:?}");
        let anatomy = app.anatomy.as_mut().unwrap();
        anatomy.stale_programs = None;
        anatomy.config_files = None;
        let lines = window(&app);
        assert!(!lines.iter().any(|line| line.starts_with("restart") || line.starts_with("configs")), "an older scanner sends neither, so the rows stay away: {lines:?}");
    }

    #[test]
    fn the_since_window_names_what_started_after_an_upgrade_and_the_way_back() {
        let mut app = demo_at(30_000);
        app.tile = Some(2);
        app.overlay = true;
        let lines = window(&app);
        for line in ["started after 10-08 13:12 nautilus 49.0 → 49.1", "              from 10-09 09:41 · crashed: nautilus", "              back to 49.0-1 in the pacman cache"] {
            assert!(lines.iter().any(|shown| shown == line), "{line:?} missing in {lines:?}");
        }
        let day = |date: &str, sources: Value, changes: Value| json!({"date": date, "crashes": 0, "errors": 0, "sources": sources, "changes": changes});
        let history = |boots: Value| {
            let mut app = App::new(true, false, Instant::now());
            app.apply(stage("problems", json!({
                "problems": [{"kind": "failed-unit", "subject": "tpm2-setup.service", "count": 1, "package": "systemd", "status": "no-update", "first": "2026-10-21 14:38"}],
                "activity": [
                    day("2026-10-18", json!([]), json!([])),
                    day("2026-10-19", json!([]), json!([])),
                    day("2026-10-21", json!([{"kind": "error", "subject": "/usr/lib/systemd/tpm2-setup", "count": 4, "package": "systemd", "first": "14:38"}]),
                        json!([{"action": "upgraded", "name": "systemd", "version": "261.2-1 -> 262-1", "time": "14:21", "cached": "none"}])),
                ],
                "boots": boots,
            })), Instant::now());
            app.tile = Some(2);
            app.overlay = true;
            app
        };
        assert!(!window(&history(json!(["2026-10-21 14:38"]))).iter().any(|line| line.starts_with("started after")), "without a boot before the upgrade every boot error would look new");
        let lines = window(&history(json!(["2026-10-19 08:00", "2026-10-21 14:38"])));
        for line in ["started after 10-21 14:21 systemd 261.2 → 262", "              from 10-21 14:38 · failed: tpm2-setup · errors: tpm2-setup", "              back to 261.2-1 not in a package cache"] {
            assert!(lines.iter().any(|shown| shown == line), "{line:?} missing in {lines:?}");
        }
        let mut unit = history(json!([]));
        unit.tile = None;
        unit.focus = Pane::Problems;
        let lines = window(&unit);
        for line in ["first seen    10-21 14:38", "owner changed 10-21 · upgraded systemd  261.2 → 262", "go back       261.2-1 not in a package cache"] {
            assert!(lines.iter().any(|shown| shown == line), "{line:?} missing in {lines:?}");
        }
    }

    #[test]
    fn the_kernel_update_says_a_reboot_follows() {
        let lines = window(&demo_detail("linux"));
        assert!(lines.iter().any(|line| line == "reboot        needed after this update"), "{lines:?}");
        assert!(!window(&demo_detail("mesa")).iter().any(|line| line.starts_with("reboot")));
    }

    #[test]
    fn the_demo_days_name_the_programs_behind_every_count() {
        let app = demo_at(30_000);
        for day in &app.activity {
            let sum = |kind: &str| day.sources.iter().filter(|source| source.kind == kind).map(|source| source.count).sum::<u64>();
            assert_eq!((sum("crash"), sum("error")), (day.crashes, day.errors), "{}", day.date);
        }
    }
}
