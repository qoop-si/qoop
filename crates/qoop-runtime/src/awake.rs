//! The Mac stays awake while a scheduled run is on its way or going, or an agent works.
//!
//! A scheduled run that is cut by the Mac sleeping dies with "your computer went to sleep
//! mid-response". The assertion is taken here, by the daemon, for the whole of the work and not
//! per turn, and let go the moment nothing works, so an idle Mac still sleeps.
//!
//! The kind is `NetworkClientActive`, not `PreventUserIdleSystemSleep` (what `caffeinate -i`
//! takes): Apple's `IOPMLib.h` says the second "has no effect if the system is in Dark Wake",
//! and the Mac of the owner spends its nights waking for about 21 seconds every 15 minutes, which
//! is where a run due in the night starts. The first "keeps the system awake in dark or full
//! wake, as long as the system is on AC power" (on battery it still stops idle sleep).
//!
//! The task is event driven, as the rest of the daemon: it parks on the agents' broadcast and
//! on `Schedules::moved`, and an idle daemon pays no wakeup for it. Not macOS: nothing to do.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use tokio::sync::broadcast::error::RecvError;

use crate::agents::AgentRegistry;
use crate::schedules::Schedules;

/// The assertion held now, as powerd numbered it, or 0 for none.
///
/// A static, because powerd keeps an assertion for as long as the pid lives and an exec keeps
/// the pid: the daemon becoming a newer binary would carry it into an image that does not know
/// it holds one. [`release`] runs before every exec.
static HELD: AtomicU32 = AtomicU32::new(0);

/// Let go of the assertion, if one is held.
pub(crate) fn release() {
    let id = HELD.swap(0, Ordering::SeqCst);
    if id != 0 {
        sys::release(id);
    }
}

/// Hold the assertion, or let it go; either one again is nothing.
fn hold(on: bool) {
    if !on {
        release();
    } else if HELD.load(Ordering::SeqCst) == 0
        && let Some(id) = sys::take()
    {
        HELD.store(id, Ordering::SeqCst);
    }
}

/// Why a run started now would be cut by sleep, or none when the Mac can stay awake for it or
/// its state could not be read (not macOS, IOKit did not answer), which holds nothing back.
///
/// Only a dark wake on battery: the assertion above holds a dark wake on AC power only (#915
/// measured 14 minutes of it), and on battery the Mac goes back to sleep within about 20
/// seconds. A full wake is held against idle sleep on either power.
pub(crate) fn cannot_hold() -> Option<&'static str> {
    let (dark, battery) = sys::power()?;
    (dark && battery).then_some("the Mac was in a dark wake on battery")
}

/// Whether the Mac is wanted awake: an agent working or starting, a run being started, or a run
/// open (its agent may be blocked on a prompt or not seen yet, and the run is still going).
fn wanted(agents: &AgentRegistry, schedules: &Schedules) -> bool {
    agents.any_working() || schedules.in_flight() > 0 || schedules.going() > 0
}

