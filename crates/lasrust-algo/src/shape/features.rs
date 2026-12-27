//! The features of a shape that the stage `svd` records, by lasR's letters.

use std::fmt;

use lasrust_core::{Attribute, Scaling, StorageType};

use super::Shape;

/// A letter, the names of its attributes, and their description.
type Feature = (char, &'static [&'static str], &'static str);

/// The letters in the order in which lasR records them, each with the names of its
/// attributes and the description that lasR gives them.
const ALL: [Feature; 11] = [
    (
        'C',
        &[
            "coeff00", "coeff01", "coeff02", "coeff10", "coeff11", "coeff12", "coeff20", "coeff21",
            "coeff22",
        ],
        "Principal component coefficient",
    ),
    ('E', &["lambda1", "lambda2", "lambda3"], ""),
    ('a', &["anisotropy"], "anisotropy"),
    ('p', &["planarity"], "planarity"),
    ('s', &["sphericity"], "sphericity"),
    ('l', &["linearity"], "linearity"),
    ('o', &["omnivariance"], "omnivariance"),
    ('c', &["curvature"], "curvature"),
    ('e', &["eigensum"], "sum of eigen values"),
    ('i', &["inclination"], "angle with vertical (degree)"),
    ('n', &["normalX", "normalY", "normalZ"], ""),
];

/// The descriptions that differ within a letter.
fn description(letter: char, place: usize, of_all: &str) -> String {
    match letter {
        'E' => format!("Eigen value {}", place + 1),
        'n' => format!("{} component of normal vector", ["x", "y", "z"][place]),
        _ => of_all.to_owned(),
    }
}

/// Which features are recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Features(u16);

/// A letter that stands for no feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownFeature(pub char);

impl fmt::Display for UnknownFeature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no feature has the letter '{}'", self.0.escape_debug())
    }
}

impl std::error::Error for UnknownFeature {}

impl Features {
    /// The most values that there are.
    pub const MOST: usize = 23;

    /// Those of these letters, in any order; `*` is all of them.
    ///
    /// # Errors
    ///
    /// The first letter that is none.
    pub fn parse(letters: &str) -> Result<Self, UnknownFeature> {
        letters.chars().try_fold(Self::default(), |found, letter| {
            let place = ALL.iter().position(|(of, ..)| *of == letter);
            match (letter, place) {
                ('*', _) => Ok(Self((1 << ALL.len()) - 1)),
                (_, Some(place)) => Ok(Self(found.0 | 1 << place)),
                (_, None) => Err(UnknownFeature(letter)),
            }
        })
    }

    fn each(self) -> impl Iterator<Item = &'static Feature> {
        let all = ALL.iter().enumerate();
        all.filter(move |(place, _)| self.0 >> place & 1 == 1)
            .map(|(_, feature)| feature)
    }

    /// Whether there are none.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// How many values there are.
    pub fn count(self) -> usize {
        self.each().map(|(_, names, _)| names.len()).sum()
    }

    /// The places that a stage has for the values of a point: 1, 2, 4, 8, 16 or 32, so that
    /// an array of one of few sizes holds them.
    pub fn places(self) -> usize {
        self.count().next_power_of_two()
    }

    /// The names of the attributes, in lasR's order.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        self.each().flat_map(|(_, names, _)| names.iter().copied())
    }

    /// The attributes, of type `f32` and in lasR's order.
    pub fn attributes(self) -> Vec<Attribute> {
        let of_letter = |&(letter, names, of_all): &'static Feature| {
            names.iter().enumerate().map(move |(place, name)| {
                let description = description(letter, place, of_all);
                Attribute::new(*name, StorageType::F32, Scaling::IDENTITY, description)
            })
        };
        self.each().flat_map(of_letter).collect()
    }

    /// Writes the values of a shape to the first places of `values`, in the order of the
    /// attributes. `always_up` turns the normal alone, and not the direction of λ3 in
    /// `coeff`, as in lasR.
    ///
    /// # Panics
    ///
    /// When there are fewer places than values.
    pub fn write(self, shape: &Shape, always_up: bool, values: &mut [f32]) {
        let mut places = values.iter_mut();
        let mut put = |v: f64| {
            let place = places.next().expect("a place for each value");
            // One not a number for all: its bits differ from processor to processor.
            *place = if v.is_nan() { f32::NAN } else { v as f32 };
        };
        for (letter, ..) in self.each() {
            match letter {
                // By rows: an axis, along the directions of the three values.
                'C' => {
                    for axis in 0..3 {
                        shape.directions.iter().for_each(|of| put(of[axis]));
                    }
                }
                'E' => shape.values.into_iter().for_each(&mut put),
                'a' => put(shape.anisotropy()),
                'p' => put(shape.planarity()),
                's' => put(shape.sphericity()),
                'l' => put(shape.linearity()),
                'o' => put(shape.omnivariance()),
                'c' => put(shape.curvature()),
                'e' => put(shape.eigensum()),
                'i' => put(shape.inclination()),
                _ => shape.normal(always_up).into_iter().for_each(&mut put),
            }
        }
    }
}
