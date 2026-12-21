//! Reinterpretation of byte buffers as typed columns, and of typed columns as
//! bytes.
//!
//! This is one of the two modules of the workspace where `unsafe` code is
//! allowed (QR-15); the other is `platform` in lasr-engine. It holds no code
//! yet. When code is added here:
//!
//! - every `unsafe` block carries a `// SAFETY:` comment that states why it is
//!   sound, which `clippy::undocumented_unsafe_blocks` enforces;
//! - every function is covered by tests, and the nightly workflow runs the
//!   tests of this crate under Miri.
//!
//! The list of files allowed to contain `unsafe` is in
//! `crates/lasr-cli/tests/workspace_rules.rs`. Splitting this module into
//! several files means updating that list.
