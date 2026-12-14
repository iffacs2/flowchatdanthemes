use chrono::Local;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeStatus {
    pub percent: i32,
    pub label: String,
    pub muted: bool,
    pub is_placeholder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostStatusSnapshot {
    pub clock_text: String,
    pub wifi_label: String,
    pub wifi_connected: bool,
    pub wifi_is_placeholder: bool,
    pub volume_percent: i32,
    pub volume_label: String,
    pub volume_muted: bool,
    pub volume_is_placeholder: bool,
    pub battery_percent: i32,
    pub battery_label: String,
    pub battery_is_placeholder: bool,
}

/// Collects real system status where available via Linux sysfs and local clock,
/// and explicitly flags any value that still uses a placeholder backend.
pub fn read_system_status() -> HostStatusSnapshot {
    let clock_text = Local::now().format("%H:%M").to_string();
    let (wifi_connected, wifi_label, wifi_is_placeholder) = read_internet_status();
    let volume = read_volume_status();

    let (battery_percent, battery_label, battery_is_placeholder) =
        read_battery_sysfs().unwrap_or_else(|| (82, "82% [placeholder]".to_string(), true));

    HostStatusSnapshot {
        clock_text,
        wifi_label,
        wifi_connected,
        wifi_is_placeholder,
        volume_percent: volume.percent,
        volume_label: volume.label,
        volume_muted: volume.muted,
        volume_is_placeholder: volume.is_placeholder,
        battery_percent,
        battery_label,
        battery_is_placeholder,
    }
}

pub fn read_volume_status() -> VolumeStatus {
    let volume_output = match Command::new("pactl")
        .args(["get-sink-volume", "@DEFAULT_SINK@"])
        .output()
    {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            return unavailable_volume(command_failure("pactl get-sink-volume", &output));
        }
        Err(error) => {
            return unavailable_volume(format!("Could not run pactl: {error}"));
        }
    };
    let Some(percent) = parse_pactl_volume(&String::from_utf8_lossy(&volume_output.stdout)) else {
        return unavailable_volume("Could not parse default audio sink volume.".to_string());
    };

    match Command::new("pactl")
        .args(["get-sink-mute", "@DEFAULT_SINK@"])
        .output()
    {
        Ok(output) if output.status.success() => {
            match parse_pactl_mute(&String::from_utf8_lossy(&output.stdout)) {
                Some(muted) => VolumeStatus {
                    percent,
                    label: if muted {
                        format!("{percent}% (muted)")
                    } else {
                        format!("{percent}%")
                    },
                    muted,
                    is_placeholder: false,
                },
                None => unavailable_volume("Could not parse default audio sink mute state.".into()),
            }
        }
        Ok(output) => unavailable_volume(command_failure("pactl get-sink-mute", &output)),
        Err(error) => unavailable_volume(format!("Could not run pactl: {error}")),
    }
}

pub fn set_system_volume(percent: i32) -> Result<(), String> {
    if !(0..=100).contains(&percent) {
        return Err("Volume must be between 0 and 100.".to_string());
    }
    run_pactl(&["set-sink-volume", "@DEFAULT_SINK@", &format!("{percent}%")])
}

pub fn toggle_system_mute() -> Result<(), String> {
    run_pactl(&["set-sink-mute", "@DEFAULT_SINK@", "toggle"])
}

fn read_internet_status() -> (bool, String, bool) {
    let output = match Command::new("nmcli")
        .args(["--terse", "networking", "connectivity", "check"])
        .output()
    {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            return (
                false,
                format!(
                    "Internet check unavailable: {}",
                    command_failure("nmcli connectivity check", &output)
                ),
                true,
            );
        }
        Err(error) => {
            return (
                false,
                format!("Internet check unavailable: could not run nmcli: {error}"),
                true,
            );
        }
    };

    parse_nm_connectivity(&String::from_utf8_lossy(&output.stdout)).unwrap_or_else(|| {
        (
            false,
            format!(
                "Internet status unknown: {}",
                String::from_utf8_lossy(&output.stdout).trim()
            ),
            true,
        )
    })
}

