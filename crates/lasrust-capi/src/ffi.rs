//! The functions of `include/lasrust.h`, and the only `unsafe` code of the crate (QR-15).
//!
//! What a caller has to keep to is what the header and `docs/c-interface.md` say, and is
//! all that the safety of these functions rests on: a pointer is null or what its type
//! says, a text ends with a zero byte and does not change during the call, and a handle
//! was made here and is not freed yet. The handles are only ever shared (`&`), also by the
//! functions that take them without `const`, since other threads may use them meanwhile;
//! what changes in them is behind a lock.

use std::any::Any;
use std::ffi::{CStr, CString, c_char, c_void};
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::OnceLock;
use std::time::Duration;

use lasrust_engine::api::{LASR_VERSION, Location, Options, Pipeline, REMOTE, Run, VERSION};

use crate::handle::{Asked, Refusal, c_text};
pub use crate::handle::{
    LASRUST_COMPLETED, LASRUST_ENDED, LASRUST_EVENT, LASRUST_FAILED, LASRUST_INCOMPLETE,
    LASRUST_QUIET, LASRUST_REFUSED, LASRUST_RUNNING, LASRUST_STOPPED, PipelineHandle, RunHandle,
};

/// Does `work`. No panic leaves it, which would end the program: `broken` has the message
/// of one, and gives the value in its place.
fn guard<T>(broken: impl FnOnce(&str) -> T, work: impl FnOnce() -> T) -> T {
    let work = || {
        #[cfg(test)]
        tests::panic_when_asked();
        work()
    };
    // What a panic can leave half done is behind locks and cells that say so, or is
    // dropped.
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(value) => value,
        Err(payload) => {
            let value = broken(&format!("a defect of lasrust: {}", message(&*payload)));
            // To drop it could panic again. What came of that is left where it is, since to
            // drop it could panic too.
            if let Err(second) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                mem::forget(second);
            }
            value
        }
    }
}

fn message(payload: &(dyn Any + Send)) -> &str {
    let text = payload.downcast_ref::<&str>().copied();
    let string = || payload.downcast_ref::<String>().map(String::as_str);
    text.or_else(string).unwrap_or("a panic without a message")
}

fn pointer(text: Option<&CStr>) -> *const c_char {
    text.map_or(ptr::null(), CStr::as_ptr)
}

/// A handle of the caller, or `None` for a null.
///
/// # Safety
///
/// `handle` is null, or [`give`] made it and nobody frees it during `'a`.
unsafe fn shared<'a, T>(handle: *const T) -> Option<&'a T> {
    // SAFETY: by the contract of this function it is null or points to a value that is
    // alive; there is no `&mut` to one, see the top of the module.
    unsafe { handle.as_ref() }
}

/// Gives a value to the caller, who frees it with the function for it.
fn give<T>(handle: T) -> *mut T {
    Box::into_raw(Box::new(handle))
}

/// A text of the caller, called `what` in the error.
///
/// # Safety
///
/// `text` is null, or a text with a zero byte at its end that nobody changes or frees
/// during `'a`.
unsafe fn text<'a>(text: *const c_char, what: &str) -> Result<&'a str, String> {
    if text.is_null() {
        return Err(format!("{what} is null"));
    }
    // SAFETY: it is not null, and the rest is the contract of this function.
    let text = unsafe { CStr::from_ptr(text) };
    text.to_str()
        .map_err(|error| format!("{what} is not UTF-8: {error}"))
}

/// The version of this library.
#[unsafe(no_mangle)]
pub extern "C" fn lasrust_version() -> *const c_char {
    static TEXT: OnceLock<CString> = OnceLock::new();
    guard(
        |_| ptr::null(),
        || TEXT.get_or_init(|| c_text(VERSION)).as_ptr(),
    )
}

/// The version of lasR that it follows.
#[unsafe(no_mangle)]
pub extern "C" fn lasrust_reference_version() -> *const c_char {
    static TEXT: OnceLock<CString> = OnceLock::new();
    guard(
        |_| ptr::null(),
        || TEXT.get_or_init(|| c_text(LASR_VERSION)).as_ptr(),
    )
}

/// Whether servers can be read.
#[unsafe(no_mangle)]
pub extern "C" fn lasrust_has_remote() -> i32 {
    REMOTE.into()
}

