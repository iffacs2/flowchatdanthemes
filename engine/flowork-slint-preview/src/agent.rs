use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::Local;
use serde_json::Value;

use crate::file_browser::{config_dir, home_directory, ToolCapabilities};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouterTab {
    Chats,
    Flows,
    Agents,
    Tools,
}

impl RouterTab {
    pub fn as_str(self) -> &'static str {
        match self {
            RouterTab::Chats => "chats",
            RouterTab::Flows => "flows",
            RouterTab::Agents => "agents",
            RouterTab::Tools => "tools",
        }
    }

    pub fn from_str(raw: &str) -> Self {
        match raw.to_lowercase().as_str() {
            "flows" => RouterTab::Flows,
            "agents" => RouterTab::Agents,
            "tools" => RouterTab::Tools,
            _ => RouterTab::Chats,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Agent,
}

impl MessageRole {
    pub fn as_str(self) -> &'static str {
        match self {
            MessageRole::User => "user",
            MessageRole::Agent => "agent",
        }
    }

    fn from_str(raw: &str) -> Self {
        match raw {
            "user" => MessageRole::User,
            _ => MessageRole::Agent,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMessage {
    pub id: String,
    pub role: MessageRole,
    pub body: String,
    pub checklist_text: String,
    pub activity_text: String,
    pub code_lang: String,
    pub code_snippet: String,
    pub attachment_label: String,
    pub timestamp_display: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSession {
    pub id: String,
    pub title: String,
    pub updated_epoch: i64,
    pub updated_display: String,
    pub engine_session_id: Option<String>,
    legacy_source: Option<PathBuf>,
    pub messages: Vec<AgentMessage>,
}

#[derive(Debug, Clone)]
pub struct AgentTurnRequest {
    pub id: String,
    pub session_id: String,
    pub engine_session_id: Option<String>,
    pub prompt: String,
    pub attachment_path: Option<PathBuf>,
    pub workspace_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFlowItem {
    pub id: String,
    pub title: String,
    pub description: String,
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfileItem {
    pub id: String,
    pub name: String,
    pub status: String,
    pub detail: String,
    pub active: bool,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentToolStatus {
    pub name: String,
    pub status: String,
    pub available: bool,
}

#[derive(Debug, Clone)]
pub struct AgentController {
    config_root: PathBuf,
    pub chat_open: bool,
    pub router_tab: RouterTab,
    pub history_query: String,
    pub sessions: Vec<AgentSession>,
    pub active_session_id: String,
    pub attached_path: Option<PathBuf>,
    pub notice_message: String,
    pub active_turn_id: Option<String>,
    next_seq: u64,
}

impl AgentController {
    pub fn load(config_root: PathBuf) -> Self {
        let history_dir = (config_root == config_dir())
            .then(|| home_directory().join(".flowork/history/chats/mrflow"));
        Self::load_with_history_dir(config_root, history_dir.as_deref())
    }

    fn load_with_history_dir(config_root: PathBuf, history_dir: Option<&Path>) -> Self {
        let mut sessions = load_sessions(&config_root);
        let mut notice_message = String::new();
        if let Some(history_dir) = history_dir {
            sessions.retain(|session| !session.id.starts_with("legacy-"));
            match load_legacy_chat_sessions(history_dir) {
                Ok(legacy_sessions) => {
                    for session in legacy_sessions {
                        if !sessions.iter().any(|existing| existing.id == session.id) {
                            sessions.push(session);
                        }
                    }
                    sessions.sort_by(|left, right| right.updated_epoch.cmp(&left.updated_epoch));
                }
                Err(error) => {
                    notice_message = format!("Could not load previous chat history: {error}");
                }
            }
        }
        let active_session_id = if let Some(first) = sessions.first() {
            first.id.clone()
        } else {
            let initial = Self::make_empty_session(1, "New workspace session");
            let id = initial.id.clone();
            sessions.push(initial);
            id
        };

        Self {
            config_root,
            chat_open: false,
            router_tab: RouterTab::Chats,
            history_query: String::new(),
            sessions,
            active_session_id,
            attached_path: None,
            notice_message,
            active_turn_id: None,
            next_seq: 100,
        }
    }

    fn make_empty_session(seq: u64, title: &str) -> AgentSession {
        let now_epoch = unix_now();
        AgentSession {
            id: format!("sess-{}-{}", now_epoch, seq),
            title: title.to_string(),
            updated_epoch: now_epoch,
            updated_display: Local::now().format("%H:%M").to_string(),
            engine_session_id: None,
            legacy_source: None,
            messages: Vec::new(),
        }
    }

    pub fn active_session(&self) -> Option<&AgentSession> {
        self.sessions
            .iter()
            .find(|s| s.id == self.active_session_id)
            .or_else(|| self.sessions.first())
    }

    pub fn active_session_title(&self) -> String {
        self.active_session()
            .map(|s| s.title.clone())
            .unwrap_or_else(|| "New workspace session".to_string())
    }

    pub fn toggle_chat(&mut self) -> bool {
        self.chat_open = !self.chat_open;
        self.notice_message.clear();
        self.chat_open
    }

    pub fn open_chat(&mut self) {
        self.chat_open = true;
    }

    pub fn close_chat(&mut self) {
        self.chat_open = false;
    }

    pub fn create_new_chat(&mut self) -> String {
        self.next_seq += 1;
        let session = Self::make_empty_session(self.next_seq, "New workspace session");
        let id = session.id.clone();
        self.sessions.insert(0, session);
        self.active_session_id = id.clone();
        self.router_tab = RouterTab::Chats;
        self.chat_open = true;
        self.notice_message.clear();
        let _ = save_sessions(&self.config_root, &self.sessions);
        id
    }

    pub fn select_session(&mut self, session_id: &str) -> bool {
        if self.sessions.iter().any(|s| s.id == session_id) {
            self.active_session_id = session_id.to_string();
            self.router_tab = RouterTab::Chats;
            self.chat_open = true;
            self.notice_message.clear();
            true
        } else {
            false
        }
    }

    pub fn delete_session(&mut self, session_id: &str) {
        let Some(session) = self
            .sessions
            .iter()
            .find(|session| session.id == session_id)
        else {
            self.notice_message = "Chat not found.".to_string();
            return;
        };
        if self.active_turn_id.is_some() && self.active_session_id == session_id {
            self.notice_message =
                "Wait for the current response before deleting this chat.".to_string();
            return;
        }
        if let Some(path) = session.legacy_source.as_ref() {
            if let Err(error) = fs::remove_file(path) {
                self.notice_message = format!("Could not delete archived chat: {error}");
                return;
            }
        }
        let was_active = self.active_session_id == session_id;
        self.sessions.retain(|session| session.id != session_id);
        if self.sessions.is_empty() {
            let replacement = Self::make_empty_session(self.next_seq, "New workspace session");
            self.active_session_id = replacement.id.clone();
            self.sessions.push(replacement);
        } else if was_active {
            self.active_session_id = self.sessions[0].id.clone();
        }
        self.notice_message = save_sessions(&self.config_root, &self.sessions)
            .err()
            .unwrap_or_default();
    }

    pub fn filtered_sessions(&self) -> Vec<&AgentSession> {
        let q = self.history_query.trim().to_lowercase();
        if q.is_empty() {
            return self.sessions.iter().collect();
        }
        self.sessions
            .iter()
            .filter(|s| {
                s.title.to_lowercase().contains(&q)
                    || s.messages
                        .iter()
                        .any(|m| m.body.to_lowercase().contains(&q))
            })
            .collect()
    }

    pub fn attach_path(&mut self, path: Option<PathBuf>) {
        self.attached_path = path;
    }

    pub fn attached_label(&self) -> String {
        let Some(path) = &self.attached_path else {
            return String::new();
        };
        path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string())
    }

    pub fn begin_prompt(
        &mut self,
        raw_prompt: &str,
        workspace_dir: &Path,
    ) -> Result<AgentTurnRequest, String> {
        if self.active_turn_id.is_some() {
            return Err("Mr. Flow is still responding to the previous message.".to_string());
        }
        let attachment_label = self.attached_label();
        let attached_path = self.attached_path.clone();
        let prompt = raw_prompt.trim();
        let prompt = if prompt.is_empty() && attached_path.is_some() {
            "Inspect the attached file."
        } else {
            prompt
        };
        if prompt.is_empty() {
            return Err("Prompt cannot be empty.".to_string());
        }

        // Sending from collapsed state transitions directly into expanded chat view
        self.chat_open = true;
        self.router_tab = RouterTab::Chats;
        self.notice_message.clear();

        if !self.sessions.iter().any(|s| s.id == self.active_session_id) {
            self.create_new_chat();
        }

        self.next_seq += 1;
        let user_id = format!("msg-u-{}", self.next_seq);
        let user_msg = AgentMessage {
            id: user_id,
            role: MessageRole::User,
            body: prompt.to_string(),
            checklist_text: String::new(),
            activity_text: String::new(),
            code_lang: String::new(),
            code_snippet: String::new(),
            attachment_label: attachment_label.clone(),
            timestamp_display: Local::now().format("%H:%M").to_string(),
        };

        self.next_seq += 1;
        let turn_id = format!("turn-{}", self.next_seq);
        let agent_message_id = format!("msg-a-{}", self.next_seq);
        let agent_msg = AgentMessage {
            id: agent_message_id.clone(),
            role: MessageRole::Agent,
            body: String::new(),
            checklist_text: String::new(),
            activity_text: "Menunggu respons Mr. Flow...".to_string(),
            code_lang: String::new(),
            code_snippet: String::new(),
            attachment_label: String::new(),
            timestamp_display: String::new(),
        };

        let mut engine_session_id = None;
        if let Some(pos) = self
            .sessions
            .iter()
            .position(|s| s.id == self.active_session_id)
        {
            let session = &mut self.sessions[pos];
            if session.messages.is_empty() || session.title == "New workspace session" {
                session.title = derive_session_title(prompt);
            }
            session.updated_epoch = unix_now();
            session.updated_display = Local::now().format("%H:%M").to_string();
            engine_session_id = session.engine_session_id.clone();
            session.messages.push(user_msg);
            session.messages.push(agent_msg);

            // Bubble most recently used session to the top
            if pos > 0 {
                let moved = self.sessions.remove(pos);
                self.sessions.insert(0, moved);
            }
        }

        self.attached_path = None;
        self.active_turn_id = Some(turn_id.clone());
        self.notice_message = "Mr. Flow is thinking...".to_string();
        if let Err(error) = save_sessions(&self.config_root, &self.sessions) {
            self.active_turn_id = None;
            self.notice_message = error.clone();
            return Err(error);
        }

        Ok(AgentTurnRequest {
            id: turn_id,
            session_id: self.active_session_id.clone(),
            engine_session_id,
            prompt: prompt.to_string(),
            attachment_path: attached_path,
            workspace_dir: workspace_dir.to_path_buf(),
        })
    }

    pub fn set_engine_session_id(&mut self, session_id: &str, engine_session_id: String) {
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|session| session.id == session_id)
        {
            session.engine_session_id = Some(engine_session_id);
            if let Err(error) = save_sessions(&self.config_root, &self.sessions) {
                self.notice_message = error;
            }
        }
    }

    pub fn update_turn_response(
        &mut self,
        turn_id: &str,
        session_id: &str,
        response: &str,
        finished: bool,
    ) {
        if self.active_turn_id.as_deref() != Some(turn_id) {
            return;
        }
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|session| session.id == session_id)
        {
            if let Some(message) = session.messages.iter_mut().rev().find(|message| {
                message.role == MessageRole::Agent
                    && message.id == format!("msg-a-{}", turn_id.trim_start_matches("turn-"))
            }) {
                message.body = response.to_string();
                if finished {
                    message.timestamp_display = Local::now().format("%H:%M").to_string();
                }
            }
            session.updated_epoch = unix_now();
            session.updated_display = Local::now().format("%H:%M").to_string();
        }
        if finished {
            self.active_turn_id = None;
            self.notice_message.clear();
            if let Err(error) = save_sessions(&self.config_root, &self.sessions) {
                self.notice_message = error;
            }
        }
    }

    pub fn fail_turn(&mut self, turn_id: &str, session_id: &str, error: String) {
        if self.active_turn_id.as_deref() != Some(turn_id) {
            return;
        }
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|session| session.id == session_id)
        {
            session.messages.retain(|message| {
                message.role != MessageRole::Agent
                    || message.id != format!("msg-a-{}", turn_id.trim_start_matches("turn-"))
            });
        }
        self.active_turn_id = None;
        self.notice_message = error;
        if let Err(error) = save_sessions(&self.config_root, &self.sessions) {
            self.notice_message = format!("{}; {error}", self.notice_message);
        }
    }

    pub fn append_turn_activity(&mut self, turn_id: &str, session_id: &str, activity: &str) {
        if self.active_turn_id.as_deref() != Some(turn_id) {
            return;
        }
        if let Some(message) = self
            .sessions
            .iter_mut()
            .find(|session| session.id == session_id)
            .and_then(|session| {
                session.messages.iter_mut().rev().find(|message| {
                    message.role == MessageRole::Agent
                        && message.id == format!("msg-a-{}", turn_id.trim_start_matches("turn-"))
                })
            })
        {
            if !message.activity_text.is_empty() {
                message.activity_text.push('\n');
            }
            message.activity_text.push_str(activity);
            let mut recent = message
                .activity_text
                .lines()
                .rev()
                .take(12)
                .collect::<Vec<_>>();
            recent.reverse();
            message.activity_text = recent.join("\n");
        }
    }
}

pub fn default_flow_presets() -> Vec<AgentFlowItem> {
    vec![
        AgentFlowItem {
            id: "flow_summarize".to_string(),
            title: "Summarize active project".to_string(),
            description: "Scan current workspace files & manifest locally.".to_string(),
            prompt: "Summarize active project".to_string(),
        },
        AgentFlowItem {
            id: "flow_resources".to_string(),
            title: "Inspect system resources".to_string(),
            description: "Read local Linux memory, CPU load, and mounted disk usage.".to_string(),
            prompt: "Optimize system resources".to_string(),
        },
        AgentFlowItem {
            id: "flow_boilerplate".to_string(),
            title: "Generate Slint UI boilerplate".to_string(),
            description: "Emit a clean Slint 1.19.1 component template.".to_string(),
            prompt: "Generate UI boilerplate".to_string(),
        },
        AgentFlowItem {
            id: "flow_slint_list".to_string(),
            title: "Inspect Slint & Rust files".to_string(),
            description: "List .slint and .rs source files in active folder.".to_string(),
            prompt: "Inspect workspace files".to_string(),
        },
    ]
}

pub fn build_agent_profiles(workspace_dir: &Path) -> Vec<AgentProfileItem> {
    let dir_name = workspace_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| workspace_dir.display().to_string());
    vec![
        AgentProfileItem {
            id: "local_workspace".to_string(),
            name: "Desktop Workspace Agent".to_string(),
            status: "ACTIVE (Local Rust)".to_string(),
            detail: format!("Safe read-only inspection bound to '{}'", dir_name),
            active: true,
            available: true,
        },
        AgentProfileItem {
            id: "remote_llm".to_string(),
            name: "External LLM Provider".to_string(),
            status: "UNWIRED".to_string(),
            detail: "Remote AI/LLM HTTP client belum tersambung di preview lokal ini.".to_string(),
            active: false,
            available: false,
        },
        AgentProfileItem {
            id: "voice_stt".to_string(),
            name: "Voice Input (STT)".to_string(),
            status: "UNWIRED".to_string(),
            detail: "Backend mikrofon/speech-to-text belum tersambung.".to_string(),
            active: false,
            available: false,
        },
    ]
}

pub fn build_tool_statuses(caps: &ToolCapabilities) -> Vec<AgentToolStatus> {
    vec![
        AgentToolStatus {
            name: "Workspace FS Reader".to_string(),
            status: "Ready (Rust std::fs)".to_string(),
            available: true,
        },
        AgentToolStatus {
            name: "Slint Viewer".to_string(),
            status: if caps.slint_viewer_available {
                "Available (slint-viewer)".to_string()
            } else {
                "Not found in PATH".to_string()
            },
            available: caps.slint_viewer_available,
        },
        AgentToolStatus {
            name: "Code Editor".to_string(),
            status: caps
                .preferred_editor
                .as_ref()
                .map(|(label, bin)| format!("{} ({})", label, bin))
                .unwrap_or_else(|| "Not found in PATH".to_string()),
            available: caps.preferred_editor.is_some(),
        },
        AgentToolStatus {
            name: "Terminal Emulator".to_string(),
            status: caps
                .preferred_terminal
                .as_ref()
                .map(|(label, bin)| format!("{} ({})", label, bin))
                .unwrap_or_else(|| "Not found in PATH".to_string()),
            available: caps.preferred_terminal.is_some(),
        },
        AgentToolStatus {
            name: "Desktop Trash (gio)".to_string(),
            status: if caps.gio_available {
                "Available (gio trash)".to_string()
            } else {
                "Not found in PATH".to_string()
            },
            available: caps.gio_available,
        },
        AgentToolStatus {
            name: "Archive Support".to_string(),
            status: format!(
                "Safe ZIP/TAR/TAR.GZ extraction built in • tar compression: {}",
                if caps.tar_available {
                    "available"
                } else {
                    "not installed"
                }
            ),
            available: true,
        },
    ]
}

fn derive_session_title(prompt: &str) -> String {
    let trimmed = prompt.trim();
    let max_chars = 36;
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars - 1).collect();
        s.push('…');
        s
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// --- Lightweight zero-dependency local persistence for Agent sessions ---

fn escape_field(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "")
}

fn unescape_field(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn save_sessions(config_root: &Path, sessions: &[AgentSession]) -> Result<(), String> {
    fs::create_dir_all(config_root)
        .map_err(|err| format!("Failed to create config dir: {}", err))?;

    let mut out = String::new();
    for s in sessions
        .iter()
        .filter(|session| !session.id.starts_with("legacy-"))
        .take(40)
    {
        out.push_str(&format!(
            "S\t{}\t{}\t{}\t{}\t{}\n",
            escape_field(&s.id),
            escape_field(&s.title),
            s.updated_epoch,
            escape_field(&s.updated_display),
            escape_field(s.engine_session_id.as_deref().unwrap_or_default())
        ));
        for m in &s.messages {
            out.push_str(&format!(
                "M\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                escape_field(&m.id),
                m.role.as_str(),
                escape_field(&m.body),
                escape_field(&m.checklist_text),
                escape_field(&m.activity_text),
                escape_field(&m.code_lang),
                escape_field(&m.code_snippet),
                escape_field(&m.attachment_label),
                escape_field(&m.timestamp_display)
            ));
        }
    }

    fs::write(config_root.join("agent_sessions.dat"), out)
        .map_err(|err| format!("Failed to persist agent sessions: {}", err))
}

pub fn load_sessions(config_root: &Path) -> Vec<AgentSession> {
    let Ok(raw) = fs::read_to_string(config_root.join("agent_sessions.dat")) else {
        return Vec::new();
    };
    let mut sessions: Vec<AgentSession> = Vec::new();

    for line in raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.is_empty() {
            continue;
        }
        match cols[0] {
            "S" if cols.len() >= 5 => {
                sessions.push(AgentSession {
                    id: unescape_field(cols[1]),
                    title: unescape_field(cols[2]),
                    updated_epoch: cols[3].parse::<i64>().unwrap_or(0),
                    updated_display: unescape_field(cols[4]),
                    engine_session_id: cols
                        .get(5)
                        .map(|value| unescape_field(value))
                        .filter(|value| !value.is_empty()),
                    legacy_source: None,
                    messages: Vec::new(),
                });
            }
            "M" if cols.len() >= 9 => {
                if let Some(last) = sessions.last_mut() {
                    let has_activity = cols.len() >= 10;
                    let field_offset = if has_activity { 1 } else { 0 };
                    last.messages.push(AgentMessage {
                        id: unescape_field(cols[1]),
                        role: MessageRole::from_str(cols[2]),
                        body: unescape_field(cols[3]),
                        checklist_text: unescape_field(cols[4]),
                        activity_text: if has_activity {
                            unescape_field(cols[5])
                        } else {
                            String::new()
                        },
                        code_lang: unescape_field(cols[5 + field_offset]),
                        code_snippet: unescape_field(cols[6 + field_offset]),
                        attachment_label: unescape_field(cols[7 + field_offset]),
                        timestamp_display: unescape_field(cols[8 + field_offset]),
                    });
                }
            }
            _ => {}
        }
    }

    sessions
}

fn load_legacy_chat_sessions(history_dir: &Path) -> Result<Vec<AgentSession>, String> {
    let entries = match fs::read_dir(history_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!("{}: {error}", history_dir.display()));
        }
    };

    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", history_dir.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("{}: {error}", entry.path().display()))?;
        if file_type.is_file() && entry.path().extension().is_some_and(|ext| ext == "jsonl") {
            files.push(entry.path());
        }
    }
    files.sort();

    let mut sessions = Vec::new();
    for path in files {
        let raw =
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let metadata =
            fs::metadata(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let modified = metadata
            .modified()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let modified_epoch = modified
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("{}: {error}", path.display()))?
            .as_secs() as i64;

        let mut session_id = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("history")
            .to_string();
        let mut messages = Vec::new();
        let mut first_user_message = None;
        let mut last_timestamp = String::new();

        for (index, line) in raw.lines().enumerate() {
            let record: Value = serde_json::from_str(line).map_err(|error| {
                format!("{}:{}: invalid JSON: {error}", path.display(), index + 1)
            })?;
            if let Some(id) = record.get("sessionId").and_then(Value::as_str) {
                session_id = id.to_string();
            }

            let Some(record_type) = record.get("type").and_then(Value::as_str) else {
                continue;
            };
            let role = match record_type {
                "user" => MessageRole::User,
                "gemini" => MessageRole::Agent,
                _ => continue,
            };
            let body = history_content_to_text(record.get("content"));
            if body.trim().is_empty() {
                continue;
            }

            if role == MessageRole::User && first_user_message.is_none() {
                first_user_message = Some(body.clone());
            }
            let timestamp = record
                .get("timestamp")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let timestamp_display = timestamp
                .get(11..16)
                .filter(|value| value.contains(':'))
                .unwrap_or("")
                .to_string();
            if !timestamp_display.is_empty() {
                last_timestamp = timestamp_display.clone();
            }
            let record_id = record
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("record-{index}"));

            messages.push(AgentMessage {
                id: format!("legacy-{session_id}-{record_id}"),
                role,
                body,
                checklist_text: String::new(),
                activity_text: String::new(),
                code_lang: String::new(),
                code_snippet: String::new(),
                attachment_label: String::new(),
                timestamp_display,
            });
        }

        if messages.is_empty() {
            continue;
        }
        let title = first_user_message
            .as_deref()
            .map(derive_session_title)
            .unwrap_or_else(|| "Previous chat".to_string());
        sessions.push(AgentSession {
            id: format!("legacy-{session_id}"),
            title,
            updated_epoch: modified_epoch,
            updated_display: if last_timestamp.is_empty() {
                Local::now().format("%H:%M").to_string()
            } else {
                last_timestamp
            },
            engine_session_id: Some(session_id),
            legacy_source: Some(path),
            messages,
        });
    }

    sessions.sort_by(|left, right| right.updated_epoch.cmp(&left.updated_epoch));
    Ok(sessions)
}

