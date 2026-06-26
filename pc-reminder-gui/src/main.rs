//! PC Reminder — management GUI (v1, tray-less).
//!
//! Deliberately a *thin client* over the `pc-reminder` CLI: every action shells
//! out to `pc-reminder.exe` (/list, /add_*, /remove, /clear) and parses its
//! JSON. This dogfoods the loose-coupling design — the GUI is just another host
//! using the documented CLI API, so there is zero duplicated scheduling logic.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use chrono::TimeZone;
use eframe::egui;
use serde::Deserialize;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Minimal Win32 helpers to show/hide our own top-level window directly. The
/// tray's restore must work even when eframe's render loop is dormant (a hidden
/// window stops repainting); showing the window via the OS reliably brings it
/// back and revives the loop, regardless of eframe's state.
mod win {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetWindowTextLengthW, GetWindowThreadProcessId,
        SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW,
    };

    pub fn find_main_window() -> Option<HWND> {
        let mut found: Option<HWND> = None;
        unsafe {
            let _ = EnumWindows(Some(enum_proc), LPARAM(&mut found as *mut _ as isize));
        }
        found
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let found = &mut *(lparam.0 as *mut Option<HWND>);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        // Our process's only *titled* top-level window is the eframe window;
        // the tray's helper window has no title.
        if pid == GetCurrentProcessId() && GetWindowTextLengthW(hwnd) > 0 {
            *found = Some(hwnd);
            return BOOL(0); // found -> stop enumerating
        }
        BOOL(1)
    }

    pub fn show(hwnd: HWND) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd); // raise above other apps
        }
    }

    pub fn hide(hwnd: HWND) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

// ---- JSON shapes mirrored from the CLI's /list output ----------------------

// Extra JSON fields (wake_linked, etc.) are ignored by serde.
#[derive(Deserialize, Clone)]
struct Task {
    id: String,
    /// Host-supplied key. Encodes ownership: None / "local:*" => owned by this
    /// app (editable); "<host>:*" => owned by that host (read-only here).
    #[serde(default)]
    key: Option<String>,
    #[serde(rename = "type")]
    task_type: String,
    scheduled_time: String,
    #[serde(default)]
    message: Option<String>,
    status: String,
}

/// Owner host namespace of a key, or None when this app owns it.
fn owner_of(key: &Option<String>) -> Option<String> {
    match key {
        Some(k) if !k.is_empty() && !k.starts_with("local:") => {
            Some(k.split(':').next().unwrap_or(k).to_string())
        }
        _ => None,
    }
}

#[derive(Deserialize, Clone, Default)]
struct Diagnostics {
    #[serde(default)]
    wake_supported: bool,
    #[serde(default)]
    available_sleep_states: Vec<String>,
}

#[derive(Deserialize, Clone, Default)]
struct StatusFile {
    #[serde(default)]
    tasks: Vec<Task>,
    #[serde(default)]
    diagnostics: Diagnostics,
}

// ---- app state -------------------------------------------------------------

#[derive(PartialEq, Clone, Copy)]
enum NewType {
    Remind,
    Sleep,
    Wake,
}

impl NewType {
    fn label(&self) -> &'static str {
        match self {
            NewType::Remind => "リマインダー",
            NewType::Sleep => "スリープ",
            NewType::Wake => "復帰（起動）",
        }
    }
}

struct App {
    status: StatusFile,
    new_type: NewType,
    new_datetime: String,
    new_message: String,
    new_wake: bool,
    msg: String,
    msg_is_error: bool,
    /// Cached "current time", refreshed every 30s (drives the grayout logic so
    /// it stays correct even while the window is idle).
    now: chrono::DateTime<chrono::Local>,
    last_now_tick: std::time::Instant,
    // --- system tray ---
    tray: Option<tray_icon::TrayIcon>,
    open_id: tray_icon::menu::MenuId,
    quit_id: tray_icon::menu::MenuId,
    /// Set by the tray thread when the window should be restored; consumed by
    /// the UI thread to refresh the list once it's visible again.
    show_req: Arc<AtomicBool>,
    hidden: bool,
}

