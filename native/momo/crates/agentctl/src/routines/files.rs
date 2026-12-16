//! A files trigger's reads (was `scanPath` of `src/main/routines/ports.ts` and `changedNames`/`parseMark` of
//! `files.ts`): the listing of what is under the watched path, which is the trigger's mark, and the names that changed
//! between the last launch's listing and the first one of this launch.
//!
//! A listing is each file's name (`/`-separated, relative; `""` for the path itself when it is a file) and
//! `<modified ms>:<size>`, capped in name order; the folders `skipped_folders` names (`.git`, `node_modules` and build
//! output) are passed over, folders that cannot be read and files gone meanwhile too, and a link is listed, never
//! followed. The names are compared as the
//! TypeScript's objects held them: `name in entries` also found `Object.prototype`'s members, and a file named
//! `__proto__` was never kept (an assignment to it sets no property).

use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::control::js::number;
use crate::disk::tree::entry_size;
use crate::fs::disk::{self, Kind};
use crate::server::Fault;

/// `Object.prototype`'s own names, which `in` finds in every object.
pub(super) const PROTOTYPE_NAMES: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];

/// Folders every files trigger passes over: version control and installed dependencies.
const ALWAYS_SKIPPED: [&str; 2] = [".git", "node_modules"];

/// Build and tool output, passed over too unless the watched path itself lies in such a folder: a `cargo build` or a
/// `vite build` rewrites thousands of files there, each one a change the watch reports (on Windows enough to keep the
/// core busy), while a person who names `<project>/dist` or `<project>/target/release` means to watch exactly that.
const BUILD_OUTPUT: [&str; 11] = [
    "target",
    "dist",
    "out",
    "build",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".parcel-cache",
    ".cache",
    "__pycache__",
];

/// The folder names a files trigger on `path` passes over, in its listing and in what its watch hands on: build output
/// is left in when `path` as given or as it really is (links resolved) has a build output folder among its parts.
pub(super) fn skipped_folders(path: &Path) -> Vec<String> {
    let in_output = |path: &Path| {
        path.components().any(|part| {
            matches!(part, Component::Normal(name)
                if name.to_str().is_some_and(|name| BUILD_OUTPUT.contains(&name)))
        })
    };
    let watches_output =
        in_output(path) || std::fs::canonicalize(path).is_ok_and(|real| in_output(&real));
    let build_output: &[&str] = if watches_output { &[] } else { &BUILD_OUTPUT };
    ALWAYS_SKIPPED
        .iter()
        .chain(build_output)
        .map(|name| (*name).to_owned())
        .collect()
}

/// Whether `name` (relative to the watched folder, `/` or `\` between its segments) lies in a skipped folder or is
/// one. `is_folder` is asked only when the last segment alone has a skipped name, so a file called `build` or `out`
/// still counts, as the listing counts it.
pub(super) fn in_skipped(name: &str, skipped: &[String], is_folder: impl FnOnce() -> bool) -> bool {
    let skipped_name = |part: &str| skipped.iter().any(|folder| folder == part);
    let (folders, last) = name.rsplit_once(['/', '\\']).unwrap_or(("", name));
    folders.split(['/', '\\']).any(skipped_name) || (skipped_name(last) && is_folder())
}

/// What is under a path; `complete` is false when the listing stopped at its cap.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Listing {
    pub entries: Map<String, Value>,
    pub complete: bool,
}

#[derive(Serialize)]
pub(super) struct Scan {
    pub(super) listing: Option<Listing>,
    pub(super) changed: Option<Vec<String>>,
}

pub(super) fn scan(
    path: &str,
    ignored: &[String],
    mark: &mut Option<Value>,
) -> Result<Scan, Fault> {
    let listing = list(path, ignored)?;
    let changed = parse_mark(mark.take()).map(|before| {
        // A mark an older Momo listed may hold files of a folder now passed over: they did not change.
        let before = before.map(|mut before| {
            before
                .entries
                .retain(|name, _| !in_skipped(name, ignored, || false));
            before
        });
        changed_names(before.as_ref(), listing.as_ref())
    });
    Ok(Scan { listing, changed })
}

