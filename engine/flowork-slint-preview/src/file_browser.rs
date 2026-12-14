use std::collections::{BTreeMap, HashSet};
use std::env;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local};

const MAX_PREVIEW_BYTES: usize = 16 * 1024;
const MAX_PREVIEW_LINES: usize = 70;
const MAX_IMAGE_PREVIEW_BYTES: u64 = 10 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 50_000;
const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Grid,
    List,
    Spatial,
}

impl ViewMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ViewMode::Grid => "grid",
            ViewMode::List => "list",
            ViewMode::Spatial => "spatial",
        }
    }

    pub fn from_str(raw: &str) -> Self {
        match raw.to_lowercase().as_str() {
            "list" => ViewMode::List,
            "spatial" => ViewMode::Spatial,
            _ => ViewMode::Grid,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
    Name,
    Type,
    Size,
    Modified,
}

impl SortField {
    pub fn as_str(self) -> &'static str {
        match self {
            SortField::Name => "name",
            SortField::Type => "type",
            SortField::Size => "size",
            SortField::Modified => "modified",
        }
    }

    pub fn from_str(raw: &str) -> Self {
        match raw.to_lowercase().as_str() {
            "type" => SortField::Type,
            "size" => SortField::Size,
            "modified" => SortField::Modified,
            _ => SortField::Name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardMode {
    Copy,
    Cut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardPayload {
    pub source_paths: Vec<PathBuf>,
    pub mode: ClipboardMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    /// Fail with a structured conflict report so UI can prompt explicitly.
    Ask,
    /// Generate a non-colliding name like `file (copy).txt`.
    KeepBoth,
    /// Explicitly overwrite existing destination (only after user confirmation).
    Overwrite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteOutcome {
    Completed(Vec<PathBuf>),
    Conflict { conflicting_names: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsEntry {
    pub name: String,
    pub full_path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub symlink_target: Option<String>,
    pub size_bytes: u64,
    pub size_display: String,
    pub child_count: Option<usize>,
    pub type_label: String,
    pub icon_kind: String,
    pub spatial_group: String,
    pub modified_epoch: i64,
    pub modified_display: String,
    pub is_hidden: bool,
    pub is_text_editable: bool,
    pub is_image: bool,
    pub is_archive: bool,
    pub is_slint: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceEntry {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
    pub exists: bool,
    pub icon_kind: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StorageEntry {
    pub name: String,
    pub mount_point: PathBuf,
    pub usage_display: String,
    pub used_ratio: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FavoriteEntry {
    pub label: String,
    pub path: PathBuf,
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSummary {
    pub name: String,
    pub color_hex: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreadcrumbPart {
    pub label: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewInfo {
    pub title: String,
    pub type_label: String,
    pub size_display: String,
    pub modified_display: String,
    pub path_display: String,
    pub symlink_display: String,
    pub tags_display: String,
    pub preview_kind: String, // "text", "image", "folder", "binary", "multi", "empty"
    pub text_snippet: String,
    pub image_path: Option<PathBuf>,
    pub can_open_in_editor: bool,
    pub editor_reason: String,
    pub can_run_preview: bool,
    pub preview_reason: String,
    pub share_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCapabilities {
    pub gio_available: bool,
    pub tar_available: bool,
    pub unzip_available: bool,
    pub xdg_open_available: bool,
    pub slint_viewer_available: bool,
    pub preferred_editor: Option<(String, String)>,
    pub preferred_terminal: Option<(String, String)>,
    pub open_with_apps: Vec<(String, String)>,
    pub system_clipboard_tool: Option<String>,
}

impl ToolCapabilities {
    pub fn detect() -> Self {
        let editor_candidates = [
            ("VS Code", "code"),
            ("Zed", "zed"),
            ("Helix", "hx"),
            ("Neovim", "nvim"),
            ("Kate", "kate"),
            ("GEdit", "gedit"),
            ("Mousepad", "mousepad"),
            ("Micro", "micro"),
        ];

        let mut open_with_apps = Vec::new();
        let mut preferred_editor = None;
        for (label, bin) in editor_candidates {
            if command_exists(bin) {
                if preferred_editor.is_none() {
                    preferred_editor = Some((label.to_string(), bin.to_string()));
                }
                open_with_apps.push((label.to_string(), bin.to_string()));
            }
        }

        let extra_apps = [
            ("Slint Viewer", "slint-viewer"),
            ("GIMP", "gimp"),
            ("Inkscape", "inkscape"),
            ("Firefox", "firefox"),
            ("Chromium", "chromium"),
        ];
        for (label, bin) in extra_apps {
            if command_exists(bin) {
                open_with_apps.push((label.to_string(), bin.to_string()));
            }
        }

        let terminal_candidates = [
            ("Foot", "foot"),
            ("Kitty", "kitty"),
            ("Alacritty", "alacritty"),
            ("WezTerm", "wezterm"),
            ("GNOME Terminal", "gnome-terminal"),
            ("Konsole", "konsole"),
            ("XTerm", "xterm"),
        ];
        let preferred_terminal = terminal_candidates
            .iter()
            .find(|(_, bin)| command_exists(bin))
            .map(|(label, bin)| ((*label).to_string(), (*bin).to_string()));

        let system_clipboard_tool = ["wl-copy", "xclip", "xsel"]
            .iter()
            .find(|bin| command_exists(bin))
            .map(|bin| (*bin).to_string());

        Self {
            gio_available: command_exists("gio"),
            tar_available: command_exists("tar"),
            unzip_available: command_exists("unzip"),
            xdg_open_available: command_exists("xdg-open"),
            slint_viewer_available: command_exists("slint-viewer"),
            preferred_editor,
            preferred_terminal,
            open_with_apps,
            system_clipboard_tool,
        }
    }
}

pub fn command_exists(program: &str) -> bool {
    if program.is_empty() || program.contains(std::path::MAIN_SEPARATOR) {
        return Path::new(program).is_file();
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(program);
        candidate.is_file()
    })
}

pub fn home_directory() -> PathBuf {
    if let Ok(home) = env::var("HOME") {
        let candidate = PathBuf::from(home);
        if candidate.is_dir() {
            return candidate;
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
}

pub fn config_dir() -> PathBuf {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("flowork-preview");
        }
    }
    home_directory().join(".config").join("flowork-preview")
}

pub fn default_places() -> Vec<PlaceEntry> {
    let home = home_directory();
    let workspace_path = if home.join("Workspace").is_dir() {
        home.join("Workspace")
    } else if home.join("workspace").is_dir() {
        home.join("workspace")
    } else {
        home.join("Workspace")
    };

    let repos_path = if home.join("Repositories").is_dir() {
        home.join("Repositories")
    } else if home.join("repos").is_dir() {
        home.join("repos")
    } else {
        home.join("Repositories")
    };

    let defs = [
        ("home", "Home", home.clone(), "home"),
        ("workspace", "Workspace", workspace_path, "workspace"),
        ("projects", "Projects", home.join("Projects"), "projects"),
        (
            "downloads",
            "Downloads",
            home.join("Downloads"),
            "downloads",
        ),
        ("repositories", "Repositories", repos_path, "repo"),
    ];

    defs.into_iter()
        .map(|(id, label, path, icon_kind)| PlaceEntry {
            id: id.to_string(),
            label: label.to_string(),
            exists: path.is_dir(),
            path,
            icon_kind: icon_kind.to_string(),
        })
        .collect()
}

/// Reads real local storage volumes via `df -B1 -P` (direct executable invocation, no shell).
/// Returns an empty list if unavailable rather than inventing fake drives.
pub fn read_local_storage() -> Vec<StorageEntry> {
    let output = match Command::new("df")
        .args(["-B1", "-P", "-l"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => out,
        _ => return Vec::new(),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut volumes = Vec::new();
    let mut seen_mounts = HashSet::new();

    for line in stdout.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 6 {
            continue;
        }
        let fs_name = cols[0];
        if !fs_name.starts_with('/') {
            continue;
        }
        let total = match cols[1].parse::<u64>() {
            Ok(v) if v > 0 => v,
            _ => continue,
        };
        let used = cols[2].parse::<u64>().unwrap_or(0);
        let mount = cols[5..].join(" ");
        if mount.starts_with("/boot")
            || mount.starts_with("/snap")
            || mount.starts_with("/var/snap")
        {
            continue;
        }
        if !seen_mounts.insert(mount.clone()) {
            continue;
        }

        let mount_path = PathBuf::from(&mount);
        let label = if mount == "/" {
            "Root (/)".to_string()
        } else {
            mount_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| mount.clone())
        };

        let ratio = (used as f64 / total as f64).clamp(0.0, 1.0) as f32;
        volumes.push(StorageEntry {
            name: label,
            mount_point: mount_path,
            usage_display: format!("({} / {})", format_size(used), format_size(total)),
            used_ratio: ratio,
        });
    }

    volumes.truncate(4);
    volumes
}

pub fn build_breadcrumbs(dir: &Path) -> Vec<BreadcrumbPart> {
    let mut parts = Vec::new();
    let mut accum = PathBuf::new();

    for comp in dir.components() {
        match comp {
            Component::RootDir => {
                accum.push(Path::new("/"));
                parts.push(BreadcrumbPart {
                    label: "/".to_string(),
                    path: accum.clone(),
                });
            }
            Component::Prefix(prefix) => {
                accum.push(prefix.as_os_str());
                parts.push(BreadcrumbPart {
                    label: prefix.as_os_str().to_string_lossy().to_string(),
                    path: accum.clone(),
                });
            }
            Component::Normal(seg) => {
                accum.push(seg);
                parts.push(BreadcrumbPart {
                    label: seg.to_string_lossy().to_string(),
                    path: accum.clone(),
                });
            }
            Component::CurDir | Component::ParentDir => {}
        }
    }

    if parts.len() > 5 {
        let tail = parts.split_off(parts.len() - 4);
        let mut compact = vec![parts[0].clone()];
        compact.extend(tail);
        compact
    } else {
        parts
    }
}

pub fn validate_existing_dir(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("Directory path cannot be empty.".to_string());
    }
    let canonical = fs::canonicalize(path)
        .map_err(|err| format!("Cannot open '{}': {}", path.display(), err))?;
    if !canonical.is_dir() {
        return Err(format!("'{}' is not a directory.", canonical.display()));
    }
    Ok(canonical)
}

pub fn validate_entry_path_no_follow(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("Path cannot be empty.".to_string());
    }
    let file_name = path.file_name().ok_or_else(|| {
        format!(
            "Refused to operate on root or invalid path '{}'.",
            path.display()
        )
    })?;
    let parent = path
        .parent()
        .ok_or_else(|| format!("Path '{}' has no parent directory.", path.display()))?;
    let canonical_parent = fs::canonicalize(parent).map_err(|err| {
        format!(
            "Parent folder inaccessible for '{}': {}",
            path.display(),
            err
        )
    })?;
    let resolved = canonical_parent.join(file_name);
    fs::symlink_metadata(&resolved).map_err(|err| {
        format!(
            "Item '{}' not found or inaccessible: {}",
            resolved.display(),
            err
        )
    })?;
    Ok(resolved)
}

pub fn validate_new_item_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Name cannot be empty.".to_string());
    }
    if trimmed == "." || trimmed == ".." {
        return Err("Name cannot be '.' or '..'.".to_string());
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err("Name cannot contain path separators or null bytes.".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn list_directory_filtered(
    dir: &Path,
    query: &str,
    show_hidden: bool,
    sort_field: SortField,
    sort_asc: bool,
    tag_filter: Option<&str>,
    tag_map: &BTreeMap<PathBuf, Vec<(String, String)>>,
) -> Result<(PathBuf, Vec<FsEntry>), String> {
    let canonical_dir = validate_existing_dir(dir)?;
    let read_dir = fs::read_dir(&canonical_dir)
        .map_err(|err| format!("Failed to read '{}': {}", canonical_dir.display(), err))?;

    let q = query.trim().to_lowercase();
    let mut entries = Vec::new();

    for item in read_dir {
        let Ok(entry) = item else {
            continue;
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let is_hidden = name.starts_with('.');
        if is_hidden && !show_hidden {
            continue;
        }

        let Ok(sym_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let is_symlink = sym_meta.file_type().is_symlink();
        let symlink_target = if is_symlink {
            fs::read_link(&path)
                .ok()
                .map(|p| p.to_string_lossy().to_string())
        } else {
            None
        };

        // Follow target metadata only for display/navigation classification;
        // deletion ALWAYS checks symlink_metadata directly.
        let effective_meta = fs::metadata(&path).unwrap_or(sym_meta);
        let is_dir = effective_meta.is_dir();

        if !q.is_empty() && !name.to_lowercase().contains(&q) {
            continue;
        }

        if let Some(tag) = tag_filter {
            let matches_tag = tag_map
                .get(&path)
                .map(|tags| tags.iter().any(|(t, _)| t.eq_ignore_ascii_case(tag)))
                .unwrap_or(false);
            if !matches_tag {
                continue;
            }
        }

        let child_count = if is_dir && !is_symlink {
            count_direct_children(&path)
        } else {
            None
        };

        let size_bytes = if is_dir { 0 } else { effective_meta.len() };
        let size_display = if is_dir {
            match child_count {
                Some(1) => "1 item".to_string(),
                Some(n) => format!("{} items", n),
                None => "Folder".to_string(),
            }
        } else {
            format_size(size_bytes)
        };

        let (
            type_label,
            icon_kind,
            spatial_group,
            is_text_editable,
            is_image,
            is_archive,
            is_slint,
        ) = classify_entry(&path, is_dir, is_symlink);

        let modified_time = effective_meta.modified().ok();
        let modified_epoch = modified_time
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let modified_display = modified_time
            .map(format_modified_time)
            .unwrap_or_else(|| "Unknown".to_string());

        entries.push(FsEntry {
            name,
            full_path: path,
            is_dir,
            is_symlink,
            symlink_target,
            size_bytes,
            size_display,
            child_count,
            type_label,
            icon_kind,
            spatial_group,
            modified_epoch,
            modified_display,
            is_hidden,
            is_text_editable,
            is_image,
            is_archive,
            is_slint,
        });
    }

    sort_entries(&mut entries, sort_field, sort_asc);
    Ok((canonical_dir, entries))
}

pub fn sort_entries(entries: &mut [FsEntry], sort_field: SortField, asc: bool) {
    entries.sort_by(|a, b| {
        // Keep directories grouped before files for predictable browsing
        let dir_ord = b.is_dir.cmp(&a.is_dir);
        if dir_ord != std::cmp::Ordering::Equal {
            return dir_ord;
        }
        let field_ord = match sort_field {
            SortField::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortField::Type => a
                .type_label
                .to_lowercase()
                .cmp(&b.type_label.to_lowercase())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            SortField::Size => a
                .size_bytes
                .cmp(&b.size_bytes)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            SortField::Modified => a
                .modified_epoch
                .cmp(&b.modified_epoch)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        };
        if asc {
            field_ord
        } else {
            field_ord.reverse()
        }
    });
}

fn count_direct_children(dir: &Path) -> Option<usize> {
    let iter = fs::read_dir(dir).ok()?;
    Some(iter.take(10_000).count())
}

fn classify_entry(
    path: &Path,
    is_dir: bool,
    is_symlink: bool,
) -> (String, String, String, bool, bool, bool, bool) {
    if is_symlink && is_dir {
        return (
            "Symbolic Link (Folder)".to_string(),
            "folder-link".to_string(),
            "Directories".to_string(),
            false,
            false,
            false,
            false,
        );
    }
    if is_dir {
        return (
            "Directory".to_string(),
            "folder".to_string(),
            "Directories".to_string(),
            false,
            false,
            false,
            false,
        );
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    let suffix = if is_symlink { " (Link)" } else { "" };

    match ext.as_str() {
        "slint" => (
            format!("Slint Markup Component{}", suffix),
            "slint".to_string(),
            "Code & UI".to_string(),
            true,
            false,
            false,
            true,
        ),
        "rs" => (
            format!("Rust Source{}", suffix),
            "rust".to_string(),
            "Code & UI".to_string(),
            true,
            false,
            false,
            false,
        ),
        "json" | "toml" | "yaml" | "yml" | "ini" | "conf" => (
            format!("Configuration ({}){}", ext.to_uppercase(), suffix),
            "config".to_string(),
            "Config & Docs".to_string(),
            true,
            false,
            false,
            false,
        ),
        "md" | "txt" | "log" | "csv" | "xml" | "html" | "css" | "js" | "ts" | "tsx" | "py"
        | "sh" | "c" | "h" | "cpp" | "hpp" => (
            format!("Text / Source ({}){}", ext.to_uppercase(), suffix),
            "doc".to_string(),
            "Config & Docs".to_string(),
            true,
            false,
            false,
            false,
        ),
        "svg" | "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => (
            format!("Image ({}){}", ext.to_uppercase(), suffix),
            "image".to_string(),
            "Media & Assets".to_string(),
            ext == "svg",
            true,
            false,
            false,
        ),
        "zip" | "tar" | "gz" | "tgz" | "xz" | "zst" => (
            format!("Archive ({}){}", ext.to_uppercase(), suffix),
            "archive".to_string(),
            "Archives & Other".to_string(),
            false,
            false,
            true,
            false,
        ),
        _ => (
            if ext.is_empty() {
                format!("File{}", suffix)
            } else {
                format!("{} File{}", ext.to_uppercase(), suffix)
            },
            "doc".to_string(),
            "Archives & Other".to_string(),
            false,
            false,
            false,
            false,
        ),
    }
}

pub fn create_new_folder(parent_dir: &Path, folder_name: &str) -> Result<PathBuf, String> {
    let canonical_parent = validate_existing_dir(parent_dir)?;
    let valid_name = validate_new_item_name(folder_name)?;
    let target = canonical_parent.join(&valid_name);
    if target.exists() || fs::symlink_metadata(&target).is_ok() {
        return Err(format!("'{}' already exists in this folder.", valid_name));
    }
    fs::create_dir(&target)
        .map_err(|err| format!("Could not create folder '{}': {}", valid_name, err))?;
    Ok(target)
}

pub fn rename_entry(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let validated_src = validate_entry_path_no_follow(path)?;
    let valid_name = validate_new_item_name(new_name)?;
    let parent = validated_src
        .parent()
        .ok_or_else(|| "Item has no parent directory.".to_string())?;
    let dest = parent.join(&valid_name);

    if dest == validated_src {
        return Ok(dest);
    }
    if dest.exists() || fs::symlink_metadata(&dest).is_ok() {
        return Err(format!(
            "Cannot rename: '{}' already exists. Choose a different name.",
            valid_name
        ));
    }

    fs::rename(&validated_src, &dest)
        .map_err(|err| format!("Failed to rename to '{}': {}", valid_name, err))?;
    Ok(dest)
}

pub fn duplicate_entries(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    if paths.is_empty() {
        return Err("No items selected to duplicate.".to_string());
    }
    let mut created = Vec::new();
    for path in paths {
        let validated = validate_entry_path_no_follow(path)?;
        let parent = validated
            .parent()
            .ok_or_else(|| "Item has no parent folder.".to_string())?;
        let name = validated
            .file_name()
            .ok_or_else(|| "Invalid item name.".to_string())?;
        let dest = unique_destination_path(parent, name);
        copy_recursively_no_follow(&validated, &dest)?;
        created.push(dest);
    }
    Ok(created)
}

pub fn create_symlink_for(path: &Path) -> Result<PathBuf, String> {
    let validated = validate_entry_path_no_follow(path)?;
    let parent = validated
        .parent()
        .ok_or_else(|| "Item has no parent folder.".to_string())?;
    let orig_name = validated
        .file_name()
        .ok_or_else(|| "Invalid item name.".to_string())?
        .to_string_lossy();

    let mut link_path = parent.join(format!("{} (link)", orig_name));
    let mut idx = 2;
    while fs::symlink_metadata(&link_path).is_ok() {
        link_path = parent.join(format!("{} (link {})", orig_name, idx));
        idx += 1;
    }

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&validated, &link_path)
            .map_err(|err| format!("Failed to create symlink: {}", err))?;
        Ok(link_path)
    }
    #[cfg(not(unix))]
    {
        let _ = link_path;
        Err("Creating symbolic links is only implemented on Unix/Linux hosts.".to_string())
    }
}

pub fn paste_entries(
    clipboard: &ClipboardPayload,
    target_dir: &Path,
    policy: ConflictPolicy,
) -> Result<PasteOutcome, String> {
    if clipboard.source_paths.is_empty() {
        return Err("Clipboard is empty.".to_string());
    }
    let canonical_target_dir = validate_existing_dir(target_dir)?;

    let mut validated_sources = Vec::new();
    let mut conflicts = Vec::new();

    for raw_src in &clipboard.source_paths {
        let src = validate_entry_path_no_follow(raw_src)?;
        let src_meta = fs::symlink_metadata(&src)
            .map_err(|err| format!("Cannot inspect '{}': {}", src.display(), err))?;

        // Prevent pasting a real directory into itself or any nested subfolder
        if !src_meta.file_type().is_symlink() && src_meta.is_dir() {
            let canonical_src = fs::canonicalize(&src).unwrap_or_else(|_| src.clone());
            if canonical_target_dir == canonical_src
                || canonical_target_dir.starts_with(&canonical_src)
            {
                return Err(
                    "Cannot paste a folder into itself or one of its subfolders.".to_string(),
                );
            }
        }

        let name = src
            .file_name()
            .ok_or_else(|| "Source item has no valid filename.".to_string())?;
        let direct_dest = canonical_target_dir.join(name);
        if direct_dest != src && fs::symlink_metadata(&direct_dest).is_ok() {
            conflicts.push(name.to_string_lossy().to_string());
        }
        validated_sources.push(src);
    }

    if !conflicts.is_empty() && policy == ConflictPolicy::Ask {
        return Ok(PasteOutcome::Conflict {
            conflicting_names: conflicts,
        });
    }

    let mut created = Vec::new();
    for src in validated_sources {
        let name = src
            .file_name()
            .ok_or_else(|| "Source item has no valid filename.".to_string())?;
        let direct_dest = canonical_target_dir.join(name);

        let dest = if direct_dest == src {
            if clipboard.mode == ClipboardMode::Cut {
                created.push(src);
                continue;
            }
            unique_destination_path(&canonical_target_dir, name)
        } else if fs::symlink_metadata(&direct_dest).is_ok() {
            match policy {
                ConflictPolicy::KeepBoth => unique_destination_path(&canonical_target_dir, name),
                ConflictPolicy::Overwrite => {
                    delete_entry_permanently(&direct_dest)?;
                    direct_dest
                }
                ConflictPolicy::Ask => unreachable!("handled above"),
            }
        } else {
            direct_dest
        };

        match clipboard.mode {
            ClipboardMode::Copy => {
                copy_recursively_no_follow(&src, &dest)?;
            }
            ClipboardMode::Cut => {
                if fs::rename(&src, &dest).is_err() {
                    copy_recursively_no_follow(&src, &dest)?;
                    delete_entry_permanently(&src)?;
                }
            }
        }
        created.push(dest);
    }

    Ok(PasteOutcome::Completed(created))
}

/// Moves one or more paths to the desktop Trash using `gio trash` (direct invocation, no shell).
pub fn move_to_trash(paths: &[PathBuf], caps: &ToolCapabilities) -> Result<usize, String> {
    if paths.is_empty() {
        return Err("No items selected.".to_string());
    }
    if !caps.gio_available {
        return Err(
            "Move to Trash unavailable: 'gio' tool not found. Use Delete Permanently or install glib2/gio."
                .to_string(),
        );
    }

    let mut validated = Vec::with_capacity(paths.len());
    for p in paths {
        validated.push(validate_entry_path_no_follow(p)?);
    }

    let mut cmd = Command::new("gio");
    cmd.arg("trash").arg("--");
    for p in &validated {
        cmd.arg(p);
    }

    let output = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("Failed to invoke 'gio trash': {}", err))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "gio trash failed with non-zero exit code.".to_string()
        } else {
            format!("gio trash failed: {}", stderr)
        });
    }

    Ok(validated.len())
}

/// Permanently deletes a file, directory, or symbolic link WITHOUT following symlinks.
/// Deleting a symlink to a folder ONLY removes the symlink itself; target contents remain untouched.
pub fn delete_entry_permanently(path: &Path) -> Result<(), String> {
    let resolved = validate_entry_path_no_follow(path)?;
    if resolved.parent().is_none() {
        return Err("Refused to delete filesystem root.".to_string());
    }

    let meta = fs::symlink_metadata(&resolved)
        .map_err(|err| format!("Failed to inspect '{}': {}", resolved.display(), err))?;

    if meta.file_type().is_symlink() {
        // Critical symlink safety: remove ONLY the link, never recurse into its target!
        return fs::remove_file(&resolved)
            .map_err(|err| format!("Failed to remove symlink '{}': {}", resolved.display(), err));
    }

    if meta.is_dir() {
        fs::remove_dir_all(&resolved)
            .map_err(|err| format!("Failed to delete folder '{}': {}", resolved.display(), err))
    } else {
        fs::remove_file(&resolved)
            .map_err(|err| format!("Failed to delete file '{}': {}", resolved.display(), err))
    }
}

fn copy_recursively_no_follow(src: &Path, dst: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(src)
        .map_err(|err| format!("Failed to inspect '{}': {}", src.display(), err))?;

    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let target = fs::read_link(src)
                .map_err(|err| format!("Failed to read symlink '{}': {}", src.display(), err))?;
            std::os::unix::fs::symlink(target, dst)
                .map_err(|err| format!("Failed to copy symlink '{}': {}", src.display(), err))?;
            return Ok(());
        }
        #[cfg(not(unix))]
        {
            return Err("Copying symlinks is only supported on Unix/Linux hosts.".to_string());
        }
    }

    if meta.is_dir() {
        fs::create_dir(dst)
            .map_err(|err| format!("Failed to create folder '{}': {}", dst.display(), err))?;
        let children = fs::read_dir(src)
            .map_err(|err| format!("Failed to read folder '{}': {}", src.display(), err))?;
        for child in children {
            let child = child.map_err(|err| format!("Failed to read folder entry: {}", err))?;
            copy_recursively_no_follow(&child.path(), &dst.join(child.file_name()))?;
        }
    } else if meta.is_file() {
        let mut input = File::open(src)
            .map_err(|err| format!("Failed to open '{}': {}", src.display(), err))?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dst)
            .map_err(|err| format!("Failed to create copied file '{}': {}", dst.display(), err))?;
        io::copy(&mut input, &mut output).map_err(|err| {
            format!(
                "Failed to copy '{}' to '{}': {}",
                src.display(),
                dst.display(),
                err
            )
        })?;
    } else {
        return Err(format!(
            "Cannot copy unsupported filesystem item '{}'.",
            src.display()
        ));
    }
    Ok(())
}

pub fn compress_entries_tar_gz(
    paths: &[PathBuf],
    parent_dir: &Path,
    caps: &ToolCapabilities,
) -> Result<PathBuf, String> {
    if paths.is_empty() {
        return Err("No items selected to compress.".to_string());
    }
    if !caps.tar_available {
        return Err("Compress unavailable: 'tar' tool not found on host.".to_string());
    }

    let canonical_parent = validate_existing_dir(parent_dir)?;
    let mut names = Vec::with_capacity(paths.len());
    for p in paths {
        let validated = validate_entry_path_no_follow(p)?;
        let name = validated
            .file_name()
            .ok_or_else(|| "Invalid item name.".to_string())?
            .to_string_lossy()
            .to_string();
        names.push(name);
    }

    let base_name = if names.len() == 1 {
        format!("{}.tar.gz", names[0])
    } else {
        "archive.tar.gz".to_string()
    };
    let archive_path = unique_destination_path(&canonical_parent, OsStr::new(&base_name));

    let mut cmd = Command::new("tar");
    cmd.arg("-czf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&canonical_parent)
        .arg("--");
    for name in &names {
        cmd.arg(name);
    }

    let output = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("Failed to run 'tar': {}", err))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("Compression failed: {}", stderr));
    }

    Ok(archive_path)
}

pub fn extract_archive_here(
    archive_path: &Path,
    target_dir: &Path,
    _caps: &ToolCapabilities,
) -> Result<PathBuf, String> {
    let validated = validate_entry_path_no_follow(archive_path)?;
    let canonical_target = validate_existing_dir(target_dir)?;
    let metadata = fs::symlink_metadata(&validated).map_err(|err| {
        format!(
            "Failed to inspect archive '{}': {}",
            validated.display(),
            err
        )
    })?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("Only regular archive files can be extracted.".to_string());
    }

    let stem = validated
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "extracted".to_string());
    let clean_stem = stem.strip_suffix(".tar").unwrap_or(&stem).to_string();
    let extract_dir = unique_destination_path(&canonical_target, OsStr::new(&clean_stem));

    let ext = validated
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    if !matches!(ext.as_str(), "zip" | "tar" | "gz" | "tgz") {
        return Err(format!(
            "Unsupported archive format '.{}'. Safe extraction supports ZIP, TAR, and TAR.GZ archives.",
            ext
        ));
    }

    fs::create_dir(&extract_dir)
        .map_err(|err| format!("Could not create extraction folder: {}", err))?;

    let result = if ext == "zip" {
        extract_zip_archive(&validated, &extract_dir)
    } else if ext == "tar" {
        File::open(&validated)
            .map_err(|err| format!("Failed to open archive: {}", err))
            .and_then(|file| extract_tar_archive(file, &extract_dir))
    } else if matches!(ext.as_str(), "gz" | "tgz") {
        let file =
            File::open(&validated).map_err(|err| format!("Failed to open archive: {}", err))?;
        extract_tar_archive(flate2::read::GzDecoder::new(file), &extract_dir)
    } else {
        unreachable!("archive extensions validated above");
    };

    if let Err(err) = result {
        let cleanup = fs::remove_dir_all(&extract_dir);
        return match cleanup {
            Ok(()) => Err(err),
            Err(cleanup_err) => Err(format!(
                "{} (also failed to clean partial extraction '{}': {})",
                err,
                extract_dir.display(),
                cleanup_err
            )),
        };
    }

    Ok(extract_dir)
}

fn validate_archive_member_path(path: &Path) -> Result<PathBuf, String> {
    let mut safe_path = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => safe_path.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "Archive contains an unsafe path '{}'.",
                    path.display()
                ));
            }
        }
    }
    if safe_path.as_os_str().is_empty() {
        return Err("Archive contains an empty path.".to_string());
    }
    Ok(safe_path)
}