impl Default for App {
    fn default() -> Self {
        let mut app = App {
            status: StatusFile::default(),
            new_type: NewType::Remind,
            new_datetime: default_datetime(1),
            new_message: String::new(),
            new_wake: false,
            msg: String::new(),
            msg_is_error: false,
            now: chrono::Local::now(),
            last_now_tick: std::time::Instant::now(),
            tray: None,
            open_id: tray_icon::menu::MenuId::new("noop_open"),
            quit_id: tray_icon::menu::MenuId::new("noop_quit"),
            show_req: Arc::new(AtomicBool::new(false)),
            hidden: false,
        };
        app.refresh();
        app
    }
}

/// "now + minutes" formatted as the CLI expects.
fn default_datetime(minutes: i64) -> String {
    (chrono::Local::now() + chrono::Duration::minutes(minutes))
        .format("%Y/%m/%d %H:%M")
        .to_string()
}

/// Path to the sibling core executable.
fn core_exe() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("pc-reminder.exe")))
        .unwrap_or_else(|| PathBuf::from("pc-reminder.exe"))
}

/// Path to the core's status.json (same location the CLI reads/writes).
fn status_json_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("PCReminder").join("status.json")
}

/// Run the CLI with args; return (success, stdout, stderr).
fn run_cli(args: &[&str]) -> (bool, String, String) {
    match Command::new(core_exe()).args(args).output() {
        Ok(o) => (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        ),
        Err(e) => (false, String::new(), format!("CLI を起動できません: {e}")),
    }
}

impl App {
    fn refresh(&mut self) {
        // Read status.json directly. This is more robust than capturing the
        // core's stdout via `/list` (a windowed/headless child process can have
        // its piped stdout dropped), and faster.
        match std::fs::read_to_string(status_json_path()) {
            Ok(s) => match serde_json::from_str::<StatusFile>(&s) {
                Ok(st) => self.status = st,
                Err(e) => self.set_err(format!("一覧の解析に失敗: {e}")),
            },
            // No file yet simply means there are no reservations.
            Err(_) => self.status = StatusFile::default(),
        }
    }

    fn set_ok(&mut self, m: impl Into<String>) {
        self.msg = m.into();
        self.msg_is_error = false;
    }
    fn set_err(&mut self, m: impl Into<String>) {
        self.msg = m.into();
        self.msg_is_error = true;
    }

    fn do_add(&mut self) {
        let dt = self.new_datetime.trim().to_string();
        let (ok, err) = match self.new_type {
            NewType::Remind => {
                let msg = self.new_message.trim().to_string();
                if msg.is_empty() {
                    self.set_err("リマインダー本文を入力してください");
                    return;
                }
                let mut args = vec!["/add_remind", dt.as_str(), msg.as_str()];
                if self.new_wake {
                    args.push("--wake");
                }
                let r = run_cli(&args);
                (r.0, r.2)
            }
            NewType::Sleep => {
                let r = run_cli(&["/add_sleep", dt.as_str()]);
                (r.0, r.2)
            }
            NewType::Wake => {
                let r = run_cli(&["/add_wake", dt.as_str()]);
                (r.0, r.2)
            }
        };
        if ok {
            self.set_ok(format!("追加しました: {} {}", self.new_type.label(), dt));
            self.new_message.clear();
        } else {
            self.set_err(format!("追加に失敗: {}", err.trim()));
        }
        self.refresh();
    }

    /// The datetime currently in the field, or now if it isn't valid.
    fn base_datetime(&self) -> chrono::DateTime<chrono::Local> {
        chrono::NaiveDateTime::parse_from_str(self.new_datetime.trim(), "%Y/%m/%d %H:%M")
            .ok()
            .and_then(|n| chrono::Local.from_local_datetime(&n).single())
            .unwrap_or_else(chrono::Local::now)
    }

    /// Shift the field time by `minutes` (negative to subtract), cumulative on
    /// each click.
    fn bump_datetime(&mut self, minutes: i64) {
        self.new_datetime = (self.base_datetime() + chrono::Duration::minutes(minutes))
            .format("%Y/%m/%d %H:%M")
            .to_string();
    }

    fn do_remove(&mut self, id: &str) {
        let (ok, _o, err) = run_cli(&["/remove", id]);
        if ok {
            self.set_ok("削除しました");
        } else {
            self.set_err(format!("削除に失敗: {}", err.trim()));
        }
        self.refresh();
    }