fn parse_nm_connectivity(raw: &str) -> Option<(bool, String, bool)> {
    match raw.trim() {
        "full" => Some((true, "Internet connected".to_string(), false)),
        "limited" => Some((false, "Connected, limited internet".to_string(), false)),
        "portal" => Some((false, "Captive portal detected".to_string(), false)),
        "none" => Some((false, "No internet connection".to_string(), false)),
        "unknown" => Some((false, "Internet status unknown".to_string(), true)),
        _ => None,
    }
}

fn parse_pactl_volume(raw: &str) -> Option<i32> {
    let values = raw
        .split_whitespace()
        .filter_map(|word| word.trim_matches(',').strip_suffix('%'))
        .filter_map(|percent| percent.parse::<i32>().ok())
        .map(|percent| percent.clamp(0, 100))
        .collect::<Vec<_>>();
    if values.is_empty() {
        return None;
    }
    Some(values.iter().sum::<i32>() / values.len() as i32)
}

fn parse_pactl_mute(raw: &str) -> Option<bool> {
    let value = raw.trim().strip_prefix("Mute:")?.trim();
    match value {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn unavailable_volume(message: String) -> VolumeStatus {
    VolumeStatus {
        percent: 0,
        label: format!("Unavailable ({message})"),
        muted: false,
        is_placeholder: true,
    }
}

fn run_pactl(args: &[&str]) -> Result<(), String> {
    let output = Command::new("pactl")
        .args(args)
        .output()
        .map_err(|error| format!("Could not run pactl: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(command_failure("pactl", &output))
    }
}

fn command_failure(command: &str, output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        format!("{command} exited with {}", output.status)
    } else {
        format!("{command}: {stderr}")
    }
}

fn read_battery_sysfs() -> Option<(i32, String, bool)> {
    let base = Path::new("/sys/class/power_supply");
    let entries = fs::read_dir(base).ok()?;

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("BAT") {
            continue;
        }
        let dir = entry.path();
        let cap_raw = fs::read_to_string(dir.join("capacity")).ok()?;
        let percent = parse_percent_clamped(&cap_raw)?;
        let state = fs::read_to_string(dir.join("status"))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "Unknown".to_string());
        return Some((percent, format!("{}% ({})", percent, state), false));
    }

    None
}

pub fn parse_percent_clamped(raw: &str) -> Option<i32> {
    let parsed: i32 = raw.trim().parse().ok()?;
    Some(parsed.clamp(0, 100))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_battery_percentage_values() {
        assert_eq!(parse_percent_clamped("85\n"), Some(85));
        assert_eq!(parse_percent_clamped("140"), Some(100));
        assert_eq!(parse_percent_clamped("-5"), Some(0));
        assert_eq!(parse_percent_clamped("invalid"), None);
    }

    #[test]
    fn parses_network_manager_connectivity_states() {
        assert_eq!(
            parse_nm_connectivity("full\n"),
            Some((true, "Internet connected".into(), false))
        );
        assert_eq!(
            parse_nm_connectivity("portal"),
            Some((false, "Captive portal detected".into(), false))
        );
        assert_eq!(
            parse_nm_connectivity("unknown"),
            Some((false, "Internet status unknown".into(), true))
        );
        assert_eq!(parse_nm_connectivity("unexpected"), None);
    }

    #[test]
    fn parses_pactl_volume_and_mute_output() {
        assert_eq!(
            parse_pactl_volume(
                "Volume: front-left: 20316 / 31% / -30.00 dB, front-right: 21626 / 33% / -29.00 dB"
            ),
            Some(32)
        );
        assert_eq!(parse_pactl_volume("Volume: invalid"), None);
        assert_eq!(parse_pactl_mute("Mute: yes\n"), Some(true));
        assert_eq!(parse_pactl_mute("Mute: no"), Some(false));
        assert_eq!(parse_pactl_mute("unknown"), None);
    }

    #[test]
    fn rejects_out_of_range_volume_requests() {
        assert!(set_system_volume(-1).is_err());
        assert!(set_system_volume(101).is_err());
    }
}