fn list(path: &str, ignored: &[String]) -> Result<Option<Listing>, Fault> {
    let top = match disk::lstat(path) {
        Ok(top) => top,
        Err(error) if matches!(error.code, "ENOENT" | "ENOTDIR") => return Ok(None),
        Err(error) => return Err(error.fault(crate::fs::error::Codes::None)),
    };
    let mut listing = Listing {
        entries: Map::new(),
        complete: true,
    };
    if !top.is_dir() {
        let size = entry_size(Path::new(path), &top)?;
        listing
            .entries
            .insert(String::new(), Value::String(stamp(&top, size)));
        return Ok(Some(listing));
    }
    let mut count = 0;
    walk(Path::new(path), "", ignored, &mut listing, &mut count);
    Ok(Some(listing))
}

fn walk(dir: &Path, prefix: &str, ignored: &[String], listing: &mut Listing, count: &mut usize) {
    let mut items = disk::entries(dir).unwrap_or_default();
    // `a.name < b.name`: UTF-16 units.
    items.sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
    for item in items {
        if !listing.complete {
            return;
        }
        let name = if prefix.is_empty() {
            item.name.clone()
        } else {
            format!("{prefix}/{}", item.name)
        };
        // Node read a name the system holds in no Unicode as a lossy text that names nothing: its folder read empty
        // and its `lstat` failed.
        let readable = item.raw.to_str().is_some();
        if item.kind == Kind::Dir {
            if readable && !ignored.contains(&item.name) {
                walk(&dir.join(&item.raw), &name, ignored, listing, count);
            }
            continue;
        }
        if *count >= 2_000 {
            listing.complete = false;
            return;
        }
        if !readable {
            continue;
        }
        let path = dir.join(&item.raw);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let Ok(size) = entry_size(&path, &meta) else {
            continue;
        };
        if name != "__proto__" {
            crate::remote::events::js::set(
                &mut listing.entries,
                name,
                Value::String(stamp(&meta, size)),
            );
        }
        *count += 1;
    }
}

/// `<Math.trunc(mtimeMs)>:<size>`.
fn stamp(meta: &std::fs::Metadata, size: u64) -> String {
    format!(
        "{}:{}",
        number(disk::mtime_ms(meta).trunc()),
        number(size as f64)
    )
}

/// The last launch's listing from its mark (JSON from disk): `None` when there is none it can read.
fn parse_mark(mark: Option<Value>) -> Option<Option<Listing>> {
    let Value::Object(mut mark) = mark? else {
        return None;
    };
    let mut fields = match mark.remove("listing")? {
        Value::Null => return Some(None),
        Value::Object(fields) => fields,
        _ => return None,
    };
    let complete = fields.get("complete")?.as_bool()?;
    let entries = match fields.remove("entries")? {
        Value::Object(mut entries) => {
            entries.retain(|name, stamp| name != "__proto__" && stamp.is_string());
            entries
        }
        Value::Array(items) => items
            .into_iter()
            .enumerate()
            .filter(|(_, stamp)| stamp.is_string())
            .map(|(index, stamp)| (index.to_string(), stamp))
            .collect(),
        _ => return None,
    };
    Some(Some(Listing { entries, complete }))
}

/// What `entries[name]` read: an own entry, a member of `Object.prototype`, or nothing.
#[derive(PartialEq)]
enum Lookup<'a> {
    Own(&'a Value),
    Prototype(&'a str),
    Absent,
}

fn lookup<'a>(listing: &'a Listing, name: &'a str) -> Lookup<'a> {
    match listing.entries.get(name) {
        Some(value) => Lookup::Own(value),
        None if PROTOTYPE_NAMES.contains(&name) => Lookup::Prototype(name),
        None => Lookup::Absent,
    }
}

/// `name in entries`.
fn holds(listing: &Listing, name: &str) -> bool {
    !matches!(lookup(listing, name), Lookup::Absent)
}

/// `entries[a] !== entries[b]` for one name.
fn differs(before: &Listing, after: &Listing, name: &str) -> bool {
    match (lookup(before, name), lookup(after, name)) {
        (Lookup::Own(a), Lookup::Own(b)) => !same_value(a, b),
        (a, b) => a != b,
    }
}

/// `===` of two stamps (strings in every listing this code makes).
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(_) | Value::Array(_), _) | (_, Value::Object(_) | Value::Array(_)) => false,
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => a == b,
    }
}

/// `toSorted()`: UTF-16 units.
fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    names
}

