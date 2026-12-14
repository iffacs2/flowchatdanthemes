mod agent;
mod context_menu;
mod file_browser;
mod launcher;
mod system_status;
mod window_tracker;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use slint::{Color, Image, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::agent::{
    build_agent_profiles, build_tool_statuses, default_flow_presets, AgentController,
    AgentTurnRequest, MessageRole, RouterTab,
};
use crate::context_menu::{
    build_empty_area_context_menu, build_item_context_menu, build_open_with_submenu,
    build_tags_submenu, next_enabled_index, ContextMenuKind, MenuAction, MenuContextState,
};
use crate::file_browser::{
    apply_item_click, apply_right_click_selection, build_breadcrumbs, build_preview_info,
    clear_tags, compress_entries_tar_gz, config_dir, copy_path_to_clipboard, create_new_folder,
    create_symlink_for, default_places, duplicate_entries, extract_archive_here, home_directory,
    list_directory_filtered, load_favorites, load_tags, move_to_trash, open_terminal_in_dir,
    open_with_default_app, open_with_program, paste_entries, read_local_storage, rename_entry,
    run_safe_preview, summarize_tags, toggle_favorite, toggle_tag, ClipboardMode, ClipboardPayload,
    ConflictPolicy, FavoriteEntry, FsEntry, PasteOutcome, PendingDeleteState, PlaceEntry,
    SortField, StorageEntry, ToolCapabilities, ViewMode,
};
use crate::launcher::{
    filter_apps, launch_application, load_application_catalog, AppItem, LaunchOutcome,
};
use crate::system_status::{
    read_system_status, read_volume_status, set_system_volume, toggle_system_mute,
    HostStatusSnapshot,
};
use crate::window_tracker::{
    close_running_window, display_title, focus_running_window, list_running_windows, RunningWindow,
};

slint::include_modules!();

struct LauncherState {
    catalog: Vec<AppItem>,
    filtered: Vec<AppItem>,
    query: String,
    category: String,
}

struct FileManagerState {
    config_root: PathBuf,
    caps: ToolCapabilities,
    current_dir: PathBuf,
    entries: Vec<FsEntry>,
    selected_paths: Vec<PathBuf>,
    anchor_index: Option<usize>,
    folder_search: String,
    view_mode: ViewMode,
    sort_field: SortField,
    sort_asc: bool,
    show_hidden: bool,
    active_tag_filter: Option<String>,
    places: Vec<PlaceEntry>,
    storage: Vec<StorageEntry>,
    favorites: Vec<FavoriteEntry>,
    tag_map: BTreeMap<PathBuf, Vec<(String, String)>>,
    clipboard: Option<ClipboardPayload>,
    pending_delete: PendingDeleteState,
    pending_rename_target: Option<PathBuf>,
    context_menu: MenuContextState,
}

#[derive(Debug)]
enum AgentTurnEvent {
    SessionStarted {
        turn_id: String,
        session_id: String,
        engine_session_id: String,
    },
    Content {
        turn_id: String,
        session_id: String,
        full_text: String,
    },
    Presentation {
        turn_id: String,
        session_id: String,
        title: String,
        content: String,
    },
    ToolStarted {
        turn_id: String,
        session_id: String,
        tool_name: String,
    },
    ToolFinished {
        turn_id: String,
        session_id: String,
        tool_name: String,
        succeeded: bool,
    },
    Finished {
        turn_id: String,
        session_id: String,
        response: String,
    },
    Failed {
        turn_id: String,
        session_id: String,
        message: String,
    },
    VoiceFailed(String),
}

#[derive(Debug)]
enum MrFlowStreamEvent {
    SessionStarted(String),
    Content(String),
    ToolStarted(String),
    ToolFinished { name: String, succeeded: bool },
    Finished(Option<String>),
    Failed(String),
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PresentationContent {
    title: String,
    content: String,
}

fn parse_hex_color(hex: &str) -> Color {
    let trimmed = hex.trim_start_matches('#');
    if trimmed.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&trimmed[0..2], 16),
            u8::from_str_radix(&trimmed[2..4], 16),
            u8::from_str_radix(&trimmed[4..6], 16),
        ) {
            return Color::from_rgb_u8(r, g, b);
        }
    }
    Color::from_rgb_u8(76, 217, 235)
}

fn systemctl_verb(action: &str) -> Result<&'static str, &'static str> {
    match action {
        "restart" => Ok("reboot"),
        "shutdown" => Ok("poweroff"),
        _ => Err("Unsupported power action."),
    }
}

fn request_power_action(action: &str) -> Result<(), String> {
    let verb = systemctl_verb(action).map_err(str::to_string)?;
    let output = Command::new("systemctl")
        .arg(verb)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("Could not start systemctl: {}", err))?;

    if output.status.success() {
        return Ok(());
    }

    let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if detail.is_empty() {
        Err(format!("systemctl {} failed.", verb))
    } else {
        Err(format!("systemctl {} failed: {}", verb, detail))
    }
}

fn launch_network_settings() -> Result<(), String> {
    Command::new("nm-connection-editor")
        .stdin(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not launch network settings: {error}"))
}

fn launch_screenshot() -> Result<(), String> {
    let installed = Path::new("/opt/floworkos/bin/flowork-screenshot");
    let executable = if installed.is_file() {
        installed.to_path_buf()
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bin/flowork-screenshot")
    };

    Command::new(&executable)
        .stdin(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not launch screenshot tool: {error}"))
}

fn mrflow_event_text(value: Option<&serde_json::Value>) -> Option<String> {
    match value? {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Array(items) => {
            let text = items
                .iter()
                .filter_map(|item| mrflow_event_text(Some(item)))
                .collect::<Vec<_>>()
                .join("\n");
            (!text.is_empty()).then_some(text)
        }
        serde_json::Value::Object(fields) => ["text", "content", "summary", "result", "message"]
            .iter()
            .find_map(|key| {
                fields
                    .get(*key)
                    .and_then(|value| mrflow_event_text(Some(value)))
            }),
        _ => None,
    }
}

fn extract_presentations(text: &str) -> (String, Vec<PresentationContent>) {
    const OPEN_TAG: &str = "<present";
    const CLOSE_TAG: &str = "</present>";

    let lower = text.to_ascii_lowercase();
    let mut visible = String::with_capacity(text.len());
    let mut presentations = Vec::new();
    let mut cursor = 0;

    while let Some(relative_start) = lower[cursor..].find(OPEN_TAG) {
        let start = cursor + relative_start;
        let tag_end = start + OPEN_TAG.len();
        let tag_end_char = text[tag_end..].chars().next();
        if !tag_end_char
            .is_some_and(|character| character.is_ascii_whitespace() || character == '>')
        {
            visible.push_str(&text[cursor..tag_end]);
            cursor = tag_end;
            continue;
        }

        let Some(relative_open_end) = text[tag_end..].find('>') else {
            visible.push_str(&text[cursor..start]);
            return (visible.trim().to_string(), presentations);
        };
        let open_end = tag_end + relative_open_end;
        let Some(relative_close) = lower[open_end + 1..].find(CLOSE_TAG) else {
            visible.push_str(&text[cursor..start]);
            return (visible.trim().to_string(), presentations);
        };
        let close_start = open_end + 1 + relative_close;
        visible.push_str(&text[cursor..start]);
        let title = parse_presentation_title(&text[start..=open_end]);
        let content = text[open_end + 1..close_start].trim().to_string();
        if !content.is_empty() {
            presentations.push(PresentationContent { title, content });
        }
        cursor = close_start + CLOSE_TAG.len();
    }

    visible.push_str(&text[cursor..]);
    (visible.trim().to_string(), presentations)
}

fn parse_presentation_title(open_tag: &str) -> String {
    let lower = open_tag.to_ascii_lowercase();
    let Some(mut cursor) = lower.find("title") else {
        return "Mr. Flow Presentation".to_string();
    };
    cursor += "title".len();
    let bytes = open_tag.as_bytes();
    while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'=') {
        return "Mr. Flow Presentation".to_string();
    }
    cursor += 1;
    while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    let Some(&quote) = bytes.get(cursor) else {
        return "Mr. Flow Presentation".to_string();
    };
    if quote != b'"' && quote != b'\'' {
        return "Mr. Flow Presentation".to_string();
    }
    cursor += 1;
    let Some(relative_end) = open_tag[cursor..].find(quote as char) else {
        return "Mr. Flow Presentation".to_string();
    };
    let title = open_tag[cursor..cursor + relative_end].trim();
    if title.is_empty() {
        "Mr. Flow Presentation".to_string()
    } else {
        title.chars().take(100).collect()
    }
}

fn parse_mrflow_stream_event(line: &str) -> MrFlowStreamEvent {
    let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
        return MrFlowStreamEvent::Ignore;
    };
    match event.get("type").and_then(serde_json::Value::as_str) {
        Some("init") => event
            .get("session_id")
            .and_then(serde_json::Value::as_str)
            .map(|session_id| MrFlowStreamEvent::SessionStarted(session_id.to_string()))
            .unwrap_or(MrFlowStreamEvent::Ignore),
        Some("content" | "message") => event
            .get("content")
            .or_else(|| event.get("text"))
            .and_then(|value| mrflow_event_text(Some(value)))
            .filter(|text| !text.is_empty())
            .map(MrFlowStreamEvent::Content)
            .unwrap_or(MrFlowStreamEvent::Ignore),
        Some("tool_use") => MrFlowStreamEvent::ToolStarted(stream_tool_name(&event)),
        Some("tool_result") => MrFlowStreamEvent::ToolFinished {
            name: stream_tool_name(&event),
            succeeded: event
                .get("is_error")
                .and_then(serde_json::Value::as_bool)
                .map(|is_error| !is_error)
                .or_else(|| {
                    event
                        .get("status")
                        .and_then(serde_json::Value::as_str)
                        .map(|status| {
                            !matches!(
                                status.to_ascii_lowercase().as_str(),
                                "error" | "failed" | "failure"
                            )
                        })
                })
                .unwrap_or(true),
        },
        Some("result" | "done") => {
            MrFlowStreamEvent::Finished(["result", "summary", "text"].iter().find_map(|key| {
                event
                    .get(*key)
                    .and_then(|value| mrflow_event_text(Some(value)))
            }))
        }
        Some("error") => MrFlowStreamEvent::Failed(
            event
                .get("message")
                .or_else(|| event.get("error"))
                .and_then(|value| mrflow_event_text(Some(value)))
                .unwrap_or_else(|| "Mr. Flow reported an unspecified error.".to_string()),
        ),
        _ => MrFlowStreamEvent::Ignore,
    }
}

fn stream_tool_name(event: &serde_json::Value) -> String {
    let name = ["tool_name", "name", "tool"]
        .iter()
        .find_map(|key| event.get(*key).and_then(serde_json::Value::as_str))
        .unwrap_or("tool");
    let normalized = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == ' ' || character == '-' {
                character
            } else if character == '_' {
                ' '
            } else {
                '\0'
            }
        })
        .filter(|character| *character != '\0')
        .take(48)
        .collect::<String>();
    let normalized = normalized.trim();
    if normalized.is_empty() {
        "tool".to_string()
    } else {
        normalized.to_string()
    }
}

