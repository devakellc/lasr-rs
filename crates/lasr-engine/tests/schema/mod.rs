//! The schemas of `docs/schemas` (BN-8), for the tests of what lasr-rs writes. Included
//! with `#[path]` by the tests of the program, too.
//!
//! Only the words of JSON Schema that these files use are known, and any other is an
//! error. A schema lets keys pass that it does not name, as a reader has to (BN-9);
//! what lasr-rs writes has no such key, so that a new one is written into the schema
//! and into `docs/results.md` when it is made.

#![allow(dead_code)]

use std::path::Path;

use serde_json::Value;

pub fn schema(name: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let file = root.join(format!("docs/schemas/{name}.schema.json"));
    let text = std::fs::read_to_string(&file).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// # Panics
///
/// When the value is not what the schema of this name says, or has a key that it does
/// not name.
pub fn assert_valid(name: &str, value: &Value) {
    let wrong = errors(&schema(name), value);
    assert!(wrong.is_empty(), "{name}: {wrong:#?}");
}

/// What is wrong with a value, each with its place.
pub fn errors(schema: &Value, value: &Value) -> Vec<String> {
    let mut wrong = Vec::new();
    check(schema, schema, value, "", &mut wrong);
    wrong
}

fn is_of(kind: &str, value: &Value) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64(),
        other => panic!("the type {other}"),
    }
}

fn check(root: &Value, schema: &Value, value: &Value, at: &str, wrong: &mut Vec<String>) {
    if let Some(name) = schema.get("$ref") {
        let name = name.as_str().unwrap().strip_prefix("#/$defs/").unwrap();
        assert_eq!(schema.as_object().unwrap().len(), 1, "{at}: beside a $ref");
        let of = root["$defs"].get(name).expect(name);
        return check(root, of, value, at, wrong);
    }
    let mut say = |what: String| wrong.push(format!("{at}: {what}"));
    let size = match value {
        Value::Array(elements) => elements.len(),
        Value::Object(members) => members.len(),
        _ => 0,
    } as u64;
    for (word, says) in schema.as_object().unwrap() {
        match word.as_str() {
            "$schema" | "$defs" | "title" | "description" | "additionalProperties" => {}
            "maximum" => {
                if value.as_f64() > says.as_f64() {
                    say(format!("{value} is above {says}"));
                }
            }
            "type" => {
                let one = std::slice::from_ref(says);
                let kinds = says.as_array().map_or(one, Vec::as_slice);
                if !kinds.iter().any(|k| is_of(k.as_str().unwrap(), value)) {
                    return say(format!("{value} is not of type {says}"));
                }
            }
            "const" if value != says => say(format!("{value} is not {says}")),
            "enum" if !says.as_array().unwrap().contains(value) => {
                say(format!("{value} is none of {says}"));
            }
            "const" | "enum" => {}
            "minimum" => {
                if value.is_number() && value.as_f64() < says.as_f64() {
                    say(format!("{value} is below {says}"));
                }
            }
            "minItems" | "minProperties" if size < says.as_u64().unwrap() => {
                say(format!("fewer than {says}"));
            }
            "maxItems" | "maxProperties" if size > says.as_u64().unwrap() => {
                say(format!("more than {says}"));
            }
            "minItems" | "minProperties" | "maxItems" | "maxProperties" => {}
            "required" => {
                for key in says.as_array().unwrap() {
                    if value.get(key.as_str().unwrap()).is_none() {
                        say(format!("no {key}"));
                    }
                }
            }
            "anyOf" => {
                let tried = says.as_array().unwrap().iter();
                let tried: Vec<_> = tried
                    .map(|one| {
                        let mut wrong = Vec::new();
                        check(root, one, value, at, &mut wrong);
                        wrong
                    })
                    .collect();
                if tried.iter().all(|wrong| !wrong.is_empty()) {
                    say(format!("none of these: {tried:#?}"));
                }
            }
            "items" | "prefixItems" | "properties" => {}
            other => panic!("the word {other}"),
        }
    }
    if let (Some(of), Value::Array(elements)) = (schema.get("items"), value) {
        for (i, element) in elements.iter().enumerate() {
            check(root, of, element, &format!("{at}/{i}"), wrong);
        }
    }
    if let (Some(Value::Array(first)), Value::Array(elements)) = (schema.get("prefixItems"), value)
    {
        for (i, (of, element)) in first.iter().zip(elements).enumerate() {
            check(root, of, element, &format!("{at}/{i}"), wrong);
        }
    }
    if let Value::Object(members) = value {
        for (key, member) in members {
            let named = schema.get("properties").and_then(|named| named.get(key));
            let others = schema.get("additionalProperties");
            match named.or(others.filter(|others| !others.is_boolean())) {
                Some(of) => check(root, of, member, &format!("{at}/{key}"), wrong),
                None if schema.get("type").is_some() => {
                    wrong.push(format!("{at}: the key {key} is not in the schema"));
                }
                None => {}
            }
        }
    }
}