    fn do_clear(&mut self) {
        let (ok, _o, err) = run_cli(&["/clear"]);
        if ok {
            self.set_ok("全予約を削除しました");
        } else {
            self.set_err(format!("全削除に失敗: {}", err.trim()));
        }
        self.refresh();
    }
}

/// Pretty time: RFC3339 -> "MM/dd HH:mm".
fn fmt_time(s: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(s) {
        Ok(dt) => dt
            .with_timezone(&chrono::Local)
            .format("%m/%d %H:%M")
            .to_string(),
        Err(_) => s.to_string(),
    }
}

fn type_jp(t: &str) -> &str {
    match t {
        "remind" => "リマインダー",
        "sleep" => "スリープ",
        "wake" => "復帰",
        other => other,
    }
}

fn status_jp(s: &str) -> &str {
    match s {
        "pending" => "予約中",
        "fired" => "実行済",
        "missed" => "未実行",
        "failed" => "失敗",
        "cancelled" => "取消",
        other => other,
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Repaint frequently so tray icon / menu events are polled promptly,
        // even while the window is hidden in the tray.
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        // Refresh the held current time every 30s.
        if self.last_now_tick.elapsed() >= std::time::Duration::from_secs(30) {
            self.now = chrono::Local::now();
            self.last_now_tick = std::time::Instant::now();
        }
        self.handle_tray(ctx);

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("PC リマインダー");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("🔄 更新").clicked() {
                        self.refresh();
                    }
                    let d = &self.status.diagnostics;
                    let wake = if d.wake_supported {
                        format!("Wake対応 ✅ ({})", d.available_sleep_states.join("/"))
                    } else {
                        "Wake非対応 ⚠".to_string()
                    };
                    ui.label(wake);
                });
            });
            ui.add_space(4.0);
        });

        egui::TopBottomPanel::bottom("bottom").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if !self.msg.is_empty() {
                    let color = if self.msg_is_error {
                        egui::Color32::from_rgb(220, 80, 80)
                    } else {
                        egui::Color32::from_rgb(80, 170, 90)
                    };
                    ui.colored_label(color, &self.msg);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("🗑 全削除").clicked() {
                        self.do_clear();
                    }
                });
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            self.add_form(ui);
            ui.separator();
            self.task_table(ui);
        });
    }
}