fn configure_mrflow_environment(command: &mut Command) -> Result<(), String> {
    command
        .env("TERM", "xterm-256color")
        .env("HOME", home_directory());
    let mut configured_keys = BTreeSet::new();
    let config_path = Path::new("/opt/floworkos/system/mrflow.env");
    match fs::read_to_string(config_path) {
        Ok(contents) => {
            for line in contents.lines().map(str::trim) {
                let Some(export) = line.strip_prefix("export ") else {
                    continue;
                };
                let Some((key, raw_value)) = export.split_once('=') else {
                    continue;
                };
                let key = key.trim();
                if key.is_empty()
                    || !key
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    continue;
                }
                let value = raw_value
                    .trim()
                    .trim_matches(|character| character == '"' || character == '\'');
                command.env(key, value);
                configured_keys.insert(key.to_string());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "Could not read Mr. Flow environment config {}: {error}",
                config_path.display()
            ));
        }
    }
    for (key, value) in [
        ("FLOWORK_CONNECTOR_URL", "http://127.0.0.1:9099"),
        ("GOOGLE_GEMINI_BASE_URL", "http://127.0.0.1:9099"),
        ("FLOWORK_API_KEY", "flowork-sovereign-token"),
        ("GEMINI_API_KEY", "flowork-sovereign-token"),
    ] {
        if !configured_keys.contains(key) && std::env::var_os(key).is_none() {
            command.env(key, value);
        }
    }
    Ok(())
}

fn run_mrflow_turn(request: AgentTurnRequest, voice_enabled: bool, events: Sender<AgentTurnEvent>) {
    let mut prompt = request.prompt.clone();
    if let Some(path) = request.attachment_path.as_ref() {
        let path_text = path.display();
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(
            extension.as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"
        ) {
            prompt = format!(
                "[User Attached Screenshot: {}]\n\
                 Inspect the attached image at the absolute path \"{}\" using the available image/file viewing tool before answering.\n\n\
                 User instruction:\n{}",
                path.file_name()
                    .map(|name| name.to_string_lossy())
                    .unwrap_or_default(),
                path_text,
                prompt
            );
        } else {
            prompt = format!(
                "[User Attached File: {}]\n\
                 Inspect the attached file at the absolute path \"{}\" if relevant.\n\n\
                 User instruction:\n{}",
                path.file_name()
                    .map(|name| name.to_string_lossy())
                    .unwrap_or_default(),
                path_text,
                prompt
            );
        }
    }
    if voice_enabled {
        prompt.push_str(
            "\n\n[VOICE OUTPUT ENABLED: Give your complete answer as normal visible text so it remains available as subtitles. The desktop will speak your completed answer aloud. Do not use speech-recognition or microphone input.]",
        );
    }

    let mut command = Command::new("/usr/local/bin/mrflow");
    command
        .arg("-p")
        .arg(prompt)
        .args(["-o", "stream-json"])
        .current_dir(&request.workspace_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(engine_session_id) = request.engine_session_id.as_deref() {
        command.args(["--resume", engine_session_id]);
    }
    command
        .arg("--include-directories")
        .arg(&request.workspace_dir);
    if let Some(parent) = request
        .attachment_path
        .as_ref()
        .and_then(|path| path.parent())
    {
        command.arg("--include-directories").arg(parent);
    }
    for path in [
        home_directory().join("Pictures/Screenshots"),
        PathBuf::from("/opt/floworkos/screenshots"),
        PathBuf::from("/opt/floworkos/documents/artifacts"),
        PathBuf::from("/tmp"),
    ] {
        if path.is_dir() {
            command.arg("--include-directories").arg(path);
        }
    }
    if let Err(message) = configure_mrflow_environment(&mut command) {
        let _ = events.send(AgentTurnEvent::Failed {
            turn_id: request.id,
            session_id: request.session_id,
            message,
        });
        return;
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = events.send(AgentTurnEvent::Failed {
                turn_id: request.id,
                session_id: request.session_id,
                message: format!("Could not start Mr. Flow: {error}"),
            });
            return;
        }
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = events.send(AgentTurnEvent::Failed {
            turn_id: request.id,
            session_id: request.session_id,
            message: "Mr. Flow did not provide a response stream.".to_string(),
        });
        return;
    };
    let Some(stderr) = child.stderr.take() else {
        let _ = events.send(AgentTurnEvent::Failed {
            turn_id: request.id,
            session_id: request.session_id,
            message: "Could not read Mr. Flow error output.".to_string(),
        });
        return;
    };

    let stderr_reader = thread::spawn(move || {
        let mut output = String::new();
        BufReader::new(stderr)
            .read_to_string(&mut output)
            .map(|_| output)
    });
    let mut full_text = String::new();
    let mut emitted_presentations = 0;
    let mut failure = None;
    let mut completed = false;
    for line in BufReader::new(stdout).lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                failure = Some(format!("Could not read Mr. Flow response: {error}"));
                break;
            }
        };
        match parse_mrflow_stream_event(&line) {
            MrFlowStreamEvent::SessionStarted(engine_session_id) => {
                let _ = events.send(AgentTurnEvent::SessionStarted {
                    turn_id: request.id.clone(),
                    session_id: request.session_id.clone(),
                    engine_session_id,
                });
            }
            MrFlowStreamEvent::Content(text) => {
                full_text.push_str(&text);
                let (visible_text, presentations) = extract_presentations(&full_text);
                let _ = events.send(AgentTurnEvent::Content {
                    turn_id: request.id.clone(),
                    session_id: request.session_id.clone(),
                    full_text: visible_text,
                });
                for presentation in presentations.iter().skip(emitted_presentations) {
                    let _ = events.send(AgentTurnEvent::Presentation {
                        turn_id: request.id.clone(),
                        session_id: request.session_id.clone(),
                        title: presentation.title.clone(),
                        content: presentation.content.clone(),
                    });
                }
                emitted_presentations = presentations.len();
            }
            MrFlowStreamEvent::ToolStarted(tool_name) => {
                let _ = events.send(AgentTurnEvent::ToolStarted {
                    turn_id: request.id.clone(),
                    session_id: request.session_id.clone(),
                    tool_name,
                });
            }
            MrFlowStreamEvent::ToolFinished { name, succeeded } => {
                let _ = events.send(AgentTurnEvent::ToolFinished {
                    turn_id: request.id.clone(),
                    session_id: request.session_id.clone(),
                    tool_name: name,
                    succeeded,
                });
            }
            MrFlowStreamEvent::Finished(result) => {
                if full_text.is_empty() {
                    if let Some(result) = result.filter(|result| !result.is_empty()) {
                        full_text = result;
                    }
                }
                let (visible_text, presentations) = extract_presentations(&full_text);
                let _ = events.send(AgentTurnEvent::Content {
                    turn_id: request.id.clone(),
                    session_id: request.session_id.clone(),
                    full_text: visible_text,
                });
                for presentation in presentations.iter().skip(emitted_presentations) {
                    let _ = events.send(AgentTurnEvent::Presentation {
                        turn_id: request.id.clone(),
                        session_id: request.session_id.clone(),
                        title: presentation.title.clone(),
                        content: presentation.content.clone(),
                    });
                }
                completed = true;
                break;
            }
            MrFlowStreamEvent::Failed(message) => {
                failure = Some(message);
                break;
            }
            MrFlowStreamEvent::Ignore => {}
        }
    }

    let status = match child.wait() {
        Ok(status) => status,
        Err(error) => {
            let _ = events.send(AgentTurnEvent::Failed {
                turn_id: request.id,
                session_id: request.session_id,
                message: format!("Could not finish Mr. Flow process: {error}"),
            });
            return;
        }
    };
    let stderr = stderr_reader
        .join()
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    if let Some(message) = failure {
        let detail = stderr.trim();
        let message = if detail.is_empty() {
            message
        } else {
            format!("{message}\n{detail}")
        };
        let _ = events.send(AgentTurnEvent::Failed {
            turn_id: request.id,
            session_id: request.session_id,
            message,
        });
    } else if !status.success() {
        let detail = stderr.trim();
        let message = if detail.is_empty() {
            format!("Mr. Flow exited with {status}.")
        } else {
            format!("Mr. Flow failed: {detail}")
        };
        let _ = events.send(AgentTurnEvent::Failed {
            turn_id: request.id,
            session_id: request.session_id,
            message,
        });
    } else if !completed || full_text.trim().is_empty() {
        let detail = stderr.trim();
        let message = if detail.is_empty() {
            "Mr. Flow completed without returning an answer.".to_string()
        } else {
            format!("Mr. Flow returned no answer: {detail}")
        };
        let _ = events.send(AgentTurnEvent::Failed {
            turn_id: request.id,
            session_id: request.session_id,
            message,
        });
    } else {
        let (response, _) = extract_presentations(&full_text);
        let _ = events.send(AgentTurnEvent::Finished {
            turn_id: request.id,
            session_id: request.session_id,
            response,
        });
    }
}

fn start_agent_turn(
    agent: &mut AgentController,
    prompt: &str,
    workspace_dir: &Path,
    voice_enabled: bool,
    events: Sender<AgentTurnEvent>,
) -> Result<(), String> {
    let request = agent.begin_prompt(prompt, workspace_dir)?;
    let turn_id = request.id.clone();
    let session_id = request.session_id.clone();
    if let Err(error) = thread::Builder::new()
        .name("mrflow-agent-turn".to_string())
        .spawn(move || run_mrflow_turn(request, voice_enabled, events))
    {
        let message = format!("Could not start Mr. Flow worker: {error}");
        agent.fail_turn(&turn_id, &session_id, message.clone());
        return Err(message);
    }
    Ok(())
}

fn capture_agent_screenshot() -> Result<PathBuf, String> {
    let installed = Path::new("/opt/floworkos/bin/flowork-screenshot");
    let executable = if installed.is_file() {
        installed.to_path_buf()
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bin/flowork-screenshot")
    };
    if !executable.is_file() {
        return Err(format!(
            "Screenshot tool is missing: {}",
            executable.display()
        ));
    }

    let screenshots_dir = home_directory().join("Pictures/Screenshots");
    fs::create_dir_all(&screenshots_dir)
        .map_err(|error| format!("Could not create screenshot directory: {error}"))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("System clock is before Unix epoch: {error}"))?
        .as_millis();
    let output_path = screenshots_dir.join(format!("MrFlow-{stamp}.png"));

    let output = Command::new(executable)
        .args(["--fullscreen", "--file"])
        .arg(&output_path)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("Could not capture screenshot: {error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if detail.is_empty() {
            format!("Screenshot tool exited with {}.", output.status)
        } else {
            format!("Screenshot capture failed: {detail}")
        });
    }
    if !output_path.is_file() {
        return Err(format!(
            "Screenshot tool completed without creating {}.",
            output_path.display()
        ));
    }
    Ok(output_path)
}

fn voice_mode_flag_path() -> Result<PathBuf, String> {
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return Ok(PathBuf::from(runtime_dir).join("flowork-voice-mode.enabled"));
    }

    let output = Command::new("id")
        .arg("-u")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("Could not determine the current user ID: {error}"))?;
    if !output.status.success() {
        return Err("Could not determine the current user ID.".to_string());
    }
    let uid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if uid.is_empty() || !uid.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("The current user ID is not a valid number.".to_string());
    }
    Ok(PathBuf::from("/run/user")
        .join(uid)
        .join("flowork-voice-mode.enabled"))
}

fn set_voice_mode_enabled(enabled: bool) -> Result<(), String> {
    let flag_path = voice_mode_flag_path()?;
    if enabled {
        let parent = flag_path
            .parent()
            .ok_or_else(|| "Voice mode flag has no parent directory.".to_string())?;
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not prepare voice mode flag: {error}"))?;
        fs::write(&flag_path, b"enabled\n")
            .map_err(|error| format!("Could not enable voice output: {error}"))?;
    } else {
        match fs::remove_file(&flag_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Could not disable voice output: {error}")),
        }
    }
    Ok(())
}