fn check_archive_limits(
    entry_count: usize,
    total_bytes: &mut u64,
    entry_bytes: u64,
) -> Result<(), String> {
    if entry_count > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "Archive exceeds the {}-entry safety limit.",
            MAX_ARCHIVE_ENTRIES
        ));
    }
    *total_bytes = total_bytes
        .checked_add(entry_bytes)
        .ok_or_else(|| "Archive size exceeds the safety limit.".to_string())?;
    if *total_bytes > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
        return Err(format!(
            "Archive exceeds the {} GiB uncompressed safety limit.",
            MAX_ARCHIVE_UNCOMPRESSED_BYTES / (1024 * 1024 * 1024)
        ));
    }
    Ok(())
}

fn extract_zip_archive(archive_path: &Path, target_dir: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|err| {
        format!(
            "Failed to open archive '{}': {}",
            archive_path.display(),
            err
        )
    })?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|err| format!("Invalid ZIP archive: {}", err))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "Archive exceeds the {}-entry safety limit.",
            MAX_ARCHIVE_ENTRIES
        ));
    }

    let mut total_bytes = 0;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| format!("Failed to read ZIP entry: {}", err))?;
        let relative = validate_archive_member_path(Path::new(entry.name()))?;
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170000;
            if file_type != 0 && file_type != 0o100000 && file_type != 0o040000 {
                return Err(format!(
                    "Archive contains a link or unsupported file type '{}'.",
                    relative.display()
                ));
            }
        }

        check_archive_limits(index + 1, &mut total_bytes, entry.size())?;
        let destination = target_dir.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&destination).map_err(|err| {
                format!(
                    "Failed to create extracted folder '{}': {}",
                    destination.display(),
                    err
                )
            })?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "Failed to create extraction path '{}': {}",
                    parent.display(),
                    err
                )
            })?;
        }
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .map_err(|err| {
                format!(
                    "Failed to create extracted file '{}': {}",
                    destination.display(),
                    err
                )
            })?;
        io::copy(&mut entry, &mut output).map_err(|err| {
            format!(
                "Failed to write extracted file '{}': {}",
                destination.display(),
                err
            )
        })?;
    }
    Ok(())
}

