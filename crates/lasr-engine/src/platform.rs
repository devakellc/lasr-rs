//! Calls to the operating system that the standard library does not offer:
//! memory available and used, the memory limit of a control group, interrupt
//! signals (AR-5).
//!
//! - [`available_memory`] is what a budget is made from (EN-22), the smaller of
//!   what the system reports and the limit of the control group;
//! - [`process_memory`] is what the process holds now and held at most (EN-28);
//! - [`Interrupt`] says that the user asked the program to stop (EN-45).
//!
//! Every number is one of bytes. A number that the system does not tell is
//! `None`, never a guess.
//!
//! This is one of the two modules of the workspace where `unsafe` code is
//! allowed (QR-15); the other is `cast` in lasr-core. Every `unsafe` block
//! carries a `// SAFETY:` comment that states why it is sound, which
//! `clippy::undocumented_unsafe_blocks` enforces.
//!
//! The list of files allowed to contain `unsafe` is in
//! `crates/lasr-cli/tests/workspace_rules.rs`. Splitting this module into
//! several files, for example one per operating system, means updating that
//! list.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

/// The memory that the process may use: the smaller of what the system says is
/// available and the limit of the control group of the process, where there is
/// one (EN-22). `None` when neither can be told.
pub fn available_memory() -> Option<u64> {
    #[cfg(target_os = "linux")]
    let limit = cgroup::limit(std::path::Path::new("/"));
    #[cfg(not(target_os = "linux"))]
    let limit = None;
    match (system::available(), limit) {
        (Some(available), Some(limit)) => Some(available.min(limit)),
        (available, limit) => available.or(limit),
    }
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

/// Whether an interrupt came since [`Interrupt::listen`].
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
/// Whether there is an [`Interrupt`].
static LISTENING: AtomicBool = AtomicBool::new(false);

/// Listens to the interrupt signal, `SIGINT` on Unix, Ctrl-C and Ctrl-Break on
/// Windows, until it is dropped (EN-45). The first interrupt is noted, and the
/// program goes on, to stop as after an error. A second one ends the program at
/// once, as if nobody listened: it may be stuck where nothing is checked.
///
/// This is for a program. A library called from R or Python leaves the signal
/// to them.
#[derive(Debug)]
pub struct Interrupt {
    handler: system::Handler,
}

impl Interrupt {
    /// Starts to listen. On Unix a signal that the process was started to
    /// ignore, as a shell starts what runs in the background, stays ignored.
    ///
    /// # Errors
    ///
    /// Somebody listens already, or the system refuses.
    pub fn listen() -> io::Result<Self> {
        if LISTENING.swap(true, Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the interrupt signal is listened to already",
            ));
        }
        INTERRUPTED.store(false, Ordering::SeqCst);
        match system::Handler::install() {
            Ok(handler) => Ok(Self { handler }),
            Err(error) => {
                LISTENING.store(false, Ordering::SeqCst);
                Err(error)
            }
        }
    }

    /// Whether an interrupt came.
    pub fn is_set(&self) -> bool {
        INTERRUPTED.load(Ordering::SeqCst)
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        // The handler first: a `listen` of another thread may come between.
        self.handler.remove();
        LISTENING.store(false, Ordering::SeqCst);
    }
}

/// The handler of `SIGINT`.
#[cfg(unix)]
mod signal {
    use std::io;
    use std::mem::MaybeUninit;
    use std::ptr;
    use std::sync::atomic::Ordering;

    use super::INTERRUPTED;

    pub(super) struct Handler {
        /// What was done with the signal before, none once it is so again, or
        /// when it was ignored and still is.
        previous: Option<libc::sigaction>,
    }