fn speak_agent_reply(response: &str) -> Result<(), String> {
    if !voice_mode_flag_path()?.is_file() {
        return Ok(());
    }
    let text = response.trim();
    if text.is_empty() {
        return Ok(());
    }

    let payload = serde_json::json!({ "text": text, "reset": true }).to_string();
    let mut child = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--max-time",
            "8",
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
            "http://127.0.0.1:8998/stream/push",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not start voice output request: {error}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Could not send text to voice output.".to_string())?;
    stdin
        .write_all(payload.as_bytes())
        .map_err(|error| format!("Could not send text to voice output: {error}"))?;
    drop(stdin);

    let output = child
        .wait_with_output()
        .map_err(|error| format!("Could not receive voice output response: {error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if detail.is_empty() {
            format!("Voice output request exited with {}.", output.status)
        } else {
            format!("Voice output failed: {detail}")
        });
    }
    Ok(())
}

fn choose_workflow_input(title: &str, file_filter: &str) -> Result<Option<PathBuf>, String> {
    let output = Command::new("zenity")
        .args([
            "--file-selection",
            &format!("--title={title}"),
            &format!("--file-filter={file_filter}"),
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("Could not open the file picker: {error}"))?;

    if output.status.success() {
        let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if selected.is_empty() {
            return Err("The file picker returned an empty path.".to_string());
        }
        return Ok(Some(PathBuf::from(selected)));
    }

    if output.status.code() == Some(1) {
        return Ok(None);
    }

    let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if detail.is_empty() {
        Err(format!("The file picker exited with {}.", output.status))
    } else {
        Err(format!("The file picker failed: {detail}"))
    }
}

fn build_spatial_workflow_command(
    workflow_id: i32,
    input: Option<&Path>,
) -> Result<Command, String> {
    let mut command = match workflow_id {
        1 => Command::new("/opt/floworkos/bin/flowork-vocal-master"),
        2 | 5 => Command::new("/opt/floworkos/bin/flowork-transformer"),
        3 => Command::new("/opt/floworkos/bin/flowork-suno-59s"),
        4 => Command::new("/usr/bin/python3"),
        6 => Command::new("/opt/floworkos/bin/flowork-suno-cover"),
        7 => {
            let installed_studio = Path::new("/opt/floworkos/bin/flowork-render-4k-studio");
            if installed_studio.is_file() {
                Command::new(installed_studio)
            } else {
                let source_studio = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../bin/flowork-render-4k-studio");
                if !source_studio.is_file() {
                    return Err("The Flowork 4K Render Studio launcher is not installed.".into());
                }
                let mut command = Command::new("/usr/bin/python3");
                command.arg(source_studio);
                command
            }
        }
        8 => Command::new("/opt/floworkos/bin/flowork-track-split"),
        _ => return Err(format!("Unknown desktop workflow menu: {workflow_id}.")),
    };

    match workflow_id {
        1 | 3 => {
            let input = input.ok_or_else(|| "Choose an audio file first.".to_string())?;
            command.arg(input);
        }
        2 => {
            let input = input.ok_or_else(|| "Choose an audio file first.".to_string())?;
            command.arg("split-stem").arg(input);
        }
        4 => {
            command.arg("/opt/floworkos/engine/title_generator/title_generator.py");
        }
        5 => {
            let input = input.ok_or_else(|| "Choose an image file first.".to_string())?;
            command.arg("remove-bg").arg(input);
        }
        6 | 7 | 8 => {}
        _ => return Err(format!("Unknown desktop workflow menu: {workflow_id}.")),
    }

    command.stdin(Stdio::null());
    Ok(command)
}

fn run_spatial_workflow(workflow_id: i32) {
    let file_input = match workflow_id {
        1 => Some((
            "Choose audio for Vocal Master",
            "Audio files | *.wav *.mp3 *.flac *.ogg *.m4a *.aac *.opus",
        )),
        2 => Some((
            "Choose audio for Stem Split",
            "Audio files | *.wav *.mp3 *.flac *.ogg *.m4a *.aac *.opus",
        )),
        3 => Some((
            "Choose audio for Suno 59s",
            "Audio files | *.wav *.mp3 *.flac *.ogg *.m4a *.aac *.opus",
        )),
        5 => Some((
            "Choose image for Background Remove",
            "Image files | *.png *.jpg *.jpeg *.webp *.bmp *.tif *.tiff",
        )),
        _ => None,
    };
    let label = match workflow_id {
        1 => "Vocal Master",
        2 => "Stem Split",
        3 => "Suno 59s",
        4 => "Title Generator",
        5 => "Background Remove",
        6 => "Suno Cover",
        7 => "4K Render",
        8 => "Track Split",
        _ => "Desktop workflow",
    };

    std::thread::spawn(move || {
        let input = match file_input {
            Some((title, filter)) => match choose_workflow_input(title, filter) {
                Ok(Some(input)) => Some(input),
                Ok(None) => return,
                Err(error) => {
                    show_workflow_error(label, error);
                    return;
                }
            },
            None => None,
        };

        let mut command = match build_spatial_workflow_command(workflow_id, input.as_deref()) {
            Ok(command) => command,
            Err(error) => {
                show_workflow_error(label, error);
                return;
            }
        };

        match command.status() {
            Ok(status) if status.success() => {}
            Ok(status) => {
                show_workflow_error(label, format!("The workflow exited with status {status}."))
            }
            Err(error) => show_workflow_error(label, format!("Could not launch workflow: {error}")),
        }
    });
}

fn show_workflow_error(label: &str, message: String) {
    match Command::new("zenity")
        .arg("--error")
        .arg(format!("--title=Flowork {label}"))
        .arg(format!("--text={message}"))
        .stdin(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("[Flowork workflow] {label}: {message} (dialog exited with {status})")
        }
        Err(error) => {
            eprintln!("[Flowork workflow] {label}: {message} (could not show dialog: {error})")
        }
    }
}

fn to_slint_running_apps(windows: &[RunningWindow]) -> ModelRc<RunningAppEntry> {
    let entries = windows
        .iter()
        .map(|window| RunningAppEntry {
            window_id: SharedString::from(window.id.as_str()),
            title: SharedString::from(display_title(&window.title)),
            focused: window.focused,
        })
        .collect::<Vec<_>>();
    ModelRc::new(VecModel::from(entries))
}

fn sync_running_apps(ui: &MainWindow, header: &HeaderWindow) {
    match list_running_windows() {
        Ok(windows) => {
            let running_apps = to_slint_running_apps(&windows);
            ui.set_running_apps(running_apps.clone());
            header.set_running_apps(running_apps);
        }
        Err(error) => eprintln!("[Flowork window tracker] {}", error),
    }
}

fn to_slint_app_model(items: &[AppItem]) -> ModelRc<AppEntry> {
    let entries: Vec<AppEntry> = items
        .iter()
        .map(|app| AppEntry {
            id: SharedString::from(app.id.as_str()),
            name: SharedString::from(app.name.as_str()),
            category: SharedString::from(app.category.as_str()),
            description: SharedString::from(app.description.as_str()),
            exec_display: SharedString::from(app.program.as_str()),
            is_internal_file_browser: app.is_internal_file_browser,
        })
        .collect();
    ModelRc::new(VecModel::from(entries))
}

fn to_slint_menu_model(items: &[MenuAction]) -> ModelRc<ContextMenuEntry> {
    let entries: Vec<ContextMenuEntry> = items
        .iter()
        .map(|item| ContextMenuEntry {
            id: SharedString::from(item.id.as_str()),
            label: SharedString::from(item.label.as_str()),
            shortcut: SharedString::from(item.shortcut.as_str()),
            enabled: item.enabled,
            danger: item.danger,
            separator_after: item.separator_after,
            checked: item.checked,
            reason: SharedString::from(item.reason.as_str()),
            has_submenu: item.has_submenu,
        })
        .collect();
    ModelRc::new(VecModel::from(entries))
}

fn to_slint_file_entry(idx: usize, entry: &FsEntry, selected: bool) -> FileEntry {
    FileEntry {
        index: idx as i32,
        name: SharedString::from(entry.name.as_str()),
        full_path: SharedString::from(entry.full_path.to_string_lossy().as_ref()),
        is_dir: entry.is_dir,
        is_symlink: entry.is_symlink,
        size_display: SharedString::from(entry.size_display.as_str()),
        type_label: SharedString::from(entry.type_label.as_str()),
        icon_kind: SharedString::from(entry.icon_kind.as_str()),
        spatial_group: SharedString::from(entry.spatial_group.as_str()),
        modified_display: SharedString::from(entry.modified_display.as_str()),
        selected,
    }
}

fn apply_system_status(ui: &MainWindow, snap: HostStatusSnapshot) {
    ui.set_system_status(SystemStatusData {
        clock_text: SharedString::from(snap.clock_text),
        wifi_label: SharedString::from(snap.wifi_label),
        wifi_connected: snap.wifi_connected,
        wifi_is_placeholder: snap.wifi_is_placeholder,
        volume_percent: snap.volume_percent,
        volume_label: SharedString::from(snap.volume_label),
        volume_muted: snap.volume_muted,
        volume_is_placeholder: snap.volume_is_placeholder,
        volume_control_error: SharedString::default(),
        battery_percent: snap.battery_percent,
        battery_label: SharedString::from(snap.battery_label),
        battery_is_placeholder: snap.battery_is_placeholder,
    });
}

fn sync_header_status(ui: &MainWindow, header: &HeaderWindow) {
    let status = ui.get_system_status();
    header.set_wifi_enabled(status.wifi_connected);
    header.set_wifi_label(status.wifi_label);
    header.set_wifi_is_placeholder(status.wifi_is_placeholder);
    header.set_audio_muted(status.volume_muted);
    header.set_volume_percent(status.volume_percent);
    header.set_volume_label(status.volume_label);
    header.set_volume_is_placeholder(status.volume_is_placeholder);
    header.set_volume_control_error(status.volume_control_error);
}

fn update_header_menu_region(open: bool) {
    let value = if open { "true" } else { "false" };
    match Command::new("xprop")
        .args([
            "-root",
            "-f",
            "_FLOWORK_HEADER_MENU_OPEN",
            "8s",
            "-set",
            "_FLOWORK_HEADER_MENU_OPEN",
            value,
        ])
        .output()
    {
        Ok(output) if output.status.success() => {}
        Ok(output) => eprintln!(
            "[Flowork header] Could not update menu input region: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        Err(error) => eprintln!("[Flowork header] Could not run xprop: {}", error),
    }
}

fn refresh_system_status_async(
    ui_weak: slint::Weak<MainWindow>,
    header_weak: slint::Weak<HeaderWindow>,
    refreshing: Arc<AtomicBool>,
) {
    if refreshing
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    std::thread::spawn(move || {
        let snapshot = read_system_status();
        let refreshing_on_ui_thread = Arc::clone(&refreshing);
        if slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                apply_system_status(&ui, snapshot);
                if let Some(header) = header_weak.upgrade() {
                    sync_header_status(&ui, &header);
                }
            }
            refreshing_on_ui_thread.store(false, Ordering::Release);
        })
        .is_err()
        {
            refreshing.store(false, Ordering::Release);
        }
    });
}

