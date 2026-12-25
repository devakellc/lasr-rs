//! The features of a GeoJSON file against those that lasR wrote, as `golden.py` keeps them
//! (`tests/golden/README.md`): the head of the layer, then each feature by its place on the
//! map, with its attributes and its number. Of a feature with a number lasr-rs has that number
//! as an attribute too (D456, V475): it must be there, and is then left out.
//!
//! What a deviation names is left out: the file, or in it `#features`, `#ids` (the numbers
//! and the order), `#header:<member>` and `#attribute:<name>`. With `#z` the heights of lasR
//! may be cut to 1/1000 (V386). Where the features are named,
//! some of them are others: the rest is compared, which is most of them.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

/// Of the features of a file whose features a deviation names, how many of 100 lasR has too.
const SHARED: usize = 90;

/// A feature as it is compared.
#[derive(Clone, Debug)]
struct Feature {
    id: Option<u64>,
    /// Its place in the file.
    place: usize,
    kind: String,
    /// Polygons of rings of positions; a point is a ring of one position.
    parts: Vec<Vec<Vec<Vec<f64>>>>,
    properties: BTreeMap<String, Value>,
}

fn numbers(position: &Value) -> Result<Vec<f64>, String> {
    let all = position.as_array().ok_or("a position is no array")?;
    let each = all.iter().map(|n| n.as_f64().ok_or("no number"));
    Ok(each.collect::<Result<_, _>>()?)
}

fn several<T>(of: &Value, each: impl Fn(&Value) -> Result<T, String>) -> Result<Vec<T>, String> {
    let all = of.as_array().ok_or("coordinates are no array")?;
    all.iter().map(each).collect()
}

/// The order of positions: by X and Y to 10⁻⁶, below which two programs may round apart, and
/// then by Z.
fn order(a: &[f64], b: &[f64]) -> Ordering {
    let place = |p: &[f64]| [0, 1].map(|i| (p[i] * 1e6).round());
    let (pa, pb) = (place(a), place(b));
    let by_place = pa[0].total_cmp(&pb[0]).then(pa[1].total_cmp(&pb[1]));
    by_place.then_with(|| match (a.get(2), b.get(2)) {
        (Some(a), Some(b)) => a.total_cmp(b),
        (a, b) => a.is_some().cmp(&b.is_some()),
    })
}

/// The first difference in order of two lists, or that of their lengths.
fn by_each<T>(a: &[T], b: &[T], each: impl Fn(&T, &T) -> Ordering) -> Ordering {
    let differ = a.iter().zip(b).map(|(a, b)| each(a, b)).find(|o| o.is_ne());
    differ.unwrap_or(a.len().cmp(&b.len()))
}

type Ring = Vec<Vec<f64>>;

fn order_rings(a: &Ring, b: &Ring) -> Ordering {
    by_each(a, b, |a, b| order(a, b))
}

fn order_polygons(a: &[Ring], b: &[Ring]) -> Ordering {
    by_each(a, b, order_rings)
}

/// A closed ring from its smallest position on, in its direction (`ring_form`).
fn ring(of: &Value) -> Result<Ring, String> {
    let mut ring = several(of, numbers)?;
    let last = ring.pop().ok_or("a ring without a position")?;
    if ring.first() != Some(&last) {
        return Err("a ring that is not closed".into());
    }
    let smallest = (0..ring.len()).min_by(|&a, &b| order(&ring[a], &ring[b]));
    ring.rotate_left(smallest.unwrap_or(0));
    ring.push(ring[0].clone());
    Ok(ring)
}

fn polygon(of: &Value) -> Result<Vec<Ring>, String> {
    let mut rings = several(of, ring)?;
    if let Some((_, holes)) = rings.split_first_mut() {
        holes.sort_by(order_rings);
    }
    Ok(rings)
}

