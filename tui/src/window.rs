//! Whether the window of the terminal is on a screen, as far as Hyprland tells.
//! Anywhere else, and when the window is not found, it counts as seen.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::Value;

/// The events of Hyprland after which a window can be seen or not.
const TELLING: [&str; 15] = ["workspacev2", "focusedmonv2", "activespecialv2", "activewindowv2", "openwindow", "closewindow", "movewindowv2", "moveworkspacev2", "monitoraddedv2", "monitorremoved", "fullscreen", "changefloatingmode", "togglegroup", "moveintogroup", "moveoutofgroup"];
/// Nothing tells that a screen goes dark or wakes up, so it is asked now and then.
const ASK: Duration = Duration::from_secs(5);
const ASK_UNSEEN: Duration = Duration::from_secs(1);

pub fn watch() -> Arc<AtomicBool> {
    let seen = Arc::new(AtomicBool::new(true));
    if let Some(dir) = instance() {
        let seen = seen.clone();
        thread::spawn(move || {
            follow(&dir, &seen);
            seen.store(true, Ordering::Relaxed);
        });
    }
    seen
}

fn instance() -> Option<PathBuf> {
    let (runtime, name) = (std::env::var_os("XDG_RUNTIME_DIR")?, std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?);
    Some(Path::new(&runtime).join("hypr").join(name))
}

fn follow(dir: &Path, seen: &AtomicBool) -> Option<()> {
    let mut events = UnixStream::connect(dir.join(".socket2.sock")).ok()?;
    let owners = owners();
    let (mut chunk, mut text, mut before) = ([0; 4096], Vec::new(), true);
    loop {
        let now = shown(&ask(dir, "j/clients")?, &ask(dir, "j/monitors")?, &owners);
        if now != before {
            seen.store(now, Ordering::Relaxed);
            before = now;
        }
        events.set_read_timeout(Some(if now { ASK } else { ASK_UNSEEN })).ok()?;
        loop {
            match events.read(&mut chunk) {
                Ok(0) => return None,
                Ok(count) => text.extend_from_slice(&chunk[..count]),
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
            let whole = text.iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1);
            if tells(&String::from_utf8_lossy(&text.drain(..whole).collect::<Vec<_>>())) {
                break;
            }
        }
    }
}

fn tells(events: &str) -> bool {
    events.lines().filter_map(|line| line.split_once(">>")).any(|(name, _)| TELLING.contains(&name))
}

fn ask(dir: &Path, question: &str) -> Option<Value> {
    let mut socket = UnixStream::connect(dir.join(".socket.sock")).ok()?;
    socket.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    socket.write_all(question.as_bytes()).ok()?;
    let mut answer = Vec::new();
    socket.read_to_end(&mut answer).ok()?;
    serde_json::from_slice(&answer).ok()
}

/// This program and everything it was started from; one of them is the terminal.
fn owners() -> Vec<u64> {
    let mut owners = vec![u64::from(std::process::id())];
    while let Some(parent) = std::fs::read_to_string(format!("/proc/{}/status", owners[owners.len() - 1])).ok().and_then(|status| status.lines().find_map(|line| line.strip_prefix("PPid:")?.trim().parse::<u64>().ok()))
        && parent > 1
    {
        owners.push(parent);
    }
    owners
}

fn shown(windows: &Value, screens: &Value, owners: &[u64]) -> bool {
    let (Some(windows), Some(screens)) = (windows.as_array(), screens.as_array()) else { return true };
    let workspace = |window: &Value| window["workspace"]["id"].as_i64();
    let full = |window: &Value| window["fullscreen"].as_u64().unwrap_or_else(|| u64::from(window["fullscreen"] == true)) > 0;
    let open: Vec<i64> = screens
        .iter()
        .filter(|screen| screen["dpmsStatus"] != false)
        .flat_map(|screen| [&screen["activeWorkspace"]["id"], &screen["specialWorkspace"]["id"]])
        .filter_map(Value::as_i64)
        .filter(|id| *id != 0)
        .collect();
    let mut own = windows.iter().filter(|window| window["pid"].as_u64().is_some_and(|pid| owners.contains(&pid))).peekable();
    own.peek().is_none()
        || own.any(|window| {
            let covered = || window["floating"] != true && !full(window) && windows.iter().any(|other| workspace(other) == workspace(window) && full(other));
            window["hidden"] != true && workspace(window).is_some_and(|id| open.contains(&id)) && !covered()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn screen(workspace: i64, special: i64, on: bool) -> Value {
        json!({"activeWorkspace": {"id": workspace}, "specialWorkspace": {"id": special}, "dpmsStatus": on})
    }

    fn window(pid: u64, workspace: i64, fullscreen: u64) -> Value {
        json!({"pid": pid, "workspace": {"id": workspace}, "hidden": false, "floating": false, "fullscreen": fullscreen})
    }

    #[test]
    fn a_window_is_seen_on_the_workspace_a_screen_shows() {
        let windows = json!([window(10, 1, 0), window(20, 2, 0), window(30, -98, 0)]);
        let one = json!([screen(1, 0, true)]);
        assert!(shown(&windows, &one, &[5, 10]));
        assert!(!shown(&windows, &one, &[5, 20]));
        assert!(!shown(&windows, &one, &[5, 30]));
        assert!(shown(&windows, &json!([screen(1, 0, true), screen(2, -98, true)]), &[5, 20]));
        assert!(shown(&windows, &json!([screen(1, -98, true)]), &[5, 30]));
        assert!(!shown(&windows, &json!([screen(1, 0, false)]), &[5, 10]));
    }

    #[test]
    fn a_full_window_or_another_tab_covers_it() {
        let one = json!([screen(1, 0, true)]);
        assert!(!shown(&json!([window(10, 1, 0), window(20, 1, 2)]), &one, &[10]));
        assert!(shown(&json!([window(10, 1, 2), window(20, 1, 0)]), &one, &[10]));
        assert!(shown(&json!([window(10, 1, 0), window(20, 2, 2)]), &one, &[10]));
        let mut tab = window(10, 1, 0);
        tab["hidden"] = json!(true);
        assert!(!shown(&json!([tab]), &one, &[10]));
        let mut floating = window(10, 1, 0);
        floating["floating"] = json!(true);
        assert!(shown(&json!([floating, window(20, 1, 1)]), &one, &[10]));
    }

    #[test]
    fn a_window_that_is_not_found_counts_as_seen() {
        assert!(shown(&json!([window(10, 2, 0)]), &json!([screen(1, 0, true)]), &[7]));
        assert!(shown(&Value::Null, &Value::Null, &[7]));
        assert!(shown(&json!([window(10, 2, 0), window(10, 1, 0)]), &json!([screen(1, 0, true)]), &[10]));
        assert!(owners().len() > 1 && owners()[0] == u64::from(std::process::id()));
    }

    #[test]
    fn only_events_that_move_windows_count() {
        assert!(tells("windowtitle>>5\nworkspacev2>>2,2\n"));
        assert!(!tells("windowtitlev2>>5,workspacev2\nactivelayout>>a,b\n"));
        assert!(!tells(""));
    }
}
