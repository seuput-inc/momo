//! Embeds Momo's built-in skills (`resources/momo-builtin/skills/<topic>/SKILL.md` and `references/*.md`) so
//! `momo skills get` serves the docs of exactly this binary, offline. `scripts/build-native.ts` fingerprints the same
//! folder. Also hands the `momo` binary the release link arguments that script names (`crates/core/release_link.rs`).

use std::fmt::Write as _;
use std::path::Path;
use std::{env, fs};

#[path = "src/skill_files.rs"]
mod skill_files;

#[path = "../core/release_link.rs"]
mod release_link;

fn literal(path: &Path) -> String {
    format!("{:?}", path.to_str().expect("a UTF-8 path"))
}

fn main() {
    release_link::forward();
    let manifest = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    // The checkout root, four folders above crates/cli. Not `canonicalize`: on Windows that gives a `\\?\` path, which
    // Cargo's dep-info then carries and `scripts/build-native.ts` cannot match to the fingerprint.
    let checkout = Path::new(&manifest)
        .ancestors()
        .nth(4)
        .expect("the checkout root");
    // The checkout's own folder (no link on the way), and only real files inside it (`skill_files.rs`).
    let root = skill_files::skills_root(checkout, &["resources", "momo-builtin", "skills"])
        .unwrap_or_else(|why| panic!("{why}"));
    let topics = skill_files::collect(&root).unwrap_or_else(|why| panic!("{why}"));
    println!("cargo:rerun-if-changed={}", root.display());
    let mut out = String::from("pub static SKILLS: &[Skill] = &[\n");
    let mut digest: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for byte in bytes {
            digest ^= u64::from(*byte);
            digest = digest.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for topic in &topics {
        let name = &topic.name;
        println!("cargo:rerun-if-changed={}", topic.dir.display());
        println!("cargo:rerun-if-changed={}", topic.skill.display());
        eat(name.as_bytes());
        eat(&fs::read(&topic.skill).expect("SKILL.md"));
        let _ = writeln!(
            out,
            "    Skill {{ topic: {name:?}, text: include_str!({}), references: &[",
            literal(&topic.skill)
        );
        if let Some(references) = &topic.references_dir {
            println!("cargo:rerun-if-changed={}", references.display());
        }
        for (reference, file) in &topic.references {
            println!("cargo:rerun-if-changed={}", file.display());
            eat(reference.as_bytes());
            eat(&fs::read(file).expect("a reference"));
            let _ = writeln!(
                out,
                "        ({reference:?}, include_str!({})),",
                literal(file)
            );
        }
        out.push_str("    ] },\n");
    }
    out.push_str("];\n");
    let _ = writeln!(out, "pub const DIGEST: &str = \"{digest:016x}\";");
    let dest = Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join("skills.rs");
    fs::write(dest, out).expect("skills.rs");
}
