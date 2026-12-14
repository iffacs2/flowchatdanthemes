use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppItem {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub program: String,
    pub args: Vec<String>,
    pub is_internal_file_browser: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchOutcome {
    OpenFileBrowser,
    Spawned(String),
}

fn is_chromium_app(app: &AppItem) -> bool {
    let executable = Path::new(&app.program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&app.program)
        .to_ascii_lowercase();
    executable.contains("chrome")
        || executable.contains("chromium")
        || app.id.to_ascii_lowercase().contains("chrome")
        || app.id.to_ascii_lowercase().contains("chromium")
        || app.name.to_ascii_lowercase().contains("chrome")
        || app.name.to_ascii_lowercase().contains("chromium")
}

fn is_vscode_app(app: &AppItem) -> bool {
    let executable = Path::new(&app.program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&app.program)
        .to_ascii_lowercase();
    matches!(executable.as_str(), "code" | "code-oss" | "codium")
        || app.id.to_ascii_lowercase().contains("visual-studio-code")
        || app.id.to_ascii_lowercase().contains("vscode")
        || matches!(
            app.name.to_ascii_lowercase().as_str(),
            "code" | "visual studio code"
        )
}

fn chromium_nested_args(args: &[String], profile_dir: &Path) -> Vec<String> {
    let _ = profile_dir;
    let mut nested_args = Vec::with_capacity(args.len() + 2);
    let mut skip_next = false;

    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }

        if arg == "--ozone-platform" || arg == "--user-data-dir" {
            skip_next = true;
        } else if arg.starts_with("--ozone-platform=") || arg.starts_with("--user-data-dir=") {
            continue;
        } else {
            nested_args.push(arg.clone());
        }
    }

    nested_args.push("--ozone-platform=wayland".into());
    nested_args
}

fn vscode_nested_args(args: &[String], profile_dir: &Path) -> Vec<String> {
    let mut nested_args = Vec::with_capacity(args.len() + 3);
    let mut skip_next = false;

    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }

        if arg == "--user-data-dir" {
            skip_next = true;
        } else if arg == "--reuse-window" || arg.starts_with("--user-data-dir=") {
            continue;
        } else {
            nested_args.push(arg.clone());
        }
    }

    nested_args.push("--new-window".into());
    nested_args.push("--ozone-platform=wayland".into());
    nested_args.push(format!("--user-data-dir={}", profile_dir.display()));
    nested_args
}

fn nested_app_profile_dir(app_kind: &str) -> Result<PathBuf, String> {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| "XDG_RUNTIME_DIR is not set for the nested session.".to_string())?;
    Ok(runtime_dir.join(format!("flowork-nested-{app_kind}-{}", std::process::id())))
}

fn application_command(
    app: &AppItem,
    nested_wayland_display: Option<&str>,
    nested_x11_display: Option<&str>,
    nested_app_profile: Option<&Path>,
) -> Command {
    let args = match nested_app_profile {
        Some(profile_dir) if is_chromium_app(app) => chromium_nested_args(&app.args, profile_dir),
        Some(profile_dir) if is_vscode_app(app) => vscode_nested_args(&app.args, profile_dir),
        _ => app.args.clone(),
    };
    let mut command = if nested_wayland_display.is_some() {
        let mut command = Command::new("dbus-run-session");
        command.arg("--").arg(&app.program).args(&args);
        command
    } else {
        let mut command = Command::new(&app.program);
        command.args(&args);
        command
    };

    if let Some(socket_name) = nested_wayland_display {
        command
            .env("WAYLAND_DISPLAY", socket_name)
            .env_remove("DISPLAY")
            .env("GDK_BACKEND", "wayland,x11")
            .env_remove("QT_QPA_PLATFORM")
            .env_remove("SDL_VIDEODRIVER")
            .env("ELECTRON_OZONE_PLATFORM_HINT", "auto");
        if let Some(display) = nested_x11_display {
            command.env("DISPLAY", display);
        }
    }

    command
}

