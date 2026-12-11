//! Whether the machine is running out of disk or memory, and who holds the memory.
//!
//! The daemon looks every [`EVERY`] while a client is connected and keeps the verdict in the
//! connection registry (`ConnectionRegistry::set_pressure`); a client reads it with
//! `PressureRead` and is told by `PressureChanged` when it moves. See ADR-009 for why this is a
//! timer and not an event.
//!
//! Severe means: free space on the home volume below the smaller of 5 GiB and 5% of the volume,
//! or the machine's memory pressure critical. A verdict is dropped only once the machine is well
//! back (disk at twice the limit, memory back to normal), so it does not flap at the edge.
//! Everything that decides is a pure function over numbers; only [`look`] touches the machine.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::time::Duration;

use qoop_pty::sys::ProcessUsage;

use crate::control::{Heaviest, Pressure};
use crate::daemon::ConnectionRegistry;

/// How often the machine is looked at while a client is connected.
const EVERY: Duration = Duration::from_secs(30);

const GIB: u64 = 1 << 30;

/// An agent is named only when its foreground job holds at least this much: a smaller one is
/// not what puts a machine under pressure, and naming it would blame the wrong thing.
const NAME_FLOOR: u64 = GIB;

/// Sizes go on the wire in steps of this many bytes (a tenth of a decimal gigabyte, which is
/// how the interface shows them), so the news goes out only when the words would change.
const STEP: u64 = 100_000_000;

/// The home volume: free bytes, and the free space under which it is severe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disk {
    pub free: u64,
    pub limit: u64,
}

/// How the machine's memory reads. `Tight` is between critical and normal: a verdict already
/// reached holds there, and none is reached from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    Fine,
    Tight,
    Critical,
}

/// One look at the machine. A part that could not be read is `None`, and keeps its last verdict.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub disk: Option<Disk>,
    pub memory: Option<Memory>,
}

/// Free space under which the disk is severe: 5 GiB, or 5% of a smaller volume.
fn disk_limit(total: u64) -> u64 {
    (5 * GIB).min(total / 20)
}

/// Whether the disk and the memory are severe, given whether each was and what the look found.
pub fn judge(was: (bool, bool), look: &Look) -> (bool, bool) {
    let disk = match look.disk {
        Some(Disk { free, limit }) => {
            free < if was.0 {
                limit.saturating_mul(2)
            } else {
                limit
            }
        }
        None => was.0,
    };
    let memory = match look.memory {
        Some(Memory::Critical) => true,
        Some(Memory::Tight) => was.1,
        Some(Memory::Fine) => false,
        None => was.1,
    };
    (disk, memory)
}

fn step(bytes: u64) -> u64 {
    bytes / STEP * STEP
}

/// The verdict after a look. `heaviest` is the agent holding the most memory, asked for only
/// while memory is severe (see [`judge`]); it is kept only while it is.
pub fn next(prev: &Pressure, look: &Look, heaviest: Option<Heaviest>) -> Pressure {
    let (disk, memory) = judge((prev.disk_free.is_some(), prev.memory), look);
    Pressure {
        disk_free: disk.then(|| match look.disk {
            Some(d) => step(d.free),
            None => prev.disk_free.unwrap_or(0),
        }),
        memory,
        heaviest: heaviest.filter(|_| memory).map(|h| Heaviest {
            bytes: step(h.bytes),
            ..h
        }),
    }
}

/// The terminal whose foreground job holds the most memory, summed over the job's processes,
/// and that is at least [`NAME_FLOOR`]. A tie goes to the lower terminal.
pub fn heaviest(
    groups: &[(u32, i32)],
    found: &BTreeMap<i32, Vec<ProcessUsage>>,
) -> Option<Heaviest> {
    groups
        .iter()
        .filter_map(|(terminal, group)| {
            let bytes: u64 = found.get(group)?.iter().map(|(_, _, rss)| rss).sum();
            Some(Heaviest {
                terminal: *terminal,
                bytes,
            })
        })
        .filter(|h| h.bytes >= NAME_FLOOR)
        .max_by_key(|h| (h.bytes, std::cmp::Reverse(h.terminal)))
}

