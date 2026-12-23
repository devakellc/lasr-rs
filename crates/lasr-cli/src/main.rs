//! Command line of lasr-rs: the `lasr` binary (section 9 of the
//! specification).
//!
//! It has `lasr version` (CL-3) and `lasr info` (CL-4); `lasr run` and `lasr
//! plan` come with phase 2a. What a command was asked for goes to standard
//! output, warnings and errors to standard error (CL-2), and the exit status
//! says which of three things happened (CL-1): 0, done; 1, the command failed;
//! 2, the command line is not one.
//!
//! A location may be a signed URL (IO-4). An argument that is refused is
//! repeated only when it can be the name of a command or an option; the
//! messages of lasr-io show a location without its query string and its
//! password, and a local path that cannot be opened, which may be a URL without
//! its scheme, without what could be either. The name of a file that was opened
//! is shown whole.

#![forbid(unsafe_code)]

use std::backtrace::{Backtrace, BacktraceStatus};
use std::ffi::OsString;
use std::io::{self, Write};
use std::panic::{self, PanicHookInfo};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Mutex, PoisonError};

use lasr_engine::{ByteSources, Environment, HttpSettings, Info, Location, printable};
use lexopt::{Arg, Parser, ValueExt};

const HELP: &str = "\
Usage:
  lasr info <source>... [--json]   print the headers of the sources and what
                                   their catalog holds, reading no point
  lasr version                     print the version, and the lasR commit
                                   that is followed
  lasr help                        print this text

A source is a LAS or LAZ file, COPC included, or a directory of such files; or
the only source is a .vpc file or the ept.json of an EPT dataset. All but a
directory may be given by an http, https or s3 URL.

A file or a directory that is missing or cannot be read is named on standard
error and the others are printed; the exit status is then 1. When a server, or
one that it redirects to, does not answer, does not finish its answers or is
overloaded for 3 files in a row and it gave none, its other files are named
without being asked for.
";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Version,
    Info { sources: Vec<Location>, json: bool },
}

/// Why a command ended without doing what it was asked.
enum Failure {
    /// The command line is invalid: exit status 2.
    Usage(String),
    /// The command failed: exit status 1.
    Failed(String),
    /// The result was printed, without the sources that could not be read, each
    /// of which was named: exit status 1.
    Incomplete,
    /// Standard output was closed by who read it: exit status 1, nothing said.
    Closed,
}

fn main() -> ExitCode {
    panic::set_hook(Box::new(tell_panic));
    let failure = match parse(std::env::args_os().skip(1)).and_then(run) {
        Ok(()) => return ExitCode::SUCCESS,
        Err(failure) => failure,
    };
    match failure {
        Failure::Usage(message) => {
            say(&format!("error: {message}"));
            say("`lasr help` lists the commands");
            ExitCode::from(2)
        }
        Failure::Failed(message) => {
            say(&format!("error: {message}"));
            ExitCode::from(1)
        }
        Failure::Incomplete | Failure::Closed => ExitCode::from(1),
    }
}

/// Tells of a panic, a defect of lasr-rs, on standard error: its place in the
/// code, once for each place, and what called it when `RUST_BACKTRACE` asks.
/// An error names the file it came with (EN-43) after that. The hook of the
/// standard library would print the message, which may repeat a part of a
/// location that no message shows (IO-4), and act on the terminal.
fn tell_panic(info: &PanicHookInfo<'_>) {
    static TOLD: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let place = info
        .location()
        .map_or_else(|| "an unknown place".into(), ToString::to_string);
    let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    if told.contains(&place) {
        return;
    }
    say(&format!(
        "internal error: a panic at {place}, a defect of lasr-rs to be reported"
    ));
    let trace = Backtrace::capture();
    if trace.status() == BacktraceStatus::Captured {
        trace.to_string().lines().for_each(say);
    }
    told.push(place);
}

/// Prints a line on standard error, with nothing in it that acts on the
/// terminal. There is nowhere to say that this failed.
fn say(line: &str) {
    let _ = writeln!(io::stderr(), "{}", printable(line));
}

/// The command that the arguments, without the name of the program, give.
fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Command, Failure> {
    let mut parser = Parser::from_args(arguments);
    let command = match next(&mut parser)? {
        None => return Err(usage("no command is given")),
        Some(Given::Option(name)) => match name.as_str() {
            "-h" | "--help" => Command::Help,
            "-V" | "--version" => Command::Version,
            _ => return Err(unknown_option(&name)),
        },
        Some(Given::Value(name)) => match name.to_str() {
            Some("help") => Command::Help,
            Some("version") => Command::Version,
            Some("info") => return parse_info(&mut parser),
            Some(name @ ("run" | "plan")) => {
                return Err(usage(format!(
                    "`lasr {name}` is not built yet: it comes with phase 2a"
                )));
            }
            name => {
                let named = name.filter(|n| is_name(n)).map(|n| format!(" `{n}`"));
                return Err(usage(format!(
                    "unknown command{}",
                    named.unwrap_or_default()
                )));
            }
        },
    };
    match next(&mut parser)? {
        None => Ok(command),
        Some(_) => Err(usage("this command takes no argument")),
    }
}

