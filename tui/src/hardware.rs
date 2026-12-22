//! Load, memory, graphics and network of the machine, read once a second
//! from /proc and /sys. A value that cannot be read stays empty.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

pub const SPAN: usize = 45;
/// The network chart keeps eight spans, one behind the other.
pub const HISTORY: usize = SPAN * 8 + 1;
const NVIDIA_EVERY: u64 = 3;
const BATTERY_EVERY: u64 = 5;
const SUPPLIES: &str = "/sys/class/power_supply";
/// The window of the memory shows this many programs.
const PROGRAMS: usize = 8;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    pub load: Option<f32>,
    /// The load of every thread of the processor.
    pub threads: Vec<Option<f32>>,
    pub ghz: Option<f32>,
    pub cpu_temp: Option<f32>,
    pub memory: Option<Memory>,
    /// Programs and the memory only they use, the largest first; read while their window is open.
    pub programs: Vec<(String, u64)>,
    pub gpu: Option<Gpu>,
    pub net: Option<Net>,
    /// The computer runs on its battery.
    pub battery: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub free: u64,
    pub buffers: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

impl Memory {
    /// What programs hold; the cache gives way when they need more.
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Gpu {
    pub load: Option<f32>,
    pub temp: Option<f32>,
    pub vram: Option<(u64, u64)>,
    pub watts: Option<f32>,
    pub cap: Option<f32>,
    pub driver: Option<String>,
    /// Clocks in MHz.
    pub core: Option<f32>,
    pub core_most: Option<f32>,
    pub memory: Option<f32>,
    pub fan: Option<Fan>,
    /// Load of the video units in percent.
    pub encoder: Option<f32>,
    pub decoder: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fan {
    Percent(f32),
    Rpm(u64),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Net {
    pub name: String,
    pub megabits: Option<u32>,
    /// Bytes per second.
    pub down: f32,
    pub up: f32,
    /// What the interface has counted so far, in bytes and packets; a real card counts since boot.
    pub card: bool,
    pub received: u64,
    pub sent: u64,
    pub dropped: Option<u64>,
    pub errors: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct Hardware {
    /// Counts the samples, so that a picture knows when to be painted again.
    pub version: u64,
    pub now: Sample,
    pub load: VecDeque<f32>,
    pub gpu: VecDeque<f32>,
    pub down: VecDeque<f32>,
    pub up: VecDeque<f32>,
}

fn keep(series: &mut VecDeque<f32>, value: Option<f32>, room: usize) {
    let Some(value) = value else { return };
    while series.len() >= room {
        series.pop_front();
    }
    series.push_back(value);
}

impl Hardware {
    pub fn push(&mut self, sample: Sample) {
        keep(&mut self.load, sample.load, SPAN + 1);
        keep(&mut self.gpu, sample.gpu.as_ref().and_then(|gpu| gpu.load), SPAN + 1);
        if let (Some(before), Some(net)) = (&self.now.net, &sample.net)
            && before.name != net.name
        {
            self.down.clear();
            self.up.clear();
        }
        keep(&mut self.down, sample.net.as_ref().map(|net| net.down), HISTORY);
        keep(&mut self.up, sample.net.as_ref().map(|net| net.up), HISTORY);
        self.now = sample;
        self.version += 1;
    }

    /// Made-up values for the demo, with a full history.
    pub fn demo() -> Self {
        let mut hardware = Hardware::default();
        for second in 0..HISTORY as u64 {
            hardware.push(demo(second));
        }
        hardware
    }
}

pub fn demo(second: u64) -> Sample {
    const GIB: f32 = 1_073_741_824.0;
    let t = second as f32;
    let (slow, base, fast) = ((t * 0.68).sin(), (t * 0.31).sin(), (t * 1.76).sin());
    let wobble = (t * 15.719).sin() * (t * 4.137 + 1.6).cos();
    let load = (36.0 + 13.0 * slow + 10.0 * base + 7.0 * fast + 6.0 * wobble).clamp(2.0, 100.0);
    let (gpu_slow, gpu_base) = ((t * 0.68 + 2.0).sin(), (t * 0.31 + 1.6).sin());
    let gpu = (38.0 + 13.0 * gpu_slow + 10.0 * gpu_base + 7.0 * (t * 1.76 + 0.4).sin() + 6.0 * wobble).clamp(1.0, 100.0);
    let used = (14.1 + 0.3 * (t * 0.11).sin()) * GIB;
    let burst = ((slow + base + 2.0) / 4.0).max(0.0);
    let bytes = |gib: f32| (gib * GIB) as u64;
    Sample {
        load: Some(load),
        threads: (0..16).map(|thread| Some((load + 34.0 * (t * 0.23 + thread as f32 * 2.4).sin() + 8.0 * wobble).clamp(1.0, 100.0))).collect(),
        ghz: Some(3.3 + load / 60.0),
        cpu_temp: Some(51.0 + 3.8 * base + 0.06 * load),
        memory: Some(Memory { total: bytes(32.0), available: bytes(32.0) - used as u64, free: bytes(12.0) - (0.3 * (t * 0.11).sin() * GIB) as i64 as u64, buffers: bytes(1.1), swap_total: bytes(8.0), swap_used: bytes(0.4) }),
        programs: [("chromium", 4.2), ("render-worker", 2.7), ("quickshell", 0.8), ("Hyprland", 0.6), ("ghostty", 0.4), ("pipewire", 0.1)].map(|(name, gib)| (name.to_string(), bytes(gib))).to_vec(),
        gpu: Some(Gpu { load: Some(gpu), temp: Some(54.0 + 0.12 * gpu), vram: Some((bytes(4.8 + 0.2 * gpu_slow), bytes(12.0))), watts: Some(48.0 + gpu * 1.8), cap: Some(250.0), driver: Some("nvidia".into()), core: Some(1500.0 + (gpu * 11.0).round()), core_most: Some(2610.0), memory: Some(9501.0), fan: Some(Fan::Percent(38.0)), encoder: Some(0.0), decoder: Some(12.0) }),
        net: Some(Net { name: "enp4s0".into(), megabits: Some(1000), down: (3.0 + 31.0 * burst.powf(2.2) + 2.0 * fast + 2.5 * wobble).max(0.1) * 1_048_576.0, up: (1.4 + 4.0 * burst.powf(2.5) + 0.4 * fast).max(0.05) * 1_048_576.0, card: true, received: bytes(41.8 + t * 0.008), sent: bytes(6.3 + t * 0.002), dropped: Some(0), errors: Some(0) }),
        battery: false,
    }
}

/// Reads the machine once a second until nobody listens any more; the demo gets made-up values.
/// The programs are only looked up while `programs` is set.
pub fn watch(made_up: bool, programs: Arc<AtomicBool>) -> Receiver<Sample> {
    let (send, samples) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = Reader::new();
        let mut second = HISTORY as u64;
        let mut battery = false;
        loop {
            let started = Instant::now();
            let sample = if made_up { Some(demo(second)) } else { reader.read(programs.load(Ordering::Relaxed)) };
            if (second - HISTORY as u64).is_multiple_of(BATTERY_EVERY) {
                battery = on_battery(SUPPLIES);
            }
            second += 1;
            if let Some(sample) = sample
                && send.send(Sample { battery, ..sample }).is_err()
            {
                return;
            }
            thread::sleep(Duration::from_secs(1).saturating_sub(started.elapsed()));
        }
    });
    samples
}

/// Whether the battery of the computer feeds it: there is one, and nothing plugged in delivers.
/// Without a sensor for the plug the battery tells it; the batteries of mice and the like do not count.
fn on_battery(supplies: impl AsRef<Path>) -> bool {
    let supplies: Vec<(PathBuf, String)> = entries(supplies).into_iter().filter(|dir| text(dir.join("scope")).as_deref() != Some("Device")).filter_map(|dir| text(dir.join("type")).map(|kind| (dir, kind))).collect();
    let (batteries, plugs): (Vec<_>, Vec<_>) = supplies.into_iter().filter(|(dir, kind)| kind == "Battery" || dir.join("online").exists()).partition(|(_, kind)| kind == "Battery");
    if plugs.is_empty() {
        return batteries.iter().any(|(dir, _)| text(dir.join("status")).as_deref() == Some("Discharging"));
    }
    !batteries.is_empty() && plugs.iter().all(|(dir, _)| number(dir.join("online")) == Some(0))
}

struct Reader {
    ticks: Vec<(u64, u64)>,
    counters: Option<(String, u64, u64, Instant)>,
    cpu_temp: Option<PathBuf>,
    speeds: Vec<PathBuf>,
    amd: Option<(PathBuf, Option<PathBuf>)>,
    nvidia: Option<PathBuf>,
    nvidia_values: Option<Gpu>,
    turn: u64,
}

fn text(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|text| text.trim().to_string())
}

fn number(path: impl AsRef<Path>) -> Option<u64> {
    text(path)?.parse().ok()
}

fn entries(path: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(path).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    found.sort();
    found
}

impl Reader {
    fn new() -> Self {
        let cpu_temp = entries("/sys/class/hwmon").into_iter().find(|dir| matches!(text(dir.join("name")).as_deref(), Some("k10temp" | "zenpower" | "coretemp" | "cpu_thermal"))).map(|dir| dir.join("temp1_input"));
        let speeds = entries("/sys/devices/system/cpu").into_iter().map(|dir| dir.join("cpufreq/scaling_cur_freq")).filter(|file| file.exists()).collect();
        let amd = entries("/sys/class/drm")
            .into_iter()
            .map(|dir| dir.join("device"))
            .filter(|dir| dir.join("gpu_busy_percent").exists())
            .max_by_key(|dir| number(dir.join("mem_info_vram_total")).unwrap_or(0))
            .map(|dir| {
                let sensors = entries(dir.join("hwmon")).into_iter().next();
                (dir, sensors)
            });
        let nvidia = entries("/sys/bus/pci/devices").into_iter().find(|dir| text(dir.join("vendor")).as_deref() == Some("0x10de") && text(dir.join("class")).is_some_and(|class| class.starts_with("0x03"))).filter(|_| Path::new("/proc/driver/nvidia/version").exists());
        Reader { ticks: Vec::new(), counters: None, cpu_temp, speeds, amd, nvidia, nvidia_values: None, turn: 0 }
    }

