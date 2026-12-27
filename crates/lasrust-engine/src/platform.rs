//! Calls to the operating system that the standard library does not offer:
//! memory available and used, what a control group leaves, the signals that ask
//! a program to stop, and what tells one file from another (AR-5).
//!
//! - [`available_memory`] is what a budget is made from (EN-22), the smaller of
//!   what the system reports and what the control groups leave;
//! - [`process_memory`] is what the process holds now and held at most (EN-28);
//! - [`Interrupt`] says that a signal asked the program to stop (EN-45);
//! - `block_write_signals` and `no_pipe_signal` keep a write that fails from ending the process (D441);
//! - [`file_id`] is what a disk calls a file (EN-35), and `fsync`, on macOS,
//!   what `File::sync_all` does not fall back to (EN-37);
//! - [`limit_arenas`] is for a program that knows its budget: how much of what was
//!   freed the allocator of Linux may keep (EN-22, D436);
//! - [`raise_open_files`] and [`outlive_file_size_limit`] are for a program that
//!   starts, about the limits it was given (D230, D434).
//!
//! Every number is one of bytes. A number that the system does not tell is
//! `None`, never a guess.
//!
//! This is one of the two modules of the workspace where `unsafe` code is
//! allowed (QR-15); the other is `cast` in lasrust-core. Every `unsafe` block
//! carries a `// SAFETY:` comment that states why it is sound, which
//! `clippy::undocumented_unsafe_blocks` enforces.
//!
//! The list of files allowed to contain `unsafe` is in
//! `crates/lasrust-cli/tests/workspace_rules.rs`. Splitting this module into
//! several files, for example one per operating system, means updating that
//! list.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// The memory that the process may use: the smaller of what the system says is
/// available and what the limits of the control groups of the process leave, where
/// there are any (EN-22). `None` when neither can be told.
pub fn available_memory() -> Option<u64> {
    #[cfg(target_os = "linux")]
    let limit = cgroup::available(Path::new("/"));
    #[cfg(not(target_os = "linux"))]
    let limit = None;
    match (system::available(), limit) {
        (Some(available), Some(limit)) => Some(available.min(limit)),
        (available, limit) => available.or(limit),
    }
}

/// The physical memory of the machine, whatever a control group leaves of it.
/// `None` when the system does not tell.
pub fn total_memory() -> Option<u64> {
    system::total()
}

/// What the process holds in physical memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Now.
    pub resident: u64,
    /// At most, since the process started.
    pub peak: u64,
}

/// The physical memory that the process holds and held at most, `None` when the
/// system does not tell.
pub fn process_memory() -> Option<ProcessMemory> {
    system::process()
}

/// A signal that asks the program to stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// `SIGINT`; Ctrl-C and Ctrl-Break on Windows.
    Interrupt,
    /// `SIGTERM`, as `docker stop`, `systemd` and batch systems send it. Never on
    /// Windows.
    Terminate,
    /// `SIGHUP`, when the terminal is closed. Never on Windows.
    HangUp,
    /// `SIGXCPU`, when the process has used the processor for as long as its soft limit
    /// allows (`ulimit -S -t`), and for every second of its time after that. At the hard
    /// limit the system sends `SIGKILL`. Never on Windows.
    ProcessorTime,
}

impl Signal {
    const ALL: [Self; 4] = [
        Self::Interrupt,
        Self::Terminate,
        Self::HangUp,
        Self::ProcessorTime,
    ];

    /// The exit status of a program that it stopped, 128 and the number of the
    /// signal, as a shell gives it (CL-1).
    pub fn exit_status(self) -> u8 {
        match self {
            Self::Interrupt => 130,
            Self::Terminate => 143,
            Self::HangUp => 129,
            Self::ProcessorTime => 152,
        }
    }

    /// Its name, the same on every system: Ctrl-C on Windows is `SIGINT` too.
    pub fn name(self) -> &'static str {
        match self {
            Self::Interrupt => "SIGINT",
            Self::Terminate => "SIGTERM",
            Self::HangUp => "SIGHUP",
            Self::ProcessorTime => "SIGXCPU",
        }
    }

    /// Its number in [`First`], never 0 and in [`CODE_BITS`].
    const fn code(self) -> u64 {
        self as u64 + 1
    }
}

/// The first signal since [`Interrupt::listen`], and when it came. Both are in
/// one number, so that a handler that comes in the middle of another finds both
/// or none: the nanoseconds of a clock that never goes back, above the bits of the
/// code of the signal, and 0 before any came.
#[derive(Debug)]
struct First(AtomicU64);

/// The bits of [`First`] that hold the code of a signal. The others hold 73 years.
const CODE_BITS: u32 = 3;

static FIRST: First = First(AtomicU64::new(0));

/// An interrupt that comes this long after the first signal is meant to end the
/// program. One signal often comes twice: from a shell and the system when a
/// terminal is closed, from `timeout` to a process and to its group, from a
/// program that passes on the Ctrl-C that the terminal gave to both.
const MEANT: Duration = Duration::from_millis(500);

impl First {
    /// Notes a signal that came at `now`, unless one came before. Gives whether
    /// this one ends the program at once. It uses the atomic alone, and so may
    /// be called in a handler.
    fn note(&self, signal: Signal, now: Duration) -> bool {
        let now = now.as_nanos() as u64;
        let new = (now << CODE_BITS) | signal.code();
        let (order, failed) = (Ordering::SeqCst, Ordering::SeqCst);
        match self.0.compare_exchange(0, new, order, failed) {
            Ok(_) => false,
            Err(first) => {
                signal == Signal::Interrupt
                    && now.saturating_sub(first >> CODE_BITS) >= MEANT.as_nanos() as u64
            }
        }
    }

    fn signal(&self) -> Option<Signal> {
        let code = self.0.load(Ordering::SeqCst) & ((1 << CODE_BITS) - 1);
        Signal::ALL.into_iter().find(|signal| signal.code() == code)
    }

    fn clear(&self) {
        self.0.store(0, Ordering::SeqCst);
    }
}
/// Whether there is an [`Interrupt`].
static LISTENING: AtomicBool = AtomicBool::new(false);

/// Listens to the signals that ask the program to stop ([`Signal`]) until it is
/// dropped (EN-45). The first is noted, and the program goes on, to stop as after
/// an error. An interrupt that comes half a second or more after it ends the
/// program at once, as if nobody listened: the program may be stuck where
/// nothing is checked. Any other that follows is ignored: one signal often comes
/// twice, who sends `SIGTERM` or `SIGHUP` sends `SIGKILL` when it matters, and
/// `SIGXCPU` comes for every second of processor time.
///
/// A program keeps this until it ends. Once it is dropped, a signal does what it
/// did before, and the repeat of the one that stopped the run would cut off what
/// the program does last.
///
/// This is for a program. A library called from R or Python leaves the signals
/// to them.
#[derive(Debug)]
pub struct Interrupt {
    handler: system::Handler,
}