/// The arguments of `lasr info`, in any order.
fn parse_info(parser: &mut Parser) -> Result<Command, Failure> {
    let mut sources = Vec::new();
    let mut json = false;
    while let Some(given) = next(parser)? {
        match given {
            Given::Option(name) if name == "--json" => json = true,
            Given::Option(name) if name == "-h" || name == "--help" => return Ok(Command::Help),
            Given::Option(name) => return Err(unknown_option(&name)),
            Given::Value(value) => sources.push(location(value)?),
        }
    }
    if sources.is_empty() {
        return Err(usage("`lasr info` needs at least one source"));
    }
    Ok(Command::Info { sources, json })
}

/// The location an argument names. One that is not Unicode can only be a
/// local path.
fn location(value: OsString) -> Result<Location, Failure> {
    match value.string() {
        Ok(text) => Location::parse(&text).map_err(|e| usage(e.to_string())),
        Err(lexopt::Error::NonUnicodeValue(value)) => Ok(Location::Local(PathBuf::from(value))),
        Err(_) => Err(usage("an argument cannot be read")),
    }
}

/// An argument: an option by its name, with its dashes, or a value.
enum Given {
    Option(String),
    Value(OsString),
}

/// The options there are. None takes a value.
const OPTIONS: &[&str] = &["--json", "--help", "-h", "--version", "-V"];

/// The next argument. An option with a value, `--json=yes`, is an error, and so
/// are options of one letter that are joined, `-hV`.
fn next(parser: &mut Parser) -> Result<Option<Given>, Failure> {
    let given = match parser.next() {
        Ok(None) => return Ok(None),
        Ok(Some(Arg::Long(name))) => Given::Option(format!("--{name}")),
        Ok(Some(Arg::Short(name))) => Given::Option(format!("-{name}")),
        Ok(Some(Arg::Value(value))) => return Ok(Some(Given::Value(value))),
        // The messages of lexopt quote the argument.
        Err(_) => return Err(usage("an option cannot be read")),
    };
    match (given, parser.optional_value()) {
        (Given::Option(name), Some(_)) if OPTIONS.contains(&name.as_str()) => Err(usage(format!(
            "the option `{name}` takes no value and is not joined with another"
        ))),
        (Given::Option(name), Some(_)) => Err(unknown_option(&name)),
        (Given::Value(_), Some(_)) => Err(usage("an argument cannot be read")),
        (given, None) => Ok(Some(given)),
    }
}

fn usage(message: impl Into<String>) -> Failure {
    Failure::Usage(message.into())
}

fn unknown_option(name: &str) -> Failure {
    usage(if is_option(name) {
        format!("unknown option `{name}`")
    } else {
        "unknown option".into()
    })
}

/// Whether a word can be the name of an option, and so be repeated.
fn is_option(word: &str) -> bool {
    word.starts_with('-') && is_name(word.trim_start_matches('-'))
}

/// Whether a word can be the name of a command: a short one, of letters and
/// dashes. Anything else may be a location or a secret.
fn is_name(word: &str) -> bool {
    (1..=20).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
}

fn run(command: Command) -> Result<(), Failure> {
    match command {
        Command::Help => print(HELP),
        Command::Version => print(&version()),
        Command::Info { sources, json } => {
            let bytes = ByteSources::new(HttpSettings::default(), Environment::from_process());
            let info = Info::read(&sources, &bytes).map_err(|e| Failure::Failed(e.to_string()))?;
            for warning in info.warnings() {
                say(&format!("warning: {warning}"));
            }
            for unreadable in info.unreadable() {
                say(&format!("error: {unreadable}"));
            }
            if json {
                print(&(info.to_json() + "\n"))?;
            } else {
                print(&info.to_string())?;
            }
            match info.unreadable().len() {
                0 => Ok(()),
                _ => Err(Failure::Incomplete),
            }
        }
    }
}

/// What `lasr version` prints (CL-3): the version and whether network access
/// is compiled in, then the lasR commit.
fn version() -> String {
    let remote = if lasr_engine::REMOTE { "on" } else { "off" };
    format!(
        "lasr {} (remote: {remote})\nfollows lasR {}, commit {}\n",
        lasr_engine::VERSION,
        lasr_engine::LASR_VERSION,
        lasr_engine::LASR_COMMIT
    )
}