pub fn load_application_catalog() -> Vec<AppItem> {
    let mut apps = default_catalog();
    let mut seen_ids: HashSet<String> = apps.iter().map(|a| a.id.clone()).collect();

    for dir in desktop_entry_dirs() {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                    continue;
                }
                if let Some(app) = parse_desktop_file(&path) {
                    if seen_ids.insert(app.id.clone()) {
                        apps.push(app);
                    }
                }
            }
        }
    }

    apps.sort_by(|a, b| {
        b.is_internal_file_browser
            .cmp(&a.is_internal_file_browser)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    apps
}

pub fn filter_apps(catalog: &[AppItem], query: &str, category: &str) -> Vec<AppItem> {
    let q = query.trim().to_lowercase();
    let all_categories = category.is_empty() || category.eq_ignore_ascii_case("All Apps");

    catalog
        .iter()
        .filter(|app| {
            let category_match = all_categories || app.category.eq_ignore_ascii_case(category);
            if !category_match {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            app.name.to_lowercase().contains(&q)
                || app.description.to_lowercase().contains(&q)
                || app.category.to_lowercase().contains(&q)
                || app.program.to_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

/// Never passes application commands through a shell (`sh -c`).
pub fn launch_application(app: &AppItem) -> Result<LaunchOutcome, String> {
    if app.is_internal_file_browser {
        return Ok(LaunchOutcome::OpenFileBrowser);
    }

    if app.program.trim().is_empty() {
        return Err(format!(
            "Application '{}' has no executable configured.",
            app.name
        ));
    }

    // Reject shell metacharacters in the executable path/name
    if app
        .program
        .chars()
        .any(|c| matches!(c, ';' | '|' | '&' | '$' | '`' | '\n' | '\r'))
    {
        return Err(format!(
            "Refused to launch '{}': executable contains unsafe characters.",
            app.name
        ));
    }

    let nested_wayland_display = if std::env::var("FLOWORK_NESTED_SHELL").as_deref() == Ok("1") {
        Some(std::env::var("WAYLAND_DISPLAY").map_err(|_| {
            "Nested launcher is enabled, but WAYLAND_DISPLAY is not set.".to_string()
        })?)
    } else {
        None
    };
    let nested_x11_display = nested_wayland_display
        .as_ref()
        .and_then(|_| std::env::var("FLOWORK_NESTED_X11_DISPLAY").ok());
    let nested_app_profile = if nested_wayland_display.is_some() {
        if is_chromium_app(app) {
            Some(nested_app_profile_dir("chrome")?)
        } else if is_vscode_app(app) {
            Some(nested_app_profile_dir("vscode")?)
        } else {
            None
        }
    } else {
        None
    };

    application_command(
        app,
        nested_wayland_display.as_deref(),
        nested_x11_display.as_deref(),
        nested_app_profile.as_deref(),
    )
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::inherit())
    .spawn()
    .map(|_| LaunchOutcome::Spawned(app.name.clone()))
    .map_err(|err| format!("Could not launch '{}' ({}): {}", app.name, app.program, err))
}

fn default_catalog() -> Vec<AppItem> {
    vec![
        AppItem {
            id: "flowork-files".to_string(),
            name: "Flowork Files".to_string(),
            category: "System".to_string(),
            description: "Built-in Slint file browser with Copy, Cut, Paste, and Delete"
                .to_string(),
            program: String::new(),
            args: Vec::new(),
            is_internal_file_browser: true,
        },
        AppItem {
            id: "terminal-foot".to_string(),
            name: "Terminal".to_string(),
            category: "System".to_string(),
            description: "System terminal emulator (foot)".to_string(),
            program: "foot".to_string(),
            args: Vec::new(),
            is_internal_file_browser: false,
        },
        AppItem {
            id: "system-monitor".to_string(),
            name: "System Monitor".to_string(),
            category: "System".to_string(),
            description: "Process and resource monitor (btop)".to_string(),
            program: "btop".to_string(),
            args: Vec::new(),
            is_internal_file_browser: false,
        },
        AppItem {
            id: "calculator".to_string(),
            name: "Calculator".to_string(),
            category: "Tools".to_string(),
            description: "Desktop calculator utility".to_string(),
            program: "gnome-calculator".to_string(),
            args: Vec::new(),
            is_internal_file_browser: false,
        },
        AppItem {
            id: "archive-manager".to_string(),
            name: "Archive Manager".to_string(),
            category: "Tools".to_string(),
            description: "Inspect and extract compressed archives".to_string(),
            program: "file-roller".to_string(),
            args: Vec::new(),
            is_internal_file_browser: false,
        },
        AppItem {
            id: "code-editor".to_string(),
            name: "Code Studio".to_string(),
            category: "Developer".to_string(),
            description: "Source code editor (code)".to_string(),
            program: "code".to_string(),
            args: Vec::new(),
            is_internal_file_browser: false,
        },
        AppItem {
            id: "helix-editor".to_string(),
            name: "Helix Editor".to_string(),
            category: "Developer".to_string(),
            description: "Modal terminal code editor (hx)".to_string(),
            program: "hx".to_string(),
            args: Vec::new(),
            is_internal_file_browser: false,
        },
        AppItem {
            id: "gimp".to_string(),
            name: "GIMP".to_string(),
            category: "Creative".to_string(),
            description: "Raster graphics and photo editor".to_string(),
            program: "gimp".to_string(),
            args: Vec::new(),
            is_internal_file_browser: false,
        },
        AppItem {
            id: "inkscape".to_string(),
            name: "Inkscape".to_string(),
            category: "Creative".to_string(),
            description: "Vector illustration and SVG studio".to_string(),
            program: "inkscape".to_string(),
            args: Vec::new(),
            is_internal_file_browser: false,
        },
        AppItem {
            id: "blender".to_string(),
            name: "Blender".to_string(),
            category: "Creative".to_string(),
            description: "3D modeling, rendering, and animation suite".to_string(),
            program: "blender".to_string(),
            args: Vec::new(),
            is_internal_file_browser: false,
        },
    ]
}

fn desktop_entry_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs
}

fn parse_desktop_file(path: &Path) -> Option<AppItem> {
    let content = fs::read_to_string(path).ok()?;
    let mut in_desktop_entry = false;
    let mut name: Option<String> = None;
    let mut comment: Option<String> = None;
    let mut exec_raw: Option<String> = None;
    let mut categories_raw: Option<String> = None;
    let mut no_display = false;
    let mut entry_type: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "Type" => entry_type = Some(value.trim().to_string()),
                "Name" if name.is_none() => name = Some(value.trim().to_string()),
                "Comment" if comment.is_none() => comment = Some(value.trim().to_string()),
                "Exec" if exec_raw.is_none() => exec_raw = Some(value.trim().to_string()),
                "Categories" if categories_raw.is_none() => {
                    categories_raw = Some(value.trim().to_string());
                }
                "NoDisplay" | "Hidden" => {
                    if value.trim().eq_ignore_ascii_case("true") {
                        no_display = true;
                    }
                }
                _ => {}
            }
        }
    }

    if no_display || entry_type.as_deref() != Some("Application") {
        return None;
    }

    let name = name?;
    let (program, args) = parse_exec_tokens(exec_raw.as_deref()?)?;
    let category = map_desktop_category(categories_raw.as_deref().unwrap_or_default());
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&name)
        .to_lowercase();

    Some(AppItem {
        id,
        name,
        category: category.to_string(),
        description: comment.unwrap_or_else(|| format!("Launch {}", program)),
        program,
        args,
        is_internal_file_browser: false,
    })
}

