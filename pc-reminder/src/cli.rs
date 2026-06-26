//! Command-line interface — the plugin/automation API (spec §7.2).
//!
//! Exit codes: 0 ok / 1 argument error / 2 execution failure / 3 wake-unsupported
//! warning (registration still performed).

use crate::model::{StatusFile, Task, TaskStatus, TaskType};
use crate::{diagnose, notify, paths, schtask, sleep};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};

pub const EXIT_OK: i32 = 0;
pub const EXIT_ARG: i32 = 1;
pub const EXIT_FAIL: i32 = 2;
pub const EXIT_WAKE_WARN: i32 = 3;

/// Parsed flags/positionals from argv (after the subcommand).
struct Args {
    positionals: Vec<String>,
    key: Option<String>,
    wake: bool,
    force: bool,
}

fn parse_args(rest: &[String]) -> Args {
    let mut a = Args {
        positionals: Vec::new(),
        key: None,
        wake: false,
        force: false,
    };
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--key" => {
                if i + 1 < rest.len() {
                    a.key = Some(rest[i + 1].clone());
                    i += 1;
                }
            }
            "--wake" => a.wake = true,
            "--force" => a.force = true,
            other => a.positionals.push(other.to_string()),
        }
        i += 1;
    }
    a
}

/// Accept "yyyy/MM/dd HH:mm" (preferred) or with seconds. The datetime should be
/// a single quoted argument; if the shell split it into two tokens we rejoin the
/// first two positionals.
fn parse_time(positionals: &[String]) -> Result<(DateTime<Local>, usize), String> {
    if positionals.is_empty() {
        return Err("日時が指定されていません（例: \"2026/06/27 08:00\"）".into());
    }
    // Try positional[0] alone, then positional[0]+positional[1].
    let candidates: [(String, usize); 2] = [
        (positionals[0].clone(), 1),
        (
            if positionals.len() >= 2 {
                format!("{} {}", positionals[0], positionals[1])
            } else {
                positionals[0].clone()
            },
            2,
        ),
    ];
    for (s, consumed) in candidates {
        for fmt in ["%Y/%m/%d %H:%M:%S", "%Y/%m/%d %H:%M"] {
            if let Ok(naive) = NaiveDateTime::parse_from_str(s.trim(), fmt) {
                match Local.from_local_datetime(&naive).single() {
                    Some(dt) => return Ok((dt, consumed)),
                    None => return Err("曖昧/不正なローカル時刻です（DST境界など）".into()),
                }
            }
        }
    }
    Err(format!(
        "日時の形式が不正です: '{}'（期待: yyyy/MM/dd HH:mm）",
        positionals[0]
    ))
}

// ---------------------------------------------------------------------------

pub fn add(task_type: TaskType, rest: &[String]) -> i32 {
    let args = parse_args(rest);
    let (when, consumed) = match parse_time(&args.positionals) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("エラー: {e}");
            return EXIT_ARG;
        }
    };

    if when <= Local::now() {
        eprintln!("エラー: 指定時刻が過去です: {}", when.format("%Y/%m/%d %H:%M"));
        return EXIT_ARG;
    }

    let message = if task_type == TaskType::Remind {
        let msg = args.positionals[consumed..].join(" ");
        if msg.trim().is_empty() {
            eprintln!("エラー: リマインダー本文が空です");
            return EXIT_ARG;
        }
        Some(msg)
    } else {
        None
    };

    // wake flag: wake-type always wakes; remind wakes only with --wake.
    let wake_flag = matches!(task_type, TaskType::Wake) || args.wake;

    let path = paths::status_path();
    let mut status = StatusFile::load(&path);

    // Idempotency: same host key overwrites the existing pending task (reuse id).
    let id = match args.key.as_deref().and_then(|k| status.find_by_key(k)) {
        Some(idx) => {
            let old_id = status.tasks[idx].id.clone();
            let _ = schtask::remove(&old_id); // clear stale scheduler entry
            status.tasks.remove(idx);
            old_id
        }
        None => uuid::Uuid::new_v4().to_string(),
    };

    // Register the scheduled task first; only record on success.
    if let Err(e) = schtask::register(&id, when, wake_flag) {
        eprintln!("エラー: タスクスケジューラ登録に失敗: {e}");
        return EXIT_FAIL;
    }

    let now = Local::now();
    status.tasks.push(Task {
        id: id.clone(),
        key: args.key.clone(),
        task_type,
        scheduled_time: when,
        message,
        wake_linked: wake_flag && task_type == TaskType::Remind,
        status: TaskStatus::Pending,
        error: None,
        created_at: now,
        fired_at: None,
    });

    // Refresh diagnostics so the host can see wake support.
    status.diagnostics = diagnose::run();
    if let Err(e) = status.save(&path) {
        eprintln!("警告: status.json の保存に失敗: {e}");
    }

    println!(
        "登録しました: {} {} (id={})",
        task_type.as_str(),
        when.format("%Y/%m/%d %H:%M"),
        id
    );

    if wake_flag && !status.diagnostics.wake_supported {
        eprintln!("警告: この環境は Wake 非対応の可能性があります（diagnose を確認）。");
        return EXIT_WAKE_WARN;
    }
    EXIT_OK
}

