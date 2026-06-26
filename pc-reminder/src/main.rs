//! PC Reminder — standalone PC sleep/wake scheduler & reminder.
//!
//! Architecture (revised after the wake PoC): every task (sleep/wake/remind) is
//! a Windows scheduled task whose action re-invokes this exe with `__fire <id>`.
//! This means features work even when no resident process is running, survive
//! reboots, and need no admin elevation. A tray GUI (planned) is only a
//! management surface, not required for tasks to fire.

// GUI subsystem = no console window is ever created. Scheduled `__fire` runs are
// therefore fully headless (no flash). For interactive CLI use we re-attach to
// the launching terminal's console so output is still visible (see main).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
mod diagnose;
mod model;
mod notify;
mod paths;
mod schtask;
mod sleep;

use model::TaskType;
use std::process::exit;

/// Attach to the parent terminal's console (if any) so CLI output is visible
/// when run interactively. Does nothing (harmlessly) when there is no parent
/// console — e.g. a scheduled `__fire` run, or a host that captures stdout via a
/// pipe (the inherited pipe handle is used directly).
fn attach_parent_console() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let cmd = argv.get(1).map(|s| s.as_str()).unwrap_or("");
    let rest = if argv.len() > 2 { &argv[2..] } else { &[] };

    // CLI commands want visible output; the headless `__fire` path does not.
    if cmd != "__fire" {
        attach_parent_console();
    }

    let code = match cmd {
        "/add_sleep" | "add_sleep" => cli::add(TaskType::Sleep, rest),
        "/add_wake" | "add_wake" => cli::add(TaskType::Wake, rest),
        "/add_remind" | "add_remind" => cli::add(TaskType::Remind, rest),
        "/remove" | "remove" => cli::remove(rest),
        "/clear" | "clear" => cli::clear(),
        "/list" | "list" => cli::list(),
        "/diagnose" | "diagnose" => cli::diagnose_cmd(),
        // Stable, parseable line so a host can detect & version-check the plugin.
        "/version" | "--version" | "version" | "-v" => {
            println!("pc-reminder {}", env!("CARGO_PKG_VERSION"));
            cli::EXIT_OK
        }
        "__fire" => cli::fire(rest),
        // Show a toast immediately, for on-demand testing of the notification.
        "__testtoast" => {
            let msg = rest.join(" ");
            notify::show_reminder(if msg.is_empty() { "テスト通知です" } else { &msg });
            cli::EXIT_OK
        }
        "/quiet" | "quiet" => {
            // Placeholder for the resident tray mode (not yet implemented).
            // Tasks already fire via the scheduler, so this is currently a no-op
            // beyond confirming the install.
            eprintln!("(quiet/tray モードは未実装。タスクはスケジューラ経由で発火します)");
            cli::EXIT_OK
        }
        _ => {
            print_help();
            cli::EXIT_ARG
        }
    };
    exit(code);
}

fn print_help() {
    println!(
        "PC Reminder — PC スリープ/復帰/リマインダー スケジューラ\n\n\
         使い方:\n  \
         /add_sleep  \"yyyy/MM/dd HH:mm\"            指定時刻にスリープ\n  \
         /add_wake   \"yyyy/MM/dd HH:mm\"            指定時刻に PC を起動\n  \
         /add_remind \"yyyy/MM/dd HH:mm\" メッセージ  リマインダー通知 (--wake で起動も)\n  \
         /remove     <key|id>                       予約を削除\n  \
         /list                                      予約一覧 (JSON)\n  \
         /clear                                     全予約を削除\n  \
         /diagnose                                  Wake 対応など環境診断\n  \
         /quiet                                     バックグラウンド常駐 (未実装)\n\n\
         共通オプション: --key <安定キー> (冪等な上書き)\n"
    );
}
