use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    process::Command,
    time::Duration,
};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningWindow {
    pub id: String,
    pub title: String,
    pub focused: bool,
}

pub fn list_running_windows() -> Result<Vec<RunningWindow>, String> {
    if compositor_ipc_is_configured() {
        parse_compositor_window_response(compositor_ipc_request("list", None)?)
    } else {
        list_x11_windows()
    }
}

pub fn focus_running_window(id: &str) -> Result<(), String> {
    validate_window_id(id)?;
    if compositor_ipc_is_configured() {
        compositor_ipc_request("focus", Some(id)).map(|_| ())
    } else {
        run_wmctrl(&["-ia", &format!("0x{:x}", parse_window_id(id)?)])
    }
}

pub fn close_running_window(id: &str) -> Result<(), String> {
    validate_window_id(id)?;
    if compositor_ipc_is_configured() {
        compositor_ipc_request("close", Some(id)).map(|_| ())
    } else {
        run_wmctrl(&["-ic", &format!("0x{:x}", parse_window_id(id)?)])
    }
}

pub fn display_title(title: &str) -> String {
    let mut chars = title.chars();
    let mut display = chars.by_ref().take(10).collect::<String>();
    if chars.next().is_some() {
        display.pop();
        display.push('…');
    }
    display
}

fn validate_window_id(id: &str) -> Result<(), String> {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("Invalid compositor window id.".to_string());
    }
    parse_window_id(id)?;
    Ok(())
}

fn parse_window_id(id: &str) -> Result<u64, String> {
    id.parse::<u64>()
        .map_err(|_| "Invalid compositor window id.".to_string())
}

fn compositor_ipc_is_configured() -> bool {
    std::env::var_os("FLOWORK_NESTED_IPC_SOCKET").is_some()
}

fn list_x11_windows() -> Result<Vec<RunningWindow>, String> {
    let output = Command::new("wmctrl")
        .args(["-lx", "-p"])
        .output()
        .map_err(|error| format!("Could not list X11 windows with wmctrl: {}", error))?;
    if !output.status.success() {
        return Err(format!(
            "wmctrl could not list X11 windows: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let active = active_x11_window_id()?;
    Ok(parse_wmctrl_windows(
        &String::from_utf8_lossy(&output.stdout),
        active,
    ))
}

fn active_x11_window_id() -> Result<Option<u64>, String> {
    let output = Command::new("xprop")
        .args(["-root", "_NET_ACTIVE_WINDOW"])
        .output()
        .map_err(|error| format!("Could not read the active X11 window: {}", error))?;
    if !output.status.success() {
        return Err(format!(
            "xprop could not read the active X11 window: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    parse_active_window_id(&String::from_utf8_lossy(&output.stdout))
}

fn parse_active_window_id(raw: &str) -> Result<Option<u64>, String> {
    let Some(value) = raw
        .split('#')
        .nth(1)
        .and_then(|value| value.split(',').next())
        .map(str::trim)
    else {
        return Ok(None);
    };
    let id = u64::from_str_radix(value.trim_start_matches("0x"), 16)
        .map_err(|error| format!("Invalid active X11 window id: {}", error))?;
    Ok((id != 0).then_some(id))
}

fn run_wmctrl(args: &[&str]) -> Result<(), String> {
    let output = Command::new("wmctrl")
        .args(args)
        .output()
        .map_err(|error| format!("Could not run wmctrl: {}", error))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "wmctrl {} failed: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn parse_wmctrl_windows(raw: &str, active_id: Option<u64>) -> Vec<RunningWindow> {
    raw.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let hex_id = fields.next()?;
            let desktop = fields.next()?;
            let _pid = fields.next()?;
            let app_id = fields.next()?.trim();
            let app_id_offset = line.find(app_id)?;
            let title = line[app_id_offset + app_id.len()..].trim();
            let id = u64::from_str_radix(hex_id.trim_start_matches("0x"), 16).ok()?;

            if desktop == "-1"
                || title.is_empty()
                || app_id == "flowork-spatial-desktop.flowork-spatial-desktop"
                || app_id == "xfce4-panel.Xfce4-panel"
            {
                return None;
            }

            Some(RunningWindow {
                id: id.to_string(),
                title: title.to_string(),
                focused: active_id == Some(id),
            })
        })
        .collect()
}

fn compositor_ipc_request(action: &str, id: Option<&str>) -> Result<Value, String> {
    let path = std::env::var_os("FLOWORK_NESTED_IPC_SOCKET")
        .ok_or_else(|| "Flowork compositor IPC socket is not configured.".to_string())?;
    let mut stream = UnixStream::connect(path)
        .map_err(|error| format!("Could not connect to Flowork compositor IPC: {}", error))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|error| format!("Could not configure Flowork compositor IPC: {}", error))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|error| format!("Could not configure Flowork compositor IPC: {}", error))?;

    let request = match id {
        Some(id) => format!("{action}\t{id}\n"),
        None => format!("{action}\n"),
    };
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("Could not send Flowork compositor IPC request: {}", error))?;

    let mut response = String::new();
    BufReader::new(stream)
        .take(1024 * 1024)
        .read_line(&mut response)
        .map_err(|error| format!("Could not read Flowork compositor IPC response: {}", error))?;
    let response: Value = serde_json::from_str(&response)
        .map_err(|error| format!("Invalid Flowork compositor IPC response: {}", error))?;
    if response.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Flowork compositor IPC request failed.")
            .to_string());
    }
    Ok(response)
}

