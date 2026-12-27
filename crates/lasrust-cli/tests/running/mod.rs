//! A program that a test runs, for a limited time: a test that waits for ever holds
//! up every check. Included with `#[path]`, or as a module, by the tests of `lasrust`.

#![allow(dead_code)]

use std::io::Read;
use std::process::{Child, Command, ExitStatus, Output};
use std::sync::{Arc, Mutex};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::{Duration, Instant};

/// More than any of them takes on a slow machine under load: some take half a minute of
/// one CPU in a debug build, and ten programs may share it.
const LIMIT: Duration = Duration::from_secs(400);

type Text = Arc<Mutex<Vec<u8>>>;

/// Dropped, it is killed.
pub struct Running {
    child: Child,
    out: Text,
    error: Text,
    readers: Vec<JoinHandle<()>>,
    begun: Instant,
    limit: Duration,
}

/// Collects what comes out of a pipe, when there is one.
fn collect(pipe: Option<impl Read + Send + 'static>, readers: &mut Vec<JoinHandle<()>>) -> Text {
    let text = Text::default();
    if let Some(mut pipe) = pipe {
        let into = Arc::clone(&text);
        readers.push(spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(count @ 1..) = pipe.read(&mut bytes) {
                into.lock().unwrap().extend_from_slice(&bytes[..count]);
            }
        }));
    }
    text
}

impl Running {
    /// Reads the pipes of the child that it still has.
    pub fn of(mut child: Child) -> Self {
        let mut readers = Vec::new();
        Self {
            out: collect(child.stdout.take(), &mut readers),
            error: collect(child.stderr.take(), &mut readers),
            child,
            readers,
            begun: Instant::now(),
            limit: LIMIT,
        }
    }

    /// The same with another limit, for one that takes minutes.
    pub fn within(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Its standard error so far.
    pub fn error(&self) -> String {
        String::from_utf8_lossy(&self.error.lock().unwrap()).into_owned()
    }

    /// Sends it a signal. The shell has the command everywhere.
    #[cfg(unix)]
    pub fn kill(&self, signal: &str) {
        let kill = format!("kill -{signal} {}", self.id());
        let sent = Command::new("sh").args(["-c", &kill]).status().unwrap();
        assert!(sent.success());
    }

    /// Whether it runs.
    pub fn runs(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// Whether its time is over.
    pub fn is_late(&self) -> bool {
        self.begun.elapsed() > self.limit
    }

    /// Waits until its standard error holds a text.
    pub fn says(&mut self, text: &str) {
        while !self.error().contains(text) {
            self.wait_a_little(&format!("it does not say `{text}`"));
        }
    }

    /// Waits for its end.
    pub fn status(&mut self) -> ExitStatus {
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            self.wait_a_little("it does not end");
        }
    }

    /// Waits for its end, and gives what it wrote.
    pub fn end(mut self) -> Output {
        let status = self.status();
        for reader in self.readers.drain(..) {
            reader.join().unwrap();
        }
        let of = |text: &Text| std::mem::take(&mut *text.lock().unwrap());
        Output {
            status,
            stdout: of(&self.out),
            stderr: of(&self.error),
        }
    }

    /// A step of a loop that waits for something, which ends the test when its time is
    /// over.
    pub fn wait_a_little(&mut self, what: &str) {
        if self.is_late() {
            let _ = self.child.kill();
            panic!(
                "{what} within {:?}; its standard error: {}",
                self.limit,
                self.error()
            );
        }
        sleep(Duration::from_millis(2));
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Tries what goes wrong when a program has not come far enough, which nothing tells:
/// with a pause for it, and twice as long a one while `test` says that it was too short.
pub fn patiently(mut test: impl FnMut(Duration) -> bool) {
    let enough = (0..7).any(|doubled| test(Duration::from_millis(200 << doubled)));
    assert!(enough, "not even after a pause of 12.8 s");
}

/// These arguments, and for a plan or a run a budget when they have none: the default is
/// a part of the memory that is free, which a machine may have none of, and the plan
/// then warns of every chunk.
pub fn with_memory<'a>(arguments: &[&'a str]) -> Vec<&'a str> {
    let plans = arguments.iter().any(|a| ["plan", "run"].contains(a));
    let given = arguments.iter().any(|a| a.starts_with("--memory"));
    let own = (plans && !given).then_some("--memory=4G");
    arguments.iter().copied().chain(own).collect()
}

/// Runs a command whose streams are set, to its end.
pub fn output(command: &mut Command) -> Output {
    Running::of(command.spawn().expect("the program does not start")).end()
}

/// Whether this process was started to ignore a signal, as by `nohup` or in the
/// background of a shell without job control. A child keeps that, and `trap` in a
/// shell does not undo it: the shell outlives the signal.
#[cfg(unix)]
pub fn ignores(signal: &str) -> bool {
    let kill = format!("kill -{signal} $$; exit 0");
    let status = Command::new("sh").args(["-c", &kill]).status().unwrap();
    status.code() == Some(0)
}

/// A command that runs a program with a signal as if nobody had ignored it, or
/// `None`, said, where that cannot be had: where it is ignored, `perl` sets it back,
/// which macOS and most Linux systems have.
#[cfg(unix)]
pub fn heeding(signal: &str, program: &str) -> Option<Command> {
    if !ignores(signal) {
        return Some(Command::new(program));
    }
    let mut command = Command::new("perl");
    let script = format!("$SIG{{{signal}}} = 'DEFAULT'; exec {{$ARGV[0]}} @ARGV or exit 127");
    command.args(["-e", &script, program]);
    let has_perl = Command::new("perl").args(["-e", "1"]).status();
    if has_perl.is_ok_and(|status| status.success()) {
        return Some(command);
    }
    eprintln!("SIG{signal} is ignored here, and there is no perl: not tested");
    None
}
