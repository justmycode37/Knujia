//! What strangers cost in processor time. One sum for all of them makes every slow page harmless at once, also those of
//! next year.

use crate::people::as_asked;
use rustix::time::{ClockId, clock_gettime};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::task::JoinError;

tokio::task_local! {
    /// Where the microseconds of this request are added up.
    pub(super) static SPENT: Arc<AtomicU64>;
}

/// What this thread has worked so far. What it waits for costs nothing.
fn worked() -> Duration {
    Duration::try_from(clock_gettime(ClockId::ThreadCPUTime)).unwrap_or_default()
}

struct Counts(Arc<AtomicU64>, Duration);

/// Also what panics has cost something.
impl Drop for Counts {
    fn drop(&mut self) {
        self.0.fetch_add(worked().saturating_sub(self.1).as_micros() as u64, Ordering::Relaxed);
    }
}

/// Runs something for strangers that Git does most of. Whatever else Git finishes meanwhile counts too, because the system
/// has only one sum for all.
pub(super) fn with_git<T>(spent: &AtomicU64, f: impl FnOnce() -> T) -> T {
    let before = by_others();
    let done = f();
    spent.fetch_add(by_others().saturating_sub(before), Ordering::Relaxed);
    done
}

/// The microseconds of all programs that we have started and that have ended.
fn by_others() -> u64 {
    // SAFETY: it is plain numbers, for which zero is fine, and the call only fills it in.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage);
        usage
    };
    [usage.ru_utime, usage.ru_stime].iter().map(|time| time.tv_sec as u64 * 1_000_000 + time.tv_usec as u64).sum()
}

/// Runs what uses the disk or takes long on a thread that may do so. Whatever answers a request goes through here.
pub async fn aside<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, JoinError> {
    let spent = SPENT.try_with(Arc::clone).ok();
    tokio::task::spawn_blocking(as_asked(move || {
        let _counts = spent.map(|spent| Counts(spent, worked()));
        f()
    }))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_another_program_works_for_strangers_counts_as_well() {
        let spent = AtomicU64::new(0);
        let done = with_git(&spent, || std::process::Command::new("/bin/sh").args(["-c", "i=0; while [ $i -lt 20000 ]; do i=$((i + 1)); done"]).status());
        assert!(done.unwrap().success() && spent.load(Ordering::Relaxed) > 0);
    }
}