fn sync_volume_status(ui: &MainWindow, header: &HeaderWindow) {
    let volume = read_volume_status();
    let mut status = ui.get_system_status();
    status.volume_percent = volume.percent;
    status.volume_label = SharedString::from(volume.label);
    status.volume_muted = volume.muted;
    status.volume_is_placeholder = volume.is_placeholder;
    status.volume_control_error = SharedString::default();
    ui.set_system_status(status);
    sync_header_status(ui, header);
}

fn set_volume_control_error(ui: &MainWindow, header: &HeaderWindow, error: String) {
    let mut status = ui.get_system_status();
    status.volume_control_error = SharedString::from(error);
    ui.set_system_status(status);
    sync_header_status(ui, header);
}

fn sync_launcher_ui(ui: &MainWindow, state: &mut LauncherState) {
    state.filtered = filter_apps(&state.catalog, &state.query, &state.category);
    ui.set_filtered_apps(to_slint_app_model(&state.filtered));
    ui.set_selected_app_index(0);
}

fn sync_context_menu_ui(ui: &MainWindow, state: &FileManagerState) {
    ui.set_context_menu_open(state.context_menu.open);
    ui.set_context_menu_items(to_slint_menu_model(&state.context_menu.items));
    ui.set_context_menu_active_index(state.context_menu.active_index as i32);
    ui.set_context_submenu_open(state.context_menu.submenu_open);
    ui.set_context_submenu_title(SharedString::from(
        state.context_menu.submenu_title.as_str(),
    ));
    ui.set_context_submenu_items(to_slint_menu_model(&state.context_menu.submenu_items));
}

fn sync_agent_ui(ui: &MainWindow, agent: &AgentController, fm: &FileManagerState) {
    ui.set_agent_chat_open(agent.chat_open);
    ui.set_agent_router_tab(SharedString::from(agent.router_tab.as_str()));
    ui.set_agent_active_session_title(SharedString::from(agent.active_session_title()));

    let workspace_label = fm
        .current_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| fm.current_dir.display().to_string());
    ui.set_agent_workspace_label(SharedString::from(workspace_label));
    ui.set_agent_has_attachment(agent.attached_path.is_some());
    ui.set_agent_attached_label(SharedString::from(agent.attached_label()));
    ui.set_agent_notice_message(SharedString::from(agent.notice_message.as_str()));

    let sessions: Vec<AgentSessionItem> = agent
        .filtered_sessions()
        .into_iter()
        .map(|s| AgentSessionItem {
            id: SharedString::from(s.id.as_str()),
            title: SharedString::from(s.title.as_str()),
            updated_display: SharedString::from(s.updated_display.as_str()),
            active: s.id == agent.active_session_id,
        })
        .collect();
    ui.set_agent_sessions(ModelRc::new(VecModel::from(sessions)));

    let messages: Vec<AgentMessageItem> = agent
        .active_session()
        .map(|s| {
            s.messages
                .iter()
                .map(|m| AgentMessageItem {
                    id: SharedString::from(m.id.as_str()),
                    is_user: m.role == MessageRole::User,
                    body: SharedString::from(m.body.as_str()),
                    checklist_text: SharedString::from(m.checklist_text.as_str()),
                    activity_text: SharedString::from(m.activity_text.as_str()),
                    code_lang: SharedString::from(m.code_lang.as_str()),
                    code_snippet: SharedString::from(m.code_snippet.as_str()),
                    attachment_label: SharedString::from(m.attachment_label.as_str()),
                    timestamp_display: SharedString::from(m.timestamp_display.as_str()),
                })
                .collect()
        })
        .unwrap_or_default();
    ui.set_agent_messages(ModelRc::new(VecModel::from(messages)));

    let flows: Vec<AgentFlowEntry> = default_flow_presets()
        .into_iter()
        .map(|f| AgentFlowEntry {
            id: SharedString::from(f.id),
            title: SharedString::from(f.title),
            description: SharedString::from(f.description),
            prompt: SharedString::from(f.prompt),
        })
        .collect();
    ui.set_agent_flows(ModelRc::new(VecModel::from(flows)));

    let profiles: Vec<AgentProfileEntry> = build_agent_profiles(&fm.current_dir)
        .into_iter()
        .map(|p| AgentProfileEntry {
            id: SharedString::from(p.id),
            name: SharedString::from(p.name),
            status: SharedString::from(p.status),
            detail: SharedString::from(p.detail),
            active: p.active,
            available: p.available,
        })
        .collect();
    ui.set_agent_profiles(ModelRc::new(VecModel::from(profiles)));

    let tools: Vec<AgentToolEntry> = build_tool_statuses(&fm.caps)
        .into_iter()
        .map(|t| AgentToolEntry {
            name: SharedString::from(t.name),
            status: SharedString::from(t.status),
            available: t.available,
        })
        .collect();
    ui.set_agent_tool_statuses(ModelRc::new(VecModel::from(tools)));
}

fn copy_text_to_system_clipboard(text: &str, caps: &ToolCapabilities) -> String {
    if let Some(tool) = &caps.system_clipboard_tool {
        let mut cmd = Command::new(tool);
        if tool == "xclip" {
            cmd.args(["-selection", "clipboard"]);
        } else if tool == "xsel" {
            cmd.args(["--clipboard", "--input"]);
        }
        if let Ok(mut child) = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(text.as_bytes());
            }
            if child.wait().map(|s| s.success()).unwrap_or(false) {
                return format!("Copied code snippet to system clipboard ({})", tool);
            }
        }
    }
    "Clipboard tool (wl-copy/xclip/xsel) not found in PATH — snippet not copied to system clipboard."
        .to_string()
}

fn sync_sidebar_ui(ui: &MainWindow, state: &FileManagerState) {
    let place_items: Vec<PlaceItem> = state
        .places
        .iter()
        .map(|p| PlaceItem {
            id: SharedString::from(p.id.as_str()),
            label: SharedString::from(p.label.as_str()),
            path: SharedString::from(p.path.to_string_lossy().as_ref()),
            exists: p.exists,
            icon_kind: SharedString::from(p.icon_kind.as_str()),
        })
        .collect();
    ui.set_places(ModelRc::new(VecModel::from(place_items)));

    let storage_items: Vec<StorageItem> = state
        .storage
        .iter()
        .map(|v| StorageItem {
            name: SharedString::from(v.name.as_str()),
            mount_point: SharedString::from(v.mount_point.to_string_lossy().as_ref()),
            usage_display: SharedString::from(v.usage_display.as_str()),
            used_ratio: v.used_ratio,
        })
        .collect();
    ui.set_storage_volumes(ModelRc::new(VecModel::from(storage_items)));

    let fav_items: Vec<FavoriteItem> = state
        .favorites
        .iter()
        .map(|f| FavoriteItem {
            label: SharedString::from(f.label.as_str()),
            path: SharedString::from(f.path.to_string_lossy().as_ref()),
            exists: f.exists,
        })
        .collect();
    ui.set_favorites(ModelRc::new(VecModel::from(fav_items)));

    let tag_summaries = summarize_tags(&state.tag_map);
    let tag_items: Vec<TagItem> = tag_summaries
        .iter()
        .map(|t| TagItem {
            name: SharedString::from(t.name.as_str()),
            dot_color: parse_hex_color(&t.color_hex),
            count: t.count as i32,
            active: state
                .active_tag_filter
                .as_deref()
                .map(|a| a.eq_ignore_ascii_case(&t.name))
                .unwrap_or(false),
        })
        .collect();
    ui.set_tags(ModelRc::new(VecModel::from(tag_items)));
}

fn sync_selection_and_preview_ui(ui: &MainWindow, state: &FileManagerState) {
    let mut all_models = Vec::with_capacity(state.entries.len());
    let mut dir_models = Vec::new();
    let mut file_models = Vec::new();

    for (idx, entry) in state.entries.iter().enumerate() {
        let is_selected = state.selected_paths.contains(&entry.full_path);
        let slint_entry = to_slint_file_entry(idx, entry, is_selected);
        if entry.is_dir {
            dir_models.push(slint_entry.clone());
        } else {
            file_models.push(slint_entry.clone());
        }
        all_models.push(slint_entry);
    }

    ui.set_all_file_entries(ModelRc::new(VecModel::from(all_models)));
    ui.set_dir_file_entries(ModelRc::new(VecModel::from(dir_models)));
    ui.set_regular_file_entries(ModelRc::new(VecModel::from(file_models)));
    ui.set_selected_file_count(state.selected_paths.len() as i32);

    let preview = build_preview_info(
        &state.current_dir,
        &state.entries,
        &state.selected_paths,
        &state.tag_map,
        &state.caps,
    );

    let (has_image, preview_image) = match &preview.image_path {
        Some(path) => match Image::load_from_path(path) {
            Ok(img) => (true, img),
            Err(_) => (false, Image::default()),
        },
        None => (false, Image::default()),
    };

    ui.set_file_preview(PreviewData {
        title: SharedString::from(preview.title),
        type_label: SharedString::from(preview.type_label),
        size_display: SharedString::from(preview.size_display),
        modified_display: SharedString::from(preview.modified_display),
        path_display: SharedString::from(preview.path_display),
        symlink_display: SharedString::from(preview.symlink_display),
        tags_display: SharedString::from(preview.tags_display),
        preview_kind: SharedString::from(preview.preview_kind),
        text_snippet: SharedString::from(preview.text_snippet),
        has_image,
        preview_image,
        can_open_in_editor: preview.can_open_in_editor,
        editor_reason: SharedString::from(preview.editor_reason),
        can_run_preview: preview.can_run_preview,
        preview_reason: SharedString::from(preview.preview_reason),
        share_reason: SharedString::from(preview.share_reason),
    });

    match &state.clipboard {
        Some(cb) => {
            let mode = match cb.mode {
                ClipboardMode::Copy => "Internal clipboard (Copy)",
                ClipboardMode::Cut => "Internal clipboard (Cut)",
            };
            ui.set_has_clipboard(true);
            ui.set_clipboard_status(SharedString::from(format!(
                "{}: {} item(s)",
                mode,
                cb.source_paths.len()
            )));
        }
        None => {
            ui.set_has_clipboard(false);
            ui.set_clipboard_status(SharedString::default());
        }
    }
}

fn reload_directory(ui: &MainWindow, state: &mut FileManagerState, target_dir: PathBuf) {
    ui.set_fm_loading(true);
    state.favorites = load_favorites(&state.config_root);
    state.tag_map = load_tags(&state.config_root);

    match list_directory_filtered(
        &target_dir,
        &state.folder_search,
        state.show_hidden,
        state.sort_field,
        state.sort_asc,
        state.active_tag_filter.as_deref(),
        &state.tag_map,
    ) {
        Ok((canonical, entries)) => {
            let dir_changed = canonical != state.current_dir;
            state.current_dir = canonical.clone();
            state.entries = entries;
            if dir_changed {
                state.selected_paths.clear();
                state.anchor_index = None;
            } else {
                state
                    .selected_paths
                    .retain(|p| state.entries.iter().any(|e| &e.full_path == p));
            }

            let folder_name = canonical
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "/".to_string());
            ui.set_current_dir(SharedString::from(canonical.to_string_lossy().as_ref()));
            ui.set_current_folder_name(SharedString::from(folder_name.as_str()));
            ui.set_agent_workspace_label(SharedString::from(folder_name));

            let crumbs: Vec<BreadcrumbItem> = build_breadcrumbs(&canonical)
                .into_iter()
                .map(|b| BreadcrumbItem {
                    label: SharedString::from(b.label),
                    path: SharedString::from(b.path.to_string_lossy().as_ref()),
                })
                .collect();
            ui.set_breadcrumbs(ModelRc::new(VecModel::from(crumbs)));
            ui.set_view_mode(SharedString::from(state.view_mode.as_str()));
            ui.set_show_hidden(state.show_hidden);
            ui.set_active_tag_filter(SharedString::from(
                state.active_tag_filter.as_deref().unwrap_or(""),
            ));
            ui.set_terminal_available(state.caps.preferred_terminal.is_some());
            ui.set_file_error_message(SharedString::default());
        }
        Err(err) => {
            ui.set_file_error_message(SharedString::from(err));
        }
    }

    sync_sidebar_ui(ui, state);
    sync_selection_and_preview_ui(ui, state);
    ui.set_fm_loading(false);
}

