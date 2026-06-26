//! Environment diagnostics: can this machine wake from sleep on a timer?

use crate::model::Diagnostics;
use std::process::Command;

/// Inspect available sleep states via `powercfg /a`. Returns a Diagnostics
/// struct suitable for embedding in status.json and warning the user.
pub fn run() -> Diagnostics {
    let mut diag = Diagnostics::default();

    let out = Command::new("powercfg").arg("/a").output();
    let text = match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Err(e) => {
            diag.warnings
                .push(format!("powercfg を実行できませんでした: {e}"));
            return diag;
        }
    };

    // powercfg /a output is localized, so detect the ACPI tokens (S3/S4/S0)
    // and the "available" section rather than parsing prose.
    let lower = text.to_lowercase();
    // Everything before the "not available" header counts as available. The
    // header wording is localized; split on the first occurrence of "not"/"利用
    // できません" style markers is unreliable, so instead scan line-by-line and
    // stop collecting once we hit a line that marks unavailability.
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let l = line.to_lowercase();
        if l.contains("(s3)") && available_context(&text, line) {
            diag.available_sleep_states.push("S3".into());
        }
        if (l.contains("(s0") ) && available_context(&text, line) {
            diag.available_sleep_states.push("S0".into());
        }
    }
    // Hibernate detection (token differs by locale: "hibernate"/"休止").
    if lower.contains("hibernate") || lower.contains("休止") {
        // Only count if it appears in the available section.
        if available_context(&text, "hibernate") || available_context(&text, "休止") {
            diag.available_sleep_states.push("S4".into());
        }
    }

    diag.available_sleep_states.sort();
    diag.available_sleep_states.dedup();

    diag.wake_supported = diag
        .available_sleep_states
        .iter()
        .any(|s| s == "S3" || s == "S4" || s == "S0");

    if !diag.wake_supported {
        diag.warnings.push(
            "スリープ/休止が利用できない可能性。BIOS の RTC Wake と電源設定『スリープ解除タイマーの許可』を確認してください。".into(),
        );
    }
    diag.warnings.push(
        "ノートPCはバッテリー駆動時、Wake タイマーが既定で無効な場合があります。".into(),
    );

    diag
}

/// True if `needle` appears before the "unavailable" section of powercfg output.
/// We approximate the section boundary by the position of the first ACPI token
/// that is explicitly listed as unsupported; if we cannot tell, assume present.
fn available_context(full: &str, needle: &str) -> bool {
    // Find the byte index of the needle; if it occurs, check whether an
    // "unavailable"/"利用できません"/"not available" marker precedes it.
    let pos = match full.find(needle) {
        Some(p) => p,
        None => match full.to_lowercase().find(&needle.to_lowercase()) {
            Some(p) => p,
            None => return false,
        },
    };
    let prefix = &full[..pos];
    let pl = prefix.to_lowercase();
    let unavailable_marker =
        pl.contains("利用できません") || pl.contains("not available") || pl.contains("are not available");
    !unavailable_marker
}

/// Human-readable diagnostic dump for the `diagnose` CLI command.
pub fn print_report() {
    println!("== スリープ状態 (powercfg /a) ==");
    let _ = Command::new("powercfg").arg("/a").status();

    let diag = run();
    println!("\n== 判定 ==");
    println!("Wake 対応       : {}", if diag.wake_supported { "はい ✅" } else { "いいえ ⚠" });
    println!("利用可能な状態  : {}", diag.available_sleep_states.join(", "));
    for w in &diag.warnings {
        println!("注意            : {w}");
    }
    println!("\n完全シャットダウン(S5)からの自動起動は不可（OSから設定不能）。");
}