fn extract_tar_archive<R: Read>(reader: R, target_dir: &Path) -> Result<(), String> {
    let mut archive = tar::Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|err| format!("Invalid TAR archive: {}", err))?;
    let mut total_bytes = 0;
    for (index, entry) in entries.enumerate() {
        let mut entry = entry.map_err(|err| format!("Failed to read TAR entry: {}", err))?;
        let entry_type = entry.header().entry_type();
        if !entry_type.is_file() && !entry_type.is_dir() {
            return Err("Archive contains a link or unsupported file type.".to_string());
        }
        let relative = validate_archive_member_path(
            &entry
                .path()
                .map_err(|err| format!("Invalid TAR entry path: {}", err))?,
        )?;
        let entry_size = entry
            .header()
            .size()
            .map_err(|err| format!("Invalid TAR entry size: {}", err))?;
        check_archive_limits(index + 1, &mut total_bytes, entry_size)?;

        let destination = target_dir.join(relative);
        if entry_type.is_dir() {
            fs::create_dir_all(&destination).map_err(|err| {
                format!(
                    "Failed to create extracted folder '{}': {}",
                    destination.display(),
                    err
                )
            })?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "Failed to create extraction path '{}': {}",
                    parent.display(),
                    err
                )
            })?;
        }
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .map_err(|err| {
                format!(
                    "Failed to create extracted file '{}': {}",
                    destination.display(),
                    err
                )
            })?;
        let copied = io::copy(&mut entry, &mut output).map_err(|err| {
            format!(
                "Failed to write extracted file '{}': {}",
                destination.display(),
                err
            )
        })?;
        if copied != entry_size {
            return Err(format!(
                "Archive entry '{}' was truncated.",
                destination.display()
            ));
        }
    }
    Ok(())
}

