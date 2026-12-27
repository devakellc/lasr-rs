//! The C interface of lasrust (BN-7): a thin layer over [`lasrust_engine::api`], whose
//! functions are those of `include/lasrust.h`. `docs/c-interface.md` has the rules for
//! whoever calls them.
//!
//! The two sorts of handles, and all that they do, are in `handle`, which is safe code.
//! `ffi` turns the pointers of a caller into references and texts, and back: the only
//! module of the crate that may hold `unsafe` (QR-15, D453).

#![deny(unsafe_code)]

// A panic that is caught is the end of a run; one that aborts is the end of the program.
#[cfg(panic = "abort")]
compile_error!("the C interface catches panics: build it with panic = \"unwind\"");

#[allow(unsafe_code)]
mod ffi;
mod handle;

pub use ffi::*;
