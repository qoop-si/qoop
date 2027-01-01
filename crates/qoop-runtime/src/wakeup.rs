//! A sleep that counts the time the Mac spends asleep.
//!
//! The tokio clock stops while a Mac sleeps, so a look put off for a minute by it comes a minute
//! of awake time later: a Mac that wakes for 21 seconds every 15 minutes in the night looks after
//! three of those wakes, at the end of one, when the system is already going back to sleep and a
//! power assertion taken then is too late (measured: runs were claimed 2 seconds after the sleep
//! began). On macOS this waits on a kernel timer of the continuous clock instead, which fires the
//! moment the Mac wakes once its time has passed, and the schedule loop looks at the start of the
//! wake. Elsewhere it is the tokio sleep.

use std::time::Duration;

/// Wait for `d` of wall time, asleep or not.
pub(crate) async fn sleep(d: Duration) {
    #[cfg(target_os = "macos")]
    if mac::sleep(d).await.is_some() {
        return;
    }
    tokio::time::sleep(d).await;
}

#[cfg(target_os = "macos")]
mod mac {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::time::Duration;

    use tokio::io::Interest;
    use tokio::io::unix::AsyncFd;

    /// A kqueue with one one-shot timer of the continuous clock (`kqueue(2)`: it counts the time
    /// the Mac sleeps), or none when the kernel refuses it.
    fn armed(d: Duration) -> Option<OwnedFd> {
        let nanos = isize::try_from(d.as_nanos()).ok()?;
        // SAFETY: a plain call; the descriptor it returns is owned from here on.
        let raw = unsafe { libc::kqueue() };
        if raw < 0 {
            return None;
        }
        // SAFETY: `raw` is a descriptor just made and nothing else holds it.
        let queue = unsafe { OwnedFd::from_raw_fd(raw) };
        let timer = libc::kevent {
            ident: 1,
            filter: libc::EVFILT_TIMER,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_NSECONDS | libc::NOTE_MACH_CONTINUOUS_TIME,
            data: nanos,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: one change is passed and no event is asked for; `timer` outlives the call.
        let set = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                &timer,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        (set >= 0).then_some(queue)
    }

    /// Wait on that timer; none when it could not be set up, and the caller waits on the tokio
    /// clock instead.
    pub async fn sleep(d: Duration) -> Option<()> {
        let timer = armed(d)?;
        // SAFETY: `timer` is the only owner of the open kqueue. It moves into the `AsyncFd`,
        // which deregisters it before closing it, and nothing here swaps it.
        let queue = unsafe { AsyncFd::register_with_interest(timer, Interest::READABLE) }.ok()?;
        // A kqueue is readable once an event is pending, which is the timer firing.
        drop(queue.readable().await.ok()?);
        Some(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The timer fires, and not before its time.
        #[tokio::test]
        async fn the_continuous_timer_fires_after_its_time() {
            let started = std::time::Instant::now();
            assert!(sleep(Duration::from_millis(300)).await.is_some());
            let took = started.elapsed();
            assert!(took >= Duration::from_millis(290), "{took:?}");
            assert!(took < Duration::from_secs(3), "{took:?}");
        }
    }
}