    /// The first call only sets the counters that need a difference.
    fn read(&mut self, programs: bool) -> Option<Sample> {
        self.turn += 1;
        let first = self.ticks.is_empty();
        let (load, threads) = self.load();
        let net = self.net();
        if first {
            return None;
        }
        let speeds: Vec<f32> = self.speeds.iter().filter_map(number).map(|khz| khz as f32 / 1e6).collect();
        Some(Sample {
            load,
            threads,
            ghz: (!speeds.is_empty()).then(|| speeds.iter().sum::<f32>() / speeds.len() as f32),
            cpu_temp: self.cpu_temp.as_ref().and_then(number).map(|milli| milli as f32 / 1000.0),
            memory: text("/proc/meminfo").and_then(|text| memory(&text)),
            programs: if programs { largest(entries("/proc").into_iter().filter_map(|dir| program(&text(dir.join("status"))?))) } else { Vec::new() },
            gpu: self.gpu(),
            net,
            battery: false,
        })
    }

    /// The load of the whole processor and of its threads.
    fn load(&mut self) -> (Option<f32>, Vec<Option<f32>>) {
        let now = ticks(&text("/proc/stat").unwrap_or_default());
        let before = std::mem::replace(&mut self.ticks, now);
        let same = before.len() == self.ticks.len();
        let mut loads = self.ticks.iter().enumerate().map(|(index, now)| before.get(index).filter(|_| same).and_then(|before| share(*before, *now)));
        (loads.next().flatten(), loads.collect())
    }

