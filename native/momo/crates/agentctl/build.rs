//! Use the CLI's checked topic inventory. References stay in the CLI.
#[path = "../cli/src/skill_files.rs"]
mod skill_files;

fn main() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let checkout = manifest.ancestors().nth(4).expect("checkout");
    let root = skill_files::skills_root(checkout, &["resources", "momo-builtin", "skills"])
        .expect("built-in skills");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut topics = String::from("&[");
    for topic in skill_files::collect(&root).expect("checked topics") {
        println!("cargo:rerun-if-changed={}", topic.dir.display());
        if let Some(dir) = topic.references_dir {
            println!("cargo:rerun-if-changed={}", dir.display());
        }
        for (_, file) in topic.references {
            println!("cargo:rerun-if-changed={}", file.display());
        }
        topics.push_str(&format!(
            "({:?},include_str!({:?})),",
            topic.name, topic.skill
        ));
    }
    topics.push(']');
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out.join("topics.rs"), topics).expect("write skill inventory");
}