pub fn open_with_default_app(path: &Path, caps: &ToolCapabilities) -> Result<String, String> {
    let validated = validate_entry_path_no_follow(path)?;
    if !caps.xdg_open_available {
        return Err("Default app opener ('xdg-open') not found on this host.".to_string());
    }
    Command::new("xdg-open")
        .arg(&validated)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Failed to open '{}': {}", validated.display(), err))?;
    Ok(format!(
        "Opened '{}'",
        validated
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| validated.display().to_string())
    ))
}

pub fn open_with_program(path: &Path, program: &str) -> Result<String, String> {
    let validated = validate_entry_path_no_follow(path)?;
    if program.trim().is_empty()
        || program
            .chars()
            .any(|c| matches!(c, ';' | '|' | '&' | '$' | '`' | '\n' | '\r'))
    {
        return Err("Refused to run invalid application executable.".to_string());
    }
    if !command_exists(program) {
        return Err(format!(
            "Application '{}' is not installed on this host.",
            program
        ));
    }

    Command::new(program)
        .arg(&validated)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Failed to launch '{}': {}", program, err))?;

    Ok(format!("Opened in {}", program))
}

pub fn run_safe_preview(entry: &FsEntry, caps: &ToolCapabilities) -> Result<String, String> {
    if entry.is_dir {
        return Err("Run Preview is only available for supported files, not folders.".to_string());
    }
    if entry.is_slint {
        if !caps.slint_viewer_available {
            return Err(
                "Run Preview for .slint requires 'slint-viewer' installed in PATH.".to_string(),
            );
        }
        return open_with_program(&entry.full_path, "slint-viewer");
    }
    if entry.is_image {
        return open_with_default_app(&entry.full_path, caps);
    }
    Err(format!(
        "Run Preview is not supported for '{}' (arbitrary scripts/binaries are never executed).",
        entry.type_label
    ))
}

