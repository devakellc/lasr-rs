//! A local dataset read when no file descriptor is left (D162): its files are
//! there, so that nothing is left out and the call ends with the error.

use std::fs::File;
use std::process::Command;

use lasrust_io::ept::{EptDataset, EptQuery, MissingUnits};

use super::missing::others;
use super::{SYNTHETIC, dataset, read, rows, sources};

const CHILD: &str = "LASRUST_TEST_EPT_FEW_DESCRIPTORS";

/// Starts this program again with few descriptors, to run the ignored test
/// below in a process of its own.
#[test]
fn no_descriptor_left_ends_the_run() {
    let mut child = Command::new("sh");
    child.args(["-c", "ulimit -n 64 && exec \"$0\" \"$@\""]);
    child.arg(std::env::current_exe().unwrap());
    child.args(["--ignored", "--exact", "--nocapture", "--test-threads=1"]);
    child.arg("descriptors::read_in_a_process_without_descriptors");
    let output = child.env(CHILD, "1").output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(text.contains("nothing was left out"), "{text}");
}

#[test]
#[ignore = "run by no_descriptor_left_ends_the_run"]
fn read_in_a_process_without_descriptors() {
    // Nothing to use up when the ignored tests are run by hand.
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let location = dataset(SYNTHETIC);
    let sources = sources();
    let everything = EptQuery::default();
    let whole = others(&[]);
    let ept = EptDataset::open(&sources, &location, MissingUnits::Skip).unwrap();
    // Without a descriptor first a page cannot be read, then, once the pages
    // are known, a tile.
    for _ in 0..2 {
        let mut held = Vec::new();
        while let Ok(file) = File::open(env!("CARGO_MANIFEST_DIR")) {
            held.push(file);
            assert!(held.len() < 100, "the limit is not kept");
        }
        let error = read(&ept, &sources, &everything).unwrap_err();
        let opening = EptDataset::open(&sources, &location, MissingUnits::Skip);
        drop(held);
        assert!(error.concerns_run(), "{error}");
        assert!(opening.unwrap_err().concerns_run());
        assert_eq!(ept.skipped().count(), 0, "{error}");
        ept.nodes(&sources, &everything).unwrap();
    }
    let clouds = read(&ept, &sources, &everything).unwrap();
    assert_eq!(rows(clouds.iter().map(|(_, c)| c)), whole);
    println!("nothing was left out");
}
