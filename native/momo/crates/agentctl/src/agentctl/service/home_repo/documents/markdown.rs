//! Preserve the owner's prose and foreign frontmatter. Only validated graph
//! targets become links. Proposal strings remain literal text in Markdown.
use momo_base::{clock, yaml};
pub(super) use momo_services::home_repo::curator::markdown::{related, supersede};
use momo_services::home_repo::{
    Error, Result,
    curator::{
        DocumentEdit, Kind, Proposal,
        markdown::{frontmatter, list, newline, relation, target},
    },
};
use serde_json::{Value, json};

pub(super) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn literal(text: &str) -> String {
    let mut out = String::new();
    for ch in one_line(text).chars() {
        if r#"\`*_[]<>&|~"#.contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn core(p: &Proposal) -> String {
    let problem = literal(&p.problem);
    if super::global_skill(p) {
        return format!("**Procedure**\n\n{}", p.resolution);
    }
    if matches!(p.kind, Kind::Playbook | Kind::Skill) {
        let mut body = format!("**Problem** {problem}\n\n**Procedure**\n");
        for (index, step) in p.resolution.lines().enumerate() {
            let step = step
                .split_once(". ")
                .filter(|(number, _)| number.parse::<usize>().is_ok())
                .map_or_else(|| step.strip_prefix("- ").unwrap_or(step), |(_, text)| text);
            body.push_str(&format!("\n{}. {}", index + 1, literal(step)));
        }
        body
    } else {
        // Keep the useful part near the start of short search excerpts.
        format!(
            "**Resolution** {}\n\n**Problem** {problem}",
            literal(&p.resolution)
        )
    }
}

pub(super) fn overview(summary: &str, points: &[String]) -> String {
    let mut body = format!("{}\n\n", literal(summary));
    if !points.is_empty() {
        for point in points {
            body.push_str(&format!("- {}\n", literal(point)));
        }
        body.push('\n');
    }
    body
}

pub(super) fn new_document(
    path: &str,
    p: &Proposal,
    replaces: Option<&str>,
    overview: &str,
) -> Result<String> {
    let date = clock::iso(clock::wall_ms());
    let mut metadata = json!({
        "title":p.title, "status":"active", "confidence":if p.observation() { "low" } else { "high" },
        "applies_to":p.applies_to, "updated":&date[..10]
    });
    if p.kind == Kind::Skill {
        metadata["name"] = json!(super::skill_name(&p.title));
        metadata["description"] = json!(&p.problem[..p.problem.floor_char_boundary(1024)]);
    }
    if let Some(old) = replaces {
        metadata["supersedes"] = json!(relation(path, old));
    }
    let header = yaml::edit("", &Value::Null, &metadata).map_err(|_| Error::Forbidden)?;
    Ok(format!(
        "---\n{header}---\n# {}\n\n{overview}{}\n",
        literal(&p.title),
        core(p)
    ))
}

pub(super) fn same_solution(doc: &DocumentEdit, p: &Proposal) -> bool {
    contains_solution(&doc.markdown, p)
}

pub(in super::super) fn contains_solution(markdown: &str, p: &Proposal) -> bool {
    markdown
        .replace("\r\n", "\n")
        .contains(&format!("\n{}\n", core(p)))
}

/// Keep each distinct verified case intact even if a semantic match was
/// imperfect. Only the native planner supplies headings and link syntax.
pub(super) fn append_case(doc: &mut DocumentEdit, p: &Proposal, overview: &str) {
    if !same_solution(doc, p) {
        let lf = newline(&doc.markdown);
        let section = format!("\n## {}\n\n{overview}{}\n", literal(&p.title), core(p));
        doc.markdown.push_str(&section.replace('\n', lf));
    }
}

/// Local patches append troubleshooting notes. Apply only the missing
/// suffix of a known procedure, never replace a divergent home copy.
pub(super) fn extend_skill(doc: &mut DocumentEdit, p: &Proposal, overview: &str) -> Result<()> {
    let (start, end, _) = frontmatter(&doc.markdown)?;
    let header = &doc.markdown[start..end];
    let map = yaml::parse(header)
        .ok()
        .and_then(|d| d.as_mapping())
        .ok_or(Error::Forbidden)?;
    let name = super::skill_name(&p.title);
    if map
        .get("name")
        .is_none_or(|n| n.to_string().trim().trim_matches(['\'', '"']) != name)
    {
        return Err(Error::Forbidden);
    }
    let date = clock::iso(clock::wall_ms());
    let changed = yaml::edit(header, &json!({}), &json!({"updated":&date[..10]}))
        .map_err(|_| Error::Forbidden)?;
    doc.markdown.replace_range(start..end, &changed);
    if super::global_skill(p) && !same_solution(doc, p) {
        let lf = newline(&doc.markdown);
        let body = core(p).replace('\n', lf);
        let marker = format!("{lf}{lf}## Troubleshooting{lf}");
        let (at, offset) = body
            .rmatch_indices(&marker)
            .find_map(|(i, _)| {
                doc.markdown
                    .find(&format!("{lf}{}{lf}", &body[..i]))
                    .map(|start| (start + lf.len() + i, i))
            })
            .ok_or(Error::Forbidden)?;
        doc.markdown.insert_str(at, &body[offset..]);
    } else {
        append_case(doc, p, overview);
    }
    Ok(())
}

pub(super) fn enrich(doc: &mut DocumentEdit, p: &Proposal) -> Result<()> {
    if doc.expected_blob.is_some() && !same_solution(doc, p) {
        // A prior solution edited by the owner is no longer verified by the
        // original evidence. Never revert it or attach misleading citations.
        return Err(Error::Forbidden);
    }
    list(
        &mut doc.markdown,
        "Evidence",
        p.evidence.iter().map(|item| format!("- {}", literal(item))),
    );
    let links = p
        .suggested_links
        .iter()
        .map(String::as_str)
        .filter(|target| *target != doc.path)
        .chain([super::INDEX]);
    related(&mut doc.markdown, links);
    Ok(())
}

/// Give the adviser a short passage, not foreign YAML or a list of proof
/// references. There is no need to send the whole document to the model.
pub(super) fn excerpt(text: &str) -> String {
    let body = match frontmatter(text) {
        Ok((_, _, after)) => &text[after..],
        Err(_) => text,
    };
    let passage = body[..body.floor_char_boundary(640)]
        .lines()
        .take_while(|line| !matches!(line.trim(), "## Evidence" | "## Related"))
        .collect::<Vec<_>>()
        .join(" ");
    one_line(&passage)
}

fn entry(path: &str, title: &str) -> String {
    format!("- [{}]({})", literal(title), target(path))
}

pub(super) fn add_entry(index: &mut String, path: &str, title: &str) {
    let folder = path.split('/').next().unwrap_or("");
    let mut heading = folder.to_owned();
    heading[..1].make_ascii_uppercase();
    list(index, &heading, [entry(path, title)]);
}

pub(super) fn archive_entry(index: &mut String, path: &str, title: &str) {
    let row = entry(path, title);
    let mut at = 0;
    let mut decisions = false;
    for line in index.split_inclusive('\n') {
        if line.starts_with("## ") {
            decisions = line.trim_end() == "## Decisions";
        } else if decisions && line.trim_end() == row {
            index.replace_range(at..at + line.len(), "");
            break;
        }
        at += line.len();
    }
    list(index, "Archive", [row]);
}