/// Names added, changed or removed between two listings; `""` alone when only "something" can be said.
fn changed_names(before: Option<&Listing>, after: Option<&Listing>) -> Vec<String> {
    let (before, after) = match (before, after) {
        (None, None) => return Vec::new(),
        (Some(before), Some(after)) => (before, after),
        (one, other) => {
            let names: Vec<String> = one.or(other).map_or_else(Vec::new, |listing| {
                listing.entries.keys().cloned().collect()
            });
            return if names.is_empty() {
                vec![String::new()]
            } else {
                sorted(names)
            };
        }
    };
    if before.complete && after.complete {
        let mut names: Vec<String> = before.entries.keys().cloned().collect();
        names.extend(
            after
                .entries
                .keys()
                .filter(|name| !before.entries.contains_key(*name))
                .cloned(),
        );
        return sorted(
            names
                .into_iter()
                .filter(|name| differs(before, after, name))
                .collect(),
        );
    }
    let changed: Vec<String> = before
        .entries
        .keys()
        .filter(|name| holds(after, name) && differs(before, after, name))
        .cloned()
        .collect();
    if !changed.is_empty() {
        return sorted(changed);
    }
    let same_names = before.entries.len() == after.entries.len()
        && before.entries.keys().all(|name| holds(after, name));
    if same_names {
        Vec::new()
    } else {
        vec![String::new()]
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::routines::captured;

    #[test]
    fn compares_listings_as_the_typescript_did() {
        let rows = captured("changed");
        assert_eq!(rows.len(), 350);
        for row in rows {
            let mark =
                if row[0].get("undefined").is_some() && row[0].as_object().unwrap().len() == 1 {
                    None
                } else {
                    Some(row[0].clone())
                };
            let after: Option<Listing> = serde_json::from_value(row[1].clone()).unwrap();
            let answer =
                parse_mark(mark).map(|before| changed_names(before.as_ref(), after.as_ref()));
            let expected: Option<Vec<String>> = serde_json::from_value(row[2].clone()).unwrap();
            assert_eq!(answer, expected, "{} / {}", row[0], row[1]);
        }
    }

    /// Builds each captured tree (sizes and modified times as the capture set them) and lists it.
    #[test]
    fn lists_each_captured_tree_as_the_typescript_did() {
        let trees = captured("scans");
        assert_eq!(trees.len(), 6);
        let base = std::env::temp_dir().join(format!("momo-routines-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for tree in trees {
            let name = tree["name"].as_str().unwrap();
            let dir = base.join(name.replace(' ', "-"));
            fs::create_dir_all(&dir).unwrap();
            for item in tree["items"].as_array().unwrap() {
                let path = dir.join(item["path"].as_str().unwrap());
                if item["dir"].as_bool() == Some(true) {
                    fs::create_dir_all(&path).unwrap();
                    continue;
                }
                let size = item["size"].as_u64().unwrap_or(0) as usize;
                fs::write(&path, "x".repeat(size)).unwrap();
                let seconds = item["mtime"].as_f64().unwrap_or(0.0);
                let file = File::options().write(true).open(&path).unwrap();
                file.set_modified(UNIX_EPOCH + Duration::from_secs_f64(seconds))
                    .unwrap();
            }
            let root = dir.join(tree["root"].as_str().unwrap());
            let ignored = [".git".to_owned(), "node_modules".to_owned()];
            let listing = list(&root.to_string_lossy(), &ignored).unwrap();
            let expected: Option<Listing> =
                serde_json::from_value(tree["listing"].clone()).unwrap();
            assert_eq!(listing, expected, "{name}");
        }
        fs::remove_dir_all(&base).unwrap();
    }

    fn names(listing: &Listing) -> Vec<&str> {
        listing.entries.keys().map(String::as_str).collect()
    }

    #[test]
    fn build_output_is_skipped_unless_the_watched_path_lies_in_it() {
        let always = [".git", "node_modules"];
        // Paths no system has, so only their own parts decide.
        let project = skipped_folders(Path::new("/momo-no-such-root/project"));
        assert_eq!(&project[..2], always);
        for output in ["target", "dist", "out", "build", ".next", ".cache"] {
            assert!(project.iter().any(|name| name == output), "{output}");
        }
        for inside in [
            "/momo-no-such-root/project/dist",
            "/momo-no-such-root/project/dist/output.json",
            "/momo-no-such-root/project/target/release",
        ] {
            assert_eq!(skipped_folders(Path::new(inside)), always, "{inside}");
        }
        #[cfg(windows)]
        assert_eq!(
            skipped_folders(Path::new(r"C:\momo-no-such-root\project\target\release")),
            always
        );
        // A link that leads into build output watches build output.
        #[cfg(unix)]
        {
            let root = tempfile::tempdir().unwrap();
            let dist = root.path().join("project/dist");
            fs::create_dir_all(&dist).unwrap();
            std::os::unix::fs::symlink(&dist, root.path().join("published")).unwrap();
            assert_eq!(skipped_folders(&root.path().join("published")), always);
        }
    }

    #[test]
    fn a_name_is_skipped_by_its_folders_and_by_itself_only_when_it_is_a_folder() {
        let skipped = skipped_folders(Path::new("/momo-no-such-root/project"));
        let never = || -> bool { panic!("asked only for a last segment that has a skipped name") };
        for name in [
            r"target\debug\deps\libmomo.rlib",
            "dist/assets/app.js",
            r"web\.next\cache\a",
            ".git/index",
            "packages/ui/node_modules/react/index.js",
            r"crates\core\build/out.o",
        ] {
            assert!(in_skipped(name, &skipped, never), "{name}");
        }
        for name in [
            "src/main.rs",
            r"src\target.rs",
            "docs/dist.md",
            "outline.md",
        ] {
            assert!(!in_skipped(name, &skipped, never), "{name}");
        }
        assert!(in_skipped("target", &skipped, || true));
        assert!(in_skipped(r"web\dist", &skipped, || true));
        assert!(!in_skipped("out", &skipped, || false), "a file named out");
    }

    #[test]
    fn a_listing_passes_over_build_output_unless_it_watches_inside_it() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        for file in [
            "src/main.rs",
            "build",
            "target/debug/momo",
            "dist/assets/app.js",
            "dist/build/stats.json",
            "out/report.txt",
            ".next/cache/a",
            "node_modules/a/index.js",
        ] {
            let path = project.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
        }
        let list_skipping = |path: &Path| {
            let skipped = skipped_folders(path);
            list(&path.to_string_lossy(), &skipped).unwrap().unwrap()
        };
        assert_eq!(names(&list_skipping(&project)), ["build", "src/main.rs"]);
        assert_eq!(
            names(&list_skipping(&project.join("dist"))),
            ["assets/app.js", "build/stats.json"]
        );
    }

    #[test]
    fn a_mark_listed_before_build_output_was_skipped_changes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        for file in ["src/main.rs", "dist/app.js", "target/debug/momo"] {
            let path = project.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
        }
        let path = project.to_string_lossy().into_owned();
        let older = [".git".to_owned(), "node_modules".to_owned()];
        let before = list(&path, &older).unwrap().unwrap();
        assert_eq!(
            names(&before),
            ["dist/app.js", "src/main.rs", "target/debug/momo"]
        );
        let mut mark = Some(serde_json::json!({ "listing": before }));
        let scan = scan(&path, &skipped_folders(&project), &mut mark).unwrap();
        assert_eq!(names(scan.listing.as_ref().unwrap()), ["src/main.rs"]);
        assert_eq!(scan.changed, Some(Vec::new()));
    }

    #[cfg(unix)]
    #[test]
    fn lists_a_link_as_itself_and_never_follows_it() {
        let base = std::env::temp_dir().join(format!("momo-routines-links-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("inside")).unwrap();
        fs::write(base.join("inside/a"), "abc").unwrap();
        std::os::unix::fs::symlink(base.join("inside"), base.join("to-dir")).unwrap();
        std::os::unix::fs::symlink("inside/a", base.join("to-file")).unwrap();
        let listing = list(&base.to_string_lossy(), &[]).unwrap().unwrap();
        let names: Vec<&String> = listing.entries.keys().collect();
        assert_eq!(names, ["inside/a", "to-dir", "to-file"]);
        let size = |name: &str| {
            listing.entries[name]
                .as_str()
                .unwrap()
                .split(':')
                .nth(1)
                .unwrap()
                .to_owned()
        };
        // A link's own size: the length of the path it holds.
        assert_eq!(size("to-file"), "8");
        assert_eq!(
            size("to-dir"),
            base.join("inside").to_string_lossy().len().to_string()
        );
        fs::remove_dir_all(&base).unwrap();
    }
}
