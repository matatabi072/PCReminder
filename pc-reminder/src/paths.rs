//! Filesystem locations. All app data lives under %LOCALAPPDATA%\PCReminder.

use std::env;
use std::fs;
use std::path::PathBuf;

pub const APP_DIR_NAME: &str = "PCReminder";
/// Task Scheduler folder that holds all of our tasks (keeps the library tidy
/// and lets us enumerate/clear only ours).
pub const SCHED_FOLDER: &str = "\\PCReminder";

/// %LOCALAPPDATA%\PCReminder, created if missing.
pub fn data_dir() -> PathBuf {
    let base = env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join(APP_DIR_NAME);
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn status_path() -> PathBuf {
    data_dir().join("status.json")
}

/// Absolute path to the running executable (used as the scheduled-task action).
pub fn exe_path() -> String {
    env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "pc-reminder.exe".into())
}

/// Full Task Scheduler task name for a given task id.
pub fn sched_task_name(id: &str) -> String {
    format!("{SCHED_FOLDER}\\{id}")
}