    fn net(&mut self) -> Option<Net> {
        let name = route(&text("/proc/net/route")?)?;
        let dir = Path::new("/sys/class/net").join(&name);
        let (down, up) = (number(dir.join("statistics/rx_bytes"))?, number(dir.join("statistics/tx_bytes"))?);
        let now = Instant::now();
        let before = self.counters.replace((name.clone(), down, up, now));
        let (_, old_down, old_up, then) = before.filter(|(old, ..)| *old == name)?;
        let seconds = now.saturating_duration_since(then).as_secs_f32().max(0.001);
        let count = |names: [&str; 2]| names.iter().map(|name| number(dir.join("statistics").join(name))).sum::<Option<u64>>();
        let (dropped, errors) = (count(["rx_dropped", "tx_dropped"]), count(["rx_errors", "tx_errors"]));
        Some(Net { name, megabits: number(dir.join("speed")).and_then(|speed| u32::try_from(speed).ok()).filter(|speed| *speed > 0), down: down.saturating_sub(old_down) as f32 / seconds, up: up.saturating_sub(old_up) as f32 / seconds, card: dir.join("device").exists(), received: down, sent: up, dropped, errors })
    }

    fn gpu(&mut self) -> Option<Gpu> {
        if let Some(device) = &self.nvidia {
            if text(device.join("power/runtime_status")).as_deref() == Some("suspended") {
                self.nvidia_values = None;
            } else if self.turn % NVIDIA_EVERY == 1 || self.nvidia_values.is_none() {
                self.nvidia_values = nvidia();
            }
            if self.nvidia_values.is_some() || self.amd.is_none() {
                return self.nvidia_values.clone();
            }
        }
        let (device, sensors) = self.amd.as_ref()?;
        let sensor = |name: &str| sensors.as_ref().and_then(|dir| number(dir.join(name)));
        let watts = |micro: u64| micro as f32 / 1e6;
        Some(Gpu {
            load: number(device.join("gpu_busy_percent")).map(|percent| percent as f32),
            temp: sensor("temp1_input").map(|milli| milli as f32 / 1000.0),
            vram: number(device.join("mem_info_vram_used")).zip(number(device.join("mem_info_vram_total"))),
            watts: sensor("power1_average").or_else(|| sensor("power1_input")).map(watts),
            cap: sensor("power1_cap").map(watts).filter(|cap| *cap > 0.0),
            driver: fs::read_link(device.join("driver")).ok().and_then(|link| Some(link.file_name()?.to_string_lossy().into_owned())),
            core: sensor("freq1_input").map(|hertz| hertz as f32 / 1e6),
            core_most: text(device.join("pp_dpm_sclk")).and_then(|levels| highest_clock(&levels)),
            memory: sensor("freq2_input").map(|hertz| hertz as f32 / 1e6),
            fan: sensor("fan1_input").map(Fan::Rpm),
            encoder: None,
            decoder: None,
        })
    }
}

/// All ticks and the idle ones of the processor, then of its threads.
fn ticks(stat: &str) -> Vec<(u64, u64)> {
    stat.lines()
        .take_while(|line| line.starts_with("cpu"))
        .filter_map(|line| {
            let fields: Vec<u64> = line.split_whitespace().skip(1).filter_map(|field| field.parse().ok()).take(8).collect();
            (fields.len() >= 5).then(|| (fields.iter().sum(), fields[3] + fields[4]))
        })
        .collect()
}

/// The highest clock in MHz of a list like `1: 1145Mhz *`.
fn highest_clock(levels: &str) -> Option<f32> {
    levels.lines().filter_map(|line| line.split_whitespace().nth(1)?.to_ascii_lowercase().strip_suffix("mhz")?.parse().ok()).reduce(f32::max)
}

/// The name of a process and the memory in bytes that is its own.
fn program(status: &str) -> Option<(String, u64)> {
    let field = |name: &str| status.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':')).map(str::trim);
    Some((field("Name")?.to_string(), field("RssAnon")?.strip_suffix(" kB")?.trim().parse::<u64>().ok()? * 1024))
}

