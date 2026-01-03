use libc::ioctl;
use serde::Deserialize;
use std::cmp::{max, min};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const HIDIOCSFEATURE_64: libc::c_ulong = 0xC0404806;
const DEFAULT_CONFIG_PATH: &str = "/etc/coolleo_dig_driver/config.toml";

#[derive(Deserialize, Debug)]
struct Config {
    hidraw_path: Option<String>,
    temp_unit: Option<String>,
    bar_source: Option<String>,
    interval_secs: Option<u64>,
    hid_vid: Option<String>,
    hid_pid: Option<String>,
}

#[derive(Clone, Debug)]
struct ConfigResolved {
    hidraw_path: Option<String>,
    temp_unit: TempUnit,
    bar_source: BarSource,
    interval_secs: u64,
    hid_vid: u16,
    hid_pid: u16,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TempUnit {
    C,
    F,
}

#[derive(Clone, Copy, Debug)]
enum BarSource {
    Temperature,
    Cpu,
}

#[derive(Default)]
struct CpuUsageState {
    last_total: Option<u64>,
    last_idle: Option<u64>,
}

#[derive(Default)]
struct PowerState {
    last_energy_uj: Option<u64>,
    last_time: Option<Instant>,
}

fn log_warn(message: &str) {
    let now = SystemTime::now();
    let _ = writeln!(
        std::io::stderr(),
        "[{:?}][WARN] {}",
        now,
        message
    );
}

fn parse_hex_u16(input: &str, default_value: u16) -> u16 {
    let cleaned = input.trim().trim_start_matches("0x").trim_start_matches("0X");
    u16::from_str_radix(cleaned, 16).unwrap_or(default_value)
}

fn load_config(path: &Path) -> Result<ConfigResolved, String> {
    let mut file = File::open(path).map_err(|e| format!("config open error: {e}"))?;
    let mut contents = String::new();
    file.read_to_string(&mut contents)
        .map_err(|e| format!("config read error: {e}"))?;
    let raw: Config = toml::from_str(&contents).map_err(|e| format!("config parse error: {e}"))?;

    let temp_unit = match raw.temp_unit.as_deref().unwrap_or("C").to_uppercase().as_str() {
        "F" => TempUnit::F,
        _ => TempUnit::C,
    };

    let bar_source = match raw.bar_source.as_deref().unwrap_or("temperature") {
        "cpu" => BarSource::Cpu,
        _ => BarSource::Temperature,
    };

    let interval_secs = raw.interval_secs.unwrap_or(2);
    let hid_vid = raw
        .hid_vid
        .as_deref()
        .map(|s| parse_hex_u16(s, 0x1A2C))
        .unwrap_or(0x1A2C);
    let hid_pid = raw
        .hid_pid
        .as_deref()
        .map(|s| parse_hex_u16(s, 0x4D84))
        .unwrap_or(0x4D84);

    let hidraw_path = raw
        .hidraw_path
        .and_then(|p| if p.trim().is_empty() { None } else { Some(p) });

    Ok(ConfigResolved {
        hidraw_path,
        temp_unit,
        bar_source,
        interval_secs,
        hid_vid,
        hid_pid,
    })
}

fn find_hidraw_path(vid: u16, pid: u16) -> Option<String> {
    let sys_path = Path::new("/sys/class/hidraw");
    if !sys_path.exists() {
        return None;
    }
    let entries = fs::read_dir(sys_path).ok()?;
    for entry in entries.flatten() {
        let uevent = entry.path().join("device/uevent");
        if !uevent.exists() {
            continue;
        }
        let data = fs::read_to_string(&uevent).unwrap_or_default();
        let mut hid_id = None;
        for line in data.lines() {
            if let Some(value) = line.strip_prefix("HID_ID=") {
                hid_id = Some(value.to_string());
                break;
            }
        }
        let hid_id = match hid_id {
            Some(v) => v,
            None => continue,
        };
        let parts: Vec<&str> = hid_id.split(':').collect();
        if parts.len() != 3 {
            continue;
        }
        let vid_hex = parts[1];
        let pid_hex = parts[2];
        let parsed_vid = u16::from_str_radix(vid_hex, 16).unwrap_or(0);
        let parsed_pid = u16::from_str_radix(pid_hex, 16).unwrap_or(0);
        if parsed_vid == vid && parsed_pid == pid {
            let name = entry.file_name().to_string_lossy().to_string();
            return Some(format!("/dev/{}", name));
        }
    }
    None
}

fn read_energy_uj() -> Option<u64> {
    let path = "/sys/class/powercap/intel-rapl:0/energy_uj";
    let contents = fs::read_to_string(path).ok()?;
    contents.trim().parse::<u64>().ok()
}

fn get_cpu_watts(state: &mut PowerState) -> u32 {
    let energy_uj = match read_energy_uj() {
        Some(v) => v,
        None => {
            log_warn("RAPL not available or permission denied.");
            return 0;
        }
    };
    let now = Instant::now();
    if let (Some(last_energy), Some(last_time)) = (state.last_energy_uj, state.last_time) {
        let delta_uj = energy_uj.saturating_sub(last_energy);
        let delta_t = now.duration_since(last_time).as_secs_f64();
        state.last_energy_uj = Some(energy_uj);
        state.last_time = Some(now);
        if delta_t > 0.0 {
            let watts = delta_uj as f64 / 1_000_000.0 / delta_t;
            return min(max(watts.round() as i32, 0), 999) as u32;
        }
        return 0;
    }
    state.last_energy_uj = Some(energy_uj);
    state.last_time = Some(now);
    0
}

fn read_cpu_temp_c() -> Option<f64> {
    let hwmon_root = Path::new("/sys/class/hwmon");
    if !hwmon_root.exists() {
        return None;
    }

    let mut temps = Vec::new();
    let entries = fs::read_dir(hwmon_root).ok()?;
    for entry in entries.flatten() {
        let name_path = entry.path().join("name");
        let name = fs::read_to_string(&name_path).unwrap_or_default();
        let is_coretemp = name.trim().contains("coretemp");
        if !is_coretemp {
            continue;
        }
        let files = fs::read_dir(entry.path()).ok()?;
        for file in files.flatten() {
            let fname = file.file_name().to_string_lossy().to_string();
            if !fname.starts_with("temp") || !fname.ends_with("_input") {
                continue;
            }
            let val = fs::read_to_string(file.path()).unwrap_or_default();
            if let Ok(raw) = val.trim().parse::<f64>() {
                temps.push(raw / 1000.0);
            }
        }
    }
    if temps.is_empty() {
        return None;
    }
    temps.into_iter().reduce(f64::max)
}

fn read_cpu_temp_fallback_c() -> Option<f64> {
    let hwmon_root = Path::new("/sys/class/hwmon");
    if !hwmon_root.exists() {
        return None;
    }
    let mut temps = Vec::new();
    let entries = fs::read_dir(hwmon_root).ok()?;
    for entry in entries.flatten() {
        let files = fs::read_dir(entry.path()).ok()?;
        for file in files.flatten() {
            let fname = file.file_name().to_string_lossy().to_string();
            if !fname.starts_with("temp") || !fname.ends_with("_input") {
                continue;
            }
            let val = fs::read_to_string(file.path()).unwrap_or_default();
            if let Ok(raw) = val.trim().parse::<f64>() {
                temps.push(raw / 1000.0);
            }
        }
    }
    if temps.is_empty() {
        return None;
    }
    temps.into_iter().reduce(f64::max)
}

fn get_cpu_temp_c() -> u32 {
    if let Some(t) = read_cpu_temp_c() {
        return max(t.round() as i32, 0) as u32;
    }
    if let Some(t) = read_cpu_temp_fallback_c() {
        return max(t.round() as i32, 0) as u32;
    }
    40
}

fn read_proc_stat() -> Option<(u64, u64)> {
    let stat = fs::read_to_string("/proc/stat").ok()?;
    let line = stat.lines().next()?;
    if !line.starts_with("cpu ") {
        return None;
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 5 {
        return None;
    }
    let mut total = 0u64;
    let mut values = Vec::new();
    for part in parts.iter().skip(1) {
        if let Ok(v) = part.parse::<u64>() {
            values.push(v);
            total += v;
        }
    }
    if values.len() < 4 {
        return None;
    }
    let idle = values[3] + values.get(4).copied().unwrap_or(0);
    Some((total, idle))
}

fn get_cpu_usage_percent(state: &mut CpuUsageState) -> u32 {
    let (total, idle) = match read_proc_stat() {
        Some(v) => v,
        None => return 0,
    };
    if let (Some(last_total), Some(last_idle)) = (state.last_total, state.last_idle) {
        let delta_total = total.saturating_sub(last_total);
        let delta_idle = idle.saturating_sub(last_idle);
        state.last_total = Some(total);
        state.last_idle = Some(idle);
        if delta_total == 0 {
            return 0;
        }
        let usage = ((delta_total - delta_idle) as f64 / delta_total as f64) * 100.0;
        return min(max(usage.round() as i32, 0), 100) as u32;
    }
    state.last_total = Some(total);
    state.last_idle = Some(idle);
    0
}

fn encode_digits(value: u32) -> [u8; 3] {
    let clamped = min(value, 999);
    let s = format!("{:03}", clamped);
    let mut out = [0x0A, 0x0A, 0x0A];
    for (i, ch) in s.chars().enumerate().take(3) {
        let digit = ch.to_digit(10).unwrap_or(0) as u8;
        out[i] = digit;
    }
    // leading zeros -> blank
    if out[0] == 0 {
        out[0] = 0x0A;
        if out[1] == 0 {
            out[1] = 0x0A;
        }
    }
    out
}

fn build_report(temp_display: u32, watts: u32, bar_lights: u8, unit_c: bool) -> [u8; 64] {
    let mut payload = [0x0A; 63];

    let temp_digits = encode_digits(temp_display);
    let watts_digits = encode_digits(watts);

    payload[0] = temp_digits[0];
    payload[1] = temp_digits[1];
    payload[2] = temp_digits[2];
    payload[4] = watts_digits[0];
    payload[5] = watts_digits[1];
    payload[6] = watts_digits[2];

    let bar = min(max(bar_lights as i32, 1), 10) as u8;
    let high = (bar - 1) << 4;
    let low = if unit_c { 0x00 } else { 0x01 };
    payload[3] = high | low;

    let mut report = [0u8; 64];
    report[0] = 0x07;
    report[1..].copy_from_slice(&payload);
    report
}

fn open_hidraw(path: &str) -> Result<File, String> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("hidraw open error: {e}"))
}