fn history_content_to_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn make_sandbox(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock valid")
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "flowork_agent_test_{}_{}_{}",
            label,
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&dir).expect("create sandbox");
        dir
    }

    #[test]
    fn beginning_prompt_opens_chat_without_inventing_a_reply() {
        let root = make_sandbox("closed_submit");
        let cfg = root.join("cfg");
        let mut ctrl = AgentController::load(cfg);
        assert!(!ctrl.chat_open);

        let request = ctrl
            .begin_prompt("Generate UI boilerplate", &root)
            .expect("submit succeeds");

        assert!(ctrl.chat_open);
        let active = ctrl.active_session().expect("active session");
        assert_eq!(active.messages.len(), 2);
        assert_eq!(active.messages[0].role, MessageRole::User);
        assert_eq!(active.messages[1].role, MessageRole::Agent);
        assert!(active.messages[1].body.is_empty());
        assert_eq!(request.prompt, "Generate UI boilerplate");
        ctrl.update_turn_response(
            &request.id,
            &request.session_id,
            "Real Mr. Flow reply",
            true,
        );
        assert_eq!(
            ctrl.active_session().unwrap().messages[1].body,
            "Real Mr. Flow reply"
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn submitting_prompt_while_open_preserves_history_and_rejects_empty() {
        let root = make_sandbox("open_submit");
        let cfg = root.join("cfg");
        let mut ctrl = AgentController::load(cfg);
        ctrl.open_chat();

        assert!(ctrl.begin_prompt("   ", &root).is_err());

        let first = ctrl
            .begin_prompt("Summarize active project", &root)
            .expect("first prompt ok");
        assert!(ctrl
            .begin_prompt("Optimize system resources", &root)
            .is_err());
        ctrl.update_turn_response(&first.id, &first.session_id, "First response", true);
        let second = ctrl
            .begin_prompt("Optimize system resources", &root)
            .expect("second prompt ok");
        ctrl.update_turn_response(&second.id, &second.session_id, "Second response", true);

        let active = ctrl.active_session().expect("active session");
        assert_eq!(active.messages.len(), 4);
        assert_eq!(active.messages[1].body, "First response");
        assert_eq!(active.messages[3].body, "Second response");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn attached_file_can_be_sent_without_typed_prompt() {
        let root = make_sandbox("attachment_submit");
        let attached_file = root.join("notes.txt");
        fs::write(&attached_file, "attached content").unwrap();
        let mut ctrl = AgentController::load(root.join("cfg"));
        ctrl.attach_path(Some(attached_file));

        let request = ctrl
            .begin_prompt("", &root)
            .expect("attachment submits without typed prompt");

        let active = ctrl.active_session().expect("active session");
        assert_eq!(active.messages[0].body, "Inspect the attached file.");
        assert_eq!(active.messages[0].attachment_label, "notes.txt");
        assert_eq!(
            request.attachment_path.as_deref(),
            Some(root.join("notes.txt").as_path())
        );
        assert!(ctrl.attached_path.is_none());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn new_chat_and_history_search_filter_work() {
        let root = make_sandbox("history");
        let cfg = root.join("cfg");
        let mut ctrl = AgentController::load(cfg);

        let first = ctrl
            .begin_prompt("Summarize active project", &root)
            .unwrap();
        ctrl.update_turn_response(&first.id, &first.session_id, "First response", true);
        let first_id = ctrl.active_session_id.clone();

        let second_id = ctrl.create_new_chat();
        assert_ne!(first_id, second_id);
        let second = ctrl
            .begin_prompt("Generate AudioMixer boilerplate", &root)
            .unwrap();
        ctrl.update_turn_response(&second.id, &second.session_id, "Second response", true);

        ctrl.history_query = "AudioMixer".to_string();
        let filtered = ctrl.filtered_sessions();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, second_id);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sessions_persist_actual_agent_responses_and_engine_session_id() {
        let root = make_sandbox("persist_sessions");
        let cfg = root.join("cfg");
        {
            let mut ctrl = AgentController::load(cfg.clone());
            let request = ctrl.begin_prompt("Question", &root).unwrap();
            ctrl.set_engine_session_id(&request.session_id, "engine-session-id".to_string());
            ctrl.append_turn_activity(&request.id, &request.session_id, "✓ Completed read file");
            ctrl.update_turn_response(
                &request.id,
                &request.session_id,
                "Actual model response",
                true,
            );
        }

        let reloaded = AgentController::load(cfg);
        assert_eq!(reloaded.sessions.len(), 1);
        assert_eq!(reloaded.sessions[0].messages.len(), 2);
        let agent_msg = &reloaded.sessions[0].messages[1];
        assert_eq!(agent_msg.body, "Actual model response");
        assert_eq!(
            agent_msg.activity_text,
            "Menunggu respons Mr. Flow...\n✓ Completed read file"
        );
        assert_eq!(
            reloaded.sessions[0].engine_session_id.as_deref(),
            Some("engine-session-id")
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn older_saved_messages_load_without_execution_activity() {
        let root = make_sandbox("old_message_format");
        fs::write(
            root.join("agent_sessions.dat"),
            concat!(
                "S\tlegacy\tOld session\t0\t10:00\t\n",
                "M\tmsg-1\tagent\tSaved reply\t\ttext\tprint(1)\t\t10:00\n"
            ),
        )
        .unwrap();

        let sessions = load_sessions(&root);
        let message = &sessions[0].messages[0];
        assert_eq!(message.body, "Saved reply");
        assert!(message.activity_text.is_empty());
        assert_eq!(message.code_lang, "text");
        assert_eq!(message.code_snippet, "print(1)");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn legacy_jsonl_history_is_read_as_a_chat_session() {
        let root = make_sandbox("legacy_history");
        let history_dir = root.join("history");
        fs::create_dir_all(&history_dir).unwrap();
        let history_path = history_dir.join("session-old.jsonl");
        fs::write(
            &history_path,
            concat!(
                "{\"kind\":\"main\",\"sessionId\":\"old-session\"}\n",
                "{\"type\":\"user\",\"id\":\"u1\",\"timestamp\":\"2026-12-14T06:45:54.376Z\",\"content\":[{\"text\":\"Earlier question\"}]}\n",
                "{\"type\":\"gemini\",\"id\":\"a1\",\"timestamp\":\"2026-12-14T06:46:01.000Z\",\"content\":\"Earlier answer\"}\n"
            ),
        )
        .unwrap();

        let sessions = load_legacy_chat_sessions(&history_dir).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "legacy-old-session");
        assert_eq!(sessions[0].title, "Earlier question");
        assert_eq!(sessions[0].messages.len(), 2);
        assert_eq!(sessions[0].messages[0].role, MessageRole::User);
        assert_eq!(sessions[0].messages[0].body, "Earlier question");
        assert_eq!(sessions[0].messages[1].role, MessageRole::Agent);
        assert_eq!(sessions[0].messages[1].body, "Earlier answer");
        assert_eq!(sessions[0].messages[1].timestamp_display, "06:46");

        let other_path = history_dir.join("session-other.jsonl");
        fs::write(
            &other_path,
            concat!(
                "{\"kind\":\"main\",\"sessionId\":\"other-session\"}\n",
                "{\"type\":\"user\",\"id\":\"u2\",\"timestamp\":\"2026-12-14T06:45:54.376Z\",\"content\":\"Keep this chat\"}\n"
            ),
        )
        .unwrap();
        let mut controller =
            AgentController::load_with_history_dir(root.join("cfg"), Some(&history_dir));
        controller.delete_session("legacy-old-session");
        assert!(!history_path.exists());
        assert!(other_path.is_file());
        assert!(controller
            .sessions
            .iter()
            .any(|session| session.id == "legacy-other-session"));
        assert!(!controller
            .sessions
            .iter()
            .any(|session| session.id == "legacy-old-session"));
        assert!(controller.notice_message.is_empty());

        let reloaded = AgentController::load_with_history_dir(root.join("cfg"), Some(&history_dir));
        assert!(!reloaded
            .sessions
            .iter()
            .any(|session| session.id == "legacy-old-session"));

        fs::remove_dir_all(&root).unwrap();
    }
}