/// The programs with the most memory; processes of the same name count as one.
fn largest(processes: impl Iterator<Item = (String, u64)>) -> Vec<(String, u64)> {
    let mut sums: HashMap<String, u64> = HashMap::new();
    for (name, bytes) in processes {
        *sums.entry(name).or_default() += bytes;
    }
    let mut programs: Vec<(String, u64)> = sums.into_iter().filter(|(_, bytes)| *bytes > 0).collect();
    programs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    programs.truncate(PROGRAMS);
    programs
}

fn share(before: (u64, u64), now: (u64, u64)) -> Option<f32> {
    let (all, idle) = (now.0.checked_sub(before.0)?, now.1.saturating_sub(before.1));
    (all > 0).then(|| (100.0 * (1.0 - idle as f32 / all as f32)).clamp(0.0, 100.0))
}

fn memory(meminfo: &str) -> Option<Memory> {
    let field = |name: &str| meminfo.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':')?.trim().strip_suffix(" kB")?.trim().parse::<u64>().ok()).map(|kib| kib * 1024);
    let swap_total = field("SwapTotal").unwrap_or(0);
    Some(Memory { total: field("MemTotal")?, available: field("MemAvailable")?, free: field("MemFree")?, buffers: field("Buffers").unwrap_or(0), swap_total, swap_used: swap_total.saturating_sub(field("SwapFree").unwrap_or(0)) })
}

