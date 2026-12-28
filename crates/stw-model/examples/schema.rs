//! Run from the workspace with cargo run -p stw-model --example schema.
fn main() -> std::io::Result<()> {
    for (name, schema) in stw_model::schema::files() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../schema")
            .join(name);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&schema)?),
        )?;
    }
    Ok(())
}
