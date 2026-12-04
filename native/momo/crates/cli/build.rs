//! Embeds Momo's built-in skills (`resources/omp-builtin/skills/<topic>/SKILL.md` and `references/*.md`) so
//! `momo skills get` serves the docs of exactly this binary, offline. `scripts/build-native.ts` fingerprints the same
//! folder.

use std::fmt::Write as _;
use std::path::Path;
use std::{env, fs};

#[path = "src/skill_files.rs"]
mod skill_files;

/// `dir`'s entries in order, each a real file or folder inside `root` (a link would embed a file from elsewhere).
fn sorted_entries(root: &Path, dir: &Path) -> Vec<std::path::PathBuf> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.expect("a readable entry").path())
        .collect();
    entries.sort();
    for entry in &entries {
        if let Err(why) = skill_files::checked(root, entry) {
            panic!("{why}");
        }
    }
    entries
}

fn literal(path: &Path) -> String {
    format!("{:?}", path.to_str().expect("a UTF-8 path"))
}

fn main() {
    let manifest = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    // The checkout root, four folders above crates/cli. Not `canonicalize`: on Windows that gives a `\\?\` path, which
    // Cargo's dep-info then carries and `scripts/build-native.ts` cannot match to the fingerprint.
    let root = Path::new(&manifest)
        .ancestors()
        .nth(4)
        .expect("the checkout root")
        .join("resources")
        .join("omp-builtin")
        .join("skills");
    assert!(root.is_dir(), "{} is missing", root.display());
    println!("cargo:rerun-if-changed={}", root.display());
    let mut out = String::from("pub static SKILLS: &[Skill] = &[\n");
    let mut digest: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for byte in bytes {
            digest ^= u64::from(*byte);
            digest = digest.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for topic in sorted_entries(&root, &root) {
        let skill = topic.join("SKILL.md");
        if !skill.is_file() {
            continue;
        }
        let name = topic
            .file_name()
            .and_then(|n| n.to_str())
            .expect("a topic name");
        println!("cargo:rerun-if-changed={}", topic.display());
        println!("cargo:rerun-if-changed={}", skill.display());
        eat(name.as_bytes());
        eat(&fs::read(&skill).expect("SKILL.md"));
        let _ = writeln!(
            out,
            "    Skill {{ topic: {name:?}, text: include_str!({}), references: &[",
            literal(&skill)
        );
        let references = topic.join("references");
        if references.is_dir() {
            println!("cargo:rerun-if-changed={}", references.display());
            for file in sorted_entries(&root, &references) {
                if file.extension().and_then(|e| e.to_str()) != Some("md") {
                    continue;
                }
                println!("cargo:rerun-if-changed={}", file.display());
                let reference = file.file_stem().and_then(|n| n.to_str()).expect("a name");
                eat(reference.as_bytes());
                eat(&fs::read(&file).expect("a reference"));
                let _ = writeln!(
                    out,
                    "        ({reference:?}, include_str!({})),",
                    literal(&file)
                );
            }
        }
        out.push_str("    ] },\n");
    }
    out.push_str("];\n");
    let _ = writeln!(out, "pub const DIGEST: &str = \"{digest:016x}\";");
    let dest = Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join("skills.rs");
    fs::write(dest, out).expect("skills.rs");
}