impl Interrupt {
    /// Starts to listen. On Unix a signal that the process was started to
    /// ignore, as by `nohup` or a shell that starts it in the background, stays
    /// ignored.
    ///
    /// # Errors
    ///
    /// Somebody listens already, or the system refuses.
    pub fn listen() -> io::Result<Self> {
        if LISTENING.swap(true, Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the signals are listened to already",
            ));
        }
        FIRST.clear();
        match system::Handler::install() {
            Ok(handler) => Ok(Self { handler }),
            Err(error) => {
                LISTENING.store(false, Ordering::SeqCst);
                Err(error)
            }
        }
    }

    /// The first signal that came, if one did.
    pub fn signal(&self) -> Option<Signal> {
        FIRST.signal()
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        // The handler first: a `listen` of another thread may come between.
        self.handler.remove();
        LISTENING.store(false, Ordering::SeqCst);
    }
}

/// What a disk calls a file or a directory: the same by every path that leads
/// to it, also by a hard link or another mount of its disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId {
    disk: u64,
    file: u128,
}

/// The identity of what is there, links followed. `None` when nothing is, or
/// when its disk gives none, as some shares do.
#[cfg(unix)]
pub fn file_id(path: &Path) -> Option<FileId> {
    FileId::of(&std::fs::metadata(path).ok()?)
}

#[cfg(unix)]
impl FileId {
    /// As [`file_id`], of what the system said of a file.
    pub(crate) fn of(found: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        (found.ino() != 0).then(|| Self {
            disk: found.dev(),
            file: found.ino().into(),
        })
    }
}

/// The identity of what is there, links followed. `None` when nothing is, or
/// when its disk gives none, as some shares do.
#[cfg(windows)]
pub fn file_id(path: &Path) -> Option<FileId> {
    use std::mem::{size_of, zeroed};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FileIdInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx,
    };

    // No access is asked for, so that a file that another program holds is
    // opened too; the flag opens directories.
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let handle = file.as_raw_handle() as isize;

    // SAFETY: the structure holds integers alone, for which zeros are valid.
    let mut found: FILE_ID_INFO = unsafe { zeroed() };
    // SAFETY: `file` keeps the handle open, and the system writes at most the
    // size given, that of the structure, to which the pointer is valid.
    let done = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&raw mut found).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    let number = u128::from_le_bytes(found.FileId.Identifier);
    if done != 0 && number != 0 && number != u128::MAX {
        return Some(FileId {
            disk: found.VolumeSerialNumber,
            file: number,
        });
    }
    // Disks such as FAT have the short number alone.
    // SAFETY: as above, integers alone.
    let mut found: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
    // SAFETY: the handle is open, and the pointer valid for the structure that
    // the function writes.
    let done = unsafe { GetFileInformationByHandle(handle, &raw mut found) };
    let file = (u64::from(found.nFileIndexHigh) << 32) | u64::from(found.nFileIndexLow);
    (done != 0 && file != 0 && file != u64::MAX).then(|| FileId {
        disk: found.dwVolumeSerialNumber.into(),
        file: file.into(),
    })
}

/// Sends a file to its disk with `fsync`, which leaves it in the memory of the
/// disk itself. `File::sync_all` asks macOS for more (`F_FULLFSYNC`), which some
/// shares refuse, and does not fall back to this.
#[cfg(target_os = "macos")]
pub fn fsync(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    loop {
        // SAFETY: `file` keeps the descriptor open, and no memory is passed.
        if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Raises the number of files that the process may have open, connections
/// included, to the most that the system lets it ask for (IO-5, D230). For a
/// program, when it starts and before it opens a file; a library leaves the
/// limits to the process that calls it. Windows has no such limit. When the
/// system refuses, the limit stays as it was, which is enough for a run.
pub fn raise_open_files() {
    #[cfg(unix)]
    {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: the pointer is valid for the structure that the call writes.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } != 0 {
            return;
        }
        // macOS gives more than it takes, no limit at all: 10,240 it takes.
        for most in [limit.rlim_max, limit.rlim_max.min(10_240)] {
            if limit.rlim_cur >= most {
                return;
            }
            let raised = libc::rlimit {
                rlim_cur: most,
                rlim_max: limit.rlim_max,
            };
            // SAFETY: the pointer is valid for the structure that the call reads.
            if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const raised) } == 0 {
                return;
            }
        }
    }
}

/// Blocks the signals that a write can bring, for this thread and those that it starts:
/// `SIGPIPE`, of a pipe that nobody reads any more, and `SIGXFSZ`, of a file beyond the
/// limit of the process (D441). On Linux both go to the thread that writes, and end the
/// process unless something else is done with them. Where they are blocked the write fails
/// with its error instead. What the process does with them is not touched. macOS sends both
/// to the process, and so to a thread that does not block them: `no_pipe_signal` keeps
/// the first away there, and nothing the second. Windows has neither.
///
/// It has no error to give: the system takes every mask, and without this one a run goes
/// on as well.
pub(crate) fn block_write_signals() {
    #[cfg(unix)]
    {
        let set = signal::of_writes();
        // SAFETY: the pointer is valid for the set, which the call reads, and the old
        // mask is not asked for.
        unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut()) };
    }
}

/// Has macOS send no `SIGPIPE` for this file, which a run has opened for writing (D441). It
/// goes by the open file and not by the descriptor, and so is not for a copy of standard
/// output, which is the program's. A file that takes no such flag is no pipe.
#[cfg(target_os = "macos")]
pub(crate) fn no_pipe_signal(file: &std::fs::File) {
    use std::os::fd::AsRawFd;
    // SAFETY: `file` keeps the descriptor open, and the call takes a number.
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETNOSIGPIPE, 1) };
}

/// Has a write that would make a file larger than the process may (`ulimit -f`, which
/// batch systems set) fail with an error, as on a full disk (D434). Without this the
/// system sends `SIGXFSZ`, which ends the program at once and leaves its temporary
/// files. For a program, when it starts and before it writes a file; a library leaves
/// the signals to the process that calls it. Windows has no such limit. When the system
/// refuses, all stays as it was.
///
/// A signal that the process was started to ignore stays ignored, which has the same
/// effect. Else a program that this one starts has the signal as if this was not
/// called: what is taken by a handler is not passed on, and what is ignored would be.
pub fn outlive_file_size_limit() {
    #[cfg(unix)]
    signal::take_file_size();
}

/// About what an arena of glibc keeps of the memory that a run freed: 35 to 60 MiB in
/// what was measured (docs/benchmarks.md, D436).
const KEPT_BY_ARENA: u64 = 50 << 20;

/// The arenas for a run with this budget and so many threads: as many as may keep a
/// quarter of the budget, and two at least; `None` where that is one for each thread.
fn arenas(budget: u64, threads: usize) -> Option<i32> {
    let arenas = (budget / 4 / KEPT_BY_ARENA).max(2);
    let is_fewer = usize::try_from(arenas).is_ok_and(|arenas| arenas < threads);
    i32::try_from(arenas).ok().filter(|_| is_fewer)
}