fn open_item_menu_at(ui: &MainWindow, state: &mut FileManagerState, x: f32, y: f32) {
    let selected_entries: Vec<&FsEntry> = state
        .entries
        .iter()
        .filter(|e| state.selected_paths.contains(&e.full_path))
        .collect();

    let is_fav = selected_entries.len() == 1
        && state
            .favorites
            .iter()
            .any(|f| f.path == selected_entries[0].full_path);

    let items = build_item_context_menu(
        &selected_entries,
        state.clipboard.is_some(),
        is_fav,
        &state.caps,
    );
    let first_enabled = items.iter().position(|m| m.enabled).unwrap_or(0);

    state.context_menu = MenuContextState {
        open: true,
        kind: ContextMenuKind::Item,
        items,
        active_index: first_enabled,
        submenu_open: false,
        submenu_title: String::new(),
        submenu_items: Vec::new(),
    };
    ui.set_context_menu_x(x);
    ui.set_context_menu_y(y);
    sync_context_menu_ui(ui, state);
}

fn open_empty_menu_at(ui: &MainWindow, state: &mut FileManagerState, x: f32, y: f32) {
    let items = build_empty_area_context_menu(
        state.clipboard.is_some(),
        state.sort_field,
        state.view_mode,
        state.show_hidden,
        &state.caps,
    );
    let first_enabled = items.iter().position(|m| m.enabled).unwrap_or(0);

    state.context_menu = MenuContextState {
        open: true,
        kind: ContextMenuKind::EmptyArea,
        items,
        active_index: first_enabled,
        submenu_open: false,
        submenu_title: String::new(),
        submenu_items: Vec::new(),
    };
    ui.set_context_menu_x(x);
    ui.set_context_menu_y(y);
    sync_context_menu_ui(ui, state);
}

fn close_context_menu(ui: &MainWindow, state: &mut FileManagerState) {
    state.context_menu.open = false;
    state.context_menu.submenu_open = false;
    sync_context_menu_ui(ui, state);
}

fn trigger_paste(ui: &MainWindow, state: &mut FileManagerState, policy: ConflictPolicy) {
    let Some(clipboard) = state.clipboard.clone() else {
        ui.set_file_error_message(SharedString::from("Internal clipboard is empty."));
        return;
    };
    let target_dir = state.current_dir.clone();
    match paste_entries(&clipboard, &target_dir, policy) {
        Ok(PasteOutcome::Conflict { conflicting_names }) => {
            ui.set_conflict_summary(SharedString::from(conflicting_names.join(", ")));
            ui.set_conflict_dialog_open(true);
        }
        Ok(PasteOutcome::Completed(paths)) => {
            ui.set_conflict_dialog_open(false);
            if clipboard.mode == ClipboardMode::Cut {
                state.clipboard = None;
            }
            ui.set_file_error_message(SharedString::default());
            ui.set_file_info_message(SharedString::from(format!(
                "Pasted {} item(s)",
                paths.len()
            )));
            reload_directory(ui, state, target_dir);
        }
        Err(err) => {
            ui.set_conflict_dialog_open(false);
            ui.set_file_error_message(SharedString::from(err));
        }
    }
}

fn request_permanent_delete_for_selection(ui: &MainWindow, state: &mut FileManagerState) {
    let targets: Vec<(String, PathBuf)> = state
        .entries
        .iter()
        .filter(|e| state.selected_paths.contains(&e.full_path))
        .map(|e| (e.name.clone(), e.full_path.clone()))
        .collect();

    if targets.is_empty() {
        return;
    }

    state.pending_delete.request(targets);
    ui.set_delete_target_name(SharedString::from(state.pending_delete.summary_label()));
    ui.set_delete_confirm_open(true);
}

fn request_trash_for_selection(ui: &MainWindow, state: &mut FileManagerState) {
    if state.selected_paths.is_empty() {
        return;
    }
    match move_to_trash(&state.selected_paths, &state.caps) {
        Ok(n) => {
            ui.set_file_error_message(SharedString::default());
            ui.set_file_info_message(SharedString::from(format!(
                "Moved {} item(s) to Trash via gio",
                n
            )));
            let dir = state.current_dir.clone();
            reload_directory(ui, state, dir);
        }
        Err(err) => {
            ui.set_file_error_message(SharedString::from(err));
        }
    }
}

fn open_rename_for_selection(ui: &MainWindow, state: &mut FileManagerState) {
    if state.selected_paths.len() != 1 {
        return;
    }
    let Some(entry) = state
        .entries
        .iter()
        .find(|e| e.full_path == state.selected_paths[0])
    else {
        return;
    };
    state.pending_rename_target = Some(entry.full_path.clone());
    ui.set_rename_name_input(SharedString::from(entry.name.as_str()));
    ui.set_rename_dialog_open(true);
}

