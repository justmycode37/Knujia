//! Knowing where to look. The system tells which directories something happened in, so a look at a
//! hundred thousand files takes as long as one at ten. Without it everything is looked at.

use knujia_core::paths::{MOST_DIRS, fold_name};
use std::collections::BTreeMap;

/// Where something may have changed: a tree of directories, with only those in it that matter.
/// What lies directly in one of them is always looked at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dirty {
    /// Everything in here and below.
    pub all: bool,
    /// By [`fold_name`]: a Mac tells of a path as somebody has spelled it, and not as it is.
    pub below: BTreeMap<Box<str>, Dirty>,
}

pub static EVERYTHING: Dirty = Dirty { all: true, below: BTreeMap::new() };

impl Dirty {
    pub fn everything() -> Dirty {
        EVERYTHING.clone()
    }

    pub fn and(&mut self, other: Dirty) {
        self.all |= other.all;
        for (name, dirty) in other.below {
            self.below.entry(name).or_default().and(dirty);
        }
    }

    /// Something happened to the file or directory `path`. Nothing is kept from below [`MOST_DIRS`].
    pub fn add(&mut self, path: &str, is_dir: bool) {
        let path = &*fold_name(path);
        let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
        let dir = above.split('/').filter(|part| !part.is_empty()).take(MOST_DIRS + 1).fold(&mut *self, |dir, name| dir.below.entry(name.into()).or_default());
        // Another directory may have taken its place. And other rules count for everything below.
        if is_dir {
            dir.below.entry(name.into()).or_default().all = true;
        } else if name == ".gitignore" {
            dir.all = true;
        }
    }
}

pub use system::Watch;

#[cfg(not(target_os = "macos"))]
mod system {
    use super::Dirty;
    use std::path::Path;

    /// Only macOS can watch a whole tree at once.
    pub struct Watch;

    impl Watch {
        pub fn start(_root: &Path, _state: &Path) -> Option<Watch> {
            None
        }

        pub fn take(&self, _own: &crate::Own) -> Dirty {
            Dirty::everything()
        }

        pub fn drain(&self) -> Dirty {
            Dirty::everything()
        }

        pub fn take_news(&self) -> bool {
            true
        }
    }
}