pub fn open_terminal_in_dir(dir: &Path, caps: &ToolCapabilities) -> Result<String, String> {
    let canonical = validate_existing_dir(dir)?;
    let Some((label, bin)) = &caps.preferred_terminal else {
        return Err("No supported terminal emulator found in PATH.".to_string());
    };

    Command::new(bin)
        .current_dir(&canonical)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Failed to launch {}: {}", label, err))?;

    Ok(format!("Opened {} in {}", label, canonical.display()))
}

pub fn copy_path_to_clipboard(path: &Path, caps: &ToolCapabilities) -> Result<String, String> {
    let text = path.to_string_lossy().to_string();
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
                return Ok(format!(
                    "Copied path to system clipboard ({}): {}",
                    tool, text
                ));
            }
        }
    }
    Ok(format!(
        "Copied path to internal buffer only (no wl-copy/xclip/xsel): {}",
        text
    ))
}

/// Safely reads a bounded UTF-8 text preview without executing any file contents.
pub fn read_safe_text_preview(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|err| format!("Cannot read preview: {}", err))?;
    if meta.is_dir() {
        return Err("Directories do not have a text preview.".to_string());
    }

    let mut file = File::open(path).map_err(|err| format!("Cannot open file: {}", err))?;
    let mut buffer = vec![0u8; MAX_PREVIEW_BYTES.min(meta.len() as usize)];
    let n = file
        .read(&mut buffer)
        .map_err(|err| format!("Failed to read file: {}", err))?;
    buffer.truncate(n);

    // Reject obvious binary files containing NUL bytes
    if buffer.contains(&0u8) {
        return Err("Binary file (preview suppressed for safety).".to_string());
    }

    let decoded = String::from_utf8_lossy(&buffer);
    let mut lines: Vec<&str> = decoded.lines().take(MAX_PREVIEW_LINES).collect();
    let truncated =
        (meta.len() as usize) > MAX_PREVIEW_BYTES || decoded.lines().count() > MAX_PREVIEW_LINES;
    if truncated {
        lines.push("... [truncated safely at preview limit]");
    }
    Ok(lines.join("\n"))
}

