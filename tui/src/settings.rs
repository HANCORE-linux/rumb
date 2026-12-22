use std::path::PathBuf;

/// The rates of the eye that the options offer, in frames per second.
pub const RATES: [u32; 3] = [15, 30, 60];

fn file(name: &str) -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|dir| dir.is_absolute()).or_else(|| crate::theme::home().map(|home| home.join(".config")))?;
    Some(config.join("rumb").join(name))
}

pub fn saved(name: &str) -> Option<String> {
    let value = std::fs::read_to_string(file(name)?).ok()?;
    Some(value.trim().to_string()).filter(|value| !value.is_empty())
}

pub fn save(name: &str, value: &str) -> std::io::Result<()> {
    let file = file(name).ok_or_else(|| std::io::Error::other("HOME is not set"))?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, format!("{value}\n"))
}

pub fn rate(saved: Option<&str>) -> u32 {
    saved.and_then(|value| value.parse().ok()).filter(|rate| RATES.contains(rate)).unwrap_or(60)
}

pub fn step_rate(rate: u32, forward: bool) -> u32 {
    let index = RATES.iter().position(|known| *known == rate).unwrap_or(RATES.len() - 1);
    RATES[(index + if forward { 1 } else { RATES.len() - 1 }) % RATES.len()]
}