/// The interface of the default route with the lowest metric.
fn route(table: &str) -> Option<String> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            (fields.get(1) == Some(&"00000000") && fields.get(7) == Some(&"00000000")).then(|| Some((fields.get(6)?.parse::<u32>().ok()?, fields[0].to_string())))?
        })
        .min()
        .map(|(_, name)| name)
}

fn nvidia() -> Option<Gpu> {
    let output = Command::new("nvidia-smi").args(["--query-gpu=utilization.gpu,temperature.gpu,memory.used,memory.total,power.draw,power.limit,clocks.gr,clocks.max.gr,clocks.mem,fan.speed,utilization.encoder,utilization.decoder", "--format=csv,noheader,nounits"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    nvidia_line(std::str::from_utf8(&output.stdout).ok()?.lines().next()?)
}

fn nvidia_line(line: &str) -> Option<Gpu> {
    let fields: Vec<Option<f32>> = line.split(',').map(|field| field.trim().parse().ok()).collect();
    let [load, temp, used, total, watts, cap, core, core_most, memory, fan, encoder, decoder] = fields[..] else { return None };
    let bytes = |mib: f32| (f64::from(mib) * 1_048_576.0) as u64;
    Some(Gpu { load, temp, vram: used.map(bytes).zip(total.map(bytes)), watts, cap, driver: Some("nvidia".into()), core, core_most, memory, fan: fan.map(Fan::Percent), encoder, decoder })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_is_the_busy_share_between_two_readings() {
        let (before, now) = (ticks("cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 1")[0], ticks("cpu  150 0 150 875 25 0 0 0 0 0")[0]);
        assert_eq!(ticks("cpu  100 0 100 800 0\ncpu0 60 0 40 300 0\ncpu1 40 0 60 500 0\nintr 5 1 2 3 4\n"), [(1000, 800), (400, 300), (600, 500)]);
        assert_eq!(share(before, now), Some(50.0));
        assert_eq!(share(now, now), None);
        assert_eq!(share(now, before), None);
    }

    #[test]
    fn the_battery_counts_when_nothing_is_plugged_in() {
        let root = std::env::temp_dir().join(format!("rumb-supplies-{}", std::process::id()));
        let supply = |name: &str, fields: &[(&str, &str)]| {
            fs::create_dir_all(root.join(name)).unwrap();
            for (field, value) in fields {
                fs::write(root.join(name).join(field), format!("{value}\n")).unwrap();
            }
        };
        assert!(!on_battery(&root));
        supply("hidpp_battery_0", &[("type", "Battery"), ("scope", "Device"), ("status", "Discharging"), ("online", "1")]);
        assert!(!on_battery(&root));
        supply("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
        assert!(on_battery(&root));
        supply("AC", &[("type", "Mains"), ("online", "1")]);
        assert!(!on_battery(&root));
        supply("AC", &[("online", "0")]);
        assert!(on_battery(&root));
        supply("ucsi-source-psy-1", &[("type", "USB"), ("online", "1")]);
        assert!(!on_battery(&root));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn memory_and_swap_come_from_meminfo() {
        let memory = memory("MemTotal:       1000 kB\nMemFree:         200 kB\nMemAvailable:    600 kB\nBuffers:          50 kB\nSwapTotal:       100 kB\nSwapFree:         40 kB\n").unwrap();
        assert_eq!((memory.total, memory.available, memory.free, memory.buffers), (1_024_000, 614_400, 204_800, 51_200));
        assert_eq!(memory.used(), 409_600);
        assert_eq!((memory.swap_total, memory.swap_used), (102_400, 61_440));
        assert_eq!(super::memory("MemTotal: 1000 kB\n"), None);
    }

    #[test]
    fn the_default_route_with_the_lowest_metric_names_the_interface() {
        let table = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\nwlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\neth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\neth0\t0001A8C0\t00000000\t0001\t0\t0\t50\t00FFFFFF\n";
        assert_eq!(route(table).as_deref(), Some("eth0"));
        assert_eq!(route("Iface\n"), None);
    }

    #[test]
    fn a_value_nvidia_does_not_know_stays_empty() {
        let gpu = nvidia_line("37, 54, 2048, 8192, [N/A], [N/A], 1920, 2610, 9501, [N/A], 0, 12").unwrap();
        assert_eq!((gpu.load, gpu.temp, gpu.watts, gpu.cap, gpu.fan), (Some(37.0), Some(54.0), None, None, None));
        assert_eq!((gpu.core, gpu.core_most, gpu.memory, gpu.encoder, gpu.decoder), (Some(1920.0), Some(2610.0), Some(9501.0), Some(0.0), Some(12.0)));
        assert_eq!(gpu.vram, Some((2 << 30, 8 << 30)));
        assert_eq!(nvidia_line("no devices were found"), None);
    }

    #[test]
    fn the_highest_clock_is_found_whatever_the_order() {
        assert_eq!(highest_clock("0: 500Mhz \n1: 1145Mhz *\n2: 2520Mhz \n"), Some(2520.0));
        assert_eq!(highest_clock(""), None);
    }

    #[test]
    fn processes_of_one_program_count_together_and_kernel_threads_do_not() {
        let status = |name: &str, kib: u64| program(&format!("Name:\t{name}\nVmRSS:\t  900 kB\nRssAnon:\t  {kib} kB\n")).unwrap();
        assert_eq!(program("Name:\tkthreadd\nThreads:\t1\n"), None);
        let found = largest([status("chromium", 300), status("foot", 400), status("chromium", 200), status("idle", 0)].into_iter());
        assert_eq!(found, [("chromium".to_string(), 512_000), ("foot".to_string(), 409_600)]);
    }

    #[test]
    fn the_history_keeps_its_length_and_starts_over_with_another_interface() {
        let mut hardware = Hardware::demo();
        hardware.push(demo(1000));
        assert_eq!((hardware.load.len(), hardware.down.len()), (SPAN + 1, HISTORY));
        let mut other = demo(1001);
        other.net.as_mut().unwrap().name = "wlan0".into();
        hardware.push(other);
        assert_eq!(hardware.down.len(), 1);
    }

    #[test]
    fn hardware_sheet() {
        if std::env::var_os("RUMB_HARDWARE").is_none() {
            return;
        }
        let samples = watch(false, Arc::new(AtomicBool::new(true)));
        for _ in 0..2 {
            eprintln!("{:?}", samples.recv().unwrap());
        }
    }
}