impl App {
    fn add_form(&mut self, ui: &mut egui::Ui) {
        // The displayed time is invalid if it's at/before the held current time.
        let is_past = self.base_datetime() <= self.now;
        ui.label(egui::RichText::new("新規予約").strong());
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("type")
                .selected_text(self.new_type.label())
                .show_ui(ui, |ui| {
                    for t in [NewType::Remind, NewType::Sleep, NewType::Wake] {
                        ui.selectable_value(&mut self.new_type, t, t.label());
                    }
                });
            ui.label("日時:");
            let mut edit =
                egui::TextEdit::singleline(&mut self.new_datetime).desired_width(150.0);
            if is_past {
                // Gray out the displayed time when it's in the past.
                edit = edit.text_color(egui::Color32::GRAY);
            }
            ui.add(edit);
            if ui.button("今に戻す").clicked() {
                // now + 1 min so it lands on a valid (future) time, not grayed.
                self.new_datetime = default_datetime(1);
            }
            ui.label(
                egui::RichText::new(format!("現在 {}（30秒毎更新）", self.now.format("%m/%d %H:%M")))
                    .weak()
                    .small(),
            );
        });

        ui.horizontal(|ui| {
            // Decrement buttons gray out when the result would land before the
            // held current time (refreshed every 30s).
            let now = self.now;
            let base = self.base_datetime();
            let allowed = |m: i64| base - chrono::Duration::minutes(m) >= now;
            if ui
                .add_enabled(allowed(60), egui::Button::new("-1時間"))
                .clicked()
            {
                self.bump_datetime(-60);
            }
            if ui
                .add_enabled(allowed(10), egui::Button::new("-10分"))
                .clicked()
            {
                self.bump_datetime(-10);
            }
            if ui
                .add_enabled(allowed(1), egui::Button::new("-1分"))
                .clicked()
            {
                self.bump_datetime(-1);
            }
            ui.separator();
            if ui.button("+1分").clicked() {
                self.bump_datetime(1);
            }
            if ui.button("+10分").clicked() {
                self.bump_datetime(10);
            }
            if ui.button("+1時間").clicked() {
                self.bump_datetime(60);
            }
        });

        if is_past {
            ui.colored_label(
                egui::Color32::from_rgb(220, 80, 80),
                "⚠ 表示中の時刻が現在時刻より前です。未来の時刻を指定してください。",
            );
        }

        if self.new_type == NewType::Remind {
            ui.horizontal(|ui| {
                ui.label("本文:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_message)
                        .desired_width(280.0)
                        .hint_text("通知メッセージ"),
                );
                ui.checkbox(&mut self.new_wake, "スリープ中なら起こす");
            });
        }

        ui.horizontal(|ui| {
            if ui
                .add_enabled(!is_past, egui::Button::new("➕ 追加"))
                .clicked()
            {
                self.do_add();
            }
            ui.label(
                egui::RichText::new("形式: yyyy/MM/dd HH:mm（未来の時刻）")
                    .weak()
                    .small(),
            );
        });
    }

    fn task_table(&mut self, ui: &mut egui::Ui) {
        let pending: Vec<Task> = self
            .status
            .tasks
            .iter()
            .filter(|t| t.status == "pending")
            .cloned()
            .collect();

        ui.label(egui::RichText::new(format!("予約一覧（{}件）", pending.len())).strong());

        if pending.is_empty() {
            ui.add_space(8.0);
            ui.weak("予約はありません。");
            return;
        }

        let mut to_remove: Option<String> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("tasks")
                .striped(true)
                .num_columns(6)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("種類");
                    ui.strong("日時");
                    ui.strong("状態");
                    ui.strong("メッセージ");
                    ui.strong("所有者");
                    ui.strong("操作");
                    ui.end_row();

                    for t in &pending {
                        ui.label(type_jp(&t.task_type));
                        ui.label(fmt_time(&t.scheduled_time));
                        ui.label(status_jp(&t.status));
                        ui.label(t.message.clone().unwrap_or_default());
                        match owner_of(&t.key) {
                            // Host-owned: read-only here, host manages it.
                            Some(host) => {
                                ui.label(format!("🔒 {host}"));
                                ui.weak("—");
                            }
                            None => {
                                ui.label("自分");
                                if ui.button("削除").clicked() {
                                    to_remove = Some(t.id.clone());
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
        });

        if let Some(id) = to_remove {
            self.do_remove(&id);
        }
    }
}

impl App {
    /// Build the app, its tray icon, and a background listener thread. The
    /// thread (not the UI loop) consumes tray events and wakes the UI via
    /// `request_repaint`, so the tray keeps working while the window is hidden —
    /// a hidden window stops repainting and would otherwise never poll events.
    fn new(ctx: &egui::Context) -> Self {
        let mut app = Self::default();
        app.init_tray(ctx);
        app
    }

    fn init_tray(&mut self, ctx: &egui::Context) {
        use tray_icon::menu::{Menu, MenuItem};
        let menu = Menu::new();
        let open_item = MenuItem::new("開く", true, None);
        let quit_item = MenuItem::new("終了", true, None);
        let _ = menu.append(&open_item);
        let _ = menu.append(&quit_item);
        self.open_id = open_item.id().clone();
        self.quit_id = quit_item.id().clone();

        if let Ok(icon) = make_icon() {
            if let Ok(tray) = tray_icon::TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("PC リマインダー")
                .with_icon(icon)
                .build()
            {
                self.tray = Some(tray);
            }
        }

        // Background listener owns the global tray/menu receivers. It restores
        // the window via Win32 directly (works even while the render loop is
        // dormant) and quits the process; the UI thread only refreshes the list.
        let show_req = self.show_req.clone();
        let ctx = ctx.clone();
        let open_id = self.open_id.clone();
        let quit_id = self.quit_id.clone();
        std::thread::spawn(move || loop {
            let mut restore = false;
            while let Ok(ev) = tray_icon::menu::MenuEvent::receiver().try_recv() {
                if ev.id == quit_id {
                    std::process::exit(0);
                } else if ev.id == open_id {
                    restore = true;
                }
            }
            while let Ok(ev) = tray_icon::TrayIconEvent::receiver().try_recv() {
                if let tray_icon::TrayIconEvent::DoubleClick { .. } = ev {
                    restore = true;
                }
            }
            if restore {
                if let Some(hwnd) = win::find_main_window() {
                    win::show(hwnd);
                }
                show_req.store(true, Ordering::SeqCst);
                ctx.request_repaint();
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        });
    }

    /// Refresh on restore, and translate window close/minimize into "hide to
    /// tray" so the app keeps running in the notification area.
    fn handle_tray(&mut self, ctx: &egui::Context) {
        if self.show_req.swap(false, Ordering::SeqCst) {
            // The window was already shown by the tray thread (Win32); just sync
            // state and refresh the list.
            self.hidden = false;
            self.refresh();
        }

        // X button closes to tray instead of quitting.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray();
        }
        // Minimize also goes to the tray.
        if !self.hidden && ctx.input(|i| i.viewport().minimized == Some(true)) {
            self.hide_to_tray();
        }
    }

    fn hide_to_tray(&mut self) {
        self.hidden = true;
        if let Some(hwnd) = win::find_main_window() {
            win::hide(hwnd);
        }
    }
}

/// A simple 32x32 clock icon (blue ring + white face + two hands), generated in
/// code so we don't ship an image file.
fn make_icon() -> Result<tray_icon::Icon, tray_icon::BadIcon> {
    const S: u32 = 32;
    let mut rgba = vec![0u8; (S * S * 4) as usize];
    let (cx, cy, r) = (15.5f32, 15.5f32, 14.0f32);
    for y in 0..S {
        for x in 0..S {
            let (dx, dy) = (x as f32 - cx, y as f32 - cy);
            let dist = (dx * dx + dy * dy).sqrt();
            let i = ((y * S + x) * 4) as usize;
            if dist <= r {
                if dist >= r - 2.0 {
                    rgba[i..i + 4].copy_from_slice(&[0x1f, 0x6f, 0xd6, 0xff]); // ring
                } else {
                    rgba[i..i + 4].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]); // face
                }
            }
        }
    }
    draw_line(&mut rgba, S, cx, cy, cx, cy - 9.0); // minute hand
    draw_line(&mut rgba, S, cx, cy, cx + 6.0, cy + 3.0); // hour hand
    tray_icon::Icon::from_rgba(rgba, S, S)
}