pub fn build_preview_info(
    current_dir: &Path,
    entries: &[FsEntry],
    selected_paths: &[PathBuf],
    tag_map: &BTreeMap<PathBuf, Vec<(String, String)>>,
    caps: &ToolCapabilities,
) -> PreviewInfo {
    let share_reason =
        "Share unavailable (xdg-desktop-portal backend belum tersambung)".to_string();

    if selected_paths.is_empty() {
        let dir_name = current_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| current_dir.display().to_string());
        return PreviewInfo {
            title: format!("Folder: {}", dir_name),
            type_label: "Directory".to_string(),
            size_display: format!("{} visible items", entries.len()),
            modified_display: "—".to_string(),
            path_display: current_dir.display().to_string(),
            symlink_display: String::new(),
            tags_display: String::new(),
            preview_kind: "empty".to_string(),
            text_snippet: "Select a file or folder to inspect metadata and safe preview."
                .to_string(),
            image_path: None,
            can_open_in_editor: false,
            editor_reason: "Select a supported text/code file first".to_string(),
            can_run_preview: false,
            preview_reason: "Select a supported .slint or image file first".to_string(),
            share_reason,
        };
    }

    if selected_paths.len() > 1 {
        let total_bytes: u64 = entries
            .iter()
            .filter(|e| selected_paths.contains(&e.full_path))
            .map(|e| e.size_bytes)
            .sum();
        return PreviewInfo {
            title: format!("{} items selected", selected_paths.len()),
            type_label: "Multiple Items".to_string(),
            size_display: format_size(total_bytes),
            modified_display: "Various".to_string(),
            path_display: current_dir.display().to_string(),
            symlink_display: String::new(),
            tags_display: String::new(),
            preview_kind: "multi".to_string(),
            text_snippet: format!(
                "{} items selected. Right-click or press Shift+F10 / Menu for batch actions.",
                selected_paths.len()
            ),
            image_path: None,
            can_open_in_editor: false,
            editor_reason: "Select a single text/code file to open in editor".to_string(),
            can_run_preview: false,
            preview_reason: "Select a single previewable file".to_string(),
            share_reason,
        };
    }

    let Some(entry) = entries.iter().find(|e| e.full_path == selected_paths[0]) else {
        return build_preview_info(current_dir, entries, &[], tag_map, caps);
    };

    let tags_display = tag_map
        .get(&entry.full_path)
        .map(|list| {
            list.iter()
                .map(|(t, _)| t.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();

    let symlink_display = entry
        .symlink_target
        .as_ref()
        .map(|t| format!("-> {}", t))
        .unwrap_or_default();

    let (can_open_in_editor, editor_reason) = if !entry.is_text_editable {
        (false, "Only text/code files can open in editor".to_string())
    } else if let Some((label, _)) = &caps.preferred_editor {
        (true, format!("Open in {}", label))
    } else {
        (
            false,
            "No supported code editor detected in PATH".to_string(),
        )
    };

    let (can_run_preview, preview_reason) = if entry.is_slint {
        if caps.slint_viewer_available {
            (true, "Launch slint-viewer preview".to_string())
        } else {
            (false, "slint-viewer not found in PATH".to_string())
        }
    } else if entry.is_image && caps.xdg_open_available {
        (true, "Open image in system viewer".to_string())
    } else {
        (
            false,
            "Preview runner only supports .slint (with slint-viewer) or images".to_string(),
        )
    };

    let (preview_kind, text_snippet, image_path) = if entry.is_dir {
        (
            "folder".to_string(),
            format!(
                "Directory containing {}.\nDouble-click or press Enter to open.",
                entry.size_display
            ),
            None,
        )
    } else if entry.is_image && entry.size_bytes <= MAX_IMAGE_PREVIEW_BYTES {
        let snippet = if entry.is_text_editable {
            read_safe_text_preview(&entry.full_path).unwrap_or_default()
        } else {
            format!("Image file: {} ({})", entry.name, entry.size_display)
        };
        ("image".to_string(), snippet, Some(entry.full_path.clone()))
    } else if entry.is_text_editable {
        match read_safe_text_preview(&entry.full_path) {
            Ok(snippet) => ("text".to_string(), snippet, None),
            Err(reason) => ("binary".to_string(), reason, None),
        }
    } else {
        (
            "binary".to_string(),
            format!(
                "No inline text preview for {}.\nFile contents are never executed automatically.",
                entry.type_label
            ),
            None,
        )
    };

    PreviewInfo {
        title: format!("File Preview: {}", entry.name),
        type_label: entry.type_label.clone(),
        size_display: entry.size_display.clone(),
        modified_display: entry.modified_display.clone(),
        path_display: entry.full_path.display().to_string(),
        symlink_display,
        tags_display,
        preview_kind,
        text_snippet,
        image_path,
        can_open_in_editor,
        editor_reason,
        can_run_preview,
        preview_reason,
        share_reason,
    }
}

// --- Real persisted Favorites & Tags (zero extra crates) ---

pub fn load_favorites(config_root: &Path) -> Vec<FavoriteEntry> {
    let file = config_root.join("favorites.txt");
    let Ok(raw) = fs::read_to_string(file) else {
        return Vec::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let path = PathBuf::from(line);
            let label = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| line.to_string());
            FavoriteEntry {
                label,
                exists: path.exists(),
                path,
            }
        })
        .collect()
}

pub fn toggle_favorite(config_root: &Path, target: &Path) -> Result<bool, String> {
    let mut favs = load_favorites(config_root);
    let was_present = favs.iter().any(|f| f.path == target);
    if was_present {
        favs.retain(|f| f.path != target);
    } else {
        let label = target
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| target.display().to_string());
        favs.push(FavoriteEntry {
            label,
            path: target.to_path_buf(),
            exists: target.exists(),
        });
    }

    fs::create_dir_all(config_root)
        .map_err(|err| format!("Failed to create config directory: {}", err))?;
    let serialized: String = favs
        .iter()
        .map(|f| format!("{}\n", f.path.display()))
        .collect();
    fs::write(config_root.join("favorites.txt"), serialized)
        .map_err(|err| format!("Failed to persist favorites: {}", err))?;
    Ok(!was_present)
}

pub fn load_tags(config_root: &Path) -> BTreeMap<PathBuf, Vec<(String, String)>> {
    let file = config_root.join("tags.tsv");
    let Ok(raw) = fs::read_to_string(file) else {
        return BTreeMap::new();
    };
    let mut map: BTreeMap<PathBuf, Vec<(String, String)>> = BTreeMap::new();
    for line in raw.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() == 3 {
            let path = PathBuf::from(parts[0]);
            let entry = map.entry(path).or_default();
            if !entry.iter().any(|(t, _)| t == parts[1]) {
                entry.push((parts[1].to_string(), parts[2].to_string()));
            }
        }
    }
    map
}

pub fn toggle_tag(
    config_root: &Path,
    targets: &[PathBuf],
    tag_name: &str,
    color_hex: &str,
) -> Result<(), String> {
    let mut map = load_tags(config_root);
    for target in targets {
        let list = map.entry(target.clone()).or_default();
        if let Some(pos) = list.iter().position(|(t, _)| t == tag_name) {
            list.remove(pos);
        } else {
            list.push((tag_name.to_string(), color_hex.to_string()));
        }
        if list.is_empty() {
            map.remove(target);
        }
    }
    save_tags(config_root, &map)
}

pub fn clear_tags(config_root: &Path, targets: &[PathBuf]) -> Result<(), String> {
    let mut map = load_tags(config_root);
    for target in targets {
        map.remove(target);
    }
    save_tags(config_root, &map)
}

fn save_tags(
    config_root: &Path,
    map: &BTreeMap<PathBuf, Vec<(String, String)>>,
) -> Result<(), String> {
    fs::create_dir_all(config_root)
        .map_err(|err| format!("Failed to create config directory: {}", err))?;
    let mut out = String::new();
    for (path, tags) in map {
        for (tag, color) in tags {
            out.push_str(&format!("{}\t{}\t{}\n", path.display(), tag, color));
        }
    }
    fs::write(config_root.join("tags.tsv"), out)
        .map_err(|err| format!("Failed to persist tags: {}", err))
}

pub fn summarize_tags(map: &BTreeMap<PathBuf, Vec<(String, String)>>) -> Vec<TagSummary> {
    let mut counts: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for tags in map.values() {
        for (name, color) in tags {
            let entry = counts
                .entry(name.clone())
                .or_insert_with(|| (color.clone(), 0));
            entry.1 += 1;
        }
    }
    counts
        .into_iter()
        .map(|(name, (color_hex, count))| TagSummary {
            name,
            color_hex,
            count,
        })
        .collect()
}

