use rustix::time::{ClockId, clock_gettime};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Milliseconds since 1970.
pub type Millis = i64;

pub fn now() -> Millis {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis)
}

/// How far this computer's clock was ahead of the one in Greenwich then.
pub fn zone(at: Millis) -> Millis {
    let seconds: libc::time_t = at.div_euclid(1000);
    let mut parts = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers are valid for the call, and all zeroes are a valid `tm` if it fails.
    let parts = unsafe {
        libc::localtime_r(&seconds, parts.as_mut_ptr());
        parts.assume_init()
    };
    parts.tm_gmtoff * 1000
}

/// Which day it is then in this zone, counted from 1970.
pub fn day(at: Millis, zone: Millis) -> i64 {
    at.saturating_add(zone).div_euclid(86_400_000)
}

/// How long the processor has worked for this thread. For tests of what has to be quick: a busy
/// computer doesn't make this longer.
pub fn worked() -> Duration {
    clock_gettime(ClockId::ThreadCPUTime).try_into().unwrap_or_default()
}

/// How long ago something was, in as few characters as possible: "4m".
pub fn ago(at: Millis) -> String {
    span(now() - at)
}

pub fn span(ms: Millis) -> String {
    let s = (ms.max(0) + 500) / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_are_short() {
        let hour = 3_600_000;
        assert_eq!((day(0, 0), day(-1, 0), day(23 * hour, 2 * hour), day(hour, -2 * hour)), (0, -1, 1, -1));
        assert_eq!(["0s", "59s", "1m", "59m", "1h", "1d"].map(String::from), [0, 59_000, 60_000, 3_599_000, 3_600_000, 90_000_000].map(span));
    }
}
