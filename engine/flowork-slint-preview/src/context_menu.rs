use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::file_browser::{FsEntry, SortField, ToolCapabilities, ViewMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMenuKind {
    Item,
    EmptyArea,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuAction {
    pub id: String,
    pub label: String,
    pub shortcut: String,
    pub enabled: bool,
    pub danger: bool,
    pub separator_after: bool,
    pub checked: bool,
    pub reason: String,
    pub has_submenu: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuContextState {
    pub open: bool,
    pub kind: ContextMenuKind,
    pub items: Vec<MenuAction>,
    pub active_index: usize,
    pub submenu_open: bool,
    pub submenu_title: String,
    pub submenu_items: Vec<MenuAction>,
}

impl Default for MenuContextState {
    fn default() -> Self {
        Self {
            open: false,
            kind: ContextMenuKind::EmptyArea,
            items: Vec::new(),
            active_index: 0,
            submenu_open: false,
            submenu_title: String::new(),
            submenu_items: Vec::new(),
        }
    }
}

pub fn build_item_context_menu(
    selected_entries: &[&FsEntry],
    has_clipboard: bool,
    is_favorite: bool,
    caps: &ToolCapabilities,
) -> Vec<MenuAction> {
    let count = selected_entries.len();
    let single = if count == 1 {
        Some(selected_entries[0])
    } else {
        None
    };

    let all_dirs = count > 0 && selected_entries.iter().all(|e| e.is_dir);
    let single_text = single.map(|e| e.is_text_editable).unwrap_or(false);
    let single_archive = single.map(|e| e.is_archive).unwrap_or(false);

    let mut actions = Vec::new();

    if all_dirs && count == 1 {
        actions.push(MenuAction {
            id: "open_folder".to_string(),
            label: "Open Folder".to_string(),
            shortcut: "Enter".to_string(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: false,
            reason: String::new(),
            has_submenu: false,
        });
    } else {
        let can_open =
            count == 1 && (single.map(|e| e.is_dir).unwrap_or(false) || caps.xdg_open_available);
        actions.push(MenuAction {
            id: "open".to_string(),
            label: "Open".to_string(),
            shortcut: "Enter".to_string(),
            enabled: can_open,
            danger: false,
            separator_after: false,
            checked: false,
            reason: if can_open {
                String::new()
            } else if count > 1 {
                "Select a single item to open".to_string()
            } else {
                "xdg-open not available".to_string()
            },
            has_submenu: false,
        });
    }

    // Open With submenu (only enabled for single non-dir item when apps are detected)
    let can_open_with =
        single.map(|e| !e.is_dir).unwrap_or(false) && !caps.open_with_apps.is_empty();
    actions.push(MenuAction {
        id: "submenu_open_with".to_string(),
        label: "Open With".to_string(),
        shortcut: "▸".to_string(),
        enabled: can_open_with,
        danger: false,
        separator_after: false,
        checked: false,
        reason: if can_open_with {
            String::new()
        } else if single.map(|e| e.is_dir).unwrap_or(true) {
            "Single file only".to_string()
        } else {
            "No apps detected in PATH".to_string()
        },
        has_submenu: true,
    });

    // Open in Editor (only active for supported text/code files when editor is present)
    let can_editor = single_text && caps.preferred_editor.is_some();
    let editor_reason = if !single_text {
        "Text/code file only".to_string()
    } else if caps.preferred_editor.is_none() {
        "No editor found in PATH".to_string()
    } else {
        String::new()
    };
    actions.push(MenuAction {
        id: "open_in_editor".to_string(),
        label: "Open in Editor".to_string(),
        shortcut: String::new(),
        enabled: can_editor,
        danger: false,
        separator_after: true,
        checked: false,
        reason: editor_reason,
        has_submenu: false,
    });

    // Clipboard & file editing actions
    actions.push(MenuAction {
        id: "cut".to_string(),
        label: "Cut".to_string(),
        shortcut: "Ctrl+X".to_string(),
        enabled: count > 0,
        danger: false,
        separator_after: false,
        checked: false,
        reason: String::new(),
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "copy".to_string(),
        label: "Copy".to_string(),
        shortcut: "Ctrl+C".to_string(),
        enabled: count > 0,
        danger: false,
        separator_after: false,
        checked: false,
        reason: String::new(),
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "paste".to_string(),
        label: "Paste".to_string(),
        shortcut: "Ctrl+V".to_string(),
        enabled: has_clipboard,
        danger: false,
        separator_after: false,
        checked: false,
        reason: if has_clipboard {
            String::new()
        } else {
            "Clipboard empty".to_string()
        },
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "duplicate".to_string(),
        label: "Duplicate".to_string(),
        shortcut: String::new(),
        enabled: count > 0,
        danger: false,
        separator_after: false,
        checked: false,
        reason: String::new(),
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "rename".to_string(),
        label: "Rename".to_string(),
        shortcut: "F2".to_string(),
        enabled: count == 1,
        danger: false,
        separator_after: false,
        checked: false,
        reason: if count == 1 {
            String::new()
        } else {
            "Single item only".to_string()
        },
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "create_link".to_string(),
        label: "Create Link".to_string(),
        shortcut: String::new(),
        enabled: count == 1 && cfg!(unix),
        danger: false,
        separator_after: false,
        checked: false,
        reason: if count != 1 {
            "Single item only".to_string()
        } else if !cfg!(unix) {
            "Unix/Linux only".to_string()
        } else {
            String::new()
        },
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "copy_path".to_string(),
        label: "Copy Path".to_string(),
        shortcut: String::new(),
        enabled: count == 1,
        danger: false,
        separator_after: true,
        checked: false,
        reason: if count == 1 {
            String::new()
        } else {
            "Single item only".to_string()
        },
        has_submenu: false,
    });

    // Trash & Permanent Delete (strictly separated)
    actions.push(MenuAction {
        id: "move_to_trash".to_string(),
        label: "Move to Trash".to_string(),
        shortcut: "Del".to_string(),
        enabled: count > 0 && caps.gio_available,
        danger: false,
        separator_after: false,
        checked: false,
        reason: if caps.gio_available {
            String::new()
        } else {
            "gio unavailable".to_string()
        },
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "restore_trash".to_string(),
        label: "Restore".to_string(),
        shortcut: String::new(),
        enabled: false,
        danger: false,
        separator_after: false,
        checked: false,
        reason: "Trash view belum tersambung".to_string(),
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "delete_permanently".to_string(),
        label: "Delete Permanently...".to_string(),
        shortcut: "Shift+Del".to_string(),
        enabled: count > 0,
        danger: true,
        separator_after: true,
        checked: false,
        reason: String::new(),
        has_submenu: false,
    });

    // Compression uses tar; extraction is built in for supported formats.
    actions.push(MenuAction {
        id: "compress".to_string(),
        label: "Compress (.tar.gz)".to_string(),
        shortcut: String::new(),
        enabled: count > 0 && caps.tar_available,
        danger: false,
        separator_after: false,
        checked: false,
        reason: if caps.tar_available {
            String::new()
        } else {
            "tar not found".to_string()
        },
        has_submenu: false,
    });

    let supports_safe_extraction = single
        .map(|entry| {
            !entry.is_symlink
                && entry
                    .full_path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .map(|extension| {
                        matches!(
                            extension.to_ascii_lowercase().as_str(),
                            "zip" | "tar" | "gz" | "tgz"
                        )
                    })
                    .unwrap_or(false)
        })
        .unwrap_or(false);
    let can_extract = single_archive && supports_safe_extraction;

    actions.push(MenuAction {
        id: "extract_here".to_string(),
        label: "Extract Here".to_string(),
        shortcut: String::new(),
        enabled: can_extract,
        danger: false,
        separator_after: true,
        checked: false,
        reason: if !single_archive {
            "Archive file only".to_string()
        } else if !supports_safe_extraction {
            "Safe extraction supports regular ZIP, TAR, and TAR.GZ files".to_string()
        } else {
            String::new()
        },
        has_submenu: false,
    });

    // Favorites, Tags, Share (honestly disabled), Properties
    actions.push(MenuAction {
        id: "toggle_favorite".to_string(),
        label: if is_favorite {
            "Remove Favorite".to_string()
        } else {
            "Add to Favorites".to_string()
        },
        shortcut: String::new(),
        enabled: count == 1,
        danger: false,
        separator_after: false,
        checked: is_favorite,
        reason: if count == 1 {
            String::new()
        } else {
            "Single item only".to_string()
        },
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "submenu_tags".to_string(),
        label: "Tags".to_string(),
        shortcut: "▸".to_string(),
        enabled: count > 0,
        danger: false,
        separator_after: false,
        checked: false,
        reason: String::new(),
        has_submenu: true,
    });
    actions.push(MenuAction {
        id: "share_disabled".to_string(),
        label: "Share".to_string(),
        shortcut: String::new(),
        enabled: false,
        danger: false,
        separator_after: false,
        checked: false,
        reason: "Portal backend belum tersambung".to_string(),
        has_submenu: false,
    });
    actions.push(MenuAction {
        id: "properties".to_string(),
        label: "Properties".to_string(),
        shortcut: String::new(),
        enabled: count > 0,
        danger: false,
        separator_after: false,
        checked: false,
        reason: String::new(),
        has_submenu: false,
    });

    actions
}

pub fn build_empty_area_context_menu(
    has_clipboard: bool,
    sort_field: SortField,
    view_mode: ViewMode,
    show_hidden: bool,
    caps: &ToolCapabilities,
) -> Vec<MenuAction> {
    vec![
        MenuAction {
            id: "new_folder".to_string(),
            label: "New Folder".to_string(),
            shortcut: "Ctrl+Shift+N".to_string(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: false,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "paste".to_string(),
            label: "Paste".to_string(),
            shortcut: "Ctrl+V".to_string(),
            enabled: has_clipboard,
            danger: false,
            separator_after: false,
            checked: false,
            reason: if has_clipboard {
                String::new()
            } else {
                "Clipboard empty".to_string()
            },
            has_submenu: false,
        },
        MenuAction {
            id: "select_all".to_string(),
            label: "Select All".to_string(),
            shortcut: "Ctrl+A".to_string(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: false,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "refresh".to_string(),
            label: "Refresh".to_string(),
            shortcut: "F5".to_string(),
            enabled: true,
            danger: false,
            separator_after: true,
            checked: false,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "sort_name".to_string(),
            label: "Sort By: Name".to_string(),
            shortcut: String::new(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: sort_field == SortField::Name,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "sort_type".to_string(),
            label: "Sort By: Type".to_string(),
            shortcut: String::new(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: sort_field == SortField::Type,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "sort_size".to_string(),
            label: "Sort By: Size".to_string(),
            shortcut: String::new(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: sort_field == SortField::Size,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "sort_modified".to_string(),
            label: "Sort By: Modified".to_string(),
            shortcut: String::new(),
            enabled: true,
            danger: false,
            separator_after: true,
            checked: sort_field == SortField::Modified,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "view_grid".to_string(),
            label: "View: Grid".to_string(),
            shortcut: String::new(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: view_mode == ViewMode::Grid,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "view_list".to_string(),
            label: "View: List".to_string(),
            shortcut: String::new(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: view_mode == ViewMode::List,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "view_spatial".to_string(),
            label: "View: Spatial".to_string(),
            shortcut: String::new(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: view_mode == ViewMode::Spatial,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "toggle_hidden".to_string(),
            label: "Show Hidden Files".to_string(),
            shortcut: "Ctrl+H".to_string(),
            enabled: true,
            danger: false,
            separator_after: true,
            checked: show_hidden,
            reason: String::new(),
            has_submenu: false,
        },
        MenuAction {
            id: "open_terminal".to_string(),
            label: "Open Terminal Here".to_string(),
            shortcut: String::new(),
            enabled: caps.preferred_terminal.is_some(),
            danger: false,
            separator_after: false,
            checked: false,
            reason: if caps.preferred_terminal.is_some() {
                String::new()
            } else {
                "No terminal found in PATH".to_string()
            },
            has_submenu: false,
        },
        MenuAction {
            id: "folder_properties".to_string(),
            label: "Folder Properties".to_string(),
            shortcut: String::new(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: false,
            reason: String::new(),
            has_submenu: false,
        },
    ]
}

pub fn build_open_with_submenu(caps: &ToolCapabilities) -> Vec<MenuAction> {
    if caps.open_with_apps.is_empty() {
        return vec![MenuAction {
            id: "none".to_string(),
            label: "No apps detected".to_string(),
            shortcut: String::new(),
            enabled: false,
            danger: false,
            separator_after: false,
            checked: false,
            reason: String::new(),
            has_submenu: false,
        }];
    }
    caps.open_with_apps
        .iter()
        .map(|(label, bin)| MenuAction {
            id: format!("open_with:{}", bin),
            label: label.clone(),
            shortcut: bin.clone(),
            enabled: true,
            danger: false,
            separator_after: false,
            checked: false,
            reason: String::new(),
            has_submenu: false,
        })
        .collect()
}

pub fn build_tags_submenu(
    selected_paths: &[PathBuf],
    tag_map: &BTreeMap<PathBuf, Vec<(String, String)>>,
) -> Vec<MenuAction> {
    let presets = [
        ("#slint", "#7e78f2"),
        ("#rust", "#d68c54"),
        ("#assets", "#eab852"),
        ("#ui", "#3fd4e6"),
    ];
    let mut items: Vec<MenuAction> = presets
        .iter()
        .map(|(tag, color)| {
            let checked = !selected_paths.is_empty()
                && selected_paths.iter().all(|p| {
                    tag_map
                        .get(p)
                        .map(|list| list.iter().any(|(t, _)| t == tag))
                        .unwrap_or(false)
                });
            MenuAction {
                id: format!("tag_toggle:{}|{}", tag, color),
                label: (*tag).to_string(),
                shortcut: String::new(),
                enabled: !selected_paths.is_empty(),
                danger: false,
                separator_after: false,
                checked,
                reason: String::new(),
                has_submenu: false,
            }
        })
        .collect();

    items.push(MenuAction {
        id: "tag_clear".to_string(),
        label: "Clear All Tags".to_string(),
        shortcut: String::new(),
        enabled: !selected_paths.is_empty(),
        danger: false,
        separator_after: false,
        checked: false,
        reason: String::new(),
        has_submenu: false,
    });

    items
}

pub fn next_enabled_index(items: &[MenuAction], current: usize, delta: i32) -> usize {
    if items.is_empty() {
        return 0;
    }
    let len = items.len();
    for step in 1..=len {
        let candidate = if delta >= 0 {
            (current + step) % len
        } else {
            (current + len - (step % len)) % len
        };
        if items[candidate].enabled {
            return candidate;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_caps() -> ToolCapabilities {
        ToolCapabilities {
            gio_available: true,
            tar_available: true,
            unzip_available: true,
            xdg_open_available: true,
            slint_viewer_available: true,
            preferred_editor: Some(("VS Code".into(), "code".into())),
            preferred_terminal: Some(("Foot".into(), "foot".into())),
            open_with_apps: vec![("VS Code".into(), "code".into())],
            system_clipboard_tool: Some("wl-copy".into()),
        }
    }

    fn make_entry(name: &str, is_dir: bool, is_text: bool, is_archive: bool) -> FsEntry {
        FsEntry {
            name: name.to_string(),
            full_path: PathBuf::from(format!("/tmp/{}", name)),
            is_dir,
            is_symlink: false,
            symlink_target: None,
            size_bytes: 128,
            size_display: "128 B".to_string(),
            child_count: if is_dir { Some(2) } else { None },
            type_label: if is_dir {
                "Directory".into()
            } else {
                "File".into()
            },
            icon_kind: if is_dir {
                "folder".into()
            } else {
                "slint".into()
            },
            spatial_group: "Code & UI".to_string(),
            modified_epoch: 0,
            modified_display: "Just now".to_string(),
            is_hidden: false,
            is_text_editable: is_text,
            is_image: false,
            is_archive,
            is_slint: name.ends_with(".slint"),
        }
    }

    #[test]
    fn item_context_menu_for_file_enables_editor_and_disables_unwired_share() {
        let caps = sample_caps();
        let file = make_entry("main_view.slint", false, true, false);
        let menu = build_item_context_menu(&[&file], true, false, &caps);

        assert!(menu.iter().any(|m| m.id == "open_in_editor" && m.enabled));
        assert!(menu.iter().any(|m| m.id == "rename" && m.enabled));
        assert!(menu.iter().any(|m| m.id == "move_to_trash" && m.enabled));
        assert!(menu
            .iter()
            .any(|m| m.id == "delete_permanently" && m.danger && m.enabled));
        assert!(menu.iter().any(|m| m.id == "extract_here" && !m.enabled));
        assert!(menu
            .iter()
            .any(|m| m.id == "share_disabled" && !m.enabled && !m.reason.is_empty()));
        assert!(menu.iter().any(|m| m.id == "restore_trash" && !m.enabled));
    }

    #[test]
    fn item_context_menu_for_folder_shows_open_folder_and_archive_enables_extract() {
        let caps = sample_caps();
        let dir = make_entry("components", true, false, false);
        let dir_menu = build_item_context_menu(&[&dir], false, true, &caps);
        assert!(dir_menu.iter().any(|m| m.id == "open_folder" && m.enabled));
        assert!(dir_menu
            .iter()
            .any(|m| m.id == "toggle_favorite" && m.label == "Remove Favorite"));
        assert!(dir_menu.iter().any(|m| m.id == "paste" && !m.enabled));

        let archive = make_entry("bundle.tar.gz", false, false, true);
        let arc_menu = build_item_context_menu(&[&archive], false, false, &caps);
        assert!(arc_menu.iter().any(|m| m.id == "extract_here" && m.enabled));
    }

    #[test]
    fn extraction_is_disabled_for_unsupported_formats_and_archive_symlinks() {
        let caps = sample_caps();
        let unsupported = make_entry("bundle.tar.xz", false, false, true);
        let unsupported_menu = build_item_context_menu(&[&unsupported], false, false, &caps);
        let extraction = unsupported_menu
            .iter()
            .find(|item| item.id == "extract_here")
            .unwrap();
        assert!(!extraction.enabled);
        assert!(extraction.reason.contains("Safe extraction"));

        let mut symlink = make_entry("bundle.zip", false, false, true);
        symlink.is_symlink = true;
        let symlink_menu = build_item_context_menu(&[&symlink], false, false, &caps);
        assert!(
            !symlink_menu
                .iter()
                .find(|item| item.id == "extract_here")
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn empty_area_context_menu_contains_sort_view_hidden_terminal_and_properties() {
        let caps = sample_caps();
        let menu = build_empty_area_context_menu(
            true,
            SortField::Modified,
            ViewMode::Spatial,
            true,
            &caps,
        );

        assert!(menu.iter().any(|m| m.id == "new_folder" && m.enabled));
        assert!(menu.iter().any(|m| m.id == "paste" && m.enabled));
        assert!(menu.iter().any(|m| m.id == "select_all" && m.enabled));
        assert!(menu.iter().any(|m| m.id == "refresh" && m.enabled));
        assert!(menu.iter().any(|m| m.id == "sort_modified" && m.checked));
        assert!(menu.iter().any(|m| m.id == "view_spatial" && m.checked));
        assert!(menu.iter().any(|m| m.id == "toggle_hidden" && m.checked));
        assert!(menu.iter().any(|m| m.id == "open_terminal" && m.enabled));
        assert!(menu
            .iter()
            .any(|m| m.id == "folder_properties" && m.enabled));
    }

    #[test]
    fn keyboard_navigation_skips_disabled_menu_entries() {
        let caps = sample_caps();
        let file = make_entry("main.rs", false, true, false);
        let menu = build_item_context_menu(&[&file], false, false, &caps);
        let first_disabled = menu
            .iter()
            .position(|m| !m.enabled)
            .expect("has disabled entry");
        let prev = if first_disabled == 0 {
            menu.len() - 1
        } else {
            first_disabled - 1
        };
        let next = next_enabled_index(&menu, prev, 1);
        assert!(menu[next].enabled);
        assert_ne!(next, first_disabled);
    }
}
