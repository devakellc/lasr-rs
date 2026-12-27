//! What `platform` asks the operating system (AR-5), on the system the tests
//! run on. The numbers are checked against what the test itself does, so that a
//! wrong unit or a wrong field shows. This is a process of its own, and its
//! tests run one after the other where they would disturb each other.

use std::hint::black_box;
use std::sync::Mutex;

use lasrust_engine::platform::{available_memory, process_memory, total_memory};

const MIB: u64 = 1 << 20;

static MEMORY: Mutex<()> = Mutex::new(());

/// Memory that is written, with bytes that no system compresses away.
fn touched(bytes: u64) -> Vec<u64> {
    let mut state = 1u64;
    let words = (0..bytes / 8).map(|_| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    });
    words.collect()
}

/// 128 MiB is far less than any machine that builds this has, and far more
/// than the tests hold beside.
#[test]
fn resident_memory_follows_what_is_held() {
    let _alone = MEMORY.lock().unwrap();
    let before = process_memory().unwrap();
    assert!(before.resident >= MIB / 2, "{before:?}");
    assert!(before.resident <= 512 * MIB, "{before:?}");
    assert!(before.peak >= before.resident, "{before:?}");
    // Physical memory, not addresses: nothing here held as much before.
    assert!(before.peak <= 64 * MIB, "{before:?}");

    let held = black_box(touched(128 * MIB));
    let with = process_memory().unwrap();
    let grown = with.resident.saturating_sub(before.resident);
    assert!(
        (100 * MIB..160 * MIB).contains(&grown),
        "{before:?} {with:?}"
    );
    assert!(with.peak >= with.resident, "{with:?}");

    drop(black_box(held));
    let after = process_memory().unwrap();
    let freed = with.resident.saturating_sub(after.resident);
    // An allocator may keep it, but the peak stays.
    assert!(freed <= 160 * MIB, "{with:?} {after:?}");
    assert!(after.peak >= before.resident + 100 * MIB, "{after:?}");
    assert!(
        after.peak <= before.peak + 200 * MIB,
        "{before:?} {after:?}"
    );
}

/// A machine that runs this has more than 64 MiB available and less than 16
/// TiB: a count of pages or of KiB taken for bytes is below or above. Others may have
/// nearly all of it for a moment.
#[test]
fn available_memory_is_in_bytes() {
    let _alone = MEMORY.lock().unwrap();
    let mut available = available_memory().unwrap();
    for _ in 0..50 {
        if available >= 64 * MIB {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        available = available_memory().unwrap();
    }
    assert!((64 * MIB..16 << 40).contains(&available), "{available}");
    let total = total_memory().unwrap();
    assert!((available..16 << 40).contains(&total), "{total}");
}