/// Gives a pipeline, or what stands in its place.
fn pipeline(read: impl FnOnce() -> Result<Pipeline, Refusal>) -> *mut PipelineHandle {
    guard(
        |error| give(PipelineHandle::new(Err(error.to_owned().into()))),
        || give(PipelineHandle::new(read())),
    )
}

/// A pipeline from its JSON text.
///
/// # Safety
///
/// `json` is null or a text that ends with a zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_pipeline_from_text(json: *const c_char) -> *mut PipelineHandle {
    pipeline(|| {
        // SAFETY: by the contract of this function; the text is not used after it.
        let json = unsafe { text(json, "the text of the pipeline") }?;
        Ok(Pipeline::from_text(json)?)
    })
}

/// A pipeline from a file.
///
/// # Safety
///
/// `path` is null or a text that ends with a zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_pipeline_from_file(path: *const c_char) -> *mut PipelineHandle {
    pipeline(|| {
        // SAFETY: by the contract of this function; the text is not used after it.
        let path = unsafe { text(path, "the name of the file of the pipeline") }?;
        Ok(Pipeline::from_file(path)?)
    })
}

/// Why it is none, or null.
///
/// # Safety
///
/// `pipeline` is null or a pipeline of this library that is not freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_pipeline_error(pipeline: *const PipelineHandle) -> *const c_char {
    // SAFETY: by the contract of this function.
    match unsafe { shared(pipeline) } {
        Some(pipeline) => pointer(pipeline.refusal().map(|refusal| &*refusal.error)),
        None => c"the pipeline is null".as_ptr(),
    }
}

/// The line of the error, from 1, or 0.
///
/// # Safety
///
/// As for [`lasrust_pipeline_error`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_pipeline_error_line(pipeline: *const PipelineHandle) -> u64 {
    // SAFETY: by the contract of this function.
    let refusal = unsafe { shared(pipeline) }.and_then(PipelineHandle::refusal);
    refusal.map_or(0, |refusal| refusal.line)
}

/// The column of the error, from 1, or 0.
///
/// # Safety
///
/// As for [`lasrust_pipeline_error`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_pipeline_error_column(pipeline: *const PipelineHandle) -> u64 {
    // SAFETY: by the contract of this function.
    let refusal = unsafe { shared(pipeline) }.and_then(PipelineHandle::refusal);
    refusal.map_or(0, |refusal| refusal.column)
}

/// The stage of the error, from 1, or 0.
///
/// # Safety
///
/// As for [`lasrust_pipeline_error`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_pipeline_error_stage(pipeline: *const PipelineHandle) -> u64 {
    // SAFETY: by the contract of this function.
    let refusal = unsafe { shared(pipeline) }.and_then(PipelineHandle::refusal);
    refusal.map_or(0, |refusal| refusal.stage)
}

/// What it does and needs, as JSON, or null.
///
/// # Safety
///
/// As for [`lasrust_pipeline_error`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_pipeline_describe(
    pipeline: *const PipelineHandle,
) -> *const c_char {
    // SAFETY: by the contract of this function.
    pointer(unsafe { shared(pipeline) }.and_then(PipelineHandle::json))
}

/// Frees it. The runs that were started with it go on.
///
/// # Safety
///
/// `pipeline` is null or a pipeline of this library, and nobody uses it any more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_pipeline_free(pipeline: *mut PipelineHandle) {
    if pipeline.is_null() {
        return;
    }
    // SAFETY: it is not null, so `give` made it from a box, and nobody has it after this.
    let pipeline = unsafe { Box::from_raw(pipeline) };
    guard(|_| (), || drop(pipeline));
}

/// Gives a run, or what stands in its place.
fn run(begin: impl FnOnce() -> Result<Run, String>) -> *mut RunHandle {
    guard(
        |error| give(RunHandle::ended(LASRUST_FAILED, error)),
        || give(RunHandle::new(begin())),
    )
}

/// # Safety
///
/// `pipeline` as for [`lasrust_pipeline_error`]; `options` is null or a text that ends with a
/// zero byte.
unsafe fn begin(
    pipeline: *const PipelineHandle,
    options: *const c_char,
    start: fn(Pipeline, Options) -> Run,
) -> *mut RunHandle {
    run(|| {
        // SAFETY: by the contract of this function.
        let pipeline = unsafe { shared(pipeline) }.ok_or("the pipeline is null")?;
        let options = match options.is_null() {
            true => None,
            // SAFETY: by the contract of this function; the text is not used after it.
            false => Some(unsafe { text(options, "the text of the options") }?),
        };
        pipeline.begin(options, start)
    })
}