fn parse_compositor_window_response(response: Value) -> Result<Vec<RunningWindow>, String> {
    let windows = response
        .get("windows")
        .and_then(Value::as_array)
        .ok_or_else(|| "Flowork compositor window data must be an array.".to_string())?;
    parse_running_windows(&Value::Array(windows.clone()).to_string())
}

fn parse_running_windows(raw: &str) -> Result<Vec<RunningWindow>, String> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| format!("Invalid compositor window data: {}", error))?;
    let windows = value
        .as_array()
        .ok_or_else(|| "Compositor window data must be a JSON array.".to_string())?;

    Ok(windows
        .iter()
        .filter_map(|window| {
            let app_id = window.get("app_id")?.as_str()?.trim();
            if app_id.is_empty() {
                return None;
            }

            let title = window
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .unwrap_or(app_id);
            let id = window.get("id")?.as_u64()?.to_string();

            Some(RunningWindow {
                id,
                title: title.to_string(),
                focused: window
                    .get("is_focused")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_external_windows_and_omits_the_slint_desktop_surface() {
        let windows = parse_running_windows(
            r#"[
                {"id": 1, "title": "Flowork Desktop Preview", "app_id": null, "is_focused": false},
                {"id": 7, "title": "Editor", "app_id": "code", "is_focused": true},
                {"id": 8, "title": "", "app_id": "Alacritty", "is_focused": false}
            ]"#,
        )
        .unwrap();

        assert_eq!(
            windows,
            vec![
                RunningWindow {
                    id: "7".to_string(),
                    title: "Editor".to_string(),
                    focused: true,
                },
                RunningWindow {
                    id: "8".to_string(),
                    title: "Alacritty".to_string(),
                    focused: false,
                },
            ]
        );
    }

    #[test]
    fn rejects_invalid_window_data() {
        assert!(parse_running_windows("not json").is_err());
        assert!(parse_running_windows("{}").is_err());
    }

    #[test]
    fn refuses_non_numeric_window_ids() {
        assert!(validate_window_id("1; id").is_err());
        assert!(validate_window_id("12").is_ok());
    }

    #[test]
    fn limits_running_app_titles_to_ten_characters() {
        assert_eq!(display_title("Firefox"), "Firefox");
        assert_eq!(display_title("Visual Studio Code"), "Visual St…");
        assert_eq!(
            display_title("🔥🔥🔥🔥🔥🔥🔥🔥🔥🔥🔥"),
            "🔥🔥🔥🔥🔥🔥🔥🔥🔥…"
        );
    }

    #[test]
    fn parses_flowork_compositor_window_list() {
        let windows = parse_compositor_window_response(serde_json::json!({
            "ok": true,
            "windows": [{
                "id": 7,
                "title": "Editor",
                "app_id": "code",
                "is_focused": true
            }]
        }))
        .unwrap();

        assert_eq!(
            windows,
            vec![RunningWindow {
                id: "7".to_string(),
                title: "Editor".to_string(),
                focused: true,
            }]
        );
    }

    #[test]
    fn rejects_invalid_flowork_compositor_window_list() {
        assert!(parse_compositor_window_response(serde_json::json!({
            "ok": true,
            "windows": {}
        }))
        .is_err());
    }

    #[test]
    fn parses_x11_window_list_and_skips_desktop_surfaces() {
        let windows = parse_wmctrl_windows(
            concat!(
                "0x00400003 -1 978  flowork-clock.Clock  Clock HUD\n",
                "0x04600004  0 12135 com.microsoft.vscode.com.microsoft.VSCode Welcome - VS Code\n",
                "0x02e00003  0 23937 flowork-spatial-desktop.flowork-spatial-desktop Flowork\n",
                "0x00a00003 -1 985  xfce4-panel.Xfce4-panel xfce4-panel\n"
            ),
            Some(0x04600004),
        );

        assert_eq!(
            windows,
            vec![RunningWindow {
                id: (0x04600004u64).to_string(),
                title: "Welcome - VS Code".to_string(),
                focused: true,
            }]
        );
    }

    #[test]
    fn parses_active_x11_window_id() {
        assert_eq!(
            parse_active_window_id("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x4600004, 0x0")
                .unwrap(),
            Some(0x04600004)
        );
        assert_eq!(
            parse_active_window_id("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x0").unwrap(),
            None
        );
    }
}
