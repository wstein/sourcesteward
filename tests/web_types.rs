//! The page's TypeScript types are written from the Rust model. After a change there, run
//! `STW_UPDATE_WEB_TYPES=1 cargo test --test web_types`; no Node is needed.
#[path = "common/isolate.rs"]
mod isolate;
use serde_json::Value;
use std::fmt::Write;

/// Only the shapes that the web model uses; anything else fails loudly.
fn kind(schema: &Value) -> String {
    if let Some(name) = schema["$ref"].as_str() {
        return name.strip_prefix("#/$defs/").unwrap().to_owned();
    }
    if let Some(values) = schema["enum"].as_array() {
        let values: Vec<_> = values.iter().map(Value::to_string).collect();
        return values.join(" | ");
    }
    // A variant with a doc comment stands alone in the schema.
    if schema.get("const").is_some() {
        return schema["const"].to_string();
    }
    if let Some(any) = (schema["anyOf"].as_array()).or_else(|| schema["oneOf"].as_array()) {
        return any.iter().map(kind).collect::<Vec<_>>().join(" | ");
    }
    let one = |name: &str| match name {
        "string" => "string".to_owned(),
        "integer" => "number".to_owned(),
        "boolean" => "boolean".to_owned(),
        "null" => "null".to_owned(),
        "array" => format!("{}[]", kind(&schema["items"])),
        other => panic!("no TypeScript for {other}: {schema}"),
    };
    match &schema["type"] {
        Value::String(name) => one(name),
        Value::Array(names) => names
            .iter()
            .map(|name| one(name.as_str().unwrap()))
            .collect::<Vec<_>>()
            .join(" | "),
        _ => panic!("no TypeScript for {schema}"),
    }
}

fn declare(out: &mut String, name: &str, schema: &Value) {
    let Some(fields) = schema["properties"].as_object() else {
        writeln!(out, "export type {name} = {};", kind(schema)).unwrap();
        return;
    };
    writeln!(out, "export interface {name} {{").unwrap();
    for (field, value) in fields {
        writeln!(out, "  {field}: {};", kind(value)).unwrap();
    }
    writeln!(out, "}}").unwrap();
}

/// `npm run build` writes the list; this holds the committed sources and build to it.
#[test]
fn the_committed_page_is_built_from_these_sources() {
    let web = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    let list = std::fs::read_to_string(web.join("dist/sources.sha256")).unwrap();
    let mut listed = std::collections::BTreeSet::new();
    for line in list.lines() {
        let (hash, path) = line.split_once("  ").unwrap();
        let found = stw::sha256::hex(&std::fs::read(web.join(path)).unwrap());
        assert_eq!(found, hash, "{path} changed: run npm run build in web/");
        listed.insert(path.to_owned());
    }
    for name in ["index.html", "app.js", "app.css", "LICENSE-svelte-MIT"] {
        let path = format!("dist/{name}");
        assert!(
            listed.contains(&path),
            "{path} is not held: run npm run build"
        );
    }
    for entry in std::fs::read_dir(web.join("src")).unwrap() {
        let path = format!("src/{}", entry.unwrap().file_name().to_string_lossy());
        assert!(
            listed.contains(&path),
            "{path} is new: run npm run build in web/"
        );
    }
}

#[test]
fn the_types_are_current() {
    let mut out =
        String::from("// Generated from crates/stw-model by tests/web_types.rs. Do not edit.\n");
    // Each answer with its own shapes; a shape of two answers is declared once.
    let answers = [
        ("Overview", stw_model::schema::web_overview(true)),
        ("WebTaskPage", stw_model::schema::web_task(true)),
        ("WebWorkItems", stw_model::schema::web_work_items(true)),
        ("WebWorkItemPage", stw_model::schema::web_work_item(true)),
        ("WebTaskItems", stw_model::schema::web_task_items(true)),
        ("WebCommitPage", stw_model::schema::web_commit(true)),
        ("WebDiff", stw_model::schema::web_diff(true)),
        ("WebEnds", stw_model::schema::web_ends(true)),
        ("WebRecords", stw_model::schema::web_records(true)),
        ("WebRecordPage", stw_model::schema::web_record(true)),
        ("WebTree", stw_model::schema::web_tree(true)),
        ("WebContent", stw_model::schema::web_content(true)),
        ("WebAnnotation", stw_model::schema::web_annotation(true)),
        ("WebHistory", stw_model::schema::web_history(true)),
    ];
    let mut shapes = std::collections::BTreeMap::new();
    for (_, schema) in &answers {
        shapes.extend(schema["$defs"].as_object().unwrap().clone());
    }
    for (name, definition) in &shapes {
        declare(&mut out, name, definition);
    }
    for (name, schema) in &answers {
        declare(&mut out, name, schema);
    }
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/web/src/api.gen.ts");
    if std::env::var_os("STW_UPDATE_WEB_TYPES").is_some() {
        std::fs::write(path, &out).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        out,
        "stale web types"
    );
}
