//! How busy the computer is. Checks that aren't urgent get what the agents don't need.

pub fn busy() -> bool {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut load = [0f64];
    // SAFETY: it writes at most the one number that there is room for.
    let known = unsafe { libc::getloadavg(load.as_mut_ptr(), 1) } == 1;
    known && load[0] > 3.0 * cores as f64 || free_memory().is_some_and(|percent| percent < 15)
}

pub fn out_of_memory() -> bool {
    free_memory().is_some_and(|percent| percent < 5)
}

/// How much memory is left, in percent.
#[cfg(target_os = "macos")]
fn free_memory() -> Option<u32> {
    let mut level = 0u32;
    let mut size = size_of::<u32>();
    // SAFETY: the kernel writes `size` bytes at most, the size of `level`.
    let result = unsafe { libc::sysctlbyname(c"kern.memorystatus_level".as_ptr(), (&raw mut level).cast(), &mut size, std::ptr::null_mut(), 0) };
    (result == 0).then_some(level)
}

#[cfg(not(target_os = "macos"))]
fn free_memory() -> Option<u32> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.trim_end_matches("kB").trim().parse::<u64>().ok());
    Some((kb("MemAvailable:")? * 100 / kb("MemTotal:")?.max(1)) as u32)
}