pub fn parse_exec_tokens(exec: &str) -> Option<(String, Vec<String>)> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;

    for ch in exec.chars() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }

    // Strip freedesktop field codes (%u, %U, %f, %F, %i, %c, %k, etc.)
    let cleaned: Vec<String> = tokens
        .into_iter()
        .filter(|tok| !(tok.starts_with('%') && tok.len() == 2))
        .collect();

    let mut iter = cleaned.into_iter();
    let program = iter.next()?;
    let args: Vec<String> = iter.collect();
    Some((program, args))
}

fn map_desktop_category(raw: &str) -> &'static str {
    let lower = raw.to_lowercase();
    if lower.contains("development") || lower.contains("ide") || lower.contains("debugger") {
        "Developer"
    } else if lower.contains("graphics")
        || lower.contains("audiovideo")
        || lower.contains("audio")
        || lower.contains("video")
        || lower.contains("photography")
    {
        "Creative"
    } else if lower.contains("system") || lower.contains("settings") || lower.contains("monitor") {
        "System"
    } else {
        "Tools"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_by_category_and_search_query() {
        let catalog = default_catalog();
        let dev_apps = filter_apps(&catalog, "", "Developer");
        assert!(!dev_apps.is_empty());
        assert!(dev_apps.iter().all(|a| a.category == "Developer"));

        let matches = filter_apps(&catalog, "flowork", "All Apps");
        assert_eq!(matches.len(), 1);
        assert!(matches[0].is_internal_file_browser);
    }

    #[test]
    fn parses_desktop_exec_without_field_codes() {
        let parsed = parse_exec_tokens("/usr/bin/code --new-window %F").expect("should parse");
        assert_eq!(parsed.0, "/usr/bin/code");
        assert_eq!(parsed.1, vec!["--new-window"]);
    }

    #[test]
    fn rejects_unsafe_shell_metacharacters_in_program() {
        let bad = AppItem {
            id: "bad".into(),
            name: "Bad App".into(),
            category: "Tools".into(),
            description: String::new(),
            program: "echo; rm -rf /".into(),
            args: Vec::new(),
            is_internal_file_browser: false,
        };
        let err = launch_application(&bad).unwrap_err();
        assert!(err.contains("unsafe characters"));
    }

    #[test]
    fn internal_file_browser_returns_internal_outcome() {
        let files = default_catalog()
            .into_iter()
            .find(|a| a.is_internal_file_browser)
            .expect("Flowork Files entry exists");
        assert_eq!(
            launch_application(&files),
            Ok(LaunchOutcome::OpenFileBrowser)
        );
    }

    #[test]
    fn nested_app_launch_uses_private_wayland_and_dbus_sessions() {
        let app = AppItem {
            id: "test".into(),
            name: "Test App".into(),
            category: "Tools".into(),
            description: String::new(),
            program: "test-app".into(),
            args: vec!["--new-window".into()],
            is_internal_file_browser: false,
        };

        let command = application_command(&app, Some("wayland-flowork"), Some(":9"), None);

        assert_eq!(command.get_program(), "dbus-run-session");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec!["--", "test-app", "--new-window"]
        );
        let envs = command.get_envs().collect::<Vec<_>>();
        assert!(envs.iter().any(|(key, value)| *key == "WAYLAND_DISPLAY"
            && *value == Some(std::ffi::OsStr::new("wayland-flowork"))));
        assert!(envs
            .iter()
            .any(|(key, value)| *key == "DISPLAY" && *value == Some(std::ffi::OsStr::new(":9"))));
        assert!(envs.iter().any(|(key, value)| {
            *key == "GDK_BACKEND" && *value == Some(std::ffi::OsStr::new("wayland,x11"))
        }));
        assert!(envs.iter().any(|(key, value)| {
            *key == "ELECTRON_OZONE_PLATFORM_HINT" && *value == Some(std::ffi::OsStr::new("auto"))
        }));
        for key in ["QT_QPA_PLATFORM", "SDL_VIDEODRIVER"] {
            assert!(envs
                .iter()
                .any(|(name, value)| *name == key && value.is_none()));
        }
    }

    #[test]
    fn nested_chrome_launch_forces_wayland_and_uses_the_desktop_profile() {
        let app = AppItem {
            id: "google-chrome".into(),
            name: "Google Chrome".into(),
            category: "Tools".into(),
            description: String::new(),
            program: "google-chrome-stable".into(),
            args: vec![
                "--ozone-platform=x11".into(),
                "--user-data-dir=/home/user/.config/chrome".into(),
                "--new-window".into(),
            ],
            is_internal_file_browser: false,
        };
        let profile_dir = Path::new("/run/user/1000/flowork-nested-chrome-42");

        let command =
            application_command(&app, Some("wayland-flowork"), Some(":9"), Some(profile_dir));

        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![
                "--",
                "google-chrome-stable",
                "--new-window",
                "--ozone-platform=wayland",
            ]
        );
    }

    #[test]
    fn nested_vscode_launch_uses_a_private_profile_and_new_wayland_window() {
        let app = AppItem {
            id: "code".into(),
            name: "Visual Studio Code".into(),
            category: "Developer".into(),
            description: String::new(),
            program: "/usr/share/code/code".into(),
            args: vec![
                "--reuse-window".into(),
                "--user-data-dir=/home/user/.config/Code".into(),
                "--file-write".into(),
            ],
            is_internal_file_browser: false,
        };
        let profile_dir = Path::new("/run/user/1000/flowork-nested-vscode-42");

        let command =
            application_command(&app, Some("wayland-flowork"), Some(":9"), Some(profile_dir));

        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![
                "--",
                "/usr/share/code/code",
                "--file-write",
                "--new-window",
                "--ozone-platform=wayland",
                "--user-data-dir=/run/user/1000/flowork-nested-vscode-42",
            ]
        );
    }

    #[test]
    fn normal_app_launch_does_not_wrap_or_override_environment() {
        let app = AppItem {
            id: "test".into(),
            name: "Test App".into(),
            category: "Tools".into(),
            description: String::new(),
            program: "test-app".into(),
            args: vec!["--new-window".into()],
            is_internal_file_browser: false,
        };

        let command = application_command(&app, None, None, None);

        assert_eq!(command.get_program(), "test-app");
        assert_eq!(command.get_args().collect::<Vec<_>>(), vec!["--new-window"]);
        assert!(command.get_envs().next().is_none());
    }
}