    impl std::fmt::Debug for Handler {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Handler").finish_non_exhaustive()
        }
    }

    /// It only stores a flag, one of the few things that a handler may do.
    extern "C" fn note(_signal: libc::c_int) {
        INTERRUPTED.store(true, Ordering::SeqCst);
    }

    impl Handler {
        pub(super) fn install() -> io::Result<Self> {
            let previous = exchange(None)?;
            if previous.sa_sigaction == libc::SIG_IGN {
                return Ok(Self { previous: None });
            }
            // SAFETY: `sigaction` is a C structure of integers, a set of
            // signals and, on Linux, an optional function, for all of which
            // zero bytes are a value: no flag, the empty set, no function.
            let mut action: libc::sigaction = unsafe { MaybeUninit::zeroed().assume_init() };
            action.sa_sigaction = note as *const () as libc::sighandler_t;
            // After the first signal the default action is back, which ends
            // the program; calls that the signal finds waiting go on.
            action.sa_flags = libc::SA_RESETHAND | libc::SA_RESTART;
            exchange(Some(&action))?;
            Ok(Self {
                previous: Some(previous),
            })
        }

        pub(super) fn remove(&mut self) {
            if let Some(previous) = self.previous.take() {
                // There is nobody to tell that it failed, which it cannot: the
                // same call with the same signal succeeded before.
                let _ = exchange(Some(&previous));
            }
        }
    }

    /// Has `SIGINT` end the program again, whatever it was started with.
    #[cfg(test)]
    pub(super) fn reset() {
        // SAFETY: zero bytes are a value (see `install`), and `SIG_DFL` is 0.
        let action: libc::sigaction = unsafe { MaybeUninit::zeroed().assume_init() };
        exchange(Some(&action)).unwrap();
    }

    /// Sets what is done with `SIGINT`, unless `action` is `None`, and gives
    /// what was done with it before.
    fn exchange(action: Option<&libc::sigaction>) -> io::Result<libc::sigaction> {
        let new = action.map_or(ptr::null(), ptr::from_ref);
        let mut old = MaybeUninit::<libc::sigaction>::zeroed();
        // SAFETY: `new` is null, which changes nothing, or a valid action that
        // lives through the call, whose handler is `note`, which is safe in a
        // signal handler, or one that the system gave here before; `old` is
        // memory of the right size and alignment to write to.
        let status = unsafe { libc::sigaction(libc::SIGINT, new, old.as_mut_ptr()) };
        if status != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call succeeded, so it wrote the old action; zero bytes,
        // which it started from, are a value too (see `install`).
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

/// The limits of the control groups of the process, of version 1 and 2, read
/// from the files of the kernel.
#[cfg(target_os = "linux")]
mod cgroup {
    use std::fs;
    use std::path::{Component, Path, PathBuf};

    /// The smallest limit of the control group of the process and of those that
    /// it is in, as far as they can be seen; `None` when there is none. `root`
    /// is `/`, or a directory that stands for it in a test.
    pub(super) fn limit(root: &Path) -> Option<u64> {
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
                let file = match controllers {
                    "" => "memory.max",
                    list if list.split(',').any(|c| c == "memory") => "memory.limit_in_bytes",
                    _ => return None,
                };
                mounts
                    .iter()
                    .filter(|mount| mount.holds(controllers))
                    .filter_map(|mount| smallest(root, mount, group, file))
                    .min()
            })
            .min()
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

    /// The smallest limit from the group down to what is mounted. A container
    /// sees its own group as the root of the mount, whatever its path is
    /// called: a path that is not below what is mounted stands for it.
    fn smallest(root: &Path, mount: &Mount, group: &Path, file: &str) -> Option<u64> {
        let below = group
            .strip_prefix(&mount.group)
            .ok()
            .filter(|path| path.components().all(|c| matches!(c, Component::Normal(_))))
            .unwrap_or(Path::new(""));
        let at = root.join(mount.at.strip_prefix("/").unwrap_or(&mount.at));
        below
            .ancestors()
            .filter_map(|path| {
                // "max" is no limit, as is the number near 2⁶³ of version 1,
                // which is more than any system has. The root has no file.
                let text = fs::read_to_string(at.join(path).join(file)).ok()?;
                text.trim().parse::<u64>().ok()
            })
            .filter(|&limit| limit < NO_LIMIT)
            .min()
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
    use std::sync::atomic::Ordering;

    use windows_sys::Win32::Foundation::{BOOL, FALSE, TRUE};
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    use super::{INTERRUPTED, ProcessMemory};

    pub(super) fn available() -> Option<u64> {
        // SAFETY: a structure of integers, which zero bytes are a value of.
        let mut status: MEMORYSTATUSEX = unsafe { MaybeUninit::zeroed().assume_init() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `status` says how long it is, and lives through the call.
        let done = unsafe { GlobalMemoryStatusEx(&raw mut status) };
        (done != FALSE).then_some(status.ullAvailPhys)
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
        let first = matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT)
            && !INTERRUPTED.swap(true, Ordering::SeqCst);
        if first { TRUE } else { FALSE }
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
    #[cfg(windows)]
    #[test]
    fn the_first_interrupt_is_noted_and_the_second_ends_the_program() {
        use windows_sys::Win32::Foundation::{FALSE, TRUE};
        use windows_sys::Win32::System::Console::{
            CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT,
        };

        use super::Interrupt;
        use super::system::note;

        // SAFETY: the handler may be called at any time, by any thread.
        let send = |event| unsafe { note(event) };
        for event in [CTRL_C_EVENT, CTRL_BREAK_EVENT] {
            let interrupt = Interrupt::listen().unwrap();
            assert!(Interrupt::listen().is_err());
            assert_eq!(send(CTRL_CLOSE_EVENT), FALSE);
            assert!(!interrupt.is_set());
            assert_eq!(send(event), TRUE);
            assert!(interrupt.is_set());
            assert_eq!(send(event), FALSE);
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

        use crate::platform::{Interrupt, signal};
        use crate::runner::{Error, Pool, Runner};

        /// Which part this process plays, when it is the child of a test.
        const PART: &str = "LASR_TEST_INTERRUPT";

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
            // The tests may run where the signal is ignored, as a script starts what
            // it runs in the background.
            if part != "ignored" {
                signal::reset();
            }
            let interrupt = Interrupt::listen().unwrap();
            assert!(Interrupt::listen().is_err());
            assert!(!interrupt.is_set());
            match part.as_str() {
                "run" => {
                    let (pool, _) = Pool::global(1.try_into().unwrap()).unwrap();
                    let released = AtomicBool::new(false);
                    let is_set = || interrupt.is_set();
                    let release = || released.store(true, Ordering::SeqCst);
                    let mut runner = Runner::new(&pool, 1);
                    runner.interrupted = &is_set;
                    runner.release = &release;
                    let outcome = runner.run(&[1, 1], &[], |chunk| {
                        say(&format!("chunk {}", chunk.index()));
                        // A read that only the release ends.
                        while !released.load(Ordering::SeqCst) {
                            thread::sleep(Duration::from_millis(1));
                        }
                        chunk.check()
                    });
                    let failure = outcome.error.unwrap();
                    assert!(matches!(failure.error, Error::Interrupted));
                    std::process::exit(failure.error.exit_status().into());
                }
                "stuck" => {
                    say("ready");
                    while !interrupt.is_set() {
                        thread::sleep(Duration::from_millis(1));
                    }
                    say("noted");
                    loop {
                        thread::sleep(Duration::from_secs(1));
                    }
                }
                "ignored" => {
                    say("ready");
                    // The parent sends the signal, then closes the input.
                    std::io::stdin().lines().for_each(drop);
                    std::process::exit(if interrupt.is_set() { 1 } else { 42 });
                }
                "dropped" => {
                    drop(interrupt);
                    drop(Interrupt::listen().unwrap());
                    say("ready");
                    loop {
                        thread::sleep(Duration::from_secs(1));
                    }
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
                    shell.args(["-c", "trap '' INT; exec \"$0\" \"$@\""]);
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

            fn interrupt(&self) {
                let id = self.child.id().to_string();
                let status = Command::new("kill").args(["-INT", &id]).status().unwrap();
                assert!(status.success());
            }

            fn end(mut self) -> ExitStatus {
                drop(self.child.stdin.take());
                self.child.wait().unwrap()
            }
        }

        const SIGINT: i32 = 2;

        #[test]
        fn it_ends_a_run_with_status_130() {
            let mut playing = Playing::start("run");
            playing.wait_for("chunk 0");
            playing.interrupt();
            assert_eq!(playing.end().code(), Some(130));
        }

        #[test]
        fn a_second_one_ends_a_program_that_is_stuck() {
            let mut playing = Playing::start("stuck");
            playing.wait_for("ready");
            playing.interrupt();
            playing.wait_for("noted");
            playing.interrupt();
            assert_eq!(playing.end().signal(), Some(SIGINT));
        }

        #[test]
        fn it_stays_ignored_where_it_was() {
            let mut playing = Playing::start("ignored");
            playing.wait_for("ready");
            playing.interrupt();
            assert_eq!(playing.end().code(), Some(42));
        }

        #[test]
        fn it_ends_the_program_when_nobody_listens_any_more() {
            let mut playing = Playing::start("dropped");
            playing.wait_for("ready");
            playing.interrupt();
            assert_eq!(playing.end().signal(), Some(SIGINT));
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
                let root =
                    std::env::temp_dir().join(format!("lasr-cgroup-{}-{name}", std::process::id()));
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

            fn limit(&self) -> Option<u64> {
                cgroup::limit(&self.0)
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
        fn the_smallest_limit_of_nested_groups_holds() {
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
                assert_eq!(root.limit(), expected, "{own}{slice}");
            }
            // The group of a job that was removed: those around it count.
            let root = Root::new(
                "removed",
                "0::/user.slice/job.scope (deleted)\n",
                V2,
                &files("5\n", "2147483648\n"),
            );
            assert_eq!(root.limit(), Some(2 << 30));
        }

        #[test]
        fn a_container_sees_its_group_as_the_root() {
            let file = [("sys/fs/cgroup/memory.max", "268435456\n")];
            for (name, group, mounted) in [
                ("namespace", "0::/\n", "/"),
                ("above", "0::/../other\n", "/"),
                ("elsewhere", "0::/docker/abc\n", "/docker/abc"),
                ("unrelated", "0::/docker/abc\n", "/kubepods/x"),
            ] {
                let mounts = V2.replace("0:30 /", &format!("0:30 {mounted}"));
                let root = Root::new(name, group, &mounts, &file);
                assert_eq!(root.limit(), Some(256 << 20), "{name}");
            }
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
            assert_eq!(root.limit(), Some(512 << 20));
            let root = Root::new("v1-none", group, mounts, &[(own, none), (outer, none)]);
            assert_eq!(root.limit(), None);
        }

        #[test]
        fn a_system_without_control_groups_has_no_limit() {
            assert_eq!(cgroup::limit(Path::new("/nonexistent")), None);
            let root = Root::new("none", "", "", &[]);
            assert_eq!(root.limit(), None);
        }
    }
}
