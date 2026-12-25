//! The sizes of the windows of tops.

use std::fmt;

/// The window of a point by its value: the same for all, or from a table (FX-31). It
/// is a diameter, in the unit of the coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct Windows {
    /// One or more.
    table: Vec<f64>,
    min: f64,
    step: f64,
}

/// Why some numbers are no windows.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum WindowsError {
    /// A window is not a finite number above 0.
    Window(f64),
    /// A table has no window.
    Empty,
    /// The value of the first window of a table is not finite.
    Min(f64),
    /// The step of a table is not a finite number above 0.
    Step(f64),
}

impl fmt::Display for WindowsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Window(v) => write!(f, "a window must be a number above 0, not {v}"),
            Self::Empty => write!(f, "a table of windows must have one or more"),
            Self::Min(v) => write!(f, "a table of windows must begin at a number, not {v}"),
            Self::Step(v) => write!(
                f,
                "the step of a table of windows must be a number above 0, not {v}"
            ),
        }
    }
}

impl std::error::Error for WindowsError {}

fn positive(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

impl Windows {
    /// The same window for every point.
    ///
    /// # Errors
    ///
    /// When it is not a finite number above 0.
    pub fn fixed(window: f64) -> Result<Self, WindowsError> {
        Self::table(0.0, 1.0, vec![window])
    }

    /// The windows at the values `min`, `min + step`, and so on. Between two values the
    /// window lies on the line between theirs; below the first value it is the first,
    /// above the last the last.
    ///
    /// # Errors
    ///
    /// When there is none, or one is not a finite number above 0, when `step` is not
    /// one either, or `min` is not finite.
    pub fn table(min: f64, step: f64, windows: Vec<f64>) -> Result<Self, WindowsError> {
        if windows.is_empty() {
            return Err(WindowsError::Empty);
        }
        if let Some(&window) = windows.iter().find(|&&window| !positive(window)) {
            return Err(WindowsError::Window(window));
        }
        if !min.is_finite() {
            return Err(WindowsError::Min(min));
        }
        if !positive(step) {
            return Err(WindowsError::Step(step));
        }
        Ok(Self {
            table: windows,
            min,
            step,
        })
    }

    /// The window of a value; the first for one that is not a number.
    pub fn at(&self, value: f64) -> f64 {
        let last = self.table.len() - 1;
        let position = (value - self.min) / self.step;
        if position.is_nan() || position <= 0.0 {
            return self.table[0];
        }
        if position >= last as f64 {
            return self.table[last];
        }
        let i = position as usize;
        let part = position - i as f64;
        let (a, b) = (self.table[i], self.table[i + 1]);
        // Between the two in its last bit too, so that none is above the largest.
        (a * (1.0 - part) + b * part).clamp(a.min(b), a.max(b))
    }

    /// The largest window. Half of it is the buffer that a chunk needs for the tops of
    /// the whole (EN-15).
    pub fn largest(&self) -> f64 {
        self.table.iter().copied().fold(0.0, f64::max)
    }

    /// The smallest window that this value or a higher one has.
    pub fn smallest_from(&self, value: f64) -> f64 {
        let windows = self.table.iter().enumerate();
        let above = windows.filter(|&(i, _)| self.min + i as f64 * self.step > value);
        above.map(|(_, &w)| w).fold(self.at(value), f64::min)
    }

    /// The smallest window.
    pub(super) fn smallest(&self) -> f64 {
        self.table.iter().copied().fold(f64::INFINITY, f64::min)
    }
}