/// macOS's `kern.memorystatus_vm_pressure_level`: 1 normal, 2 warning, 4 critical. The kernel's
/// own verdict, the one Activity Monitor's graph shows. Another value is not a reading.
pub fn memory_from_level(level: i32) -> Option<Memory> {
    match level {
        1 => Some(Memory::Fine),
        2 => Some(Memory::Tight),
        4 => Some(Memory::Critical),
        _ => None,
    }
}

/// Linux: `MemAvailable` against `MemTotal` from `/proc/meminfo`. Critical below the smaller of
/// 1 GiB and 5% of the memory, normal from twice that. Chosen over `/proc/pressure/memory` because
/// `MemAvailable` is on every kernel since 3.14 with no option set, where the stall figures need
/// `CONFIG_PSI` and are missing in many containers and in WSL. It measures headroom, not stalls.
pub fn memory_from_meminfo(text: &str) -> Option<Memory> {
    let kib = |name: &str| -> Option<u64> {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
    };
    let total = kib("MemTotal")?.checked_mul(1024)?;
    let available = kib("MemAvailable")?.checked_mul(1024)?;
    if total == 0 {
        return None;
    }
    let limit = GIB.min(total / 20);
    Some(if available < limit {
        Memory::Critical
    } else if available < limit.saturating_mul(2) {
        Memory::Tight
    } else {
        Memory::Fine
    })
}

/// Look at the machine now.
pub fn look() -> Look {
    Look {
        disk: disk(),
        memory: memory(),
    }
}

/// Sets the free space, in bytes, under which the disk is severe, instead of [`disk_limit`]: for a
/// test and for a person who wants to see the notice without filling the disk. Read on every look.
const DISK_LIMIT_ENV: &str = "QOOP_PRESSURE_DISK_LIMIT";

fn disk() -> Option<Disk> {
    let (free, total) = volume()?;
    let limit = crate::legacy::var(DISK_LIMIT_ENV)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| disk_limit(total));
    Some(Disk { free, limit })
}

/// Free and total bytes of the volume of `$HOME`, or of `/` with no home. The agents' worktrees
/// may be on another volume, which this does not see.
// The block counts are `u32` on macOS and `u64` on Linux.
#[allow(clippy::unnecessary_cast)]
fn volume() -> Option<(u64, u64)> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty());
    let path = CString::new(home.as_deref().map_or(&b"/"[..], |h| h.as_bytes())).ok()?;
    // SAFETY: a zeroed statvfs is a valid out-param, and `path` is a NUL-terminated string that
    // outlives the call.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and `st` is a live statvfs, which is what the call writes.
    if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let unit = if st.f_frsize != 0 {
        st.f_frsize
    } else {
        st.f_bsize
    } as u64;
    let total = (st.f_blocks as u64).checked_mul(unit)?;
    // Free to an ordinary user (`f_bavail`), not what only root could still write.
    let free = (st.f_bavail as u64).checked_mul(unit)?;
    (total > 0).then_some((free, total))
}

#[cfg(target_os = "macos")]
fn memory() -> Option<Memory> {
    let mut level: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is a NUL-terminated literal, `level` is a live c_int and `size` holds its
    // size, which is what a read of this integer value takes; no new value is set.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&mut level as *mut libc::c_int).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size != std::mem::size_of::<libc::c_int>() {
        return None;
    }
    memory_from_level(level)
}

#[cfg(target_os = "linux")]
fn memory() -> Option<Memory> {
    memory_from_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

/// Another unix has no reading; the memory verdict then never comes.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn memory() -> Option<Memory> {
    None
}

