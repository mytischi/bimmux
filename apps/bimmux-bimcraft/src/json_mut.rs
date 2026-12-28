//! Access to the nested objects and lists of a `.bimc` project while it is being written.

use serde_json::{Map, Value};

/// Object under `key`. A missing value, or one that is not an object, becomes an empty object first.
pub fn object_mut<'a>(parent: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let slot = parent.entry(key).or_insert(Value::Null);
    if !slot.is_object() {
        *slot = Value::Object(Map::new());
    }
    match slot {
        Value::Object(map) => map,
        _ => unreachable!("the slot holds an object"),
    }
}

/// List under `key`. A missing value, or one that is not a list, becomes an empty list first.
pub fn array_mut<'a>(parent: &'a mut Map<String, Value>, key: &str) -> &'a mut Vec<Value> {
    let slot = parent.entry(key).or_insert(Value::Null);
    if !slot.is_array() {
        *slot = Value::Array(Vec::new());
    }
    match slot {
        Value::Array(list) => list,
        _ => unreachable!("the slot holds a list"),
    }
}