/// Has glibc share so few arenas among the threads of a run that what they keep stays
/// small beside its budget (EN-22, D436). Where glibc is not the allocator it does
/// nothing.
///
/// glibc gives nearly every thread an arena of its own, and each keeps what was freed
/// in it. The points of a run are made and freed on whichever thread is free, so that
/// a run on 16 threads held three times a budget of 300 MiB, and nine times what it
/// had allocated.
///
/// For a program, once it knows the budget and before it starts the threads of the
/// run: an arena that is there stays. A run through [`api`](crate::api) leaves the
/// allocator to the program that it is in, which can call this itself, or set
/// `MALLOC_ARENA_MAX`. Whoever set that variable, or the arenas in
/// `GLIBC_TUNABLES`, is obeyed.
pub fn limit_arenas(budget: u64, threads: std::num::NonZeroUsize) {
    let Some(arenas) = arenas(budget, threads.get()) else {
        return;
    };
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let tunables = std::env::var_os("GLIBC_TUNABLES").unwrap_or_default();
        let is_told = std::env::var_os("MALLOC_ARENA_MAX").is_some()
            || tunables.to_string_lossy().contains("glibc.malloc.arena_");
        if !is_told {
            // SAFETY: the call takes two numbers and no pointer, and locks what it
            // changes. That it fails, which it says, leaves glibc as it was.
            unsafe { libc::mallopt(libc::M_ARENA_MAX, arenas) };
        }
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    let _ = arenas;
}

/// The handler of the signals of Unix.
#[cfg(unix)]
pub(crate) mod signal {
    use std::io;
    use std::mem::MaybeUninit;
    use std::ptr;
    use std::time::Duration;

    use super::{FIRST, Signal};

    fn number(signal: Signal) -> libc::c_int {
        match signal {
            Signal::Interrupt => libc::SIGINT,
            Signal::Terminate => libc::SIGTERM,
            Signal::HangUp => libc::SIGHUP,
            Signal::ProcessorTime => libc::SIGXCPU,
        }
    }

    pub(super) struct Handler {
        /// What was done before with the signals that are listened to.
        previous: Vec<(Signal, libc::sigaction)>,
    }

    impl std::fmt::Debug for Handler {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Handler").finish_non_exhaustive()
        }
    }

    /// It uses an atomic, `clock_gettime`, `sigaction` and `raise`, which a
    /// handler may.
    extern "C" fn note(came: libc::c_int) {
        let Some(signal) = Signal::ALL.into_iter().find(|&s| number(s) == came) else {
            return;
        };
        if FIRST.note(signal, now()) {
            // It is held until the handler returns, and then ends the program.
            let _ = exchange(came, Some(&default()));
            // SAFETY: `raise` takes a number and may be called in a handler.
            unsafe { libc::raise(came) };
        }
    }

    /// The time since some moment, by a clock that nobody sets.
    fn now() -> Duration {
        let mut now = MaybeUninit::<libc::timespec>::zeroed();
        // SAFETY: `now` is memory of the right size and alignment to write to.
        // The call may be made in a handler.
        let status = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, now.as_mut_ptr()) };
        if status != 0 {
            // No system lacks this clock. All signals would then come at once.
            return Duration::ZERO;
        }
        // SAFETY: the call wrote it; zero bytes are a value too.
        let now = unsafe { now.assume_init() };
        Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
    }

    pub(super) fn of_writes() -> libc::sigset_t {
        let mut set = MaybeUninit::<libc::sigset_t>::zeroed();
        // SAFETY: the first call writes the whole set, to memory of its size and
        // alignment. The others change it, and take numbers of signals that there are.
        unsafe {
            libc::sigemptyset(set.as_mut_ptr());
            libc::sigaddset(set.as_mut_ptr(), libc::SIGPIPE);
            libc::sigaddset(set.as_mut_ptr(), libc::SIGXFSZ);
            set.assume_init()
        }
    }

    /// Has these signals end the process, as in a program that is not written in Rust.
    #[cfg(test)]
    pub(crate) fn writes_end_the_process() {
        for number in [libc::SIGPIPE, libc::SIGXFSZ] {
            // SAFETY: the action is that of the system, and no memory is passed.
            let previous = unsafe { libc::signal(number, libc::SIG_DFL) };
            assert_ne!(previous, libc::SIG_ERR);
        }
    }

    /// Whether this thread blocks each of them.
    #[cfg(test)]
    pub(crate) fn writes_are_blocked() -> [bool; 2] {
        let mut mask = MaybeUninit::<libc::sigset_t>::zeroed();
        // SAFETY: without a new mask the call writes the one that there is, to memory of
        // its size and alignment, which the others read.
        unsafe {
            let none = ptr::null();
            let status = libc::pthread_sigmask(libc::SIG_BLOCK, none, mask.as_mut_ptr());
            assert_eq!(status, 0);
            [libc::SIGPIPE, libc::SIGXFSZ]
                .map(|number| libc::sigismember(mask.as_ptr(), number) == 1)
        }
    }

    /// Has the first signal come at another time than it did.
    #[cfg(test)]
    pub(super) fn came_at(change: impl Fn(Duration) -> Duration) {
        let signal = FIRST.signal().unwrap();
        let at = change(now());
        FIRST.clear();
        assert!(!FIRST.note(signal, at));
    }

    /// Sends a signal to the thread itself, which has it when this returns.
    #[cfg(test)]
    pub(super) fn raise(signal: Signal) {
        // SAFETY: the call takes a number.
        assert_eq!(unsafe { libc::raise(number(signal)) }, 0);
    }

    impl Handler {
        pub(super) fn install() -> io::Result<Self> {
            let mut handler = Self {
                previous: Vec::with_capacity(Signal::ALL.len()),
            };
            for signal in Signal::ALL {
                if let Err(error) = handler.add(signal) {
                    handler.remove();
                    return Err(error);
                }
            }
            Ok(handler)
        }

        fn add(&mut self, signal: Signal) -> io::Result<()> {
            let previous = exchange(number(signal), None)?;
            if previous.sa_sigaction == libc::SIG_IGN {
                return Ok(());
            }
            self.previous.push((signal, previous));
            exchange(number(signal), Some(&taken_by(note))).map(drop)
        }

        pub(super) fn remove(&mut self) {
            for (signal, previous) in self.previous.drain(..) {
                // There is nobody to tell that it failed, which it cannot: the
                // same call with the same signal succeeded before.
                let _ = exchange(number(signal), Some(&previous));
            }
        }
    }

    /// Nothing is to be done: the write that the signal is about fails with `EFBIG`.
    extern "C" fn pass(_: libc::c_int) {}

    pub(super) fn take_file_size() {
        let ignores = |action: libc::sigaction| action.sa_sigaction == libc::SIG_IGN;
        if exchange(libc::SIGXFSZ, None).is_ok_and(|previous| !ignores(previous)) {
            // Refused, all stays as it was.
            let _ = exchange(libc::SIGXFSZ, Some(&taken_by(pass)));
        }
    }

    /// The action that calls `handler`, which has to be one that may be called at any
    /// moment.
    fn taken_by(handler: extern "C" fn(libc::c_int)) -> libc::sigaction {
        let mut action = default();
        action.sa_sigaction = handler as *const () as libc::sighandler_t;
        // Calls that the signal finds waiting go on.
        action.sa_flags = libc::SA_RESTART;
        action
    }

    /// The action that ends the program.
    fn default() -> libc::sigaction {
        // SAFETY: `sigaction` is a C structure of integers, a set of signals
        // and, on Linux, an optional function, for all of which zero bytes are
        // a value: `SIG_DFL`, no flag, the empty set, no function.
        unsafe { MaybeUninit::zeroed().assume_init() }
    }

    /// Has a signal end the program again, whatever it was started with.
    #[cfg(test)]
    pub(super) fn reset(signal: Signal) {
        exchange(number(signal), Some(&default())).unwrap();
    }

    /// The same of the signal of a file that is too large.
    #[cfg(test)]
    pub(super) fn reset_file_size() {
        exchange(libc::SIGXFSZ, Some(&default())).unwrap();
    }

    /// Sets what is done with a signal, unless `action` is `None`, and gives
    /// what was done with it before.
    fn exchange(
        signal: libc::c_int,
        action: Option<&libc::sigaction>,
    ) -> io::Result<libc::sigaction> {
        let new = action.map_or(ptr::null(), ptr::from_ref);
        let mut old = MaybeUninit::<libc::sigaction>::zeroed();
        // SAFETY: `new` is null, which changes nothing, or a valid action that
        // lives through the call, whose handler is `note` or `pass`, which may be called
        // at any moment, or one that the system gave here before; `old` is
        // memory of the right size and alignment to write to.
        let status = unsafe { libc::sigaction(signal, new, old.as_mut_ptr()) };
        if status != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call succeeded, so it wrote the old action; zero bytes,
        // which it started from, are a value too (see `default`).
        Ok(unsafe { old.assume_init() })
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::fs;

    use super::ProcessMemory;
    pub(super) use super::signal::Handler;

    pub(super) fn available() -> Option<u64> {
        kilobytes(&fs::read_to_string("/proc/meminfo").ok()?, "MemAvailable")
    }

    pub(super) fn total() -> Option<u64> {
        kilobytes(&fs::read_to_string("/proc/meminfo").ok()?, "MemTotal")
    }

    pub(super) fn process() -> Option<ProcessMemory> {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        let resident = kilobytes(&status, "VmRSS")?;
        Some(ProcessMemory {
            resident,
            peak: kilobytes(&status, "VmHWM")?.max(resident),
        })
    }

    /// The bytes of the line `<name>:   <number> kB`, whose `kB` are of 1,024
    /// bytes.
    pub(super) fn kilobytes(text: &str, name: &str) -> Option<u64> {
        let value = text
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        let number: u64 = value.trim().strip_suffix("kB")?.trim_end().parse().ok()?;
        number.checked_mul(1024)
    }
}