fn execute_context_action(ui: &MainWindow, state: &mut FileManagerState, action_id: &str) {
    match action_id {
        "submenu_open_with" => {
            state.context_menu.submenu_open = true;
            state.context_menu.submenu_title = "Open With".to_string();
            state.context_menu.submenu_items = build_open_with_submenu(&state.caps);
            sync_context_menu_ui(ui, state);
            return;
        }
        "submenu_tags" => {
            state.context_menu.submenu_open = true;
            state.context_menu.submenu_title = "Tags".to_string();
            state.context_menu.submenu_items =
                build_tags_submenu(&state.selected_paths, &state.tag_map);
            sync_context_menu_ui(ui, state);
            return;
        }
        _ => {}
    }

    close_context_menu(ui, state);

    if let Some(program) = action_id.strip_prefix("open_with:") {
        if let Some(path) = state.selected_paths.first() {
            match open_with_program(path, program) {
                Ok(msg) => ui.set_file_info_message(SharedString::from(msg)),
                Err(err) => ui.set_file_error_message(SharedString::from(err)),
            }
        }
        return;
    }

    if let Some(payload) = action_id.strip_prefix("tag_toggle:") {
        if let Some((tag, color)) = payload.split_once('|') {
            match toggle_tag(&state.config_root, &state.selected_paths, tag, color) {
                Ok(()) => {
                    ui.set_file_info_message(SharedString::from(format!("Updated tag {}", tag)));
                    let dir = state.current_dir.clone();
                    reload_directory(ui, state, dir);
                }
                Err(err) => ui.set_file_error_message(SharedString::from(err)),
            }
        }
        return;
    }

    match action_id {
        "tag_clear" => match clear_tags(&state.config_root, &state.selected_paths) {
            Ok(()) => {
                ui.set_file_info_message(SharedString::from("Cleared tags on selection"));
                let dir = state.current_dir.clone();
                reload_directory(ui, state, dir);
            }
            Err(err) => ui.set_file_error_message(SharedString::from(err)),
        },
        "open" | "open_folder" => {
            if let Some(path) = state.selected_paths.first().cloned() {
                if let Some(entry) = state.entries.iter().find(|e| e.full_path == path).cloned() {
                    if entry.is_dir {
                        reload_directory(ui, state, entry.full_path);
                    } else {
                        match open_with_default_app(&entry.full_path, &state.caps) {
                            Ok(msg) => ui.set_file_info_message(SharedString::from(msg)),
                            Err(err) => ui.set_file_error_message(SharedString::from(err)),
                        }
                    }
                }
            }
        }
        "open_in_editor" => {
            if let Some(path) = state.selected_paths.first() {
                if let Some((_, bin)) = &state.caps.preferred_editor {
                    match open_with_program(path, bin) {
                        Ok(msg) => ui.set_file_info_message(SharedString::from(msg)),
                        Err(err) => ui.set_file_error_message(SharedString::from(err)),
                    }
                } else {
                    ui.set_file_error_message(SharedString::from(
                        "No supported editor found in PATH.",
                    ));
                }
            }
        }
        "cut" => {
            if !state.selected_paths.is_empty() {
                state.clipboard = Some(ClipboardPayload {
                    source_paths: state.selected_paths.clone(),
                    mode: ClipboardMode::Cut,
                });
                ui.set_file_info_message(SharedString::from(format!(
                    "Cut {} item(s) to internal clipboard",
                    state.selected_paths.len()
                )));
                sync_selection_and_preview_ui(ui, state);
            }
        }
        "copy" => {
            if !state.selected_paths.is_empty() {
                state.clipboard = Some(ClipboardPayload {
                    source_paths: state.selected_paths.clone(),
                    mode: ClipboardMode::Copy,
                });
                ui.set_file_info_message(SharedString::from(format!(
                    "Copied {} item(s) to internal clipboard",
                    state.selected_paths.len()
                )));
                sync_selection_and_preview_ui(ui, state);
            }
        }
        "paste" => trigger_paste(ui, state, ConflictPolicy::Ask),
        "duplicate" => match duplicate_entries(&state.selected_paths) {
            Ok(created) => {
                ui.set_file_info_message(SharedString::from(format!(
                    "Duplicated {} item(s)",
                    created.len()
                )));
                let dir = state.current_dir.clone();
                reload_directory(ui, state, dir);
            }
            Err(err) => ui.set_file_error_message(SharedString::from(err)),
        },
        "rename" => open_rename_for_selection(ui, state),
        "create_link" => {
            if let Some(path) = state.selected_paths.first() {
                match create_symlink_for(path) {
                    Ok(link) => {
                        ui.set_file_info_message(SharedString::from(format!(
                            "Created symlink '{}'",
                            link.file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_default()
                        )));
                        let dir = state.current_dir.clone();
                        reload_directory(ui, state, dir);
                    }
                    Err(err) => ui.set_file_error_message(SharedString::from(err)),
                }
            }
        }
        "copy_path" => {
            if let Some(path) = state.selected_paths.first() {
                match copy_path_to_clipboard(path, &state.caps) {
                    Ok(msg) => ui.set_file_info_message(SharedString::from(msg)),
                    Err(err) => ui.set_file_error_message(SharedString::from(err)),
                }
            }
        }
        "move_to_trash" => request_trash_for_selection(ui, state),
        "delete_permanently" => request_permanent_delete_for_selection(ui, state),
        "compress" => {
            let dir = state.current_dir.clone();
            match compress_entries_tar_gz(&state.selected_paths, &dir, &state.caps) {
                Ok(archive) => {
                    ui.set_file_info_message(SharedString::from(format!(
                        "Created archive '{}'",
                        archive
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default()
                    )));
                    reload_directory(ui, state, dir);
                }
                Err(err) => ui.set_file_error_message(SharedString::from(err)),
            }
        }
        "extract_here" => {
            if let Some(path) = state.selected_paths.first().cloned() {
                let dir = state.current_dir.clone();
                match extract_archive_here(&path, &dir, &state.caps) {
                    Ok(out_dir) => {
                        ui.set_file_info_message(SharedString::from(format!(
                            "Extracted to '{}'",
                            out_dir
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_default()
                        )));
                        reload_directory(ui, state, dir);
                    }
                    Err(err) => ui.set_file_error_message(SharedString::from(err)),
                }
            }
        }
        "toggle_favorite" => {
            if let Some(path) = state.selected_paths.first().cloned() {
                match toggle_favorite(&state.config_root, &path) {
                    Ok(added) => {
                        ui.set_file_info_message(SharedString::from(if added {
                            "Added to Favorites"
                        } else {
                            "Removed from Favorites"
                        }));
                        let dir = state.current_dir.clone();
                        reload_directory(ui, state, dir);
                    }
                    Err(err) => ui.set_file_error_message(SharedString::from(err)),
                }
            }
        }
        "properties" | "folder_properties" => {
            ui.set_properties_dialog_open(true);
        }
        "new_folder" => {
            ui.set_new_folder_name_input(SharedString::from("New Folder"));
            ui.set_new_folder_dialog_open(true);
        }
        "select_all" => {
            state.selected_paths = state.entries.iter().map(|e| e.full_path.clone()).collect();
            sync_selection_and_preview_ui(ui, state);
        }
        "refresh" => {
            let dir = state.current_dir.clone();
            reload_directory(ui, state, dir);
        }
        "sort_name" | "sort_type" | "sort_size" | "sort_modified" => {
            let next_field = SortField::from_str(action_id.trim_start_matches("sort_"));
            if state.sort_field == next_field {
                state.sort_asc = !state.sort_asc;
            } else {
                state.sort_field = next_field;
                state.sort_asc = true;
            }
            let dir = state.current_dir.clone();
            reload_directory(ui, state, dir);
        }
        "view_grid" | "view_list" | "view_spatial" => {
            state.view_mode = ViewMode::from_str(action_id.trim_start_matches("view_"));
            ui.set_view_mode(SharedString::from(state.view_mode.as_str()));
        }
        "toggle_hidden" => {
            state.show_hidden = !state.show_hidden;
            let dir = state.current_dir.clone();
            reload_directory(ui, state, dir);
        }
        "open_terminal" => match open_terminal_in_dir(&state.current_dir, &state.caps) {
            Ok(msg) => ui.set_file_info_message(SharedString::from(msg)),
            Err(err) => ui.set_file_error_message(SharedString::from(err)),
        },
        _ => {}
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = MainWindow::new()?;
    let header = HeaderWindow::new()?;

    header
        .window()
        .set_position(slint::PhysicalPosition::new(0, 0));
    header
        .window()
        .set_size(slint::PhysicalSize::new(2560, 110));

    let catalog = load_application_catalog();
    let launcher_state = Rc::new(RefCell::new(LauncherState {
        filtered: catalog.clone(),
        catalog,
        query: String::new(),
        category: "All Apps".to_string(),
    }));

    let cfg = config_dir();
    let initial_dir = home_directory();
    let mut agent_controller = AgentController::load(cfg.clone());
    agent_controller.open_chat();
    let agent_state = Rc::new(RefCell::new(agent_controller));
    let fm_state = Rc::new(RefCell::new(FileManagerState {
        caps: ToolCapabilities::detect(),
        places: default_places(),
        storage: read_local_storage(),
        favorites: load_favorites(&cfg),
        tag_map: load_tags(&cfg),
        config_root: cfg,
        current_dir: initial_dir.clone(),
        entries: Vec::new(),
        selected_paths: Vec::new(),
        anchor_index: None,
        folder_search: String::new(),
        view_mode: ViewMode::Grid,
        sort_field: SortField::Name,
        sort_asc: true,
        show_hidden: false,
        active_tag_filter: None,
        clipboard: None,
        pending_delete: PendingDeleteState::default(),
        pending_rename_target: None,
        context_menu: MenuContextState::default(),
    }));

    sync_running_apps(&ui, &header);
    sync_launcher_ui(&ui, &mut launcher_state.borrow_mut());
    reload_directory(&ui, &mut fm_state.borrow_mut(), initial_dir);
    sync_agent_ui(&ui, &agent_state.borrow(), &fm_state.borrow());
    let (agent_turn_sender, agent_turn_receiver) = mpsc::channel();
    match voice_mode_flag_path() {
        Ok(flag_path) => ui.set_agent_voice_enabled(flag_path.is_file()),
        Err(error) => {
            agent_state.borrow_mut().notice_message = error;
            sync_agent_ui(&ui, &agent_state.borrow(), &fm_state.borrow());
        }
    }
    ui.on_run_spatial_workflow(run_spatial_workflow);

    {
        let ui_weak = ui.as_weak();
        ui.on_power_action_requested(move |action| {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pending_power_action(action);
                ui.set_power_error_message(SharedString::default());
                ui.set_power_menu_open(false);
                ui.set_power_confirm_open(true);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        header.on_power_action(move |action| {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_pending_power_action(action);
                ui.set_power_error_message(SharedString::default());
                ui.set_power_menu_open(false);
                ui.set_power_confirm_open(true);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let header_weak = header.as_weak();
        header.on_overlay_state_changed(move || {
            let header_weak = header_weak.clone();
            let ui_weak = ui_weak.clone();
            if let Err(error) = slint::invoke_from_event_loop(move || {
                let Some(header) = header_weak.upgrade() else {
                    return;
                };
                let power_open = header.get_power_menu_open();
                let status_menu_open =
                    header.get_connection_menu_open() || header.get_volume_menu_open();
                let overlay_open = power_open || status_menu_open;
                let window = header.window();
                let height = if power_open {
                    232
                } else if status_menu_open {
                    244
                } else {
                    110
                };
                window.set_size(slint::PhysicalSize::new(window.size().width, height));
                update_header_menu_region(overlay_open);
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_power_menu_open(power_open);
                }
            }) {
                eprintln!("[Flowork header] Could not defer menu resize: {}", error);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_power_action_confirmed(move |action| {
            if let Some(ui) = ui_weak.upgrade() {
                if let Err(err) = request_power_action(action.as_str()) {
                    ui.set_power_error_message(SharedString::from(err));
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let header_weak = header.as_weak();
        ui.on_set_system_volume(move |percent| {
            let result = set_system_volume(percent.round() as i32);
            if let (Some(ui), Some(header)) = (ui_weak.upgrade(), header_weak.upgrade()) {
                sync_volume_status(&ui, &header);
                if let Err(error) = result {
                    set_volume_control_error(&ui, &header, error);
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let header_weak = header.as_weak();
        ui.on_toggle_system_mute(move || {
            let result = toggle_system_mute();
            if let (Some(ui), Some(header)) = (ui_weak.upgrade(), header_weak.upgrade()) {
                sync_volume_status(&ui, &header);
                if let Err(error) = result {
                    set_volume_control_error(&ui, &header, error);
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let header_weak = header.as_weak();
        header.on_toggle_mute(move || {
            let result = toggle_system_mute();
            if let (Some(ui), Some(header)) = (ui_weak.upgrade(), header_weak.upgrade()) {
                sync_volume_status(&ui, &header);
                if let Err(error) = result {
                    set_volume_control_error(&ui, &header, error);
                }
            }
        });
    }

    {
        header.on_set_volume({
            let ui_weak = ui.as_weak();
            let header_weak = header.as_weak();
            move |percent| {
                let result = set_system_volume(percent.round() as i32);
                if let (Some(ui), Some(header)) = (ui_weak.upgrade(), header_weak.upgrade()) {
                    sync_volume_status(&ui, &header);
                    if let Err(error) = result {
                        set_volume_control_error(&ui, &header, error);
                    }
                }
            }
        });
    }

    header.on_open_network_settings(|| {
        if let Err(error) = launch_network_settings() {
            eprintln!("[Flowork header] {}", error);
        }
    });

    header.on_take_screenshot(|| {
        if let Err(error) = launch_screenshot() {
            eprintln!("[Flowork header] {}", error);
        }
    });

    let status_refreshing = Arc::new(AtomicBool::new(false));
    refresh_system_status_async(
        ui.as_weak(),
        header.as_weak(),
        Arc::clone(&status_refreshing),
    );

    let status_timer = Timer::default();
    {
        let ui_weak = ui.as_weak();
        let header_weak = header.as_weak();
        let refreshing = Arc::clone(&status_refreshing);
        status_timer.start(TimerMode::Repeated, Duration::from_secs(15), move || {
            refresh_system_status_async(
                ui_weak.clone(),
                header_weak.clone(),
                Arc::clone(&refreshing),
            );
        });
    }

    let running_apps_timer = Timer::default();
    {
        let ui_weak = ui.as_weak();
        let header_weak = header.as_weak();
        running_apps_timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            if let (Some(ui), Some(header)) = (ui_weak.upgrade(), header_weak.upgrade()) {
                sync_running_apps(&ui, &header);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_focus_running_app(move |window_id| {
            if let Err(error) = focus_running_window(window_id.as_str()) {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_launcher_status_is_error(true);
                    ui.set_launcher_status_message(SharedString::from(error));
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        header.on_focus_app(move |window_id| {
            if let Err(error) = focus_running_window(window_id.as_str()) {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_launcher_status_is_error(true);
                    ui.set_launcher_status_message(SharedString::from(error));
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_close_running_app(move |window_id| {
            if let Err(error) = close_running_window(window_id.as_str()) {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_launcher_status_is_error(true);
                    ui.set_launcher_status_message(SharedString::from(error));
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        header.on_close_app(move |window_id| {
            if let Err(error) = close_running_window(window_id.as_str()) {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_launcher_status_is_error(true);
                    ui.set_launcher_status_message(SharedString::from(error));
                }
            }
        });
    }

    // --- Preserved Launcher Callbacks ---
    {
        let ui_weak = ui.as_weak();
        let state = Rc::clone(&launcher_state);
        ui.on_search_changed(move |query| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut s = state.borrow_mut();
                s.query = query.to_string();
                ui.set_launcher_status_message(SharedString::default());
                ui.set_launcher_status_is_error(false);
                sync_launcher_ui(&ui, &mut s);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let state = Rc::clone(&launcher_state);
        ui.on_category_selected(move |category| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut s = state.borrow_mut();
                s.category = category.to_string();
                ui.set_active_category(category);
                ui.set_launcher_status_message(SharedString::default());
                ui.set_launcher_status_is_error(false);
                sync_launcher_ui(&ui, &mut s);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let state = Rc::clone(&launcher_state);
        let fm = Rc::clone(&fm_state);
        ui.on_launch_app(move |index| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let selected = {
                let s = state.borrow();
                (index >= 0)
                    .then(|| s.filtered.get(index as usize).cloned())
                    .flatten()
            };

            let Some(app) = selected else {
                ui.set_launcher_status_is_error(true);
                ui.set_launcher_status_message(SharedString::from(
                    "No matching application selected.",
                ));
                return;
            };

            match launch_application(&app) {
                Ok(LaunchOutcome::OpenFileBrowser) => {
                    ui.set_launcher_status_message(SharedString::default());
                    ui.set_launcher_status_is_error(false);
                    ui.set_file_browser_open(true);
                    let mut fs = fm.borrow_mut();
                    let dir = fs.current_dir.clone();
                    reload_directory(&ui, &mut fs, dir);
                }
                Ok(LaunchOutcome::Spawned(name)) => {
                    ui.set_launcher_status_is_error(false);
                    ui.set_launcher_status_message(SharedString::from(format!(
                        "Launched {}",
                        name
                    )));
                }
                Err(err) => {
                    ui.set_launcher_status_is_error(true);
                    ui.set_launcher_status_message(SharedString::from(err));
                }
            }
        });
    }

    // --- File Manager Navigation & Filtering ---
    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_navigate_path(move |raw_path| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                close_context_menu(&ui, &mut fs);
                fs.active_tag_filter = None;
                let path = PathBuf::from(raw_path.as_str());
                if path.is_dir() {
                    reload_directory(&ui, &mut fs, path);
                } else if let Some(parent) = path.parent() {
                    reload_directory(&ui, &mut fs, parent.to_path_buf());
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_navigate_up(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                close_context_menu(&ui, &mut fs);
                if let Some(parent) = fs.current_dir.parent().map(Path::to_path_buf) {
                    reload_directory(&ui, &mut fs, parent);
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_refresh(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                fs.places = default_places();
                fs.storage = read_local_storage();
                let dir = fs.current_dir.clone();
                reload_directory(&ui, &mut fs, dir);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_search_changed(move |q| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                fs.folder_search = q.to_string();
                let dir = fs.current_dir.clone();
                reload_directory(&ui, &mut fs, dir);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_set_view_mode(move |mode| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                fs.view_mode = ViewMode::from_str(mode.as_str());
                ui.set_view_mode(SharedString::from(fs.view_mode.as_str()));
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_toggle_tag_filter(move |tag| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                let tag_s = tag.to_string();
                if fs.active_tag_filter.as_deref() == Some(tag_s.as_str()) {
                    fs.active_tag_filter = None;
                } else {
                    fs.active_tag_filter = Some(tag_s);
                }
                let dir = fs.current_dir.clone();
                reload_directory(&ui, &mut fs, dir);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_clear_filters(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                fs.active_tag_filter = None;
                fs.folder_search.clear();
                ui.set_folder_search_query(SharedString::default());
                let dir = fs.current_dir.clone();
                reload_directory(&ui, &mut fs, dir);
            }
        });
    }

    // --- Selection, Activation, Right-Click & Keyboard Context Menu ---
    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_item_clicked(move |idx, ctrl, shift| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                close_context_menu(&ui, &mut fs);
                if idx >= 0 {
                    let entries = fs.entries.clone();
                    let mut selected = std::mem::take(&mut fs.selected_paths);
                    let mut anchor = fs.anchor_index;
                    apply_item_click(
                        &entries,
                        &mut selected,
                        &mut anchor,
                        idx as usize,
                        ctrl,
                        shift,
                    );
                    fs.selected_paths = selected;
                    fs.anchor_index = anchor;
                    sync_selection_and_preview_ui(&ui, &fs);
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_item_activated(move |idx| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                close_context_menu(&ui, &mut fs);
                if let Some(entry) = (idx >= 0)
                    .then(|| fs.entries.get(idx as usize).cloned())
                    .flatten()
                {
                    if entry.is_dir {
                        reload_directory(&ui, &mut fs, entry.full_path);
                    } else {
                        match open_with_default_app(&entry.full_path, &fs.caps) {
                            Ok(msg) => ui.set_file_info_message(SharedString::from(msg)),
                            Err(err) => ui.set_file_error_message(SharedString::from(err)),
                        }
                    }
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_item_right_clicked(move |idx, x, y| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                if idx >= 0 {
                    let entries = fs.entries.clone();
                    let mut selected = std::mem::take(&mut fs.selected_paths);
                    let mut anchor = fs.anchor_index;
                    apply_right_click_selection(&entries, &mut selected, &mut anchor, idx as usize);
                    fs.selected_paths = selected;
                    fs.anchor_index = anchor;
                    sync_selection_and_preview_ui(&ui, &fs);
                    open_item_menu_at(&ui, &mut fs, x, y);
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_empty_right_clicked(move |x, y| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                open_empty_menu_at(&ui, &mut fs, x, y);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_open_context_menu_keyboard(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                if fs.selected_paths.is_empty() {
                    open_empty_menu_at(&ui, &mut fs, 260.0, 140.0);
                } else {
                    open_item_menu_at(&ui, &mut fs, 280.0, 160.0);
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_context_menu_action(move |action_id| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                execute_context_action(&ui, &mut fs, action_id.as_str());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_context_menu_move(move |delta| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                let next =
                    next_enabled_index(&fs.context_menu.items, fs.context_menu.active_index, delta);
                fs.context_menu.active_index = next;
                ui.set_context_menu_active_index(next as i32);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_close_context_menu(move || {
            if let Some(ui) = ui_weak.upgrade() {
                close_context_menu(&ui, &mut fm.borrow_mut());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_close_context_submenu(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                fs.context_menu.submenu_open = false;
                sync_context_menu_ui(&ui, &fs);
            }
        });
    }

    // --- Modals & File Operations ---
    {
        let ui_weak = ui.as_weak();
        ui.on_file_open_new_folder_dialog(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_new_folder_name_input(SharedString::from("New Folder"));
                ui.set_new_folder_dialog_open(true);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_submit_new_folder(move |name| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                let dir = fs.current_dir.clone();
                match create_new_folder(&dir, name.as_str()) {
                    Ok(_) => {
                        ui.set_new_folder_dialog_open(false);
                        ui.set_file_info_message(SharedString::from(format!(
                            "Created folder '{}'",
                            name
                        )));
                        reload_directory(&ui, &mut fs, dir);
                    }
                    Err(err) => {
                        ui.set_file_error_message(SharedString::from(err));
                    }
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_file_cancel_new_folder(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_new_folder_dialog_open(false);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_open_rename_dialog(move || {
            if let Some(ui) = ui_weak.upgrade() {
                open_rename_for_selection(&ui, &mut fm.borrow_mut());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_submit_rename(move |new_name| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                let Some(target) = fs.pending_rename_target.clone() else {
                    ui.set_rename_dialog_open(false);
                    return;
                };
                match rename_entry(&target, new_name.as_str()) {
                    Ok(renamed) => {
                        fs.pending_rename_target = None;
                        fs.selected_paths = vec![renamed];
                        ui.set_rename_dialog_open(false);
                        ui.set_file_info_message(SharedString::from(format!(
                            "Renamed to '{}'",
                            new_name
                        )));
                        let dir = fs.current_dir.clone();
                        reload_directory(&ui, &mut fs, dir);
                    }
                    Err(err) => {
                        ui.set_file_error_message(SharedString::from(err));
                    }
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_cancel_rename(move || {
            if let Some(ui) = ui_weak.upgrade() {
                fm.borrow_mut().pending_rename_target = None;
                ui.set_rename_dialog_open(false);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_request_trash(move || {
            if let Some(ui) = ui_weak.upgrade() {
                request_trash_for_selection(&ui, &mut fm.borrow_mut());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_request_delete_permanent(move || {
            if let Some(ui) = ui_weak.upgrade() {
                request_permanent_delete_for_selection(&ui, &mut fm.borrow_mut());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_confirm_delete(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                let deleted_paths = fs.pending_delete.target_paths();
                ui.set_delete_confirm_open(false);
                ui.set_delete_target_name(SharedString::default());
                match fs.pending_delete.confirm() {
                    Ok(n) => {
                        if let Some(cb) = &mut fs.clipboard {
                            cb.source_paths.retain(|p| !deleted_paths.contains(p));
                            if cb.source_paths.is_empty() {
                                fs.clipboard = None;
                            }
                        }
                        ui.set_file_error_message(SharedString::default());
                        ui.set_file_info_message(SharedString::from(format!(
                            "Permanently deleted {} item(s)",
                            n
                        )));
                        let dir = fs.current_dir.clone();
                        reload_directory(&ui, &mut fs, dir);
                    }
                    Err(err) => {
                        ui.set_file_error_message(SharedString::from(err));
                    }
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_cancel_delete(move || {
            if let Some(ui) = ui_weak.upgrade() {
                fm.borrow_mut().pending_delete.cancel();
                ui.set_delete_confirm_open(false);
                ui.set_delete_target_name(SharedString::default());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_resolve_paste_conflict(move |choice| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                match choice.as_str() {
                    "keep_both" => trigger_paste(&ui, &mut fs, ConflictPolicy::KeepBoth),
                    "overwrite" => trigger_paste(&ui, &mut fs, ConflictPolicy::Overwrite),
                    _ => ui.set_conflict_dialog_open(false),
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_file_open_properties(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_properties_dialog_open(true);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_file_close_properties(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_properties_dialog_open(false);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_open_terminal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let fs = fm.borrow();
                match open_terminal_in_dir(&fs.current_dir, &fs.caps) {
                    Ok(msg) => ui.set_file_info_message(SharedString::from(msg)),
                    Err(err) => ui.set_file_error_message(SharedString::from(err)),
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_open_in_editor(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                execute_context_action(&ui, &mut fs, "open_in_editor");
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_run_preview(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let fs = fm.borrow();
                if let Some(path) = fs.selected_paths.first() {
                    if let Some(entry) = fs.entries.iter().find(|e| &e.full_path == path) {
                        match run_safe_preview(entry, &fs.caps) {
                            Ok(msg) => ui.set_file_info_message(SharedString::from(msg)),
                            Err(err) => ui.set_file_error_message(SharedString::from(err)),
                        }
                    }
                }
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_copy_selected(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                execute_context_action(&ui, &mut fs, "copy");
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_cut_selected(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                execute_context_action(&ui, &mut fs, "cut");
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_paste(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                trigger_paste(&ui, &mut fs, ConflictPolicy::Ask);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_select_all(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                execute_context_action(&ui, &mut fs, "select_all");
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let fm = Rc::clone(&fm_state);
        ui.on_file_toggle_hidden(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut fs = fm.borrow_mut();
                execute_context_action(&ui, &mut fs, "toggle_hidden");
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_file_clear_error(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_file_error_message(SharedString::default());
            }
        });
    }

    // --- Desktop Agent Callbacks (Collapsed Dock & Expanded Chat) ---
    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_toggle_chat(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                let opened = agent.toggle_chat();
                if opened {
                    ui.set_file_browser_open(false);
                    ui.set_status_popover_open(false);
                }
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_close_chat(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                agent.close_chat();
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        let events = agent_turn_sender.clone();
        ui.on_agent_submit_prompt(move |raw_prompt| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                let fm_ref = fm.borrow();
                match start_agent_turn(
                    &mut agent,
                    raw_prompt.as_str(),
                    &fm_ref.current_dir,
                    ui.get_agent_voice_enabled(),
                    events.clone(),
                ) {
                    Ok(()) => {
                        ui.set_agent_prompt_text(SharedString::default());
                        ui.set_file_browser_open(false);
                        ui.set_status_popover_open(false);
                    }
                    Err(err) => {
                        agent.notice_message = err;
                    }
                }
                sync_agent_ui(&ui, &agent, &fm_ref);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        let events = agent_turn_sender.clone();
        ui.on_agent_run_quick_prompt(move |prompt| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                let fm_ref = fm.borrow();
                if let Err(err) = start_agent_turn(
                    &mut agent,
                    prompt.as_str(),
                    &fm_ref.current_dir,
                    ui.get_agent_voice_enabled(),
                    events.clone(),
                ) {
                    agent.notice_message = err;
                } else {
                    ui.set_agent_prompt_text(SharedString::default());
                    ui.set_file_browser_open(false);
                    ui.set_status_popover_open(false);
                }
                sync_agent_ui(&ui, &agent, &fm_ref);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_select_router_tab(move |tab| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                agent.router_tab = RouterTab::from_str(tab.as_str());
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_new_chat(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                agent.create_new_chat();
                ui.set_file_browser_open(false);
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_select_session(move |session_id| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                agent.select_session(session_id.as_str());
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_delete_session(move |session_id| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                agent.delete_session(session_id.as_str());
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_history_search_changed(move |query| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                agent.history_query = query.to_string();
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_choose_attachment(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let selected = choose_workflow_input("Attach a file to Mr. Flow", "All files | *");
                let mut agent = ag.borrow_mut();
                let fm_ref = fm.borrow();
                match selected {
                    Ok(Some(path)) if path.is_file() => {
                        agent.attach_path(Some(path));
                        agent.notice_message.clear();
                    }
                    Ok(Some(path)) => {
                        agent.notice_message =
                            format!("The selected attachment is not a file: {}", path.display());
                    }
                    Ok(None) => {}
                    Err(error) => agent.notice_message = error,
                }
                sync_agent_ui(&ui, &agent, &fm_ref);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_capture_screenshot(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                match capture_agent_screenshot() {
                    Ok(path) => {
                        agent.attach_path(Some(path));
                        agent.notice_message.clear();
                    }
                    Err(error) => agent.notice_message = error,
                }
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_clear_attachment(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                agent.attach_path(None);
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_copy_code(move |code| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                let fm_ref = fm.borrow();
                agent.notice_message = copy_text_to_system_clipboard(code.as_str(), &fm_ref.caps);
                sync_agent_ui(&ui, &agent, &fm_ref);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_presentation_close(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_presentation_open(false);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let state = Rc::clone(&launcher_state);
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_launch_connector(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let connector = state
                    .borrow()
                    .catalog
                    .iter()
                    .find(|app| matches!(app.id.as_str(), "flowork-connector" | "mrflow-connector"))
                    .cloned();
                let mut agent = ag.borrow_mut();
                agent.notice_message = match connector {
                    Some(app) => match launch_application(&app) {
                        Ok(LaunchOutcome::Spawned(name)) => format!("Launched {}", name),
                        Ok(LaunchOutcome::OpenFileBrowser) => {
                            "Connector launcher resolved to the file browser unexpectedly."
                                .to_string()
                        }
                        Err(error) => error,
                    },
                    None => "MrFlow Connector is missing from the installed application catalog."
                        .to_string(),
                };
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        ui.on_agent_toggle_voice(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut agent = ag.borrow_mut();
                agent.open_chat();
                let enabled = !ui.get_agent_voice_enabled();
                match set_voice_mode_enabled(enabled) {
                    Ok(()) => {
                        ui.set_agent_voice_enabled(enabled);
                        agent.notice_message = if enabled {
                            "Voice output enabled; replies remain visible as subtitles.".to_string()
                        } else {
                            "Voice output disabled.".to_string()
                        };
                    }
                    Err(error) => agent.notice_message = error,
                }
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    let agent_turn_timer = Timer::default();
    {
        let ui_weak = ui.as_weak();
        let ag = Rc::clone(&agent_state);
        let fm = Rc::clone(&fm_state);
        let events = agent_turn_sender.clone();
        agent_turn_timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            for event in agent_turn_receiver.try_iter() {
                let mut agent = ag.borrow_mut();
                match event {
                    AgentTurnEvent::SessionStarted {
                        turn_id,
                        session_id,
                        engine_session_id,
                    } => {
                        if agent.active_turn_id.as_deref() == Some(turn_id.as_str()) {
                            agent.set_engine_session_id(&session_id, engine_session_id);
                        }
                    }
                    AgentTurnEvent::Content {
                        turn_id,
                        session_id,
                        full_text,
                    } => {
                        agent.update_turn_response(&turn_id, &session_id, &full_text, false);
                    }
                    AgentTurnEvent::Presentation {
                        turn_id,
                        session_id,
                        title,
                        content,
                    } => {
                        if agent.active_turn_id.as_deref() == Some(turn_id.as_str())
                            && agent
                                .sessions
                                .iter()
                                .any(|session| session.id == session_id)
                        {
                            ui.set_presentation_title(SharedString::from(title));
                            ui.set_presentation_content(SharedString::from(content));
                            ui.set_presentation_open(true);
                        }
                    }
                    AgentTurnEvent::ToolStarted {
                        turn_id,
                        session_id,
                        tool_name,
                    } => {
                        if agent.active_turn_id.as_deref() == Some(turn_id.as_str())
                            && agent.active_session_id == session_id
                        {
                            agent.append_turn_activity(
                                &turn_id,
                                &session_id,
                                &format!("◉ Running {tool_name}..."),
                            );
                            agent.notice_message = format!("Mr. Flow is running {tool_name}...");
                        }
                    }
                    AgentTurnEvent::ToolFinished {
                        turn_id,
                        session_id,
                        tool_name,
                        succeeded,
                    } => {
                        if agent.active_turn_id.as_deref() == Some(turn_id.as_str())
                            && agent.active_session_id == session_id
                        {
                            let activity = if succeeded {
                                format!("✓ Completed {tool_name}")
                            } else {
                                format!("⚠ Failed {tool_name}")
                            };
                            agent.append_turn_activity(&turn_id, &session_id, &activity);
                            agent.notice_message = "Mr. Flow is working...".to_string();
                        }
                    }
                    AgentTurnEvent::Finished {
                        turn_id,
                        session_id,
                        response,
                    } => {
                        agent.update_turn_response(&turn_id, &session_id, &response, true);
                        if ui.get_agent_voice_enabled() {
                            let response = response.clone();
                            let voice_events = events.clone();
                            thread::spawn(move || {
                                if let Err(error) = speak_agent_reply(&response) {
                                    let _ = voice_events.send(AgentTurnEvent::VoiceFailed(error));
                                }
                            });
                        }
                    }
                    AgentTurnEvent::Failed {
                        turn_id,
                        session_id,
                        message,
                    } => {
                        agent.fail_turn(
                            &turn_id,
                            &session_id,
                            format!("Mr. Flow error: {message}"),
                        );
                    }
                    AgentTurnEvent::VoiceFailed(message) => {
                        agent.notice_message = format!("Voice output error: {message}");
                    }
                }
                sync_agent_ui(&ui, &agent, &fm.borrow());
            }
        });
    }

    update_header_menu_region(false);
    header.show()?;
    ui.run()
}

#[cfg(test)]
mod tests {
    use super::{
        build_spatial_workflow_command, extract_presentations, parse_mrflow_stream_event,
        systemctl_verb, MrFlowStreamEvent,
    };
    use std::path::Path;

    fn command_args(command: &std::process::Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn desktop_workflows_map_to_the_legacy_theme_tools() {
        let input = Path::new("/tmp/flowork-workflow-test.wav");
        let cases = [
            (
                1,
                "/opt/floworkos/bin/flowork-vocal-master",
                vec![input.display().to_string()],
            ),
            (
                2,
                "/opt/floworkos/bin/flowork-transformer",
                vec!["split-stem".into(), input.display().to_string()],
            ),
            (
                3,
                "/opt/floworkos/bin/flowork-suno-59s",
                vec![input.display().to_string()],
            ),
            (
                4,
                "/usr/bin/python3",
                vec!["/opt/floworkos/engine/title_generator/title_generator.py".into()],
            ),
            (
                5,
                "/opt/floworkos/bin/flowork-transformer",
                vec!["remove-bg".into(), input.display().to_string()],
            ),
            (6, "/opt/floworkos/bin/flowork-suno-cover", vec![]),
            (
                7,
                "/usr/bin/python3",
                vec![Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../bin/flowork-render-4k-studio")
                    .display()
                    .to_string()],
            ),
            (8, "/opt/floworkos/bin/flowork-track-split", vec![]),
        ];

        for (workflow_id, expected_program, expected_args) in cases {
            let input_for_workflow = matches!(workflow_id, 1 | 2 | 3 | 5).then_some(input);
            let command = build_spatial_workflow_command(workflow_id, input_for_workflow)
                .expect("legacy workflow command should be configured");
            assert_eq!(command.get_program().to_string_lossy(), expected_program);
            assert_eq!(command_args(&command), expected_args);
        }
    }

    #[test]
    fn media_workflows_require_input_and_unknown_menu_ids_are_rejected() {
        for workflow_id in [1, 2, 3, 5] {
            assert!(
                build_spatial_workflow_command(workflow_id, None).is_err(),
                "workflow {workflow_id} must require an input file"
            );
        }
        assert!(build_spatial_workflow_command(9, None).is_err());
    }

    #[test]
    fn power_actions_only_map_to_restart_and_shutdown_commands() {
        assert_eq!(systemctl_verb("restart"), Ok("reboot"));
        assert_eq!(systemctl_verb("shutdown"), Ok("poweroff"));
        assert_eq!(
            systemctl_verb("anything-else"),
            Err("Unsupported power action.")
        );
    }

    #[test]
    fn parses_mrflow_stream_events_without_fabricating_content() {
        assert!(matches!(
            parse_mrflow_stream_event(
                r#"{"type":"init","session_id":"engine-session"}"#
            ),
            MrFlowStreamEvent::SessionStarted(session_id) if session_id == "engine-session"
        ));
        assert!(matches!(
            parse_mrflow_stream_event(r#"{"type":"content","content":"Real answer"}"#),
            MrFlowStreamEvent::Content(text) if text == "Real answer"
        ));
        assert!(matches!(
            parse_mrflow_stream_event(r#"{"type":"result","result":"Real answer"}"#),
            MrFlowStreamEvent::Finished(Some(text)) if text == "Real answer"
        ));
        assert!(matches!(
            parse_mrflow_stream_event(r#"{"type":"error","message":"backend unavailable"}"#),
            MrFlowStreamEvent::Failed(message) if message == "backend unavailable"
        ));
        assert!(matches!(
            parse_mrflow_stream_event("ordinary stdout log"),
            MrFlowStreamEvent::Ignore
        ));
    }

    #[test]
    fn parses_tool_activity_without_exposing_private_reasoning_or_output() {
        assert!(matches!(
            parse_mrflow_stream_event(
                r#"{"type":"tool_use","tool_name":"read_file","thought":"private reasoning","parameters":{"path":"/secret"}}"#
            ),
            MrFlowStreamEvent::ToolStarted(name) if name == "read file"
        ));
        assert!(matches!(
            parse_mrflow_stream_event(
                r#"{"type":"tool_result","tool_name":"read_file","status":"failed","output":"private output"}"#
            ),
            MrFlowStreamEvent::ToolFinished { name, succeeded: false } if name == "read file"
        ));
    }

    #[test]
    fn extracts_present_tags_for_the_spatial_presentation_popup() {
        let (visible, presentations) = extract_presentations(
            "Narration\n<present title=\"Quarterly Review\">\n# Results\n| A | B |\n</present>\nDone",
        );
        assert_eq!(visible, "Narration\n\nDone");
        assert_eq!(presentations.len(), 1);
        assert_eq!(presentations[0].title, "Quarterly Review");
        assert_eq!(presentations[0].content, "# Results\n| A | B |");
    }

    #[test]
    fn hides_incomplete_presentation_markup_until_the_popup_can_render_it() {
        let (visible, presentations) =
            extract_presentations("Visible answer\n<present title=\"In progress\">partial");
        assert_eq!(visible, "Visible answer");
        assert!(presentations.is_empty());
    }

    #[test]
    fn extracts_multiple_presentations_and_supports_single_quoted_titles() {
        let (visible, presentations) = extract_presentations(
            "<present title='First'>One</present> answer <present>Two</present>",
        );
        assert_eq!(visible, "answer");
        assert_eq!(presentations.len(), 2);
        assert_eq!(presentations[0].title, "First");
        assert_eq!(presentations[1].title, "Mr. Flow Presentation");
        assert_eq!(presentations[1].content, "Two");
    }
}