/// Starts a run.
///
/// # Safety
///
/// `pipeline` as for [`lasrust_pipeline_error`]; `options` is null or a text that ends with a
/// zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_start(
    pipeline: *const PipelineHandle,
    options: *const c_char,
) -> *mut RunHandle {
    // SAFETY: the contract is the same.
    unsafe { begin(pipeline, options, Run::start) }
}

/// Starts to plan a run.
///
/// # Safety
///
/// As for [`lasrust_run_start`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_plan(
    pipeline: *const PipelineHandle,
    options: *const c_char,
) -> *mut RunHandle {
    // SAFETY: the contract is the same.
    unsafe { begin(pipeline, options, Run::plan) }
}

/// Starts to read the headers of sources.
///
/// # Safety
///
/// `sources` is null or an array of `count` pointers, each null or a text that ends with a
/// zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_info(
    sources: *const *const c_char,
    count: usize,
) -> *mut RunHandle {
    run(|| {
        if sources.is_null() && count > 0 {
            return Err("the sources are null".to_owned());
        }
        let source = |n: usize| {
            // SAFETY: `n` is less than `count`, the length of the array.
            let name = unsafe { *sources.add(n) };
            // SAFETY: by the contract of this function; the text is not used after it.
            let name = unsafe { text(name, &format!("source {}", n + 1)) }?;
            Location::parse(name).map_err(|error| error.to_string())
        };
        let sources: Vec<_> = (0..count).map(source).collect::<Result<_, _>>()?;
        Ok(Run::info(&sources))
    })
}

/// Waits for the next event.
///
/// # Safety
///
/// `run` is null or a run of this library that is not freed; `event` is null or points to
/// a pointer that can be written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_next(
    run: *mut RunHandle,
    milliseconds: u32,
    event: *mut *const c_char,
) -> i32 {
    let give = |text: *const c_char| {
        if !event.is_null() {
            // SAFETY: it is not null, and by the contract it can be written.
            unsafe { event.write(text) }
        }
    };
    give(ptr::null());
    // SAFETY: by the contract of this function.
    let Some(run) = (unsafe { shared(run.cast_const()) }) else {
        return LASRUST_ENDED;
    };
    let wait = Duration::from_millis(milliseconds.into());
    guard(
        |_| LASRUST_ENDED,
        || run.next(wait, |text| give(text.as_ptr())),
    )
}

/// The values of an attribute of the points that the last event gives, or null.
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_column(run: *const RunHandle, column: usize) -> *const c_void {
    // SAFETY: by the contract of this function.
    let column = match unsafe { shared(run) } {
        Some(run) => guard(|_| None, || run.column(column)),
        None => None,
    };
    column.map_or(ptr::null(), <*const u8>::cast)
}

/// Asks it to stop.
///
/// # Safety
///
/// `run` is null or a run of this library that is not freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_stop(run: *const RunHandle) {
    // SAFETY: by the contract of this function.
    if let Some(run) = unsafe { shared(run) } {
        guard(|_| (), || run.stop());
    }
}

/// Waits for its end, and says how it ended.
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_wait(run: *const RunHandle) -> i32 {
    // SAFETY: by the contract of this function.
    match unsafe { shared(run) } {
        Some(run) => guard(|_| LASRUST_FAILED, || run.wait()),
        None => LASRUST_REFUSED,
    }
}

/// How it ended, or [`LASRUST_RUNNING`].
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_kind(run: *const RunHandle) -> i32 {
    // SAFETY: by the contract of this function.
    match unsafe { shared(run) } {
        Some(run) => guard(|_| LASRUST_FAILED, || run.kind()),
        None => LASRUST_REFUSED,
    }
}

/// # Safety
///
/// As for [`lasrust_run_stop`].
unsafe fn of_run(run: *const RunHandle, which: Asked) -> *const c_char {
    let error = |text: &'static CStr| match which {
        Asked::Error => text.as_ptr(),
        _ => ptr::null(),
    };
    // SAFETY: by the contract of this function.
    match unsafe { shared(run) } {
        Some(run) => guard(
            |_| error(c"a defect of lasrust: a panic"),
            || pointer(run.text(which)),
        ),
        None => error(c"the run is null"),
    }
}

/// Why it is not completed, or null.
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_error(run: *const RunHandle) -> *const c_char {
    // SAFETY: the contract is the same.
    unsafe { of_run(run, Asked::Error) }
}

