//! Windows Task Scheduler integration via `schtasks /xml`.
//!
//! PoC (2026-06-26) proved that a user-context task with `WakeToRun=true`
//! registers and wakes the machine from S3 sleep *without* admin elevation.
//! Every PC Reminder task (sleep / wake / remind) is registered here; the task
//! action re-invokes this exe with `__fire <id>` when the time arrives, so the
//! features work even when no resident process is running.

use crate::paths;
use chrono::{DateTime, Local};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

/// Register (or overwrite, via /f) a one-shot scheduled task that runs
/// `pc-reminder __fire <id>` at `when`. `wake` sets WakeToRun so the machine is
/// pulled out of sleep to run it.
pub fn register(id: &str, when: DateTime<Local>, wake: bool) -> io::Result<()> {
    let exe = paths::exe_path();
    let start = when.format("%Y-%m-%dT%H:%M:%S").to_string();
    let xml = build_xml(&start, &exe, id, wake);

    let xml_path = std::env::temp_dir().join(format!("pcreminder_{id}.xml"));
    write_utf16le_bom(&xml_path, &xml)?;

    let status = Command::new("schtasks")
        .args([
            "/create",
            "/tn",
            &paths::sched_task_name(id),
            "/xml",
            &xml_path.to_string_lossy(),
            "/f",
        ])
        .output();

    let _ = fs::remove_file(&xml_path);

    match status {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(io::Error::new(
            io::ErrorKind::Other,
            format!(
                "schtasks /create failed (exit {:?}): {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        )),
        Err(e) => Err(e),
    }
}

/// Delete a scheduled task by id. Missing task is treated as success.
pub fn remove(id: &str) -> io::Result<()> {
    let out = Command::new("schtasks")
        .args(["/delete", "/tn", &paths::sched_task_name(id), "/f"])
        .output()?;
    // schtasks returns non-zero when the task does not exist; that's fine for us.
    let _ = out;
    Ok(())
}

fn build_xml(start: &str, exe: &str, id: &str, wake: bool) -> String {
    let wake_to_run = if wake { "true" } else { "false" };
    // DisallowStartIfOnBatteries=false so laptops still fire on battery.
    // StartWhenAvailable=true so a run missed while the PC was off fires on the
    // next opportunity (host can then detect it as late/missed).
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>PC Reminder task {id}</Description>
    <URI>{name}</URI>
  </RegistrationInfo>
  <Triggers>
    <TimeTrigger>
      <StartBoundary>{start}</StartBoundary>
      <Enabled>true</Enabled>
    </TimeTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <WakeToRun>{wake_to_run}</WakeToRun>
    <ExecutionTimeLimit>PT5M</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>__fire {id}</Arguments>
    </Exec>
  </Actions>
</Task>"#,
        name = paths::sched_task_name(id),
    )
}

/// schtasks /xml is most reliable with UTF-16LE + BOM matching the XML header.
fn write_utf16le_bom(path: &PathBuf, s: &str) -> io::Result<()> {
    let mut bytes = vec![0xFF, 0xFE];
    for u in s.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(path, bytes)
}