/// The agents' foreground jobs: terminal and process group, for the terminals that run an agent.
/// Read here and not on a blocking thread: the master descriptor can be closed and reused by
/// the time a later thread asks it for the group.
fn agent_groups(
    terminals: &crate::daemon::TerminalRegistry,
    agents: &crate::agents::AgentRegistry,
) -> Vec<(u32, i32)> {
    terminals
        .streams()
        .into_iter()
        .filter(|stream| {
            matches!(
                agents.agent(*stream).map(|a| a.identity),
                Some(qoop_domain::identity::AgentIdentity::Known { agent: true, .. })
            )
        })
        .filter_map(|stream| {
            let group = agents
                .master_of(stream)
                .and_then(qoop_pty::sys::foreground_pgrp)?
                .0;
            (group > 0).then_some((stream, group))
        })
        .collect()
}

/// Look at the machine every [`EVERY`] while a client is connected, and park while none is: with
/// nobody to tell there is nothing to look for, and a client that comes is looked at first.
pub async fn watch(
    terminals: Arc<crate::daemon::TerminalRegistry>,
    agents: Arc<crate::agents::AgentRegistry>,
    connections: Arc<ConnectionRegistry>,
) {
    loop {
        let someone = connections.pressure_wake.notified();
        if connections.is_empty() {
            someone.await;
            continue;
        }
        drop(someone);
        let seen = tokio::task::spawn_blocking(look).await.unwrap_or_default();
        let prev = connections.pressure();
        let (_, memory) = judge((prev.disk_free.is_some(), prev.memory), &seen);
        let named = if memory {
            let groups = agent_groups(&terminals, &agents);
            let asked: Vec<qoop_pty::teardown::Pgid> = groups
                .iter()
                .map(|(_, g)| qoop_pty::teardown::Pgid(*g))
                .collect();
            let found = tokio::task::spawn_blocking(move || qoop_pty::sys::group_processes(&asked))
                .await
                .unwrap_or_default();
            heaviest(&groups, &found)
        } else {
            None
        };
        connections.set_pressure(next(&prev, &seen, named));
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn disk(free: u64, total: u64) -> Look {
        Look {
            disk: Some(Disk {
                free,
                limit: disk_limit(total),
            }),
            memory: None,
        }
    }

    fn mem(m: Memory) -> Look {
        Look {
            disk: None,
            memory: Some(m),
        }
    }

    #[test]
    fn the_disk_limit_is_the_smaller_of_five_gib_and_five_percent() {
        assert_eq!(disk_limit(1000 * GB), 5 * GIB);
        assert_eq!(disk_limit(20 * GB), GB, "5% of a small volume");
        assert_eq!(disk_limit(0), 0);
    }

    #[test]
    fn the_disk_turns_severe_below_the_limit_and_not_at_it() {
        let total = 460 * GB;
        let limit = disk_limit(total);
        assert!(judge((false, false), &disk(limit - 1, total)).0);
        assert!(!judge((false, false), &disk(limit, total)).0);
        assert!(judge((false, false), &disk(0, total)).0, "zero bytes free");
    }

    #[test]
    fn a_severe_disk_holds_until_twice_the_limit() {
        let total = 460 * GB;
        let limit = disk_limit(total);
        assert!(
            judge((true, false), &disk(limit + 1, total)).0,
            "back over the limit is not enough"
        );
        assert!(judge((true, false), &disk(2 * limit - 1, total)).0);
        assert!(
            !judge((true, false), &disk(2 * limit, total)).0,
            "twice the limit clears it"
        );
    }

    #[test]
    fn a_disk_that_could_not_be_read_keeps_its_verdict() {
        let none = Look::default();
        assert_eq!(judge((true, true), &none), (true, true));
        assert_eq!(judge((false, false), &none), (false, false));
    }

    #[test]
    fn memory_enters_at_critical_holds_when_tight_and_clears_when_fine() {
        assert!(judge((false, false), &mem(Memory::Critical)).1);
        assert!(
            !judge((false, false), &mem(Memory::Tight)).1,
            "warning alone is not severe"
        );
        assert!(
            judge((false, true), &mem(Memory::Tight)).1,
            "but it does not clear a severe one"
        );
        assert!(!judge((false, true), &mem(Memory::Fine)).1);
    }

    #[test]
    fn the_two_are_judged_apart() {
        let both = Look {
            disk: Some(Disk {
                free: 1,
                limit: disk_limit(100 * GB),
            }),
            memory: Some(Memory::Fine),
        };
        assert_eq!(judge((false, true), &both), (true, false));
    }

    #[test]
    fn macos_levels_read_as_the_kernel_says() {
        assert_eq!(memory_from_level(1), Some(Memory::Fine));
        assert_eq!(memory_from_level(2), Some(Memory::Tight));
        assert_eq!(memory_from_level(4), Some(Memory::Critical));
        assert_eq!(memory_from_level(0), None);
        assert_eq!(memory_from_level(3), None);
    }

    #[test]
    fn meminfo_reads_available_against_total() {
        let text = |total_kib: u64, available_kib: u64| {
            format!(
                "MemTotal:       {total_kib} kB\nMemFree:           1000 kB\n\
                 MemAvailable:   {available_kib} kB\nBuffers:           1 kB\n"
            )
        };
        let sixteen_gib = 16 * 1024 * 1024;
        // 5% of 16 GiB is 0.8 GiB, under the 1 GiB cap: critical below 0.8 GiB.
        assert_eq!(
            memory_from_meminfo(&text(sixteen_gib, 500 * 1024)),
            Some(Memory::Critical)
        );
        assert_eq!(
            memory_from_meminfo(&text(sixteen_gib, 1024 * 1024)),
            Some(Memory::Tight)
        );
        assert_eq!(
            memory_from_meminfo(&text(sixteen_gib, 4 * 1024 * 1024)),
            Some(Memory::Fine)
        );
        // A bigger machine is capped at 1 GiB.
        let big = 128 * 1024 * 1024;
        assert_eq!(
            memory_from_meminfo(&text(big, 900 * 1024)),
            Some(Memory::Critical)
        );
        assert_eq!(
            memory_from_meminfo(&text(big, 1500 * 1024)),
            Some(Memory::Tight)
        );
    }

    #[test]
    fn meminfo_without_the_figures_is_no_reading() {
        assert_eq!(memory_from_meminfo(""), None);
        assert_eq!(
            memory_from_meminfo("MemTotal: 0 kB\nMemAvailable: 0 kB\n"),
            None
        );
        assert_eq!(
            memory_from_meminfo("MemTotal: 8000000 kB\n"),
            None,
            "no MemAvailable"
        );
        assert_eq!(
            memory_from_meminfo("MemTotal: lots kB\nMemAvailable: 1 kB\n"),
            None
        );
    }

    fn usage(rss: &[u64]) -> Vec<ProcessUsage> {
        rss.iter()
            .enumerate()
            .map(|(i, r)| (qoop_pty::teardown::Pid(i as i32 + 1), 0, *r))
            .collect()
    }

    #[test]
    fn the_heaviest_agent_is_the_group_with_the_most_memory_summed() {
        let found = BTreeMap::from([
            (100, usage(&[GIB, GIB])),
            (200, usage(&[3 * GIB])),
            (300, usage(&[GIB])),
        ]);
        let groups = [(1, 100), (2, 200), (3, 300)];
        // Terminal 2 holds 3 GiB in one process; terminal 1 holds 2 GiB in two.
        assert_eq!(
            heaviest(&groups, &found),
            Some(Heaviest {
                terminal: 2,
                bytes: 3 * GIB
            })
        );
        let found = BTreeMap::from([(100, usage(&[2 * GIB, 2 * GIB])), (200, usage(&[3 * GIB]))]);
        assert_eq!(
            heaviest(&[(1, 100), (2, 200)], &found).map(|h| h.terminal),
            Some(1),
            "a group's members are summed"
        );
    }

    #[test]
    fn a_tie_goes_to_the_lower_terminal() {
        let found = BTreeMap::from([(100, usage(&[2 * GIB])), (200, usage(&[2 * GIB]))]);
        assert_eq!(
            heaviest(&[(7, 100), (4, 200)], &found).map(|h| h.terminal),
            Some(4)
        );
    }

    #[test]
    fn nobody_is_named_under_the_floor_or_without_a_group() {
        let found = BTreeMap::from([(100, usage(&[GIB - 1]))]);
        assert_eq!(heaviest(&[(1, 100)], &found), None, "under a gibibyte");
        assert_eq!(
            heaviest(&[(1, 999)], &BTreeMap::new()),
            None,
            "a group with no members"
        );
        assert_eq!(heaviest(&[], &found), None);
    }

    #[test]
    fn the_verdict_carries_the_disk_free_rounded_down_and_the_named_agent_only_while_severe() {
        let total = 460 * GB;
        let calm = Pressure::default();
        let low = Look {
            disk: Some(Disk {
                free: 3_170_000_000,
                limit: disk_limit(total),
            }),
            memory: Some(Memory::Critical),
        };
        let who = Heaviest {
            terminal: 5,
            bytes: 4_250_000_000,
        };
        let severe = next(&calm, &low, Some(who));
        assert_eq!(severe.disk_free, Some(3_100_000_000));
        assert!(severe.memory);
        assert_eq!(
            severe.heaviest,
            Some(Heaviest {
                terminal: 5,
                bytes: 4_200_000_000
            })
        );

        // Memory fine again: the name goes with it, the disk stays.
        let after = next(
            &severe,
            &Look {
                memory: Some(Memory::Fine),
                ..low
            },
            Some(who),
        );
        assert!(!after.memory);
        assert_eq!(after.heaviest, None);
        assert!(after.disk_free.is_some());

        // Everything fine: calm.
        let fine = Look {
            disk: Some(Disk {
                free: 400 * GB,
                limit: disk_limit(total),
            }),
            memory: Some(Memory::Fine),
        };
        assert_eq!(next(&after, &fine, None), Pressure::default());
    }

    /// The verdict carries what the last one was into the next: it is `next` that decides what
    /// `judge` is told was so, so the hysteresis has to be seen through it.
    #[test]
    fn the_hysteresis_is_kept_across_verdicts() {
        let total = 460 * GB;
        let limit = disk_limit(total);
        let in_the_band = Look {
            disk: Some(Disk {
                free: limit + 1,
                limit,
            }),
            memory: Some(Memory::Tight),
        };
        assert_eq!(
            next(&Pressure::default(), &in_the_band, None),
            Pressure::default(),
            "not entered from the band"
        );
        let was = Pressure {
            disk_free: Some(step(limit)),
            memory: true,
            heaviest: None,
        };
        let held = next(&was, &in_the_band, None);
        assert!(
            held.disk_free.is_some() && held.memory,
            "held in the band: {held:?}"
        );
        let out = Look {
            disk: Some(Disk {
                free: 2 * limit,
                limit,
            }),
            memory: Some(Memory::Fine),
        };
        assert_eq!(
            next(&held, &out, None),
            Pressure::default(),
            "cleared past it"
        );
    }

    #[test]
    fn a_wobble_inside_a_step_is_the_same_verdict() {
        let total = 460 * GB;
        let at = |free| next(&Pressure::default(), &disk(free, total), None);
        assert_eq!(
            at(3_120_000_000),
            at(3_190_000_000),
            "no news for what the words do not show"
        );
        assert_ne!(at(3_190_000_000), at(3_210_000_000));
    }

    /// The real machine answers: a home that exists has a size and some room.
    #[test]
    fn the_real_home_volume_reads() {
        let (free, total) = super::volume().expect("statvfs of the home volume");
        assert!(total > 0 && free <= total, "{free} of {total}");
    }
}