fn feature(place: usize, of: &Value) -> Result<Feature, String> {
    let geometry = &of["geometry"];
    let (kind, at) = (&geometry["type"], &geometry["coordinates"]);
    let parts = match kind.as_str() {
        Some("Point") => vec![vec![vec![numbers(at)?]]],
        Some("Polygon") => vec![polygon(at)?],
        Some("MultiPolygon") => {
            let mut parts = several(at, polygon)?;
            parts.sort_by(|a, b| order_polygons(a, b));
            parts
        }
        _ => return Err(format!("a geometry of type {kind}")),
    };
    let mut positions = parts.iter().flatten().flatten();
    if !positions.all(|p| p.len() == 2 || p.len() == 3) {
        return Err("a position without X and Y".into());
    }
    let id = match &of["id"] {
        Value::Null => None,
        id => Some(id.as_u64().ok_or_else(|| format!("the number {id}"))?),
    };
    let properties = of["properties"].as_object();
    let properties = properties.ok_or("a feature without properties")?;
    Ok(Feature {
        id,
        place,
        kind: kind.as_str().unwrap_or_default().to_owned(),
        parts,
        properties: properties
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    })
}

fn sorted(of: &Value) -> Result<Vec<Feature>, String> {
    let all = of["features"].as_array().ok_or("no features")?;
    let each = all.iter().enumerate().map(|(i, f)| feature(i, f));
    let mut all = each.collect::<Result<Vec<_>, _>>()?;
    all.sort_by(at_places);
    Ok(all)
}

/// Takes the attribute out that holds the number of each feature (D456): the last one, `id`
/// or the next name that no attribute of lasR has.
///
/// # Errors
///
/// One that is not there, or not the number.
fn without_number(all: &mut [Feature], theirs: &[Feature]) -> Result<(), String> {
    let taken: BTreeSet<String> = (theirs.iter().flat_map(|f| f.properties.keys()))
        .map(|name| name.to_lowercase())
        .collect();
    let mut names = std::iter::once("id".to_owned()).chain((2..).map(|i| format!("id_{i}")));
    let name = names.find(|name| !taken.contains(name)).unwrap_or_default();
    for feature in all.iter_mut().filter(|feature| feature.id.is_some()) {
        let held = feature.properties.remove(&name);
        if held != feature.id.map(Value::from) {
            return Err(format!("the attribute {name}: {held:?} of {feature:?}"));
        }
    }
    Ok(())
}

/// The order of features on the map; those at one place in that of their numbers.
fn at_places(a: &Feature, b: &Feature) -> Ordering {
    by_each(&a.parts, &b.parts, |a, b| order_polygons(a, b)).then(a.id.cmp(&b.id))
}

/// Whether a number is lasR's. One that lasR has as `f32` may be written with fewer digits,
/// as 27.569 for 27.569000244140625 (IO-62); others are equal but for the last bits.
fn is_near(found: f64, golden: f64) -> bool {
    let is_single = f64::from(golden as f32) == golden;
    let relative = if is_single { 1.2e-7 } else { 1e-15 };
    (found - golden).abs() <= relative * golden.abs()
}

/// Whether two positions are one. X and Y are `f64` in lasR, whose boxes of chunks are
/// 10⁻⁹ wider on each side (`hulls_files`).
fn is_at(found: &[f64], golden: &[f64], is_cut: bool) -> bool {
    let place = (0..2).all(|i| (found[i] - golden[i]).abs() <= 2e-9);
    let height = match (found.get(2), golden.get(2)) {
        (Some(&found), Some(&golden)) if is_cut => {
            let away = found - golden;
            away > -1e-6 && away < 0.001 + 1e-6
        }
        (Some(&found), Some(&golden)) => is_near(found, golden),
        (found, golden) => found.is_none() && golden.is_none(),
    };
    place && height
}

fn same<T>(a: &[T], b: &[T], each: impl Fn(&T, &T) -> bool) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| each(a, b))
}

fn is_same_place(found: &Feature, golden: &Feature, is_cut: bool) -> bool {
    same(&found.parts, &golden.parts, |a, b| {
        same(a, b, |a, b| same(a, b, |a, b| is_at(a, b, is_cut)))
    })
}

fn is_same_value(found: &Value, golden: &Value) -> bool {
    match (found.as_f64(), golden.as_f64()) {
        // An integer is none that is near.
        (Some(a), Some(b)) => found.is_f64() == golden.is_f64() && is_near(a, b),
        _ => found == golden,
    }
}

/// The attributes, for each those of its types that Python names in the golden file.
fn types(of: &[Feature]) -> BTreeMap<&str, BTreeSet<&'static str>> {
    let mut all: BTreeMap<&str, BTreeSet<_>> = BTreeMap::new();
    for (name, value) in of.iter().flat_map(|f| &f.properties) {
        all.entry(name).or_default().insert(match value {
            Value::Number(n) if n.is_f64() => "float",
            Value::Number(_) => "int",
            Value::String(_) => "str",
            Value::Null => "NoneType",
            _ => "another",
        });
    }
    all
}

