//! `momo skills`: Momo's built-in skills and their references, embedded in this binary at build time (`build.rs`), so
//! the docs always match the CLI that serves them and need no running Momo.

use serde_json::{Value, json};

pub struct Skill {
    pub topic: &'static str,
    pub text: &'static str,
    pub references: &'static [(&'static str, &'static str)],
}

include!(concat!(env!("OUT_DIR"), "/skills.rs"));

pub fn find(topic: &str) -> Option<&'static Skill> {
    SKILLS.iter().find(|skill| skill.topic == topic)
}

/// The `description:` line of a skill's frontmatter.
pub fn description(skill: &Skill) -> &'static str {
    let Some(front) = skill.text.strip_prefix("---") else {
        return "";
    };
    let front = front.split("\n---").next().unwrap_or("");
    front
        .lines()
        .find_map(|line| line.trim().strip_prefix("description:"))
        .map(|text| text.trim().trim_matches('"'))
        .unwrap_or("")
}

/// A lookup that found nothing: what was wrong and the command that lists what exists.
#[derive(Debug, PartialEq)]
pub struct Missing {
    pub code: &'static str,
    pub message: String,
    pub next: Vec<String>,
}

/// What `skills get` prints: its text and, for `--json`, the document.
#[derive(Debug, PartialEq)]
pub struct Shown {
    pub text: String,
    pub json: Value,
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

pub fn list() -> Shown {
    let mut text = String::new();
    let topics: Vec<Value> = SKILLS
        .iter()
        .map(|skill| {
            let names: Vec<&str> = skill.references.iter().map(|(name, _)| *name).collect();
            text.push_str(&format!("{}  {}\n", skill.topic, description(skill)));
            if !names.is_empty() {
                text.push_str(&format!("  references: {}\n", names.join(", ")));
            }
            json!({ "topic": skill.topic, "description": description(skill), "references": names })
        })
        .collect();
    text.push_str("Read one with `momo skills get TOPIC [--reference NAME]`.\n");
    Shown {
        text,
        json: json!({ "digest": DIGEST, "topics": topics }),
    }
}

pub fn get(
    topic: &str,
    reference: Option<&str>,
    references: bool,
    full: bool,
) -> Result<Shown, Missing> {
    let Some(skill) = find(topic) else {
        let known: Vec<&str> = SKILLS.iter().map(|skill| skill.topic).collect();
        return Err(Missing {
            code: "unknown_topic",
            message: format!(
                "No built-in skill \"{topic}\". Topics: {}.",
                known.join(", ")
            ),
            next: argv(&["momo", "skills", "list"]),
        });
    };
    let names: Vec<&str> = skill.references.iter().map(|(name, _)| *name).collect();
    if let Some(wanted) = reference {
        let wanted = wanted.strip_suffix(".md").unwrap_or(wanted);
        let Some((name, text)) = skill.references.iter().find(|(name, _)| *name == wanted) else {
            return Err(Missing {
                code: "unknown_reference",
                message: format!(
                    "The {topic} skill has no reference \"{wanted}\". References: {}.",
                    if names.is_empty() {
                        "none".to_owned()
                    } else {
                        names.join(", ")
                    }
                ),
                next: argv(&["momo", "skills", "get", skill.topic, "--references"]),
            });
        };
        return Ok(Shown {
            text: (*text).to_owned(),
            json: json!({ "topic": skill.topic, "reference": name, "digest": DIGEST, "text": text }),
        });
    }
    if references {
        let mut text = names.join("\n");
        text.push('\n');
        return Ok(Shown {
            text,
            json: json!({ "topic": skill.topic, "references": names, "digest": DIGEST }),
        });
    }
    let mut text = skill.text.to_owned();
    if full {
        for (name, body) in skill.references {
            text.push_str(&format!("\n\n<!-- reference: {name} -->\n\n{body}"));
        }
    } else if !names.is_empty() {
        text.push_str(&format!(
            "\n\nReferences ({}): read one with `momo skills get {} --reference NAME`.\n",
            names.join(", "),
            skill.topic
        ));
    }
    let mut doc =
        json!({ "topic": skill.topic, "digest": DIGEST, "text": skill.text, "references": names });
    if full {
        doc["referenceTexts"] = skill
            .references
            .iter()
            .map(|(name, body)| (name.to_string(), Value::String((*body).to_owned())))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    Ok(Shown { text, json: doc })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_the_momo_skill_and_its_references() {
        let kernel = get("momo", None, false, false).unwrap();
        assert!(kernel.text.starts_with("---"), "{}", kernel.text);
        assert!(kernel.text.contains("--reference NAME"));
        let names = get("momo", None, true, false).unwrap();
        assert!(names.text.lines().any(|line| line == "cli"));
        assert!(
            names.json["references"]
                .as_array()
                .unwrap()
                .contains(&json!("cli"))
        );
        let cli = get("momo", Some("cli"), false, false).unwrap();
        assert!(cli.text.starts_with("# The `momo` CLI"));
        assert_eq!(cli.json["reference"], "cli");
        assert_eq!(
            get("momo", Some("cli.md"), false, false).unwrap().text,
            cli.text
        );
        let full = get("momo", None, false, true).unwrap();
        assert!(full.text.contains("<!-- reference: cli -->"));
        assert!(full.text.contains(cli.text.as_str()));
        assert!(!description(find("momo").unwrap()).is_empty());
        assert!(list().text.contains("momo  "));
    }

    #[test]
    fn a_missing_topic_or_reference_names_the_next_step() {
        let topic = get("nope", None, false, false).unwrap_err();
        assert_eq!(topic.code, "unknown_topic");
        assert!(topic.message.contains("momo"));
        assert_eq!(topic.next, ["momo", "skills", "list"]);
        let reference = get("momo", Some("nope"), false, false).unwrap_err();
        assert_eq!(reference.code, "unknown_reference");
        assert!(reference.message.contains("cli"));
        assert_eq!(
            reference.next,
            ["momo", "skills", "get", "momo", "--references"]
        );
    }

    #[test]
    fn embeds_every_skill_folder_of_the_repository() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../resources/momo-builtin/skills");
        let mut on_disk: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.join("SKILL.md").is_file())
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        on_disk.sort();
        let embedded: Vec<&str> = SKILLS.iter().map(|skill| skill.topic).collect();
        assert_eq!(embedded, on_disk);
        let cli = std::fs::read_to_string(root.join("momo/references/cli.md")).unwrap();
        assert_eq!(get("momo", Some("cli"), false, false).unwrap().text, cli);
    }
}
