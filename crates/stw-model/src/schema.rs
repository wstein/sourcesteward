//! Generate the public wire schemas and the closed producer contract.
use super::*;
use serde_json::{json, Value};

fn visit(value: &mut Value, closed: bool) {
    match value {
        Value::Object(map) => {
            if let Some(fields) = map.get("properties").and_then(Value::as_object) {
                let mut required: Vec<_> = fields
                    .keys()
                    .filter(|k| *k != "path_bytes")
                    .cloned()
                    .collect();
                required.sort();
                map.insert("required".into(), json!(required));
                if closed {
                    map.insert("additionalProperties".into(), json!(false));
                }
            }
            if !closed {
                if let Some(alternatives) = map.remove("oneOf") {
                    map.insert("anyOf".into(), alternatives);
                }
                // A public reader may encounter a new discriminator or enum string.
                if let Some(values) = map.remove("enum") {
                    map.insert("examples".into(), values);
                }
                if let Some(tag) = map.remove("const") {
                    map.insert("examples".into(), json!([tag]));
                }
            }
            for child in map.values_mut() {
                visit(child, closed);
            }
        }
        Value::Array(values) => {
            for child in values {
                visit(child, closed);
            }
        }
        _ => {}
    }
}

fn generate<T: JsonSchema>(closed: bool) -> Value {
    let mut schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
    visit(&mut schema, closed);
    schema.sort_all_objects();
    schema
}

pub fn ci(closed: bool) -> Value {
    let mut root = generate::<Envelope<Ci>>(closed);
    root["properties"]["command"] = json!({"const":"ci"});
    root.sort_all_objects();
    root
}

pub fn files() -> Vec<(&'static str, Value)> {
    vec![
        ("model/1/error.json", generate::<Error>(false)),
        ("model/1/write-result.json", generate::<WriteResult>(false)),
        ("model/1/actor.json", generate::<Actor>(false)),
        ("model/1/path.json", generate::<FilePath>(false)),
        ("model/1/page.json", generate::<Page<Repo>>(false)),
        ("cli/5/ci.json", ci(false)),
    ]
    .into_iter()
    .map(|(name, mut schema)| {
        schema["$id"] = json!(format!(
            "https://wstein.github.io/sourcesteward/schema/{name}"
        ));
        schema.sort_all_objects();
        (name, schema)
    })
    .collect()
}
