//! Pulls the plug, so that a test can see what is left. Wherever a process has just made something
//! that lasts, or is about to, it calls [`moment`]. `KNUJIA_PLUG="serve 7"` ends `knujia serve` at
//! its seventh moment, as if the computer had lost power. Released programs have nothing of this.

#[cfg(debug_assertions)]
pub fn moment() {
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static LEFT: LazyLock<AtomicU64> = LazyLock::new(|| {
        let plug = std::env::var("KNUJIA_PLUG").unwrap_or_default();
        // A command may start a hub, and that isn't meant.
        let mine = plug.split_once(' ').filter(|(command, _)| std::env::args().nth(1).as_deref() == Some(command));
        AtomicU64::new(mine.and_then(|(_, n)| n.parse().ok()).unwrap_or(u64::MAX))
    });
    if LEFT.load(Relaxed) != u64::MAX && LEFT.fetch_sub(1, Relaxed) == 1 {
        std::process::exit(PULLED);
    }
}

#[cfg(not(debug_assertions))]
#[inline(always)]
pub fn moment() {}

/// How a process ends whose plug was pulled.
pub const PULLED: i32 = 99;
