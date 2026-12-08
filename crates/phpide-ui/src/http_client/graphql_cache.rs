//! GraphQL schemas kept between sessions (L-31): the IDE's state, one
//! file per collection and endpoint (the request's URL as written) in the
//! IDE's config folder (`http-graphql/<key>.json`), with the schema's
//! text as it came — an introspection answer, or the SDL or JSON file it
//! was loaded from — and where it came from.

use std::path::{Path, PathBuf};

use phpide_http::graphql::Schema;
use serde_json::json;

/// A stable key for a collection and an endpoint (FNV-1a, 64 bits).
fn key(root: &Path, url: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let text = format!("{}\n{}", root.display(), url.trim());
    for b in text.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn dir() -> PathBuf {
    crate::settings::config_dir().join("http-graphql")
}

pub(crate) fn path(root: &Path, url: &str) -> PathBuf {
    dir().join(format!("{}.json", key(root, url)))
}

/// Keeps `source` (introspection JSON or SDL) as the schema of `url` in
/// the collection at `root`; `origin` says where it came from.
pub(crate) fn save(root: &Path, url: &str, source: &str, origin: &str) -> Result<(), String> {
    let file = path(root, url);
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let saved = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(phpide_http::report::iso_time)
        .unwrap_or_default();
    let doc = json!({
        "collection": root.display().to_string(),
        "url": url.trim(),
        "origin": origin,
        "saved": saved,
        "schema": source,
    });
    phpide_core::fsutil::write_atomic(&file, doc.to_string().as_bytes()).map_err(|e| e.to_string())
}

/// The schema kept for `url` in the collection at `root`, and a line
/// saying where it came from and when.
pub(crate) fn load(root: &Path, url: &str) -> Option<(Schema, String)> {
    let text = std::fs::read_to_string(path(root, url)).ok()?;
    let doc: serde_json::Value = serde_json::from_str(&text).ok()?;
    // Another collection or endpoint with the same key: not this one.
    if doc["collection"].as_str() != Some(&root.display().to_string())
        || doc["url"].as_str() != Some(url.trim())
    {
        return None;
    }
    let schema = Schema::load(doc["schema"].as_str()?).ok()?;
    let origin = doc["origin"].as_str().unwrap_or("introspection");
    let saved = doc["saved"].as_str().unwrap_or("");
    let when = saved.get(..16).unwrap_or(saved).replace('T', " ");
    Some((schema, format!("{origin}, kept since {when} UTC")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_are_kept_by_collection_and_endpoint() {
        let root = std::env::temp_dir().join(format!("phpide-gql-cache-{}", std::process::id()));
        let sdl = "type Query { hello: String }";
        save(&root, "{{base}}/graphql", sdl, "file schema.graphql").unwrap();
        let (schema, origin) = load(&root, " {{base}}/graphql ").unwrap();
        assert!(schema.field("Query", "hello").is_some());
        assert!(
            origin.starts_with("file schema.graphql, kept since "),
            "{origin}"
        );
        assert!(load(&root, "{{base}}/other").is_none());
        assert!(load(&root.join("x"), "{{base}}/graphql").is_none());
        let _ = std::fs::remove_file(path(&root, "{{base}}/graphql"));
    }
}
