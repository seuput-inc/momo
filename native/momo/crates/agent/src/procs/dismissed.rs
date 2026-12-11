//! Workspaces hidden from the cleanup suggestions. Main's cleanup scanner reads this array.
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use momo_base::disk::saves::{waiting_content, write_kept};
use momo_base::relock::Relock;
use serde_json::Value;

use crate::server::Fault;

// Two windows can toggle different paths before either has finished writing the file.
static WRITER: Mutex<()> = Mutex::new(());

pub(super) fn set(dir: &Path, path: &str, dismissed: bool) -> Result<(), Fault> {
    let file = dir.join("disk-care").join("dismissed.json");
    let _turn = WRITER.relock();
    let stored = waiting_content(&file).or_else(|| std::fs::read(&file).ok());
    let old = stored
        .and_then(|s| serde_json::from_slice::<Vec<Value>>(&s).ok())
        .unwrap_or_default();
    let mut seen = HashSet::new();
    let mut paths: Vec<&str> = old
        .iter()
        .filter_map(Value::as_str)
        .filter(|p| (*p != path || dismissed) && seen.insert(*p))
        .collect();
    if dismissed && seen.insert(path) {
        paths.push(path);
    }
    write_kept(
        &file,
        &serde_json::to_vec(&paths).map_err(Fault::internal)?,
        None,
        0o777,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_existing_order_and_merges_concurrent_edits() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let file = dir.join("disk-care/dismissed.json");
        std::fs::create_dir(file.parent().unwrap()).unwrap();
        std::fs::write(&file, br#"["b",1,"a","b"]"#).unwrap();
        std::thread::scope(|tasks| {
            tasks.spawn(|| set(dir, "b", false).unwrap());
            tasks.spawn(|| set(dir, "c", true).unwrap());
        });
        set(dir, "a", true).unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        assert_eq!(value, json!(["a", "c"]));
    }
}
