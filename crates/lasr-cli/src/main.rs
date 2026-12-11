//! Command line of lasr-rs: the `lasr` binary.
//!
//! For now it prints its version. Commands come with later work packages:
//! `lasr info` in phase 1, `lasr run` in phase 2a.

#![forbid(unsafe_code)]

/// The line `lasr` prints: name, version, and whether network access is
/// compiled in.
fn version_line() -> String {
    let remote = if lasr_engine::REMOTE { "on" } else { "off" };
    format!("lasr {} (remote: {remote})", lasr_engine::VERSION)
}

fn main() {
    println!("{}", version_line());
}

#[cfg(test)]
mod tests {
    use super::version_line;

    #[test]
    fn version_line_names_binary_and_version() {
        let expected = format!("lasr {} ", env!("CARGO_PKG_VERSION"));
        assert!(version_line().starts_with(&expected), "{}", version_line());
    }

    #[test]
    fn remote_feature_matches_lasr_engine() {
        assert_eq!(lasr_engine::REMOTE, cfg!(feature = "remote"));
    }
}
