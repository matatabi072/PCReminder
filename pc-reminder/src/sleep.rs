//! Put the machine to sleep via SetSuspendState.

use windows::Win32::Foundation::BOOLEAN;
use windows::Win32::System::Power::SetSuspendState;

/// Enter sleep (S3) immediately.
///
/// Args to SetSuspendState(bHibernate, bForce, bWakeupEventsDisabled):
/// - hibernate = false  → sleep, not hibernate
/// - force     = false  → let apps veto/flush first (set true to force)
/// - wakeup_disabled = false → MUST be false so our RTC wake timers still fire
pub fn sleep_now(force: bool) -> bool {
    let r = unsafe {
        SetSuspendState(
            BOOLEAN(0),
            BOOLEAN(force as u8),
            BOOLEAN(0),
        )
    };
    r.as_bool()
}