// --- Multi-selection helper logic (tested directly) ---

pub fn apply_item_click(
    entries: &[FsEntry],
    selected: &mut Vec<PathBuf>,
    anchor_index: &mut Option<usize>,
    clicked_index: usize,
    ctrl_held: bool,
    shift_held: bool,
) {
    let Some(entry) = entries.get(clicked_index) else {
        return;
    };

    if shift_held {
        if let Some(anchor) = *anchor_index {
            let start = anchor.min(clicked_index);
            let end = anchor
                .max(clicked_index)
                .min(entries.len().saturating_sub(1));
            selected.clear();
            for item in &entries[start..=end] {
                selected.push(item.full_path.clone());
            }
            return;
        }
    }

    if ctrl_held {
        if let Some(pos) = selected.iter().position(|p| p == &entry.full_path) {
            selected.remove(pos);
        } else {
            selected.push(entry.full_path.clone());
        }
        *anchor_index = Some(clicked_index);
    } else {
        selected.clear();
        selected.push(entry.full_path.clone());
        *anchor_index = Some(clicked_index);
    }
}

/// Right-clicking an item selects it first, WITHOUT clearing an existing multi-selection
/// if that item is already part of the multi-selection.
pub fn apply_right_click_selection(
    entries: &[FsEntry],
    selected: &mut Vec<PathBuf>,
    anchor_index: &mut Option<usize>,
    clicked_index: usize,
) {
    let Some(entry) = entries.get(clicked_index) else {
        return;
    };
    if selected.contains(&entry.full_path) {
        return;
    }
    selected.clear();
    selected.push(entry.full_path.clone());
    *anchor_index = Some(clicked_index);
}

fn unique_destination_path(target_dir: &Path, original_name: &OsStr) -> PathBuf {
    let candidate = target_dir.join(original_name);
    if fs::symlink_metadata(&candidate).is_err() {
        return candidate;
    }

    let original = original_name.to_string_lossy();
    let (stem, ext) = match original.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{}", e)),
        _ => (original.to_string(), String::new()),
    };

    for counter in 1..=9999 {
        let suffix = if counter == 1 {
            format!("{} (copy){}", stem, ext)
        } else {
            format!("{} (copy {}){}", stem, counter, ext)
        };
        let next = target_dir.join(suffix);
        if fs::symlink_metadata(&next).is_err() {
            return next;
        }
    }

    target_dir.join(format!("{}_copy{}", stem, ext))
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.1} TB", b / TB)
    } else if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