fn main() -> Result<(), String> {
    let mut config_path = PathBuf::from(DEFAULT_CONFIG_PATH);
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--config" {
            if let Some(path) = args.next() {
                config_path = PathBuf::from(path);
            }
        }
    }

    let config = load_config(&config_path)?;
    let hidraw_path = match config.hidraw_path.clone() {
        Some(path) if Path::new(&path).exists() => path,
        _ => find_hidraw_path(config.hid_vid, config.hid_pid)
            .ok_or("hidraw device not found")?,
    };

    let mut power_state = PowerState::default();
    let mut cpu_state = CpuUsageState::default();

    let mut file = open_hidraw(&hidraw_path)?;
    let mut fd = file.as_raw_fd();

    loop {
        let temp_c = get_cpu_temp_c();
        let temp_display = match config.temp_unit {
            TempUnit::F => ((temp_c as f64 * 9.0 / 5.0) + 32.0).round() as u32,
            TempUnit::C => temp_c,
        };
        let watts = get_cpu_watts(&mut power_state);
        let bar_source_value = match config.bar_source {
            BarSource::Cpu => get_cpu_usage_percent(&mut cpu_state),
            BarSource::Temperature => temp_display,
        };
        let bar_lights = min(max(((bar_source_value + 9) / 10) as i32, 1), 10) as u8;

        let report = build_report(temp_display, watts, bar_lights, config.temp_unit == TempUnit::C);
        let ret = unsafe { ioctl(fd, HIDIOCSFEATURE_64, report.as_ptr() as *const libc::c_void) };
        if ret < 0 {
            let err = io::Error::last_os_error();
            log_warn(&format!("hid ioctl write failed: {err}"));
            match open_hidraw(&hidraw_path) {
                Ok(new_file) => {
                    file = new_file;
                    fd = file.as_raw_fd();
                }
                Err(e) => {
                    log_warn(&format!("hidraw reopen failed: {e}"));
                }
            }
        }
        std::thread::sleep(Duration::from_secs(config.interval_secs));
    }
}
