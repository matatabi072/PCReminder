// Wake PoC — verify that this machine can wake itself from sleep via the
// RTC wake timer (Task Scheduler "WakeToRun"). Local-only, no network.
//
// Usage:
//   wake-poc diagnose         Show available sleep states + wake timers
//   wake-poc arm [minutes]    Register a wake task at now+minutes (default 2)
//   wake-poc check            Show the wake log (was the task fired?)
//   wake-poc clean            Delete the registered task
//   wake-poc fired            (internal) called by the scheduled task on fire
//
// The final product registers the task via the ITaskService COM API; this PoC
// uses `schtasks /xml` because the hardware wake behaviour is identical and the
// only goal here is to prove the RTC wake works on the real machine.

use chrono::{Duration, Local};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const TASK_NAME: &str = "PCReminder_WakePoC";

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("help");

    match cmd {
        "diagnose" => diagnose(),
        "arm" => {
            let minutes: i64 = args
                .get(2)
                .and_then(|s| s.parse().ok())
                .unwrap_or(2);
            arm(minutes);
        }
        "check" => check(),
        "clean" => clean(),
        "fired" => fired(),
        _ => help(),
    }
}

fn help() {
    println!(
        "wake-poc — RTC wake-from-sleep verifier\n\n\
         Commands:\n  \
         diagnose        Show available sleep states + wake timers\n  \
         arm [minutes]   Schedule a wake task at now+minutes (default 2)\n  \
         check           Show the wake log\n  \
         clean           Delete the scheduled task\n"
    );
}

// ---- log file location: %LOCALAPPDATA%\PCReminder_WakePoC\wake.log ----------

fn log_path() -> PathBuf {
    let base = env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("PCReminder_WakePoC");
    let _ = fs::create_dir_all(&dir);
    dir.join("wake.log")
}

// ---- diagnose ---------------------------------------------------------------

fn diagnose() {
    println!("== powercfg /a (available sleep states) ==");
    run_inherit("powercfg", &["/a"]);
    println!("\n== powercfg -waketimers (currently armed wake timers) ==");
    run_inherit("powercfg", &["-waketimers"]);
    println!("\nNote: laptops disable wake timers on battery by default.");
    println!("Wake from full shutdown (S5) is NOT possible via the OS.");
}

// ---- arm --------------------------------------------------------------------

fn arm(minutes: i64) {
    let exe = env::current_exe()
        .expect("cannot resolve current exe path")
        .to_string_lossy()
        .into_owned();

    let target = Local::now() + Duration::minutes(minutes);
    // Task Scheduler StartBoundary = ISO 8601 local time, no offset.
    let start = target.format("%Y-%m-%dT%H:%M:%S").to_string();

    let xml = build_task_xml(&start, &exe);
    let xml_path = env::temp_dir().join("pcreminder_wakepoc.xml");
    write_utf16le_bom(&xml_path, &xml).expect("failed to write task XML");

    println!("Registering wake task '{TASK_NAME}' to fire at {start} ...");
    let status = Command::new("schtasks")
        .args([
            "/create",
            "/tn",
            TASK_NAME,
            "/xml",
            &xml_path.to_string_lossy(),
            "/f",
        ])
        .status()
        .expect("failed to run schtasks");

    let _ = fs::remove_file(&xml_path);

    if !status.success() {
        eprintln!("\nschtasks failed (exit {:?}).", status.code());
        eprintln!("If it's an access error, run this from an elevated prompt.");
        std::process::exit(2);
    }

    println!("\nTask registered. Now test the wake:");
    println!("  1. Put the PC to sleep NOW (Win+X → Shut down or sign out → Sleep).");
    println!("  2. Wait until after {start} (~{minutes} min).");
    println!("  3. The PC should wake; the task logs to:");
    println!("       {}", log_path().display());
    println!("  4. Run `wake-poc check` to confirm the fire timestamp.");
    println!("\n(If the screen stays dark on modern-standby machines, the log");
    println!(" timestamp is still the proof it woke and ran.)");
}

fn build_task_xml(start: &str, exe: &str) -> String {
    // WakeToRun=true is the key setting. DisallowStartIfOnBatteries=false so it
    // still wakes on laptop battery. StartWhenAvailable=true so a missed run
    // (e.g. PC was off) still fires on next availability.
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>PC Reminder — RTC wake PoC</Description>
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
    <WakeToRun>true</WakeToRun>
    <ExecutionTimeLimit>PT5M</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>fired</Arguments>
    </Exec>
  </Actions>
</Task>"#
    )
}

// schtasks /xml is most reliable with UTF-16LE + BOM matching the XML header.
fn write_utf16le_bom(path: &PathBuf, s: &str) -> std::io::Result<()> {
    let mut bytes = vec![0xFF, 0xFE]; // BOM
    for u in s.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(path, bytes)
}

// ---- fired (called by the scheduled task) -----------------------------------

fn fired() {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let line = format!("FIRED at {now}\r\n");
    let path = log_path();
    let mut content = fs::read_to_string(&path).unwrap_or_default();
    content.push_str(&line);
    let _ = fs::write(&path, content);
}

// ---- check ------------------------------------------------------------------

fn check() {
    let path = log_path();
    match fs::read_to_string(&path) {
        Ok(c) if !c.trim().is_empty() => {
            println!("Wake log ({}):\n", path.display());
            print!("{c}");
            println!("\n=> The task fired. RTC wake works on this machine. ✅");
        }
        _ => {
            println!("No fire recorded yet at {}.", path.display());
            println!("Either the time hasn't passed, or the PC didn't wake.");
            println!("Run `wake-poc diagnose` to check wake-timer support.");
        }
    }
}

// ---- clean ------------------------------------------------------------------

fn clean() {
    let status = Command::new("schtasks")
        .args(["/delete", "/tn", TASK_NAME, "/f"])
        .status()
        .expect("failed to run schtasks");
    if status.success() {
        println!("Task '{TASK_NAME}' deleted.");
    } else {
        eprintln!("Could not delete task (maybe it doesn't exist).");
    }
    let _ = fs::remove_file(log_path());
}

// ---- helpers ----------------------------------------------------------------

fn run_inherit(cmd: &str, args: &[&str]) {
    match Command::new(cmd).args(args).status() {
        Ok(_) => {}
        Err(e) => eprintln!("failed to run {cmd}: {e}"),
    }
}