/// FSEvents, which tells every change below a directory within a millisecond.
#[cfg(target_os = "macos")]
mod system {
    use super::Dirty;
    use rustix::fs::OFlags;
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};

    type Ref = *const c_void;
    type Callback = extern "C" fn(Ref, *mut c_void, usize, *const *const c_char, *const u32, *const u64);

    #[repr(C)]
    struct Context {
        version: isize,
        info: *mut c_void,
        retain: Ref,
        release: Ref,
        describe: Ref,
    }

    unsafe extern "C" {
        fn dispatch_queue_attr_make_with_qos_class(attr: Ref, qos_class: u32, relative_priority: i32) -> Ref;
        fn dispatch_queue_create(name: *const c_char, attributes: Ref) -> Ref;
        fn dispatch_sync_f(queue: Ref, context: *mut c_void, work: extern "C" fn(*mut c_void));
        fn dispatch_release(object: Ref);
    }

    const QOS_USER_INTERACTIVE: u32 = 0x21;

    /// Finds these functions when somebody watches. If they were linked, every process would load
    /// seven hundred libraries first, which takes three milliseconds, and nearly none of them
    /// watches anything.
    macro_rules! services {
        ($($name:ident($($argument:ty),*) $(-> $result:ty)?;)*) => {
            #[allow(non_snake_case)]
            struct Services {
                kCFTypeArrayCallBacks: Ref,
                $($name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)*
            }

            impl Services {
                fn load() -> Option<Services> {
                    // SAFETY: a library of the system, which stays loaded. Every function has the
                    // type from its header, and a pointer to one is as large as any other.
                    unsafe {
                        let library = libc::dlopen(c"/System/Library/Frameworks/CoreServices.framework/CoreServices".as_ptr(), libc::RTLD_LAZY);
                        let find = |name: &CStr| Some(libc::dlsym(library, name.as_ptr())).filter(|at| !library.is_null() && !at.is_null());
                        Some(Services {
                            kCFTypeArrayCallBacks: find(c"kCFTypeArrayCallBacks")?,
                            $($name: std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($argument),*) $(-> $result)?>(find(CStr::from_bytes_with_nul(concat!(stringify!($name), "\0").as_bytes()).ok()?)?),)*
                        })
                    }
                }
            }
        };
    }
    services! {
        CFStringCreateWithCString(Ref, *const c_char, u32) -> Ref;
        CFArrayCreate(Ref, *const Ref, isize, Ref) -> Ref;
        CFRelease(Ref);
        FSEventStreamCreate(Ref, Callback, *const Context, Ref, u64, f64, u32) -> Ref;
        FSEventStreamSetDispatchQueue(Ref, Ref);
        FSEventStreamStart(Ref) -> u8;
        FSEventStreamFlushAsync(Ref) -> u64;
        FSEventStreamStop(Ref);
        FSEventStreamInvalidate(Ref);
        FSEventStreamRelease(Ref);
    }

    // From CoreFoundation/CFString.h and FSEvents.h.
    const UTF8: u32 = 0x0800_0100;
    const SINCE_NOW: u64 = u64::MAX;
    const NO_DEFER: u32 = 0x02;
    const WATCH_ROOT: u32 = 0x04;
    const FILE_EVENTS: u32 = 0x10;
    /// Events were lost, or the directory itself was moved: MustScanSubDirs, UserDropped,
    /// KernelDropped, EventIdsWrapped, RootChanged, Mount, Unmount.
    const LOST: u32 = 0x01 | 0x02 | 0x04 | 0x08 | 0x20 | 0x40 | 0x80;
    const IS_DIR: u32 = 0x0002_0000;

    pub struct Watch {
        system: Services,
        stream: Ref,
        queue: Ref,
        /// Boxed, because the system holds its address.
        shared: Box<Shared>,
    }

    struct Shared {
        /// With all links followed, and a slash at the end.
        root: Vec<u8>,
        /// How the path of a sign begins, below the root.
        sign: String,
        seen: Mutex<Seen>,
        came: Condvar,
    }

    struct Seen {
        dirty: Dirty,
        /// Anything at all since [`Watch::take_news`], also in the state directory, and whoever has dealt with it.
        news: bool,
        /// When there was a reason to look last without any news, and how often there was.
        rounds: (Instant, u32),
        /// The number of the last sign that came through.
        sign: u64,
        asked: u64,
    }

    // SAFETY: the stream and the queue may be used from any thread, and only `drop` ends them.
    unsafe impl Send for Watch {}
    // SAFETY: the same; everything that changes is behind the mutex.
    unsafe impl Sync for Watch {}

    /// A file with this name and a number appears when somebody wants to know that all events before
    /// it have come.
    const SIGN: &str = "sign-";
    /// If a sign doesn't come through in this time, everything is looked at.
    const PATIENCE: Duration = Duration::from_millis(200);
    /// So often somebody looks without any news, and their sign shows whether the system still tells.
    const ROUND: Duration = Duration::from_secs(60);
    /// Every so many of these are a look at everything, for what it never tells, such as what another computer does
    /// on a disk that both use.
    const WHOLE: u32 = 10;

    impl Watch {
        pub fn start(root: &Path, state: &Path) -> Option<Watch> {
            let mut root = root.canonicalize().ok()?.as_os_str().as_bytes().to_vec();
            // Signs have to be inside of what is watched.
            let state = state.canonicalize().ok()?;
            let sign = format!("{}/{SIGN}", state.strip_prefix(Path::new(std::ffi::OsStr::from_bytes(&root))).ok()?.to_str()?);
            let text = CString::new(root.clone()).ok()?;
            root.push(b'/');
            let shared = Box::new(Shared { root, sign, seen: Mutex::new(Seen { dirty: Dirty::everything(), news: true, rounds: (Instant::now(), 0), sign: 0, asked: 0 }), came: Condvar::new() });
            let context = Context { version: 0, info: (&raw const *shared).cast_mut().cast(), retain: null(), release: null(), describe: null() };
            let system = Services::load()?;
            // SAFETY: all arguments live as long as the calls, the stream copies the context and
            // retains the paths, and `shared` stays where it is until the stream is gone.
            unsafe {
                let path = (system.CFStringCreateWithCString)(null(), text.as_ptr(), UTF8);
                if path.is_null() {
                    return None;
                }
                let paths = (system.CFArrayCreate)(null(), &path, 1, system.kCFTypeArrayCallBacks);
                let stream = (system.FSEventStreamCreate)(null(), events, &context, paths, SINCE_NOW, 0.0, NO_DEFER | WATCH_ROOT | FILE_EVENTS);
                (system.CFRelease)(paths);
                (system.CFRelease)(path);
                if stream.is_null() {
                    return None;
                }
                let attr = dispatch_queue_attr_make_with_qos_class(null(), QOS_USER_INTERACTIVE, 0);
                let queue = dispatch_queue_create(c"knujia.folder".as_ptr(), attr);
                (system.FSEventStreamSetDispatchQueue)(stream, queue);
                let watch = Watch { system, stream, queue, shared };
                ((watch.system.FSEventStreamStart)(stream) != 0).then_some(watch)
            }
        }

        /// Where something happened since the last time, up to this moment.
        pub fn take(&self, own: &crate::Own) -> Dirty {
            let sign = {
                let mut seen = self.shared.seen();
                seen.asked += 1;
                seen.asked
            };
            let file = format!("{SIGN}{sign}");
            let made = own.file(&file, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL);
            if made.is_ok() {
                // SAFETY: `stream` is live until `drop`.
                unsafe { (self.system.FSEventStreamFlushAsync)(self.stream) };
            }
            let (mut seen, late) = self.shared.came.wait_timeout_while(self.shared.seen(), PATIENCE, |seen| made.is_ok() && seen.sign < sign).unwrap_or_else(PoisonError::into_inner);
            let dirty = std::mem::take(&mut seen.dirty);
            let is_late = made.is_err() || late.timed_out();
            // As long as it doesn't keep up, its silence says nothing.
            seen.news |= is_late;
            drop(seen);
            own.remove(&file);
            if is_late { Dirty::everything() } else { dirty }
        }

        /// Whether there is a reason to look, for the one who looks again and again.
        pub fn take_news(&self) -> bool {
            self.shared.seen().take_news(Instant::now())
        }

        /// Whatever has already arrived, without waiting on `fseventsd`.
        pub fn drain(&self) -> Dirty {
            std::mem::take(&mut self.shared.seen().dirty)
        }
    }

    impl Seen {
        fn take_news(&mut self, now: Instant) -> bool {
            if now.duration_since(self.rounds.0) >= ROUND {
                self.rounds = (now, self.rounds.1 + 1);
                self.news = true;
                if self.rounds.1.is_multiple_of(WHOLE) {
                    self.dirty = Dirty::everything();
                }
            }
            std::mem::take(&mut self.news)
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            extern "C" fn nothing(_: *mut c_void) {}
            // SAFETY: the stream was started on this queue. When the empty piece of work is done, no
            // call to `events` is left that could still use `shared`.
            unsafe {
                (self.system.FSEventStreamStop)(self.stream);
                (self.system.FSEventStreamInvalidate)(self.stream);
                dispatch_sync_f(self.queue, null_mut(), nothing);
                (self.system.FSEventStreamRelease)(self.stream);
                dispatch_release(self.queue);
            }
        }
    }

    impl Shared {
        fn seen(&self) -> MutexGuard<'_, Seen> {
            self.seen.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    extern "C" fn events(_: Ref, info: *mut c_void, count: usize, paths: *const *const c_char, flags: *const u32, _: *const u64) {
        // SAFETY: `info` is what `start` gave, and it outlives the stream. The lists have `count`
        // entries, and every path is a text that ends with a zero.
        let (shared, paths, flags) = unsafe { (&*info.cast::<Shared>(), std::slice::from_raw_parts(paths, count), std::slice::from_raw_parts(flags, count)) };
        let mut seen = shared.seen();
        for (path, flags) in paths.iter().zip(flags) {
            // SAFETY: as above.
            let path = unsafe { CStr::from_ptr(*path) }.to_bytes();
            let inside = path.strip_prefix(&*shared.root).and_then(|path| std::str::from_utf8(path).ok());
            match inside {
                Some(path) if flags & LOST == 0 && path.starts_with(".knujia/") => {
                    if let Some(sign) = path.strip_prefix(&shared.sign) {
                        if let Ok(sign) = sign.parse() {
                            seen.sign = seen.sign.max(sign);
                            shared.came.notify_all();
                        }
                    } else if path.starts_with(shared.sign.trim_end_matches(SIGN)) {
                        seen.news = true;
                    }
                    // The rest are the directories of agents, in that of their person.
                    continue;
                }
                Some(path) if flags & LOST == 0 => seen.dirty.add(path.trim_end_matches('/'), flags & IS_DIR != 0),
                // Or the directory itself, or a name that nobody can read.
                _ => seen.dirty = Dirty::everything(),
            }
            seen.news = true;
        }
    }

    #[test]
    fn nobody_relies_on_silence_for_long() {
        let begun = Instant::now();
        let mut seen = Seen { dirty: Dirty::default(), news: false, rounds: (begun, 0), sign: 0, asked: 0 };
        for minute in 1..=20 {
            let now = begun + ROUND * minute;
            assert!(!seen.take_news(now - Duration::from_secs(1)) && seen.take_news(now) && !seen.take_news(now), "{minute}");
            assert_eq!(std::mem::take(&mut seen.dirty).all, minute % 10 == 0, "{minute}");
        }
    }
}
