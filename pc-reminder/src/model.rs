//! status.json data model + atomic load/save.
//!
//! status.json is the host-readable mirror of state. The Windows Task Scheduler
//! is the source of truth for *timing*; this file lets a host app see what is
//! scheduled without poking the scheduler. Host treats it as read-only.

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;

pub const STATUS_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum TaskType {
    Wake,
    Sleep,
    Remind,
}

impl TaskType {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskType::Wake => "wake",
            TaskType::Sleep => "sleep",
            TaskType::Remind => "remind",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Pending,
    Fired,
    Missed,
    Failed,
    Cancelled,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Task {
    pub id: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(rename = "type")]
    pub task_type: TaskType,
    pub scheduled_time: DateTime<Local>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub wake_linked: bool,
    pub status: TaskStatus,
    #[serde(default)]
    pub error: Option<String>,
    pub created_at: DateTime<Local>,
    #[serde(default)]
    pub fired_at: Option<DateTime<Local>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Diagnostics {
    pub wake_supported: bool,
    pub available_sleep_states: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct StatusFile {
    pub version: u32,
    pub updated_at: DateTime<Local>,
    pub tasks: Vec<Task>,
    pub diagnostics: Diagnostics,
}

impl Default for StatusFile {
    fn default() -> Self {
        StatusFile {
            version: STATUS_VERSION,
            updated_at: Local::now(),
            tasks: Vec::new(),
            diagnostics: Diagnostics::default(),
        }
    }
}

impl StatusFile {
    /// Load from disk, or return a fresh default if missing/unreadable.
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => StatusFile::default(),
        }
    }

    /// Atomic save: write to a temp file then rename over the target so a
    /// concurrent reader never sees a half-written file.
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        self.updated_at = Local::now();
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        // rename is atomic on the same volume; on Windows it fails if the dest
        // exists, so remove first (best-effort) then rename.
        let _ = fs::remove_file(path);
        fs::rename(&tmp, path)
    }

    /// Find a pending task by host key (preferred) for idempotent overwrite.
    pub fn find_by_key(&self, key: &str) -> Option<usize> {
        self.tasks
            .iter()
            .position(|t| t.key.as_deref() == Some(key) && t.status == TaskStatus::Pending)
    }

    /// Find any task by key or id (for /remove).
    pub fn find_by_key_or_id(&self, needle: &str) -> Option<usize> {
        self.tasks
            .iter()
            .position(|t| t.id == needle || t.key.as_deref() == Some(needle))
    }
}