/// Writes the result of a command to standard output (CL-2). One that was not
/// written whole is a failure: a script must not take half a JSON for one.
fn print(text: &str) -> Result<(), Failure> {
    let mut out = io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|e| match e.kind() {
            io::ErrorKind::BrokenPipe => Failure::Closed,
            _ => Failure::Failed(format!("cannot write to standard output: {e}")),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(arguments: &[&str]) -> Result<Command, String> {
        parse(arguments.iter().map(OsString::from)).map_err(|failure| match failure {
            Failure::Usage(message) => message,
            Failure::Failed(_) | Failure::Incomplete | Failure::Closed => {
                panic!("not a usage error")
            }
        })
    }

    fn info(sources: &[&str], json: bool) -> Command {
        Command::Info {
            sources: sources
                .iter()
                .map(|s| Location::parse(s).unwrap())
                .collect(),
            json,
        }
    }

    #[test]
    fn remote_feature_matches_lasr_engine() {
        assert_eq!(lasr_engine::REMOTE, cfg!(feature = "remote"));
    }

    /// What the test below runs in a process of its own.
    #[test]
    #[ignore = "it is run by another test, in a process of its own"]
    fn panics_in_threads() {
        // The arguments are those of the tests, which are no command.
        let _ = main();
        for i in 0..3 {
            let thread = std::thread::spawn(move || panic!("thread {i} at ?sig=SECRET"));
            assert!(thread.join().is_err());
        }
        assert!(std::thread::spawn(|| panic!("another")).join().is_err());
    }

    /// A panic is told by its place alone, once for each.
    #[test]
    fn a_panic_is_told_without_its_message() {
        for backtrace in ["0", "1"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::panics_in_threads", "--ignored"])
                .arg("--nocapture")
                .env("RUST_BACKTRACE", backtrace)
                .output()
                .unwrap();
            assert!(output.status.success());
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(!error.contains("SECRET"), "{error}");
            let start = "internal error: a panic at ";
            let told: Vec<&str> = error.lines().filter(|l| l.starts_with(start)).collect();
            assert_eq!(told.len(), 2, "{error}");
            assert!(told.iter().all(|line| line.contains("main.rs:")), "{error}");
            assert_eq!(error.contains("\n   0: "), backtrace == "1", "{error}");
        }
    }

    #[test]
    fn commands_and_their_arguments() {
        for help in [
            &["help"][..],
            &["--help"],
            &["-h"],
            &["info", "a.las", "-h"],
        ] {
            assert_eq!(parsed(help), Ok(Command::Help));
        }
        for version in [["version"], ["--version"], ["-V"]] {
            assert_eq!(parsed(&version), Ok(Command::Version));
        }
        assert_eq!(parsed(&["info", "a.las"]), Ok(info(&["a.las"], false)));
        for json in [
            ["info", "--json", "a.las", "b"],
            ["info", "a.las", "--json", "b"],
            ["info", "a.las", "b", "--json"],
        ] {
            assert_eq!(parsed(&json), Ok(info(&["a.las", "b"], true)));
        }
        // After `--`, a name that starts with a dash is a source.
        assert_eq!(
            parsed(&["info", "--", "--json"]),
            Ok(info(&["--json"], false))
        );
    }

    #[test]
    fn refusals_name_the_option_and_never_quote_a_value() {
        for (arguments, message) in [
            (&[][..], "no command is given"),
            (&["ifno", "a.las"], "unknown command `ifno`"),
            (&["info"], "`lasr info` needs at least one source"),
            (&["info", "--json"], "`lasr info` needs at least one source"),
            (&["info", "--jsn", "a.las"], "unknown option `--jsn`"),
            (&["info", "-j", "a.las"], "unknown option `-j`"),
            (
                &["info", "--json=secret", "a"],
                "the option `--json` takes no value and is not joined with another",
            ),
            (&["info", "--k=secret", "a"], "unknown option `--k`"),
            (&["info", "-ksecret", "a"], "unknown option `-k`"),
            (
                &["-Vh"],
                "the option `-V` takes no value and is not joined with another",
            ),
            (
                &["info", "-hx"],
                "the option `-h` takes no value and is not joined with another",
            ),
            (&["--secret1"], "unknown option"),
            (&["https://h/a.laz?sig=secret"], "unknown command"),
            (&["version", "secret"], "this command takes no argument"),
            (
                &["run", "a.json"],
                "`lasr run` is not built yet: it comes with phase 2a",
            ),
        ] {
            assert_eq!(parsed(arguments), Err(message.to_owned()), "{arguments:?}");
        }
        // A location that cannot be parsed is an invalid command line, and is
        // shown without what may be a secret (IO-4).
        for bad in ["gs://b/a.laz?secret", "https://?secret", "/vsizip/a", ""] {
            let message = parsed(&["info", bad]).unwrap_err();
            assert!(!message.contains("secret"), "{message}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_unicode_is_a_local_path() {
        use std::os::unix::ffi::OsStringExt;
        let name = OsString::from_vec(b"a\xff.las".to_vec());
        let arguments = [OsString::from("info"), name.clone()];
        let Ok(Command::Info { sources, .. }) = parse(arguments) else {
            panic!("refused");
        };
        assert_eq!(sources, [Location::Local(name.into())]);
    }
}