/// The result as JSON, or null.
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_result(run: *const RunHandle) -> *const c_char {
    // SAFETY: the contract is the same.
    unsafe { of_run(run, Asked::Result) }
}

/// The report as JSON, or null.
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_report(run: *const RunHandle) -> *const c_char {
    // SAFETY: the contract is the same.
    unsafe { of_run(run, Asked::Report) }
}

/// The plan as JSON, or null.
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_plan_json(run: *const RunHandle) -> *const c_char {
    // SAFETY: the contract is the same.
    unsafe { of_run(run, Asked::PlanJson) }
}

/// The plan for a person, or null.
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_plan_text(run: *const RunHandle) -> *const c_char {
    // SAFETY: the contract is the same.
    unsafe { of_run(run, Asked::PlanText) }
}

/// The headers as JSON, or null.
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_info_json(run: *const RunHandle) -> *const c_char {
    // SAFETY: the contract is the same.
    unsafe { of_run(run, Asked::InfoJson) }
}

/// The headers for a person, or null.
///
/// # Safety
///
/// As for [`lasrust_run_stop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_info_text(run: *const RunHandle) -> *const c_char {
    // SAFETY: the contract is the same.
    unsafe { of_run(run, Asked::InfoText) }
}

/// Stops it when it goes on, waits for its end, and frees it.
///
/// # Safety
///
/// `run` is null or a run of this library, and nobody uses it any more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lasrust_run_free(run: *mut RunHandle) {
    if run.is_null() {
        return;
    }
    // SAFETY: it is not null, so `give` made it from a box, and nobody has it after this.
    let run = unsafe { Box::from_raw(run) };
    guard(|_| (), || run.free());
}