fn draw_line(rgba: &mut [u8], size: u32, x0: f32, y0: f32, x1: f32, y1: f32) {
    let steps = 32;
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let x = (x0 + (x1 - x0) * t).round() as i32;
        let y = (y0 + (y1 - y0) * t).round() as i32;
        for (ox, oy) in [(0, 0), (1, 0)] {
            let (px, py) = (x + ox, y + oy);
            if px >= 0 && py >= 0 && (px as u32) < size && (py as u32) < size {
                let i = ((py as u32 * size + px as u32) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&[0x22, 0x22, 0x22, 0xff]);
            }
        }
    }
}

fn setup_fonts(ctx: &egui::Context) {
    // egui ships no CJK glyphs; load a Japanese system font or text is tofu.
    let candidates = [
        "C:/Windows/Fonts/meiryo.ttc",
        "C:/Windows/Fonts/YuGothR.ttc",
        "C:/Windows/Fonts/YuGothM.ttc",
        "C:/Windows/Fonts/msgothic.ttc",
        "C:/Windows/Fonts/BIZ-UDGothicR.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("jp".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "jp".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("jp".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([680.0, 520.0])
            .with_min_inner_size([520.0, 360.0])
            // app_id keys the persisted window geometry (size/position).
            .with_app_id("pc-reminder-gui")
            .with_title("PC リマインダー"),
        // Remember the window's size and position across runs.
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native(
        "PC リマインダー",
        options,
        Box::new(|cc| {
            setup_fonts(&cc.egui_ctx);
            Ok(Box::new(App::new(&cc.egui_ctx)))
        }),
    )
}
