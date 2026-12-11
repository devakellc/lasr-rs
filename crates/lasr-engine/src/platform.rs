//! Calls to the operating system that the standard library does not offer:
//! memory available and used, the memory limit of a control group, interrupt
//! signals (AR-5). Work package P2a-4 fills it in.
//!
//! This is one of the two modules of the workspace where `unsafe` code is
//! allowed (QR-15); the other is `cast` in lasr-core. It holds no code yet.
//! Every `unsafe` block added here carries a `// SAFETY:` comment that states
//! why it is sound, which `clippy::undocumented_unsafe_blocks` enforces.
//!
//! The list of files allowed to contain `unsafe` is in
//! `crates/lasr-cli/tests/workspace_rules.rs`. Splitting this module into
//! several files, for example one per operating system, means updating that
//! list.