/// These touch no file and start no thread, so that Miri runs them (the nightly workflow).
#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::panic::panic_any;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use lasrust_engine::api::Event;

    thread_local!(static ASKED: Cell<bool> = const { Cell::new(false) });

    pub(super) fn panic_when_asked() {
        if ASKED.take() {
            panic!("of the test");
        }
    }

    /// Calls a function whose work panics.
    fn broken<T>(call: impl FnOnce() -> T) -> T {
        ASKED.set(true);
        let value = call();
        assert!(!ASKED.take(), "nothing guards it");
        value
    }

    fn read(text: *const c_char) -> Option<String> {
        // SAFETY: the tests pass what the library gave just now.
        let text = (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) })?;
        Some(text.to_str().unwrap().to_owned())
    }

    const GOOD: &CStr = c"{\"processing\": {}, \"pipeline\": [{\"algoname\": \"build_catalog\", \"files\": [\"a.las\"]}, {\"algoname\": \"reader\"}, {\"algoname\": \"summarise\"}]}";

    /// The seven texts, in the order of the header.
    fn texts(run: *const RunHandle) -> [Option<String>; 7] {
        // SAFETY: the tests pass null or a run that is there.
        unsafe {
            [
                lasrust_run_error(run),
                lasrust_run_result(run),
                lasrust_run_report(run),
                lasrust_run_plan_json(run),
                lasrust_run_plan_text(run),
                lasrust_run_info_json(run),
                lasrust_run_info_text(run),
            ]
        }
        .map(read)
    }

    #[test]
    fn the_versions_are_there() {
        assert_eq!(read(lasrust_version()).as_deref(), Some(VERSION));
        assert_eq!(
            read(lasrust_reference_version()).as_deref(),
            Some(LASR_VERSION)
        );
        assert_eq!(lasrust_has_remote(), i32::from(REMOTE));
    }

    #[test]
    fn null_is_an_error_and_no_crash() {
        let none = ptr::null::<PipelineHandle>();
        // SAFETY: every function takes null.
        unsafe {
            assert!(read(lasrust_pipeline_error(none)).unwrap().contains("null"));
            assert_eq!(lasrust_pipeline_error_line(none), 0);
            assert_eq!(lasrust_pipeline_error_column(none), 0);
            assert_eq!(lasrust_pipeline_error_stage(none), 0);
            assert!(lasrust_pipeline_describe(none).is_null());
            lasrust_pipeline_free(ptr::null_mut());

            for run in [
                lasrust_run_start(none, ptr::null()),
                lasrust_run_plan(none, ptr::null()),
                lasrust_run_info(ptr::null(), 1),
                lasrust_run_info([c"a.las".as_ptr(), ptr::null()].as_ptr(), 2),
                ptr::null_mut(),
            ] {
                assert_eq!(lasrust_run_kind(run), LASRUST_REFUSED);
                assert_eq!(lasrust_run_wait(run), LASRUST_REFUSED);
                assert_eq!(lasrust_run_next(run, 1000, ptr::null_mut()), LASRUST_ENDED);
                assert!(lasrust_run_column(run, 0).is_null());
                let [error, others @ ..] = texts(run);
                assert!(error.unwrap().contains("null"));
                assert_eq!(others, [const { None }; 6]);
                lasrust_run_stop(run);
                lasrust_run_free(run);
            }
        }
    }

    #[test]
    fn what_is_no_pipeline_says_why_and_where() {
        // SAFETY: the texts end with a zero byte, and each handle is freed once.
        unsafe {
            for (made, error, line, stage) in [
                (lasrust_pipeline_from_text(ptr::null()), "null", 0, 0),
                (lasrust_pipeline_from_file(ptr::null()), "null", 0, 0),
                (lasrust_pipeline_from_text(c"\xff{}".as_ptr()), "UTF-8", 0, 0),
                (lasrust_pipeline_from_file(c"\xff".as_ptr()), "UTF-8", 0, 0),
                (lasrust_pipeline_from_text(c"{\n \"pipeline\": [".as_ptr()), "", 2, 0),
                (
                    lasrust_pipeline_from_text(c"{\"processing\": {}, \"pipeline\": [{\"algoname\": \"build_catalog\", \"files\": [\"a.las\"]}, {\"algoname\": \"reader\"}, {\"algoname\": \"no_such\"}]}".as_ptr()),
                    "no_such",
                    0,
                    3,
                ),
            ] {
                let said = read(lasrust_pipeline_error(made)).unwrap();
                assert!(said.contains(error), "{said}");
                assert_eq!(lasrust_pipeline_error_line(made), line, "{said}");
                assert_eq!(lasrust_pipeline_error_column(made) > 0, line > 0, "{said}");
                assert_eq!(lasrust_pipeline_error_stage(made), stage, "{said}");
                assert!(lasrust_pipeline_describe(made).is_null());
                // The run that is started with it has the same error.
                let run = lasrust_run_start(made, ptr::null());
                assert_eq!(lasrust_run_kind(run), LASRUST_REFUSED);
                assert_eq!(texts(run)[0].as_ref(), Some(&said));
                lasrust_run_free(run);
                lasrust_pipeline_free(made);
            }
        }
    }

    #[test]
    fn options_that_are_none_refuse_the_run() {
        // SAFETY: as above.
        unsafe {
            let pipeline = lasrust_pipeline_from_text(GOOD.as_ptr());
            assert!(lasrust_pipeline_error(pipeline).is_null());
            let described = lasrust_pipeline_describe(pipeline);
            assert!(read(described).unwrap().contains("summarise"));
            for (options, error) in [
                (c"{\"thread\": 2}", "thread"),
                (c"[", ""),
                (c"\xff", "UTF-8"),
            ] {
                let run = lasrust_run_start(pipeline, options.as_ptr());
                assert_eq!(lasrust_run_wait(run), LASRUST_REFUSED);
                let said = texts(run)[0].clone().unwrap();
                assert!(said.contains(error), "{said}");
                lasrust_run_free(run);
            }
            // The text is where it was, and as it was.
            assert_eq!(lasrust_pipeline_describe(pipeline), described);
            assert!(read(described).unwrap().contains("summarise"));
            lasrust_pipeline_free(pipeline);
        }
    }

    /// An event is there until the next call, whatever else is asked meanwhile, and a zero
    /// byte in it does not cut it.
    #[test]
    fn events_come_one_after_the_other() {
        let events = ["a", "b\0c", "d"].map(|text| Event::Text(text.to_owned()));
        let run = give(RunHandle::with_events(events));
        let mut event = ptr::null();
        // SAFETY: the handle is freed once, at the end.
        unsafe {
            for text in ["a", "b\u{fffd}c"] {
                assert_eq!(lasrust_run_next(run, 0, &raw mut event), LASRUST_EVENT);
                assert_eq!(lasrust_run_kind(run), LASRUST_COMPLETED);
                assert_eq!(lasrust_run_wait(run), LASRUST_COMPLETED);
                let _ = texts(run);
                lasrust_run_stop(run);
                let said = read(event).unwrap();
                assert!(said.contains(text) || said.contains("b\\u0000c"), "{said}");
            }
            // Who does not want it says so.
            assert_eq!(lasrust_run_next(run, 0, ptr::null_mut()), LASRUST_EVENT);
            assert_eq!(lasrust_run_next(run, 0, &raw mut event), LASRUST_ENDED);
            assert!(event.is_null());
            lasrust_run_free(run);
        }
    }

    /// Handles are shared by threads, as the header allows it: no function has one for
    /// itself but that which frees it. Miri finds one that has.
    #[test]
    fn threads_ask_at_once() {
        fn may_be_shared<T: Send + Sync>() {}
        may_be_shared::<RunHandle>();
        may_be_shared::<PipelineHandle>();

        struct Shared(*mut RunHandle);
        // SAFETY: a `RunHandle` is `Sync`, and it is freed when the threads are gone.
        unsafe impl Sync for Shared {}

        let events = (0..20).map(|n| Event::Warning(n.to_string()));
        let shared = Shared(give(RunHandle::with_events(events)));
        std::thread::scope(|scope| {
            let shared = &shared;
            for _ in 0..2 {
                scope.spawn(move || {
                    let run = shared.0;
                    for _ in 0..5 {
                        // SAFETY: as above.
                        unsafe {
                            lasrust_run_stop(run);
                            assert_eq!(lasrust_run_kind(run), LASRUST_COMPLETED);
                        }
                        assert_eq!(texts(run)[0].as_deref(), Some("none"));
                    }
                });
            }
            let mut event = ptr::null();
            for n in 0..20 {
                // SAFETY: as above, and only this thread takes events.
                unsafe {
                    assert_eq!(lasrust_run_next(shared.0, 0, &raw mut event), LASRUST_EVENT);
                }
                assert!(read(event).unwrap().contains(&n.to_string()));
            }
        });
        // SAFETY: the threads are gone.
        unsafe { lasrust_run_free(shared.0) }
    }

    /// Nor does one of what a panic carries, when that is dropped.
    #[test]
    #[cfg_attr(
        miri,
        ignore = "what the second panic carries is left behind, by design"
    )]
    fn a_panic_that_panics_again_is_an_error() {
        struct Again(Arc<AtomicUsize>);
        impl Drop for Again {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
                panic_any(0);
            }
        }
        let dropped = Arc::new(AtomicUsize::new(0));
        let again = Again(dropped.clone());
        let said = guard(str::to_owned, || panic_any(again));
        assert_eq!(said, "a defect of lasrust: a panic without a message");
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
    }

    /// No panic leaves a function, and what is never null is not.
    #[test]
    fn a_panic_is_an_error() {
        let none = ptr::null::<PipelineHandle>();
        // SAFETY: as above.
        unsafe {
            assert!(broken(|| lasrust_version()).is_null());
            assert!(broken(|| lasrust_reference_version()).is_null());
            let pipeline = broken(|| lasrust_pipeline_from_text(GOOD.as_ptr()));
            let error = read(lasrust_pipeline_error(pipeline)).unwrap();
            assert_eq!(error, "a defect of lasrust: of the test");
            broken(|| lasrust_pipeline_free(pipeline));
            let pipeline = broken(|| lasrust_pipeline_from_file(c"none".as_ptr()));
            assert_eq!(read(lasrust_pipeline_error(pipeline)).unwrap(), error);
            lasrust_pipeline_free(pipeline);

            for run in [
                broken(|| lasrust_run_start(none, ptr::null())),
                broken(|| lasrust_run_plan(none, ptr::null())),
                broken(|| lasrust_run_info(ptr::null(), 0)),
            ] {
                assert_eq!(lasrust_run_kind(run), LASRUST_FAILED);
                assert_eq!(texts(run)[0].as_ref(), Some(&error));
                assert_eq!(broken(|| lasrust_run_kind(run)), LASRUST_FAILED);
                assert_eq!(broken(|| lasrust_run_wait(run)), LASRUST_FAILED);
                assert_eq!(
                    broken(|| lasrust_run_next(run, 0, ptr::null_mut())),
                    LASRUST_ENDED
                );
                assert!(
                    read(broken(|| lasrust_run_error(run)))
                        .unwrap()
                        .contains("a defect")
                );
                assert!(broken(|| lasrust_run_result(run)).is_null());
                assert!(broken(|| lasrust_run_column(run, 0)).is_null());
                broken(|| lasrust_run_stop(run));
                broken(|| lasrust_run_free(run));
            }
        }
    }
}