/// The numbers of features in the order of the file.
fn ids(of: &[Feature]) -> Vec<Option<u64>> {
    let mut all: Vec<_> = of.iter().map(|f| (f.place, f.id)).collect();
    all.sort_unstable();
    all.into_iter().map(|(_, id)| id).collect()
}

/// Compares the text of a file with the golden one of its name. `is_named` says whether a
/// deviation names the file (the empty text) or a field of it.
///
/// # Errors
///
/// The first difference that no deviation names.
pub fn compare(text: &str, golden: &Value, is_named: &dyn Fn(&str) -> bool) -> Result<(), String> {
    let found: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut mine = sorted(&found)?;
    let mut theirs = sorted(golden)?;
    without_number(&mut mine, &theirs)?;
    if is_named("") {
        return Ok(());
    }
    if let Some(places) = golden["places_in_file"].as_array() {
        // Of the features as the golden file has them.
        for feature in &mut theirs {
            let place = places[feature.place].as_u64();
            feature.place = place.ok_or("a place that is no number")? as usize;
        }
    } else {
        let order = several(&golden["ids_in_file_order"], |id| Ok(id.as_u64()))?;
        let order: BTreeMap<_, _> = (0..).zip(&order).map(|(i, id)| (*id, i)).collect();
        for feature in &mut theirs {
            let place = order.get(&feature.id).copied();
            feature.place = place.ok_or("a number that the order does not have")?;
        }
    }

    for member in ["name", "crs"] {
        if !is_named(&format!("header:{member}")) && found[member] != golden[member] {
            return Err(format!(
                "{member}: {} for {}",
                found[member], golden[member]
            ));
        }
    }
    let kinds = |of: &[Feature]| of.iter().map(|f| f.kind.clone()).collect::<BTreeSet<_>>();
    let (a, b) = (kinds(&mine), kinds(&theirs));
    if !is_named("header:geometries") && a != b {
        return Err(format!("geometries: {a:?} for {b:?}"));
    }
    let (a, b) = (types(&mine), types(&theirs));
    let named = |name: &str| is_named(&format!("attribute:{name}"));
    if !a.keys().eq(b.keys()) && !(mine.is_empty() || theirs.is_empty()) {
        return Err(format!("attributes: {:?} for {:?}", a.keys(), b.keys()));
    }
    for (name, types) in &a {
        if !named(name) && Some(types) != b.get(name) {
            return Err(format!("the type of {name}: {types:?} for {:?}", b[name]));
        }
    }

    let is_cut = is_named("z");
    // Those at one place, one with one.
    let mut pairs = Vec::new();
    if is_named("features") {
        let mut left = theirs.iter().peekable();
        for feature in &mine {
            let is_before = |g: &&Feature| {
                by_each(&g.parts, &feature.parts, |a, b| order_polygons(a, b)).is_lt()
            };
            while left
                .next_if(|g| is_before(g) && !is_same_place(feature, g, is_cut))
                .is_some()
            {}
            if let Some(golden) = left.next_if(|g| is_same_place(feature, g, is_cut)) {
                pairs.push((feature, golden));
            }
        }
        // Those that lasR has alone can be second copies (V383, V384).
        if pairs.len() * 100 < mine.len() * SHARED || pairs.len() * 2 < theirs.len() {
            return Err(format!(
                "lasR has {} of the {} features, and {} in all",
                pairs.len(),
                mine.len(),
                theirs.len()
            ));
        }
    } else {
        if mine.len() != theirs.len() {
            return Err(format!("{} features for {}", mine.len(), theirs.len()));
        }
        for (feature, golden) in mine.iter().zip(&theirs) {
            if !is_same_place(feature, golden, is_cut) {
                return Err(format!("{feature:?} for {golden:?}"));
            }
            pairs.push((feature, golden));
        }
    }
    for (feature, golden) in &pairs {
        for (name, value) in &feature.properties {
            if !named(name) && !is_same_value(value, &golden.properties[name]) {
                let wanted = &golden.properties[name];
                return Err(format!("{name}: {value} for {wanted} of {golden:?}"));
            }
        }
    }
    if !is_named("ids") {
        let (a, b) = (ids(&mine), ids(&theirs));
        if a != b {
            return Err(format!("the numbers in the file: {a:?} for {b:?}"));
        }
        // With the features named, some that come between are others.
        for (feature, golden) in pairs {
            if feature.id != golden.id || feature.place != golden.place {
                return Err(format!(
                    "the number or the place: {feature:?} for {golden:?}"
                ));
            }
        }
    }
    Ok(())
}