/// What the control groups of the process leave it, of version 1 and 2, read from
/// the files of the kernel.
#[cfg(target_os = "linux")]
mod cgroup {
    use std::fs;
    use std::path::{Component, Path, PathBuf};

    /// The files of a version: the limits, what the group holds, and the fields
    /// of `memory.stat` that count its file cache, which the kernel takes back
    /// when memory is short. All count the groups below too.
    struct Files {
        limits: &'static [&'static str],
        held: &'static str,
        cache: [&'static str; 2],
    }

    const VERSION_1: Files = Files {
        limits: &["memory.limit_in_bytes"],
        held: "memory.usage_in_bytes",
        cache: ["total_inactive_file", "total_active_file"],
    };

    /// Above `memory.high` the kernel does not end a process but slows it down
    /// until it hardly runs.
    const VERSION_2: Files = Files {
        limits: &["memory.max", "memory.high"],
        held: "memory.current",
        cache: ["inactive_file", "active_file"],
    };

    /// The least that the control group of the process, and those that it is in,
    /// as far as they can be seen, leave of their limits; `None` when none has
    /// one. `root` is `/`, or a directory that stands for it in a test.
    pub(super) fn available(root: &Path) -> Option<u64> {
        let groups = fs::read_to_string(root.join("proc/self/cgroup")).ok()?;
        let mounts = fs::read_to_string(root.join("proc/self/mountinfo")).ok()?;
        let mounts: Vec<Mount> = mounts.lines().filter_map(Mount::parse).collect();
        // Both versions can be mounted, with the memory in either.
        groups
            .lines()
            .filter_map(|line| {
                // `0::/path` for version 2, `5:cpu,memory:/path` for 1.
                let mut parts = line.splitn(3, ':').skip(1);
                let controllers = parts.next()?;
                let group = Path::new(parts.next()?);
                let files = match controllers {
                    "" => VERSION_2,
                    list if list.split(',').any(|c| c == "memory") => VERSION_1,
                    _ => return None,
                };
                let of_version = || mounts.iter().filter(|mount| mount.holds(controllers));
                let mut places: Vec<(&Mount, &Path)> = of_version()
                    .filter_map(|mount| Some((mount, mount.below(group)?)))
                    .collect();
                if places.is_empty() {
                    // A container sees its own group as the root of the mount,
                    // whatever its path is called.
                    places = of_version().map(|mount| (mount, Path::new(""))).collect();
                }
                places
                    .into_iter()
                    .filter_map(|(mount, below)| {
                        let at = root.join(mount.at.strip_prefix("/").unwrap_or(&mount.at));
                        let levels = below.ancestors();
                        levels.filter_map(|level| files.left(&at.join(level))).min()
                    })
                    .min()
            })
            .min()
    }

    impl Files {
        /// What one group leaves of its limits, `None` when it has none: the
        /// least limit less what it holds but for its file cache. What it holds
        /// counts as nothing when it cannot be told.
        fn left(&self, group: &Path) -> Option<u64> {
            let number = |file: &str| -> Option<u64> {
                let text = fs::read_to_string(group.join(file)).ok()?;
                text.trim().parse().ok()
            };
            // "max" is no limit, as is the number near 2⁶³ of version 1, which
            // is more than any system has. The root has no file.
            let limits = self.limits.iter().filter_map(|file| number(file));
            let limit = limits.filter(|&limit| limit < NO_LIMIT).min()?;
            let held = number(self.held).unwrap_or(0);
            let stat = fs::read_to_string(group.join("memory.stat")).unwrap_or_default();
            let cache = stat
                .lines()
                .filter_map(|line| line.split_once(' '))
                .filter(|(name, _)| self.cache.contains(name))
                .filter_map(|(_, value)| value.trim().parse::<u64>().ok())
                .fold(0, u64::saturating_add);
            Some(limit.saturating_sub(held.saturating_sub(cache)))
        }
    }

    /// A line of `/proc/self/mountinfo` for a control group.
    struct Mount {
        /// The group that is mounted.
        group: PathBuf,
        /// Where.
        at: PathBuf,
        /// The options of version 1, which name its controllers; `None` for
        /// version 2.
        controllers: Option<String>,
    }

    impl Mount {
        fn parse(line: &str) -> Option<Self> {
            // 36 25 0:31 /group /sys/fs/cgroup/memory rw - cgroup cgroup rw,memory
            // with any number of fields before the dash.
            let (place, kind) = line.split_once(" - ")?;
            let mut place = place.split(' ').skip(3);
            let mut kind = kind.split(' ');
            let controllers = match kind.next()? {
                "cgroup2" => None,
                "cgroup" => Some(kind.nth(1)?.to_owned()),
                _ => return None,
            };
            Some(Self {
                group: unescape(place.next()?),
                at: unescape(place.next()?),
                controllers,
            })
        }