pub fn remove(rest: &[String]) -> i32 {
    let args = parse_args(rest);
    let needle = match args.positionals.first() {
        Some(n) => n,
        None => {
            eprintln!("エラー: 削除する key か id を指定してください");
            return EXIT_ARG;
        }
    };
    let path = paths::status_path();
    let mut status = StatusFile::load(&path);
    match status.find_by_key_or_id(needle) {
        Some(idx) => {
            let id = status.tasks[idx].id.clone();
            let _ = schtask::remove(&id);
            status.tasks[idx].status = TaskStatus::Cancelled;
            let _ = status.save(&path);
            println!("削除しました: id={id}");
            EXIT_OK
        }
        None => {
            eprintln!("エラー: 該当タスクが見つかりません: {needle}");
            EXIT_ARG
        }
    }
}

pub fn clear() -> i32 {
    let path = paths::status_path();
    let mut status = StatusFile::load(&path);
    for t in &status.tasks {
        if t.status == TaskStatus::Pending {
            let _ = schtask::remove(&t.id);
        }
    }
    status.tasks.clear();
    let _ = status.save(&path);
    println!("全タスクを削除しました。");
    EXIT_OK
}

pub fn list() -> i32 {
    let status = StatusFile::load(&paths::status_path());
    match serde_json::to_string_pretty(&status) {
        Ok(s) => {
            println!("{s}");
            EXIT_OK
        }
        Err(e) => {
            eprintln!("エラー: {e}");
            EXIT_FAIL
        }
    }
}

pub fn diagnose_cmd() -> i32 {
    diagnose::print_report();
    EXIT_OK
}

/// Internal: invoked by the scheduled task when its time arrives.
pub fn fire(rest: &[String]) -> i32 {
    let id = match rest.first() {
        Some(s) => s.clone(),
        None => return EXIT_ARG,
    };
    let path = paths::status_path();
    let mut status = StatusFile::load(&path);

    let idx = match status.tasks.iter().position(|t| t.id == id) {
        Some(i) => i,
        None => {
            // Unknown task — clean up its scheduler entry and exit.
            let _ = schtask::remove(&id);
            return EXIT_OK;
        }
    };

    let task_type = status.tasks[idx].task_type;
    let message = status.tasks[idx].message.clone().unwrap_or_default();

    // Mark fired and persist BEFORE acting (sleep suspends the process).
    status.tasks[idx].status = TaskStatus::Fired;
    status.tasks[idx].fired_at = Some(Local::now());
    let _ = status.save(&path);

    // One-shot: remove the scheduler entry so the library stays clean.
    let _ = schtask::remove(&id);

    match task_type {
        TaskType::Sleep => {
            sleep::sleep_now(false);
        }
        TaskType::Remind => {
            notify::show_reminder(&message);
        }
        TaskType::Wake => {
            // Running this task already woke the PC; nothing more to do.
        }
    }
    EXIT_OK
}