/// Start keeping the Mac awake as long as `wanted` says so.
pub(crate) fn start(agents: Arc<AgentRegistry>, schedules: Arc<Schedules>) {
    // Subscribed before the first look, so a change that lands between them is not lost.
    let mut rows = agents.subscribe();
    tokio::spawn(async move {
        loop {
            hold(wanted(&agents, &schedules));
            tokio::select! {
                row = rows.recv() => {
                    // Lagged: some rows were missed, and the look above reads the state itself.
                    if matches!(row, Err(RecvError::Closed)) {
                        release();
                        return;
                    }
                }
                () = schedules.moved.notified() => {}
            }
        }
    });
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::{c_char, c_void};

    /// The assertion's kind (see the module doc for why this one).
    const KIND: &std::ffi::CStr = c"NetworkClientActive";
    /// What `pmset -g assertions` shows for it.
    const NAME: &std::ffi::CStr = c"qoop: a scheduled run or an agent is working";
    /// `kIOPMAssertionLevelOn`.
    const ON: u32 = 255;
    /// `kCFStringEncodingUTF8`.
    const UTF8: u32 = 0x0800_0100;

    #[link(name = "IOKit", kind = "framework")]
    // SAFETY: the signatures are IOKit's own (`IOPMLib.h`): a kind, a level, a name and where to
    // put the id, answered with an `IOReturn` (0 is success); and an id to release.
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(
            kind: *const c_void,
            level: u32,
            name: *const c_void,
            id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }

    #[link(name = "IOKit", kind = "framework")]
    // SAFETY: the signatures are IOKit's own: `IOKitLib.h` (a matching dictionary the lookup
    // consumes, port 0 being `kIOMainPortDefault`; a registry entry's property, created for the
    // caller; an object to release) and `IOPowerSources.h`.
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> *const c_void;
        fn IOServiceGetMatchingService(port: u32, matching: *const c_void) -> u32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: *const c_void,
            alloc: *const c_void,
            options: u32,
        ) -> *const c_void;
        fn IOObjectRelease(object: u32) -> i32;
        fn IOPSGetTimeRemainingEstimate() -> f64;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    // SAFETY: the signatures are CoreFoundation's own (`CFString.h`, `CFBase.h`).
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            text: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFRelease(object: *const c_void);
        fn CFGetTypeID(object: *const c_void) -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFNumberGetValue(number: *const c_void, kind: i64, value: *mut c_void) -> u8;
    }

    /// `kCFNumberSInt64Type`.
    const SINT64: i64 = 4;
    /// `kIOPMSystemCapabilityGraphics` (`IOPM.h`): off in a dark wake. `IOPMrootDomain`
    /// publishes the capabilities as "System Capabilities" on every change.
    const GRAPHICS: i64 = 0x2;
    /// `kIOPSTimeRemainingUnlimited`: "connected to an external power source".
    const UNLIMITED: f64 = -2.0;

    /// Whether the Mac is in a dark wake, and whether it runs on its battery; none when
    /// `IOPMrootDomain` did not answer.
    pub fn power() -> Option<(bool, bool)> {
        // SAFETY: the matching dictionary is consumed by the lookup; the entry it answers is
        // checked for 0 (none) and released once; the key is made here and released once; the
        // value the property call creates is released once, after its type was checked.
        let capabilities = unsafe {
            let root =
                IOServiceGetMatchingService(0, IOServiceMatching(c"IOPMrootDomain".as_ptr()));
            if root == 0 {
                return None;
            }
            let key =
                CFStringCreateWithCString(std::ptr::null(), c"System Capabilities".as_ptr(), UTF8);
            let value = if key.is_null() {
                std::ptr::null()
            } else {
                let value = IORegistryEntryCreateCFProperty(root, key, std::ptr::null(), 0);
                CFRelease(key);
                value
            };
            IOObjectRelease(root);
            if value.is_null() {
                return None;
            }
            let mut out = 0i64;
            let read = CFGetTypeID(value) == CFNumberGetTypeID()
                && CFNumberGetValue(value, SINT64, (&raw mut out).cast()) != 0;
            CFRelease(value);
            read.then_some(out)?
        };
        // SAFETY: a plain call with no arguments.
        let battery = unsafe { IOPSGetTimeRemainingEstimate() } != UNLIMITED;
        Some((capabilities & GRAPHICS == 0, battery))
    }

    /// Take the assertion; its id, or none when powerd refused it.
    pub fn take() -> Option<u32> {
        // SAFETY: both strings are made here and released once after the call, which copies
        // what it keeps; a null from either is checked; `id` is a place for one `u32`.
        unsafe {
            let kind = CFStringCreateWithCString(std::ptr::null(), KIND.as_ptr(), UTF8);
            let name = CFStringCreateWithCString(std::ptr::null(), NAME.as_ptr(), UTF8);
            let mut id = 0u32;
            let code = if kind.is_null() || name.is_null() {
                -1
            } else {
                IOPMAssertionCreateWithName(kind, ON, name, &mut id)
            };
            for text in [kind, name] {
                if !text.is_null() {
                    CFRelease(text);
                }
            }
            if code != 0 {
                crate::say!("qoopd: the Mac could not be kept awake (IOReturn {code})");
                return None;
            }
            Some(id)
        }
    }

    pub fn release(id: u32) {
        // SAFETY: `id` is one `take` returned and the caller let go of nowhere else.
        unsafe { IOPMAssertionRelease(id) };
    }
}

#[cfg(not(target_os = "macos"))]
mod sys {
    pub fn take() -> Option<u32> {
        None
    }

    pub fn release(_id: u32) {}

    pub fn power() -> Option<(bool, bool)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::mint_token;
    use qoop_domain::{AgentRuntimeState as S, TerminalId};

    const NOW: i64 = 1_750_000_000;

    /// The Mac is wanted awake for an agent working or starting, a run on its way, or a run
    /// open, and for nothing else: an idle agent, a blocked one and an empty daemon let it sleep.
    #[test]
    fn the_mac_is_wanted_awake_only_while_something_works() {
        let agents = AgentRegistry::new().expect("registry");
        let schedules = Schedules::default();
        assert!(!wanted(&agents, &schedules), "nothing at all");

        let token = mint_token(1);
        let id = TerminalId::new("1");
        agents.register(1, id.clone(), token.clone());
        let report = |state, at| {
            agents
                .observe_hook_event(1, &id, &token, state, false, false, at, None)
                .expect("admitted");
        };
        for (state, awake) in [
            (S::Working, true),
            (S::Idle, false),
            (S::Starting, true),
            (S::Blocked, false),
            (S::Working, true),
            (S::Done, false),
        ] {
            report(state, NOW);
            assert_eq!(wanted(&agents, &schedules), awake, "{state:?}");
        }
        report(S::Working, NOW);
        agents.forget(1);
        assert!(!wanted(&agents, &schedules), "a closed tab holds nothing");

        schedules.set_going(1);
        assert!(
            wanted(&agents, &schedules),
            "a run open, its agent not seen"
        );
        schedules.set_going(0);
        assert!(!wanted(&agents, &schedules));
    }

    /// A run claimed counts from the claim to the moment it reports, and wakes the task both
    /// ways.
    #[tokio::test]
    async fn a_run_on_its_way_wakes_the_task_and_is_wanted() {
        let schedules = Arc::new(Schedules::default());
        let agents = AgentRegistry::new().expect("registry");
        let starting = crate::schedules::Starting::new(&schedules);
        schedules.moved.notified().await;
        assert!(wanted(&agents, &schedules));
        drop(starting);
        schedules.moved.notified().await;
        assert!(!wanted(&agents, &schedules));
    }

    /// The IOKit reads go through on a Mac without a crash. What they answer depends on the
    /// machine (a CI runner is a VM), so the state itself is checked by the real run.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_power_state_reads_on_a_mac() {
        for _ in 0..100 {
            let _ = cannot_hold();
        }
    }
}