        /// The path of `group` below what is mounted, `None` when it is not
        /// there.
        fn below<'p>(&self, group: &'p Path) -> Option<&'p Path> {
            let below = group.strip_prefix(&self.group).ok()?;
            let normal = below
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            normal.then_some(below)
        }

        /// Whether the groups of these controllers, none for version 2, are
        /// there.
        fn holds(&self, controllers: &str) -> bool {
            match &self.controllers {
                None => controllers.is_empty(),
                Some(options) => {
                    !controllers.is_empty() && options.split(',').any(|o| o == "memory")
                }
            }
        }
    }

    /// Version 1 says that there is no limit with 2⁶³ − 1 rounded down to a
    /// page, of at most 64 KiB.
    const NO_LIMIT: u64 = (1 << 63) - (1 << 16);

    /// A path of `mountinfo`, where a space, a tab, a line end and a backslash
    /// are written as `\` and three octal digits.
    fn unescape(text: &str) -> PathBuf {
        let mut out = text.to_owned();
        for (code, character) in [
            ("\\040", " "),
            ("\\011", "\t"),
            ("\\012", "\n"),
            ("\\134", "\\"),
        ] {
            out = out.replace(code, character);
        }
        out.into()
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::mem::{MaybeUninit, offset_of};
    use std::sync::OnceLock;

    use super::ProcessMemory;
    pub(super) use super::signal::Handler;

    pub(super) fn total() -> Option<u64> {
        // SAFETY: these take a number and give one, -1 when it is not known.
        let (pages, size) = unsafe {
            (
                libc::sysconf(libc::_SC_PHYS_PAGES),
                libc::sysconf(libc::_SC_PAGESIZE),
            )
        };
        u64::try_from(pages)
            .ok()?
            .checked_mul(u64::try_from(size).ok()?)
    }

    /// The free, inactive and purgeable pages.
    pub(super) fn available() -> Option<u64> {
        // The call gives a right to the port each time, which counts: it is
        // asked for once.
        static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
        #[allow(deprecated)] // for the crate mach2, which is not needed for this
        // SAFETY: it takes nothing and gives the number of a port.
        let host = *HOST.get_or_init(|| unsafe { libc::mach_host_self() });
        let mut pages = MaybeUninit::<libc::vm_statistics64>::zeroed();
        // The structure grows with the system. Its first 152 bytes, which end
        // here, are those that every system since 10.9 fills in.
        let words = offset_of!(libc::vm_statistics64, swapped_count) / size_of::<libc::integer_t>();
        let mut count = words as libc::mach_msg_type_number_t;
        // SAFETY: `pages` has room for `count` integers, of which the call
        // writes no more, and both live through it.
        let status = unsafe {
            libc::host_statistics64(
                host,
                libc::HOST_VM_INFO64,
                pages.as_mut_ptr().cast(),
                &raw mut count,
            )
        };
        if status != libc::KERN_SUCCESS {
            return None;
        }
        // SAFETY: a structure of integers, which zero bytes are a value of, and
        // the call wrote integers over some of them.
        let pages = unsafe { pages.assume_init() };
        let sum = u64::from(pages.free_count)
            + u64::from(pages.inactive_count)
            + u64::from(pages.purgeable_count);
        // SAFETY: a number that the system sets before the program starts and
        // does not change.
        let page = unsafe { libc::vm_page_size } as u64;
        sum.checked_mul(page)
    }

    pub(super) fn process() -> Option<ProcessMemory> {
        let mut info = MaybeUninit::<libc::mach_task_basic_info>::zeroed();
        let mut count = libc::MACH_TASK_BASIC_INFO_COUNT;
        #[allow(deprecated)] // for the crate mach2, which is not needed for this
        // SAFETY: the task is the process itself; `info` has room for `count`
        // integers, of which the call writes no more, and both live through it.
        let status = unsafe {
            libc::task_info(
                libc::mach_task_self(),
                libc::MACH_TASK_BASIC_INFO,
                info.as_mut_ptr().cast(),
                &raw mut count,
            )
        };
        if status != libc::KERN_SUCCESS {
            return None;
        }
        // SAFETY: a structure of integers, which zero bytes are a value of, and
        // the call wrote integers over them.
        let info = unsafe { info.assume_init() };
        let resident = info.resident_size;
        Some(ProcessMemory {
            resident,
            peak: { info.resident_size_max }.max(resident),
        })
    }
}

#[cfg(windows)]
mod system {
    use std::io;
    use std::mem::MaybeUninit;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{BOOL, FALSE, TRUE};
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::SystemInformation::{
        GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    use super::{FIRST, ProcessMemory, Signal};

    pub(super) fn available() -> Option<u64> {
        status().map(|status| status.ullAvailPhys)
    }

    pub(super) fn total() -> Option<u64> {
        status().map(|status| status.ullTotalPhys)
    }

    fn status() -> Option<MEMORYSTATUSEX> {
        // SAFETY: a structure of integers, which zero bytes are a value of.
        let mut status: MEMORYSTATUSEX = unsafe { MaybeUninit::zeroed().assume_init() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `status` says how long it is, and lives through the call.
        let done = unsafe { GlobalMemoryStatusEx(&raw mut status) };
        (done != FALSE).then_some(status)
    }

    pub(super) fn process() -> Option<ProcessMemory> {
        // SAFETY: a structure of integers, which zero bytes are a value of.
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { MaybeUninit::zeroed().assume_init() };
        let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        counters.cb = size;
        // SAFETY: the handle of the process itself is always valid and needs
        // no closing; `counters` is `size` bytes long and lives through the
        // call.
        let done = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, size) };
        (done != FALSE).then_some(ProcessMemory {
            resident: counters.WorkingSetSize as u64,
            peak: counters.PeakWorkingSetSize.max(counters.WorkingSetSize) as u64,
        })
    }

    /// The handler of Ctrl-C and Ctrl-Break.
    #[derive(Debug)]
    pub(super) struct Handler {
        installed: bool,
    }

    /// Called by the system on a thread of its own. `FALSE` leaves the event to
    /// the handler before, which ends the program.
    pub(super) unsafe extern "system" fn note(event: u32) -> BOOL {
        if !matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
            return FALSE;
        }
        // SAFETY: the call takes nothing and gives the milliseconds since the
        // system started.
        let now = Duration::from_millis(unsafe { GetTickCount64() });
        if FIRST.note(Signal::Interrupt, now) {
            FALSE
        } else {
            TRUE
        }
    }

    impl Handler {
        pub(super) fn install() -> io::Result<Self> {
            // SAFETY: the handler is a function of the program, which stays,
            // and does nothing that a thread may not do at any time.
            if unsafe { SetConsoleCtrlHandler(Some(note), TRUE) } == FALSE {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { installed: true })
        }

        pub(super) fn remove(&mut self) {
            if std::mem::take(&mut self.installed) {
                // SAFETY: it removes what `install` added.
                unsafe { SetConsoleCtrlHandler(Some(note), FALSE) };
            }
        }
    }
}