/// The text of a file with these features, as a stage could have written it: with the number
/// as an attribute.
fn written(golden: &Value, change: impl FnOnce(&mut Vec<Value>)) -> String {
    let mut features = golden["features"].as_array().unwrap().clone();
    let places = golden["places_in_file"].as_array();
    let order = golden["ids_in_file_order"].as_array().unwrap();
    let order: BTreeMap<_, _> = (0..).zip(order).map(|(i, id)| (id.as_u64(), i)).collect();
    // In the order of the file.
    let place = |i: usize, f: &Value| match places {
        Some(places) => places[i].as_u64().unwrap() as usize,
        None => order[&f["id"].as_u64()],
    };
    let mut placed: Vec<_> = features.drain(..).enumerate().collect();
    placed.sort_by_key(|(i, f)| place(*i, f));
    let mut features = placed.into_iter().map(|(_, f)| f).collect();
    change(&mut features);
    for feature in &mut features {
        if feature["id"].is_u64() {
            feature["properties"]["id"] = feature["id"].clone();
        }
    }
    serde_json::json!({"type": "FeatureCollection", "name": golden["name"],
        "crs": golden["crs"], "features": features})
    .to_string()
}

fn golden(case: &str, name: &str) -> Value {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden");
    let path = root.join(case).join(format!("{name}.geojson.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Each golden file is what lasR wrote, and equal to itself.
#[test]
fn a_file_is_what_it_is() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden");
    let mut compared = 0;
    for case in std::fs::read_dir(root).unwrap() {
        let case = case.unwrap().path();
        let files = case.is_dir().then(|| std::fs::read_dir(&case).unwrap());
        for file in files.into_iter().flatten() {
            let file = file.unwrap().path();
            let name = file.to_str().unwrap();
            if name.ends_with(".geojson.json") {
                let text = std::fs::read_to_string(&file).unwrap();
                let golden = serde_json::from_str(&text).unwrap();
                let found = compare(&written(&golden, |_| ()), &golden, &|_| false);
                assert_eq!(found, Ok(()), "{name}");
                compared += 1;
            }
        }
    }
    assert!(compared >= 30, "{compared}");
}

/// One thing changed in a file is found, unless a deviation names it.
#[test]
fn what_differs_is_found() {
    type Change = fn(&mut Vec<Value>);
    let all: [(&str, &str, &str, Change); 13] = [
        ("tops_raster", "tops", "features", |f| {
            // A cell further.
            let x = f[3]["geometry"]["coordinates"][0].as_f64().unwrap();
            f[3]["geometry"]["coordinates"][0] = (x + 1.0).into();
        }),
        ("tops_raster", "tops", "features", |f| {
            let z = f[3]["geometry"]["coordinates"][2].as_f64().unwrap();
            f[3]["geometry"]["coordinates"][2] = (z + 0.001).into();
        }),
        ("tops_raster", "tops", "z", |f| {
            let z = f[3]["geometry"]["coordinates"][2].as_f64().unwrap();
            f[3]["geometry"]["coordinates"][2] = (z + 0.0009).into();
        }),
        ("tops_raster", "tops", "features", |f| drop(f.pop())),
        ("tops_raster", "tops", "ids", |f| f.swap(3, 4)),
        ("tops_raster", "tops", "ids", |f| {
            let id = f[3]["id"].take();
            f[3]["id"] = f[4]["id"].take();
            f[4]["id"] = id;
        }),
        ("tops_record", "tops", "attribute:Intensity", |f| {
            f[3]["properties"]["Intensity"] = 7.into();
        }),
        ("tops_record", "tops", "attribute:Intensity", |f| {
            for f in f {
                let value = f["properties"]["Intensity"].as_f64().unwrap();
                f["properties"]["Intensity"] = value.into();
            }
        }),
        ("neighborhood_nearest", "metrics", "attribute:z_mean", |f| {
            f[3]["properties"]["z_mean"] = 1.5.into();
        }),
        ("hulls_topography", "hulls", "header:geometries", |f| {
            let parts = vec![f[0]["geometry"]["coordinates"].take()];
            f[0]["geometry"] = serde_json::json!({"type": "MultiPolygon", "coordinates": parts});
        }),
        ("hulls_topography", "hulls", "", |f| {
            let ring = &mut f[0]["geometry"]["coordinates"][0];
            ring.as_array_mut().unwrap().remove(5);
        }),
        // The other direction.
        ("mesh_topography", "mesh", "", |f| {
            let ring = &mut f[0]["geometry"]["coordinates"][9][0];
            ring.as_array_mut().unwrap().reverse();
        }),
        ("mesh_topography", "mesh", "", |f| {
            let parts = &mut f[0]["geometry"]["coordinates"];
            parts.as_array_mut().unwrap().pop();
        }),
    ];
    for (n, (case, name, field, change)) in all.into_iter().enumerate() {
        let golden = golden(case, name);
        let text = written(&golden, change);
        assert!(compare(&text, &golden, &|_| false).is_err(), "{n}: {case}");
        // A feature that is gone changes the numbers too.
        let named = |f: &str| f == field || (field == "features" && f == "ids");
        assert_eq!(compare(&text, &golden, &named), Ok(()), "{n}: {case}");
    }
}

/// The number as an attribute, which lasR does not have, is there and right in each feature,
/// whatever a deviation names, and in none that has no number.
#[test]
fn the_attribute_of_the_number_is_looked_at() {
    let tops = golden("tops_record", "tops");
    let file: Value = serde_json::from_str(&written(&tops, |_| ())).unwrap();
    let id = &file["features"][3]["id"];
    let real = id.as_f64().unwrap();
    let others = [Value::Null, (real + 1.0).into(), real.into(), "3".into()];
    for other in [None, Some(id.clone())].into_iter().chain(others.map(Some)) {
        let mut file = file.clone();
        let all = file["features"][3]["properties"].as_object_mut().unwrap();
        all.remove("id");
        all.extend(other.clone().map(|other| ("id".to_owned(), other)));
        let text = file.to_string();
        for named in [false, true] {
            let found = compare(&text, &tops, &|_| named);
            assert_eq!(found.is_ok(), other.as_ref() == Some(id), "{other:?}");
        }
    }
    let hulls = golden("hulls_topography", "hulls");
    let text = written(&hulls, |f| f[0]["properties"]["id"] = 0.into());
    assert!(compare(&text, &hulls, &|_| false).is_err());
}

/// The forms in which lasr-rs may write what lasR wrote are no differences.
#[test]
fn other_forms_are_the_same() {
    let raster = golden("tops_raster", "tops");
    let text = written(&raster, |features| {
        for feature in features {
            let z = &mut feature["geometry"]["coordinates"][2];
            // The shortest decimal of the `f32`.
            let shortest = (z.as_f64().unwrap() as f32).to_string();
            *z = shortest.parse::<f64>().unwrap().into();
        }
    });
    assert_eq!(compare(&text, &raster, &|_| false), Ok(()));
    let mesh = golden("mesh_topography", "mesh");
    let text = written(&mesh, |features| {
        let parts = features[0]["geometry"]["coordinates"]
            .as_array_mut()
            .unwrap();
        parts.reverse();
        for part in parts {
            let ring = part[0].as_array_mut().unwrap();
            ring.pop();
            ring.rotate_left(1);
            ring.push(ring[0].clone());
        }
    });
    assert_eq!(compare(&text, &mesh, &|_| false), Ok(()));
}

/// Where a deviation names the features, most are still compared, and those with their
/// attributes.
#[test]
fn features_that_are_named_are_not_all_others() {
    let named = |field: &str| field == "features" || field == "ids";
    let record = golden("tops_record", "tops");
    let few = written(&record, |f| drop(f.drain(3..6)));
    assert_eq!(compare(&few, &record, &named), Ok(()));
    for change in [
        |f: &mut Vec<Value>| f[8]["properties"]["Intensity"] = 7.into(),
        |f: &mut Vec<Value>| f.clear(),
        |f: &mut Vec<Value>| f.truncate(80),
        |f: &mut Vec<Value>| {
            for f in f {
                let x = f["geometry"]["coordinates"][0].as_f64().unwrap();
                f["geometry"]["coordinates"][0] = (x + 0.01).into();
            }
        },
    ] {
        assert!(compare(&written(&record, change), &record, &named).is_err());
    }
}