fn format_modified_time(time: SystemTime) -> String {
    if let Ok(elapsed) = SystemTime::now().duration_since(time) {
        let secs = elapsed.as_secs();
        if secs < 60 {
            return "Just now".to_string();
        }
        if secs < 3600 {
            let mins = secs / 60;
            return if mins == 1 {
                "1 min ago".to_string()
            } else {
                format!("{} mins ago", mins)
            };
        }
        if secs < 86_400 {
            let hrs = secs / 3600;
            return if hrs == 1 {
                "1 hour ago".to_string()
            } else {
                format!("{} hours ago", hrs)
            };
        }
    }
    let dt: DateTime<Local> = time.into();
    dt.format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_temp_sandbox(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock valid")
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "flowork_fm_test_{}_{}_{}",
            label,
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&dir).expect("create sandbox dir");
        dir
    }

    fn archive_test_caps() -> ToolCapabilities {
        ToolCapabilities {
            gio_available: false,
            tar_available: false,
            unzip_available: false,
            xdg_open_available: false,
            slint_viewer_available: false,
            preferred_editor: None,
            preferred_terminal: None,
            open_with_apps: Vec::new(),
            system_clipboard_tool: None,
        }
    }

    #[test]
    fn extracts_safe_zip_and_rejects_parent_traversal() {
        let root = make_temp_sandbox("zip_extract");
        let archive_path = root.join("safe.zip");
        let mut archive = zip::ZipWriter::new(File::create(&archive_path).unwrap());
        archive
            .start_file("folder/readme.txt", zip::write::FileOptions::default())
            .unwrap();
        archive.write_all(b"safe content").unwrap();
        archive.finish().unwrap();

        let extracted =
            extract_archive_here(&archive_path, &root, &archive_test_caps()).expect("extract zip");
        assert_eq!(
            fs::read(extracted.join("folder/readme.txt")).unwrap(),
            b"safe content"
        );

        let malicious_path = root.join("malicious.zip");
        let mut archive = zip::ZipWriter::new(File::create(&malicious_path).unwrap());
        archive
            .start_file("../escape.txt", zip::write::FileOptions::default())
            .unwrap();
        archive.write_all(b"outside").unwrap();
        archive.finish().unwrap();

        let err = extract_archive_here(&malicious_path, &root, &archive_test_caps()).unwrap_err();
        assert!(err.contains("unsafe path"));
        assert!(!root.join("escape.txt").exists());
        assert!(!root.join("malicious").exists());

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_in_tar_archives() {
        let root = make_temp_sandbox("tar_symlink");
        let archive_path = root.join("links.tar");
        let mut builder = tar::Builder::new(File::create(&archive_path).unwrap());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_link_name("../outside").unwrap();
        header.set_cksum();
        builder
            .append_data(&mut header, "link", io::empty())
            .unwrap();
        builder.finish().unwrap();

        let err = extract_archive_here(&archive_path, &root, &archive_test_caps()).unwrap_err();
        assert!(err.contains("link or unsupported"));
        assert!(!root.join("outside").exists());
        assert!(!root.join("links").exists());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn copy_does_not_overwrite_existing_files() {
        let root = make_temp_sandbox("copy_no_overwrite");
        let source = root.join("source.txt");
        let destination = root.join("destination.txt");
        fs::write(&source, b"source").unwrap();
        fs::write(&destination, b"keep").unwrap();

        assert!(copy_recursively_no_follow(&source, &destination).is_err());
        assert_eq!(fs::read(destination).unwrap(), b"keep");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lists_folders_before_files_respects_hidden_and_sort() {
        let root = make_temp_sandbox("list_sort");
        fs::create_dir(root.join("components")).unwrap();
        fs::write(root.join(".secret"), b"hidden").unwrap();
        fs::write(root.join("b.rs"), b"fn main() {}").unwrap();
        fs::write(root.join("a.slint"), b"export component X {}").unwrap();

        let empty_tags = BTreeMap::new();
        let (_, visible) =
            list_directory_filtered(&root, "", false, SortField::Name, true, None, &empty_tags)
                .expect("list ok");
        assert_eq!(visible.len(), 3);
        assert!(visible[0].is_dir);
        assert_eq!(visible[1].name, "a.slint");
        assert_eq!(visible[2].name, "b.rs");

        let (_, with_hidden) =
            list_directory_filtered(&root, "", true, SortField::Name, true, None, &empty_tags)
                .expect("list hidden ok");
        assert_eq!(with_hidden.len(), 4);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn right_click_selects_unselected_item_and_preserves_existing_multi_selection() {
        let root = make_temp_sandbox("rclick_select");
        let f1 = root.join("one.rs");
        let f2 = root.join("two.rs");
        let f3 = root.join("three.rs");
        fs::write(&f1, b"1").unwrap();
        fs::write(&f2, b"2").unwrap();
        fs::write(&f3, b"3").unwrap();

        let empty_tags = BTreeMap::new();
        let (_, entries) =
            list_directory_filtered(&root, "", false, SortField::Name, true, None, &empty_tags)
                .unwrap();

        let mut selected = Vec::new();
        let mut anchor = None;

        // Multi-select index 0 and 1
        apply_item_click(&entries, &mut selected, &mut anchor, 0, false, false);
        apply_item_click(&entries, &mut selected, &mut anchor, 1, true, false);
        assert_eq!(selected.len(), 2);

        // Right-clicking index 1 (already selected) must preserve both selected items
        apply_right_click_selection(&entries, &mut selected, &mut anchor, 1);
        assert_eq!(selected.len(), 2);

        // Right-clicking index 2 (not selected) must select index 2
        apply_right_click_selection(&entries, &mut selected, &mut anchor, 2);
        assert_eq!(selected, vec![entries[2].full_path.clone()]);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn paste_detects_name_conflict_without_overwriting_and_supports_keep_both() {
        let root = make_temp_sandbox("conflict");
        let src = root.join("main.slint");
        let dest_dir = root.join("target");
        fs::create_dir(&dest_dir).unwrap();
        fs::write(&src, b"new content").unwrap();
        fs::write(dest_dir.join("main.slint"), b"original content").unwrap();

        let clipboard = ClipboardPayload {
            source_paths: vec![src.clone()],
            mode: ClipboardMode::Copy,
        };

        // Ask policy must report conflict and NOT overwrite existing file
        let ask_result = paste_entries(&clipboard, &dest_dir, ConflictPolicy::Ask).unwrap();
        assert_eq!(
            ask_result,
            PasteOutcome::Conflict {
                conflicting_names: vec!["main.slint".to_string()]
            }
        );
        assert_eq!(
            fs::read(dest_dir.join("main.slint")).unwrap(),
            b"original content"
        );

        // KeepBoth creates a safe copy without touching original
        let kept = paste_entries(&clipboard, &dest_dir, ConflictPolicy::KeepBoth).unwrap();
        match kept {
            PasteOutcome::Completed(paths) => {
                assert_eq!(paths.len(), 1);
                assert_ne!(paths[0], dest_dir.join("main.slint"));
                assert_eq!(fs::read(&paths[0]).unwrap(), b"new content");
            }
            _ => panic!("expected Completed"),
        }
        assert_eq!(
            fs::read(dest_dir.join("main.slint")).unwrap(),
            b"original content"
        );

        // Explicit Overwrite replaces existing file
        let overwritten = paste_entries(&clipboard, &dest_dir, ConflictPolicy::Overwrite).unwrap();
        assert!(matches!(overwritten, PasteOutcome::Completed(_)));
        assert_eq!(
            fs::read(dest_dir.join("main.slint")).unwrap(),
            b"new content"
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rename_duplicate_new_folder_and_self_paste_protection_work() {
        let root = make_temp_sandbox("ops");
        let created_dir = create_new_folder(&root, "assets").expect("new folder ok");
        assert!(created_dir.is_dir());
        assert!(create_new_folder(&root, "assets").is_err());
        assert!(create_new_folder(&root, "../escape").is_err());

        let file = root.join("notes.md");
        fs::write(&file, b"# Flowork").unwrap();
        let duped = duplicate_entries(&[file.clone()]).expect("duplicate ok");
        assert_eq!(duped.len(), 1);
        assert!(duped[0].exists());

        let renamed = rename_entry(&duped[0], "readme.md").expect("rename ok");
        assert_eq!(renamed.file_name().unwrap(), "readme.md");
        assert!(rename_entry(&file, "readme.md").is_err());

        // Self-paste rejection
        let child_dir = created_dir.join("sub");
        fs::create_dir(&child_dir).unwrap();
        let cb = ClipboardPayload {
            source_paths: vec![created_dir.clone()],
            mode: ClipboardMode::Copy,
        };
        let err = paste_entries(&cb, &child_dir, ConflictPolicy::KeepBoth).unwrap_err();
        assert!(err.contains("into itself"));

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn deleting_symlink_to_folder_only_removes_link_and_preserves_target() {
        let root = make_temp_sandbox("symlink_safety");
        let target_dir = root.join("important_dir");
        fs::create_dir(&target_dir).unwrap();
        let precious_file = target_dir.join("precious.rs");
        fs::write(&precious_file, b"pub fn keep_me() {}").unwrap();

        let link_path = create_symlink_for(&target_dir).expect("symlink created");
        assert!(fs::symlink_metadata(&link_path)
            .unwrap()
            .file_type()
            .is_symlink());

        // Permanent delete on the symlink MUST ONLY unlink the symlink itself
        delete_entry_permanently(&link_path).expect("unlink succeeds");
        assert!(fs::symlink_metadata(&link_path).is_err());
        assert!(target_dir.is_dir());
        assert!(precious_file.is_file());
        assert_eq!(fs::read(&precious_file).unwrap(), b"pub fn keep_me() {}");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn safe_text_preview_caps_large_files_and_rejects_binary() {
        let root = make_temp_sandbox("preview");
        let large = root.join("large.txt");
        let big_content = "line\n".repeat(5000);
        fs::write(&large, big_content.as_bytes()).unwrap();

        let snippet = read_safe_text_preview(&large).expect("preview ok");
        assert!(snippet.contains("truncated safely"));
        assert!(snippet.len() < big_content.len());

        let bin = root.join("data.bin");
        fs::write(&bin, [0u8, 159, 146, 150]).unwrap();
        let bin_err = read_safe_text_preview(&bin).unwrap_err();
        assert!(bin_err.contains("Binary file"));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn favorites_and_tags_persist_and_toggle_cleanly() {
        let root = make_temp_sandbox("persist");
        let cfg = root.join("cfg");
        let folder = root.join("Projects");
        fs::create_dir(&folder).unwrap();

        assert!(load_favorites(&cfg).is_empty());
        assert_eq!(toggle_favorite(&cfg, &folder).unwrap(), true);
        assert_eq!(load_favorites(&cfg).len(), 1);
        assert_eq!(toggle_favorite(&cfg, &folder).unwrap(), false);
        assert!(load_favorites(&cfg).is_empty());

        toggle_tag(&cfg, &[folder.clone()], "#rust", "#d68c54").unwrap();
        let tags = load_tags(&cfg);
        assert_eq!(summarize_tags(&tags).len(), 1);
        clear_tags(&cfg, &[folder]).unwrap();
        assert!(load_tags(&cfg).is_empty());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn delete_confirmation_cancellation_preserves_files_until_confirmed() {
        let root = make_temp_sandbox("delete_cancel");
        let target = root.join("keep_me.slint");
        fs::write(&target, b"export component Keep {}").unwrap();

        let mut pending = PendingDeleteState::default();
        pending.request(vec![("keep_me.slint".to_string(), target.clone())]);
        assert!(pending.is_open());
        assert_eq!(pending.summary_label(), "keep_me.slint");
        assert!(target.exists());

        // Cancelling delete MUST leave the file completely untouched
        pending.cancel();
        assert!(!pending.is_open());
        assert!(target.exists());

        // Re-requesting and confirming removes the file
        pending.request(vec![("keep_me.slint".to_string(), target.clone())]);
        let deleted = pending.confirm().expect("confirm delete ok");
        assert_eq!(deleted, 1);
        assert!(!pending.is_open());
        assert!(!target.exists());

        fs::remove_dir_all(&root).unwrap();
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PendingDeleteState {
    targets: Vec<(String, PathBuf)>,
}

impl PendingDeleteState {
    pub fn request(&mut self, targets: Vec<(String, PathBuf)>) {
        self.targets = targets;
    }

    pub fn is_open(&self) -> bool {
        !self.targets.is_empty()
    }

    pub fn summary_label(&self) -> String {
        match self.targets.len() {
            0 => String::new(),
            1 => self.targets[0].0.clone(),
            2 => format!("{} and {}", self.targets[0].0, self.targets[1].0),
            n => format!("{} and {} other items", self.targets[0].0, n - 1),
        }
    }

    pub fn target_paths(&self) -> Vec<PathBuf> {
        self.targets.iter().map(|(_, p)| p.clone()).collect()
    }

    pub fn cancel(&mut self) {
        self.targets.clear();
    }

    pub fn confirm(&mut self) -> Result<usize, String> {
        let items = std::mem::take(&mut self.targets);
        let mut count = 0;
        for (_, path) in items {
            delete_entry_permanently(&path)?;
            count += 1;
        }
        Ok(count)
    }
}