// How the numbers fit the system is in tests/platform.rs, a process of its own.
#[cfg(test)]
mod tests {
    #[test]
    fn arenas_go_by_the_budget() {
        let of = |mib: u64, threads| super::arenas(mib << 20, threads);
        // Two at least, however small the budget is.
        assert_eq!([0, 300, 599].map(|mib| of(mib, 16)), [Some(2); 3]);
        let budgets = [600, 1024, 2048, 4096];
        assert_eq!(budgets.map(|mib| of(mib, 36)), [3, 5, 10, 20].map(Some));
        // As many as there are threads is what glibc does.
        assert_eq!(
            [(4096, 16), (1024, 5), (300, 2), (0, 1)].map(|(m, t)| of(m, t)),
            [None; 4]
        );
        assert_eq!(of(1024, 6), Some(5));
        assert_eq!(super::arenas(u64::MAX, usize::MAX), None);
    }

    #[test]
    fn only_a_late_interrupt_ends_the_program() {
        use std::time::Duration;

        use super::{First, Signal};

        let start = Duration::from_secs(100_000_000);
        for first in Signal::ALL {
            let noted = First(0.into());
            assert_eq!(noted.signal(), None);
            assert!(!noted.note(first, start));
            for (after, late) in [(0, false), (499, false), (500, true), (90_000_000, true)] {
                let now = start + Duration::from_millis(after);
                for second in Signal::ALL {
                    let ends = late && second == Signal::Interrupt;
                    assert_eq!(
                        noted.note(second, now),
                        ends,
                        "{first:?} {second:?} {after}"
                    );
                }
            }
            // By a clock of another core, which may be a little behind.
            assert!(!noted.note(Signal::Interrupt, start - Duration::from_nanos(1)));
            assert_eq!(noted.signal(), Some(first));
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_first_interrupt_is_noted_and_a_late_one_ends_the_program() {
        use std::time::Duration;

        use windows_sys::Win32::Foundation::{FALSE, TRUE};
        use windows_sys::Win32::System::Console::{
            CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT,
        };

        use super::system::note;
        use super::{FIRST, Interrupt, Signal};

        // SAFETY: the handler may be called at any time, by any thread.
        let send = |event| unsafe { note(event) };
        for event in [CTRL_C_EVENT, CTRL_BREAK_EVENT] {
            let interrupt = Interrupt::listen().unwrap();
            assert!(Interrupt::listen().is_err());
            assert_eq!(send(CTRL_CLOSE_EVENT), FALSE);
            assert_eq!(interrupt.signal(), None);
            assert_eq!(send(event), TRUE);
            assert_eq!(interrupt.signal(), Some(Signal::Interrupt));
            // As if the first came later than now, however slow the machine,
            // and as if it came when the system started.
            for (at, taken) in [(100_000_000, TRUE), (0, FALSE)] {
                FIRST.clear();
                assert!(!FIRST.note(Signal::Interrupt, Duration::from_secs(at)));
                assert_eq!(send(event), taken);
            }
        }
    }

    #[cfg(unix)]
    mod interrupt {
        use std::io::{BufRead, BufReader, Lines, Write};
        use std::os::unix::process::ExitStatusExt;
        use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::thread;
        use std::time::Duration;

        use crate::platform::{Interrupt, Signal, outlive_file_size_limit, signal};
        use crate::runner::{Error, Pool, Runner};

        /// Which part this process plays, when it is the child of a test.
        const PART: &str = "LASRUST_TEST_INTERRUPT";

        /// Runs what the tests below ask for, in a process of its own; nothing when
        /// it is a test like the others.
        #[test]
        fn child() {
            let Ok(part) = std::env::var(PART) else {
                return;
            };
            let say = |line: &str| {
                // Not `println`, which the harness keeps to itself.
                let mut out = std::io::stdout();
                writeln!(out, "\nsays {line}").unwrap();
                out.flush().unwrap();
            };
            // So that a child whose parent failed ends.
            thread::spawn(|| {
                thread::sleep(Duration::from_secs(100));
                std::process::exit(99);
            });
            // The tests may run where a signal is ignored, as a script starts what
            // it runs in the background.
            signal::reset(Signal::Terminate);
            if part != "ignored" {
                signal::reset(Signal::Interrupt);
                signal::reset(Signal::HangUp);
                signal::reset(Signal::ProcessorTime);
            }
            let interrupt = Interrupt::listen().unwrap();
            assert!(Interrupt::listen().is_err());
            assert_eq!(interrupt.signal(), None);
            match part.as_str() {
                "run" => {
                    let (pool, _) = Pool::global(1.try_into().unwrap()).unwrap();
                    let released = AtomicBool::new(false);
                    let signal = || interrupt.signal();
                    let release = || released.store(true, Ordering::SeqCst);
                    let mut runner = Runner::new(&pool, 1);
                    runner.interrupted = &signal;
                    runner.release = &release;
                    let outcome = runner.run(&[1, 1], &[], |chunk| {
                        say(&format!("chunk {}", chunk.place()));
                        // A read that only the release ends.
                        while !released.load(Ordering::SeqCst) {
                            thread::sleep(Duration::from_millis(1));
                        }
                        chunk.check()
                    });
                    let failure = outcome.error.unwrap();
                    assert!(matches!(failure.error, Error::Interrupted(_)));
                    say("ended");
                    std::io::stdin().lines().for_each(drop);
                    std::process::exit(failure.error.exit_status().into());
                }
                // The first came long ago, or just now however slow the machine.
                "early" | "late" => {
                    say("ready");
                    while interrupt.signal().is_none() {
                        thread::sleep(Duration::from_millis(1));
                    }
                    let hour = Duration::from_secs(3600);
                    signal::came_at(|now| match part.as_str() {
                        "early" => now + hour,
                        _ => now.saturating_sub(Duration::from_millis(500)),
                    });
                    say("noted");
                    std::io::stdin().lines().for_each(drop);
                    std::process::exit(interrupt.signal().unwrap().exit_status().into());
                }
                // It comes while the last chunk ends: the run has all of it, or
                // was interrupted, and the program knows of the signal.
                "end" => {
                    let (pool, _) = Pool::global(1.try_into().unwrap()).unwrap();
                    drop(interrupt);
                    let mut seen = 0;
                    for _ in 0..200 {
                        let interrupt = Interrupt::listen().unwrap();
                        let signal = || interrupt.signal();
                        let mut runner = Runner::new(&pool, 1);
                        runner.interrupted = &signal;
                        let outcome = runner.run(&[1], &[], |_| {
                            signal::raise(Signal::Terminate);
                            Ok(())
                        });
                        signal::raise(Signal::Terminate);
                        assert_eq!(interrupt.signal(), Some(Signal::Terminate));
                        assert_eq!(outcome.results.len(), 1);
                        match outcome.error {
                            None => assert_eq!(outcome.results, [Some(())]),
                            Some(e) => {
                                assert!(matches!(e.error, Error::Interrupted(Signal::Terminate)));
                                seen += 1;
                            }
                        }
                    }
                    say(&format!("{seen} interrupted"));
                    std::process::exit(143);
                }
                "ignored" => {
                    say("ready");
                    // The parent sends the signals, then closes the input. A
                    // line of it says that one of them is to be noted before.
                    for _ in std::io::stdin().lines() {
                        while interrupt.signal().is_none() {
                            thread::sleep(Duration::from_millis(1));
                        }
                    }
                    std::process::exit(match interrupt.signal() {
                        None => 42,
                        Some(signal) => signal.exit_status().into(),
                    });
                }
                "dropped" => {
                    drop(interrupt);
                    drop(Interrupt::listen().unwrap());
                    say("ready");
                    loop {
                        thread::sleep(Duration::from_secs(1));
                    }
                }
                "limited" => {
                    signal::reset_file_size();
                    outlive_file_size_limit();
                    let name = format!("lasrust-limited-{}", std::process::id());
                    let path = std::env::temp_dir().join(name);
                    let written = std::fs::write(&path, [0; 4096]);
                    std::fs::remove_file(&path).unwrap();
                    let error = written.unwrap_err();
                    assert_eq!(error.raw_os_error(), Some(libc::EFBIG), "{error}");
                    let mut started = Command::new("sh");
                    let status = started.args(["-c", "kill -XFSZ $$"]).status().unwrap();
                    assert_eq!(status.signal(), Some(libc::SIGXFSZ), "{status}");
                    std::process::exit(43);
                }
                part => panic!("no part {part}"),
            }
        }

        struct Playing {
            child: Child,
            lines: Lines<BufReader<ChildStdout>>,
        }

        impl Playing {
            /// Starts this program again to play a part. A shell starts it where
            /// the signal is to be ignored.
            fn start(part: &str) -> Self {
                let program = std::env::current_exe().unwrap();
                let mut command = if part == "ignored" {
                    let mut shell = Command::new("sh");
                    shell.args(["-c", "trap '' INT HUP XCPU; exec \"$0\" \"$@\""]);
                    shell.arg(program);
                    shell
                } else {
                    Command::new(program)
                };
                let mut child = command
                    .args([
                        "--exact",
                        "platform::tests::interrupt::child",
                        "--nocapture",
                    ])
                    .env(PART, part)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
                let lines = BufReader::new(child.stdout.take().unwrap()).lines();
                Self { child, lines }
            }

            fn wait_for(&mut self, line: &str) {
                let line = format!("says {line}");
                let found = self.lines.any(|l| l.unwrap() == line);
                assert!(found, "the child ended before {line:?}");
            }

            fn send(&self, signal: &str) {
                let id = self.child.id().to_string();
                let status = Command::new("kill").args([signal, &id]).status().unwrap();
                assert!(status.success());
            }

            fn end(mut self) -> ExitStatus {
                drop(self.child.stdin.take());
                self.child.wait().unwrap()
            }

            /// The signal that ended it. Its input stays open until then, which
            /// `wait` alone would close: it could end by that before a signal
            /// that was sent has reached it.
            fn ended_by(mut self) -> Option<i32> {
                let _input = self.child.stdin.take();
                self.child.wait().unwrap().signal()
            }
        }

        /// D434: a write beyond the limit fails, and a program that this one starts is
        /// ended by the signal as ever.
        #[test]
        fn a_limit_on_the_size_of_files() {
            let mut command = Command::new("sh");
            // One block is 512 or 1,024 bytes.
            command.args(["-c", "ulimit -f 1; exec \"$0\" \"$@\""]);
            command.arg(std::env::current_exe().unwrap());
            command.args(["--exact", "platform::tests::interrupt::child"]);
            let status = command.env(PART, "limited").stdout(Stdio::null()).status();
            assert_eq!(status.unwrap().code(), Some(43));
        }

        /// The signals: how `kill` names them, their numbers and the statuses.
        const SIGNALS: [(&str, i32, i32); 4] = [
            ("-INT", 2, 130),
            ("-TERM", 15, 143),
            ("-HUP", 1, 129),
            ("-XCPU", 24, 152),
        ];

        #[test]
        fn a_signal_ends_a_run_with_its_status() {
            for (signal, _, status) in SIGNALS {
                let mut playing = Playing::start("run");
                playing.wait_for("chunk 0");
                playing.send(signal);
                // Again, before the program ends.
                playing.wait_for("ended");
                playing.send("-TERM");
                playing.send("-HUP");
                assert_eq!(playing.end().code(), Some(status));
            }
            let statuses = Signal::ALL.map(|signal| i32::from(signal.exit_status()));
            assert_eq!(statuses, SIGNALS.map(|(_, _, status)| status));
        }

        #[test]
        fn a_signal_may_come_as_the_run_ends() {
            assert_eq!(Playing::start("end").end().code(), Some(143));
        }

        #[test]
        fn one_that_comes_twice_does_not_cut_the_program_off() {
            for (first, _, status) in SIGNALS {
                let mut playing = Playing::start("early");
                playing.wait_for("ready");
                playing.send(first);
                playing.wait_for("noted");
                for (second, ..) in SIGNALS {
                    playing.send(second);
                }
                assert_eq!(playing.end().code(), Some(status));
            }
        }

        #[test]
        fn an_interrupt_long_after_the_first_ends_the_program_and_no_other_does() {
            for (first, _, status) in SIGNALS {
                for interrupted in [false, true] {
                    let mut playing = Playing::start("late");
                    playing.wait_for("ready");
                    playing.send(first);
                    playing.wait_for("noted");
                    for signal in ["-TERM", "-HUP", "-XCPU", "-XCPU"] {
                        playing.send(signal);
                    }
                    if interrupted {
                        playing.send("-INT");
                        assert_eq!(playing.ended_by(), Some(2));
                    } else {
                        assert_eq!(playing.end().code(), Some(status));
                    }
                }
            }
        }

        /// Of a program that ignores all but one of them, that one is noted, and the
        /// others stay ignored after it.
        #[test]
        fn what_was_ignored_stays_so() {
            let mut playing = Playing::start("ignored");
            playing.wait_for("ready");
            for signal in ["-INT", "-HUP", "-XCPU"] {
                playing.send(signal);
            }
            assert_eq!(playing.end().code(), Some(42));

            let mut playing = Playing::start("ignored");
            playing.wait_for("ready");
            for signal in ["-INT", "-XCPU", "-TERM", "-INT", "-HUP"] {
                playing.send(signal);
            }
            writeln!(playing.child.stdin.as_ref().unwrap()).unwrap();
            assert_eq!(playing.end().code(), Some(143));
        }

        #[test]
        fn they_end_the_program_when_nobody_listens_any_more() {
            for (signal, number, _) in SIGNALS {
                let mut playing = Playing::start("dropped");
                playing.wait_for("ready");
                playing.send(signal);
                assert_eq!(playing.end().signal(), Some(number));
            }
        }
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use std::fs;
        use std::path::{Path, PathBuf};

        use crate::platform::cgroup;
        use crate::platform::system::kilobytes;

        #[test]
        fn kilobytes_are_of_1024_bytes() {
            let text = "MemFree:         5 kB\nMemAvailable:   92274688 kB\nHugePages_Total:  3\n";
            assert_eq!(kilobytes(text, "MemAvailable"), Some(92274688 * 1024));
            assert_eq!(kilobytes(text, "Mem"), None);
            assert_eq!(kilobytes(text, "HugePages_Total"), None);
            assert_eq!(kilobytes("VmRSS: 18446744073709551615 kB", "VmRSS"), None);
        }

        /// A directory that stands for the root of the file system.
        struct Root(PathBuf);

        impl Root {
            fn new(name: &str, group: &str, mounts: &str, files: &[(&str, &str)]) -> Self {
                let root = std::env::temp_dir()
                    .join(format!("lasrust-cgroup-{}-{name}", std::process::id()));
                let _ = fs::remove_dir_all(&root);
                let write = |path: &str, text: &str| {
                    let path = root.join(path);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, text).unwrap();
                };
                write("proc/self/cgroup", group);
                write("proc/self/mountinfo", mounts);
                for (path, text) in files {
                    write(path, text);
                }
                Self(root)
            }

            fn available(&self) -> Option<u64> {
                cgroup::available(&self.0)
            }
        }

        impl Drop for Root {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        const V2: &str = "24 1 259:1 / / rw,relatime shared:1 - ext4 /dev/root rw\n\
             35 24 0:30 / /sys/fs/cgroup rw,nosuid shared:9 - cgroup2 cgroup2 rw,nsdelegate\n";

        #[test]
        fn the_least_of_nested_groups_holds() {
            let group = "0::/user.slice/job.scope\n";
            let files = |own, slice| {
                [
                    ("sys/fs/cgroup/user.slice/job.scope/memory.max", own),
                    ("sys/fs/cgroup/user.slice/memory.max", slice),
                ]
            };
            for (own, slice, expected) in [
                ("max\n", "max\n", None),
                ("1073741824\n", "max\n", Some(1 << 30)),
                ("max\n", "2147483648\n", Some(2 << 30)),
                ("1073741824\n", "2147483648\n", Some(1 << 30)),
                ("2147483648\n", "1073741824\n", Some(1 << 30)),
            ] {
                let root = Root::new("nested", group, V2, &files(own, slice));
                assert_eq!(root.available(), expected, "{own}{slice}");
            }
            // The group of a job that was removed: those around it count.
            let root = Root::new(
                "removed",
                "0::/user.slice/job.scope (deleted)\n",
                V2,
                &files("5\n", "2147483648\n"),
            );
            assert_eq!(root.available(), Some(2 << 30));
        }

        #[test]
        fn a_container_sees_its_group_as_the_root() {
            let file = [("sys/fs/cgroup/memory.max", "268435456\n")];
            for (name, group, mounted) in [
                ("namespace", "0::/\n", "/"),
                ("above", "0::/../other\n", "/"),
                ("elsewhere", "0::/docker/abc\n", "/docker/abc"),
                ("renamed", "0::/docker/abc\n", "/kubepods/x"),
            ] {
                let mounts = V2.replace("0:30 /", &format!("0:30 {mounted}"));
                let root = Root::new(name, group, &mounts, &file);
                assert_eq!(root.available(), Some(256 << 20), "{name}");
            }
        }

        /// A mount of another group says nothing of a process whose own is there.
        #[test]
        fn a_group_that_is_not_ours_does_not_count() {
            let mounts = format!("{V2}36 24 0:30 /kubepods/x /mnt/other rw - cgroup2 cgroup2 rw\n");
            for (own, expected) in [("max\n", None), ("2147483648\n", Some(2 << 30))] {
                let files = [
                    ("sys/fs/cgroup/job.scope/memory.max", own),
                    ("mnt/other/memory.max", "1048576\n"),
                ];
                let root = Root::new("ours", "0::/job.scope\n", &mounts, &files);
                assert_eq!(root.available(), expected);
            }
        }

        /// What the group holds counts, but for its file cache, at each level.
        #[test]
        fn what_others_hold_is_not_available() {
            let stat = "anon 700\ninactive_anon 9\nfile 250\ninactive_file 100\nactive_file 150\n";
            for (max, high, current, stat, expected) in [
                ("1000", "max", Some("950"), stat, Some(300)),
                // `memory.high` is a limit too, also alone.
                ("1000", "800", Some("950"), stat, Some(100)),
                ("max", "800", Some("950"), stat, Some(100)),
                // Never more than the limit, nor less than nothing.
                ("1000", "max", Some("200"), stat, Some(1000)),
                ("600", "max", Some("950"), stat, Some(0)),
                // What cannot be told.
                ("1000", "max", Some("400"), "", Some(600)),
                ("1000", "max", None, stat, Some(1000)),
                ("max", "max", Some("950"), stat, None),
            ] {
                let mut files = vec![
                    ("sys/fs/cgroup/a/memory.max", max),
                    ("sys/fs/cgroup/a/memory.high", high),
                    ("sys/fs/cgroup/a/memory.stat", stat),
                ];
                files.extend(current.map(|text| ("sys/fs/cgroup/a/memory.current", text)));
                let root = Root::new("held", "0::/a\n", V2, &files);
                assert_eq!(root.available(), expected, "{max} {high} {current:?}");
            }
            // The group around has the larger limit and less of it left.
            let files = [
                ("sys/fs/cgroup/a/b/memory.max", "1000"),
                ("sys/fs/cgroup/a/b/memory.current", "100"),
                ("sys/fs/cgroup/a/memory.max", "5000"),
                ("sys/fs/cgroup/a/memory.current", "4500"),
            ];
            let root = Root::new("around", "0::/a/b\n", V2, &files);
            assert_eq!(root.available(), Some(500));
            // Version 1, whose fields without `total_` are of the group alone.
            let mounts = "34 24 0:29 / /sys/fs/cgroup/memory rw - cgroup cgroup rw,memory\n";
            let files = [
                ("sys/fs/cgroup/memory/a/memory.limit_in_bytes", "1000"),
                ("sys/fs/cgroup/memory/a/memory.usage_in_bytes", "950"),
                (
                    "sys/fs/cgroup/memory/a/memory.stat",
                    "inactive_file 1\nactive_file 2\ntotal_inactive_file 100\ntotal_active_file 150\n",
                ),
            ];
            let root = Root::new("held-v1", "4:memory:/a\n", mounts, &files);
            assert_eq!(root.available(), Some(300));
        }

        #[test]
        fn version_1_has_a_mount_for_its_memory() {
            let group = "12:pids:/docker/abc\n5:cpu,memory:/docker/abc/inner\n0::/docker/abc\n";
            let mounts = "31 24 0:26 / /sys/fs/cgroup/unified rw - cgroup2 cgroup2 rw\n\
                 33 24 0:28 /docker/abc /sys/fs/cgroup/pids rw - cgroup cgroup rw,pids\n\
                 34 24 0:29 /docker/abc /sys/fs/cgroup/my\\040memory rw master:1 - cgroup cgroup \
                 rw,cpu,memory\n";
            let own = "sys/fs/cgroup/my memory/inner/memory.limit_in_bytes";
            let outer = "sys/fs/cgroup/my memory/memory.limit_in_bytes";
            let none = "9223372036854771712\n";
            let root = Root::new("v1", group, mounts, &[(own, none), (outer, "536870912\n")]);
            assert_eq!(root.available(), Some(512 << 20));
            let root = Root::new("v1-none", group, mounts, &[(own, none), (outer, none)]);
            assert_eq!(root.available(), None);
        }

        #[test]
        fn a_system_without_control_groups_has_no_limit() {
            assert_eq!(cgroup::available(Path::new("/nonexistent")), None);
            let root = Root::new("none", "", "", &[]);
            assert_eq!(root.available(), None);
        }
    }
}
