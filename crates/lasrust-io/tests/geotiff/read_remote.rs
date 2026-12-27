//! What a window of a remote raster costs: its strips and tiles are asked for
//! together, and the scheduler merges what lies close (IO-10).

use lasrust_io::geotiff::GeoTiff;
use lasrust_io::{ByteSources, Environment, HttpSettings};

use super::read::{DATA, Made, file, gdal, longs, open, shorts, whole};
use super::test_server::{Fault, TestServer};
use super::*;

/// The connections are closed before the server stops (Windows).
struct Remote(ByteSources, TestServer);

impl Drop for Remote {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl Remote {
    fn start() -> Self {
        let sources = ByteSources::new(HttpSettings::default(), Environment::default());
        Self(sources, TestServer::start())
    }

    fn open(&self, bytes: Vec<u8>) -> Result<GeoTiff, lasrust_io::Error> {
        // One object stays as it is.
        let path = format!("/{}.tif", self.1.seen().len());
        self.1.put(&path, bytes);
        let location = Location::parse(&self.1.url(&path)).unwrap();
        GeoTiff::open(self.0.open(&location).unwrap())
    }
}

#[test]
fn a_remote_raster_reads_as_a_local_one() {
    let remote = Remote::start();
    for (name, said) in gdal() {
        if said["refused"].is_null() {
            let near = open(file(&name)).unwrap();
            let far = remote.open(file(&name)).unwrap();
            for band in 1..=near.band_count() {
                let bits = |t| {
                    whole(t, band)
                        .iter()
                        .map(|v| v.to_bits())
                        .collect::<Vec<_>>()
                };
                assert!(bits(&far) == bits(&near), "{name}");
            }
        }
    }
}

/// `rows` strips of one row of bytes, each the number of its row and column.
fn strips(rows: u32, cols: u32) -> Made {
    let places: Vec<u32> = (0..rows).map(|r| DATA * 4 + r * cols).collect();
    let mut made = Made::new()
        .with(256, 4, longs(&[cols]))
        .with(257, 4, longs(&[rows]))
        .with(278, 3, shorts(&[1]))
        .with(273, 4, longs(&places))
        .with(279, 4, longs(&vec![cols; rows as usize]));
    made.data = vec![0; DATA as usize * 3];
    made.data
        .extend((0..rows).flat_map(|r| (0..cols).map(move |c| (r * 7 + c) as u8)));
    made
}

fn requests(rows: u32, cols: u32, window: [std::ops::Range<u32>; 2]) -> usize {
    let remote = Remote::start();
    let tiff = remote.open(strips(rows, cols).bytes()).unwrap();
    let before = remote.1.seen().len();
    let [r, c] = window;
    let mut cells = vec![0.0; r.len() * c.len()];
    tiff.read(1, r.clone(), c.clone(), &mut cells).unwrap();
    let expected = r.flat_map(|r| c.clone().map(move |c| f32::from((r * 7 + c) as u8)));
    assert!(expected.eq(cells));
    remote.1.seen().len() - before
}

#[test]
fn strips_side_by_side_are_one_request() {
    // The tables of 400 strips lie in the start of the file, which is held.
    assert_eq!(requests(400, 3000, [0..400, 100..1100]), 1);
    // A column: what lies between is read too when it is short.
    assert_eq!(requests(400, 3000, [0..400, 5..6]), 1);
    // Else a request for each row, side by side: more than 64 KiB apart.
    assert_eq!(requests(60, 80_000, [0..60, 40_000..40_001]), 60);
}

/// Cells far from each other are asked for side by side: the server answers none before
/// it has all requests.
#[test]
fn windows_in_many_places_are_asked_for_together() {
    let remote = Remote::start();
    let tiff = remote.open(strips(60, 80_000).bytes()).unwrap();
    let before = remote.1.seen().len();
    let windows: Vec<_> = (0..8_u32)
        .map(|at| [at * 7..at * 7 + 1, at * 9_000..at * 9_000 + 2])
        .collect();
    remote.1.faults_any(vec![Fault::Hold(8); 8]);
    let mut cells = vec![0.0; 16];
    tiff.read_parts(1, &windows, &mut cells).unwrap();
    let expected = windows
        .iter()
        .flat_map(|[r, c]| c.clone().map(|c| f32::from((r.start * 7 + c) as u8)));
    assert!(expected.eq(cells));
    assert_eq!(remote.1.seen().len() - before, 8);
}

/// Of two damaged strips the first is told, whichever arrives first.
#[test]
fn damage_of_a_remote_raster() {
    let remote = Remote::start();
    let mut made = strips(60, 80_000);
    made = made.with(259, 3, shorts(&[5]));
    let message = |bytes| {
        let tiff = remote.open(bytes)?;
        let mut cells = vec![0.0; 60 * 80_000];
        tiff.read(1, 0..60, 0..80_000, &mut cells)
    };
    for _ in 0..5 {
        let message = message(made.bytes()).unwrap_err().to_string();
        assert!(message.contains("its strip 0, at byte"), "{message}");
    }
    // One that ends too early.
    let mut bytes = strips(60, 80_000).bytes();
    bytes.truncate(bytes.len() - 1);
    let message = message(bytes).unwrap_err().to_string();
    assert!(message.contains("within a strip or tile"), "{message}");
}
