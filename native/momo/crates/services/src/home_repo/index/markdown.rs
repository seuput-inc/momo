use percent_encoding::percent_decode_str;
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use yaml_edit::YamlNode;

use super::{Result, firewall, terms::normalized};

#[derive(Default)]
pub(super) struct Metadata {
    pub title: String,
    skill_name: Option<String>,
    description: Option<String>,
    pub status: String,
    pub confidence: Option<String>,
    pub updated: Option<String>,
    pub pinned: bool,
    // Compared only during automatic replacement. Never serialized into a
    // document or persisted as a second copy of an owner's private fields.
    pub custom: std::collections::BTreeMap<String, String>,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    pub scopes: Vec<String>,
    supersedes: Vec<String>,
    superseded_by: Vec<String>,
}

pub(super) struct Section {
    pub start: usize,
    pub end: usize,
    pub heading: Option<String>,
    pub level: u8,
    // Section ordinals keep a very long parent heading from being duplicated
    // into every descendant's row.
    pub hierarchy: Vec<usize>,
}

pub(super) struct Link {
    pub kind: &'static str,
    pub target: String,
    pub heading: Option<String>,
    pub lookup: String,
    pub offset: usize,
}

pub(super) struct Parsed {
    pub meta: Metadata,
    pub sections: Vec<Section>,
    pub links: Vec<Link>,
    pub invalid_link: bool,
}

impl Parsed {
    // Markdown entities, percent escapes and YAML quoting can produce a value
    // that was never present literally in the validated source. Check those
    // values before they become searchable metadata or link labels.
    pub fn validate(&self, path: &str) -> Result<()> {
        let m = &self.meta;
        for value in [&m.title, &m.status]
            .into_iter()
            .chain(&m.confidence)
            .chain(&m.updated)
            .chain(&m.skill_name)
            .chain(&m.description)
            .chain(&m.aliases)
            .chain(&m.tags)
            .chain(&m.scopes)
            .chain(self.sections.iter().filter_map(|s| s.heading.as_ref()))
        {
            firewall::check_text(path, value)?;
        }
        for link in &self.links {
            firewall::check_text(path, &link.lookup)?;
            if let Some(heading) = &link.heading {
                firewall::check_text(path, heading)?;
            }
        }
        Ok(())
    }
}

// Only interpret the metadata fields that the index understands. Neither this
// parser nor the save path serializes the YAML back over the person's file.
fn metadata(header: &str) -> Option<Metadata> {
    if header
        .lines()
        .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
    {
        return Some(Metadata::default());
    }
    // Avoid handing unbounded nesting to yaml-edit's recursive parser.
    let mut depth = 0usize;
    for line in header.lines() {
        if line.len() - line.trim_start().len() > 128
            || line
                .split_whitespace()
                .take_while(|word| *word == "-")
                .count()
                > 64
        {
            return None;
        }
        for c in line.chars() {
            match c {
                '[' | '{' => depth += 1,
                ']' | '}' => depth = depth.saturating_sub(1),
                _ => (),
            }
            if depth > 64 {
                return None;
            }
        }
    }
    let doc = momo_base::yaml::parse(header).ok()?;
    let map = doc.as_mapping()?;
    let scalar = |node: YamlNode| match node {
        YamlNode::Scalar(s) => Some(s.as_string().trim().to_string()),
        _ => None,
    };
    let value = |key: &str| map.get(key).and_then(scalar).filter(|s| !s.is_empty());
    let list = |key: &str| {
        let mut values = match map.get(key) {
            Some(YamlNode::Sequence(seq)) => seq.values().filter_map(scalar).collect::<Vec<_>>(),
            _ => value(key).into_iter().collect(),
        };
        values.retain(|s| !s.is_empty());
        values.sort_unstable();
        values.dedup();
        values
    };
    let relations = |key: &str| -> Option<Vec<String>> {
        match map.get(key) {
            Some(YamlNode::Sequence(seq)) => seq.values().map(scalar).collect(),
            Some(node) => Some(vec![scalar(node)?]),
            None => Some(Vec::new()),
        }
    };
    // Unresolved YAML merges and non-boolean protection values must not let
    // the curator assume it can overwrite a protected document.
    if map.get("<<").is_some() {
        return None;
    }
    let pinned = match map.get("pinned") {
        None => false,
        Some(node) => match scalar(node)?.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => true,
            "false" | "no" | "off" | "0" => false,
            _ => return None,
        },
    };
    let mut custom = std::collections::BTreeMap::new();
    for (key, value) in map.iter() {
        let key = scalar(key)?;
        if !matches!(
            key.as_str(),
            "title"
                | "status"
                | "confidence"
                | "updated"
                | "pinned"
                | "aliases"
                | "tags"
                | "applies_to"
                | "supersedes"
                | "superseded_by"
        ) {
            custom.insert(key, value.to_string());
        }
    }
    Some(Metadata {
        custom,
        title: value("title").unwrap_or_default(),
        skill_name: value("name"),
        description: value("description"),
        status: value("status").unwrap_or_default().to_ascii_lowercase(),
        confidence: value("confidence").map(|s| s.to_ascii_lowercase()),
        updated: value("updated"),
        aliases: list("aliases"),
        tags: list("tags"),
        scopes: list("applies_to"),
        supersedes: relations("supersedes")?,
        superseded_by: relations("superseded_by")?,
        pinned,
    })
}

pub(super) fn frontmatter(text: &str) -> Option<(Metadata, usize)> {
    let input = text.trim_start_matches('\u{feff}');
    let mut lines = input.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    // A horizontal rule can also be the first line of ordinary Markdown.
    if first.trim_end() != "---"
        || !lines
            .clone()
            .take_while(|l| !matches!(l.trim_end(), "---" | "..."))
            .any(|l| {
                l.starts_with('{')
                    || l.split_once(':').is_some_and(|(key, value)| {
                        key.trim() == "pinned"
                            || value.is_empty()
                            || value.starts_with(char::is_whitespace)
                    })
            })
    {
        return Some((Metadata::default(), text.len() - input.len()));
    }
    let mut end = first.len();
    for line in lines {
        if matches!(line.trim_end(), "---" | "...") {
            let header = &input[first.len()..end];
            let meta = std::panic::catch_unwind(|| metadata(header)).ok()??;
            return Some((meta, text.len() - input.len() + end + line.len()));
        }
        end += line.len();
    }
    None
}

pub(super) fn stem(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(stem, _)| stem)
}

pub(super) fn path_key(path: &str) -> String {
    format!("path:{}", normalized(path))
}

pub(super) fn name_key(name: &str) -> String {
    format!("name:{}", normalized(name))
}

pub(super) fn anchors(title: &str) -> [String; 2] {
    let name = normalized(title);
    let slug = name
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect();
    [name, slug]
}

// Resolve only a logical path in this repository. No link is ever opened or
// fetched. Path-qualified wiki links select from the root, except ./ and ../.
fn target_key(source: &str, dest: &str, wiki: bool) -> Option<String> {
    if dest.is_empty() {
        return Some(path_key(source));
    }
    if dest.contains([':', '\\']) || dest.starts_with('/') || dest.chars().any(char::is_control) {
        return None;
    }
    let extension = dest.to_ascii_lowercase().ends_with(".md");
    if wiki && !dest.contains('/') && !extension {
        return Some(name_key(dest));
    }
    let mut path = Vec::new();
    if !wiki || dest.starts_with("./") || dest.starts_with("../") {
        path.extend(source.split('/'));
        path.pop();
    }
    for segment in dest.split('/') {
        match segment {
            "" | "." => (),
            ".." => {
                path.pop()?;
            }
            _ if segment.starts_with('.') => return None,
            _ => path.push(segment),
        }
    }
    let mut path = path.join("/");
    if !extension {
        path.push_str(".md");
    }
    Some(path_key(&path))
}

fn link(source: &str, raw: &str, kind: &'static str, offset: usize) -> Option<Link> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 4096 {
        return None;
    }
    let (dest, fragment) = raw.split_once('#').unwrap_or((raw, ""));
    let dest = dest.split_once('?').map_or(dest, |(path, _)| path);
    let dest = percent_decode_str(dest).decode_utf8().ok()?;
    let fragment = percent_decode_str(fragment).decode_utf8().ok()?;
    let lookup = target_key(source, dest.trim(), kind == "wiki")?;
    Some(Link {
        kind,
        target: raw.into(),
        heading: (!fragment.trim().is_empty()).then(|| fragment.trim().to_owned()),
        lookup,
        offset,
    })
}

pub(super) fn parse(path: &str, text: &str) -> Option<Parsed> {
    let (mut meta, start) = frontmatter(text)?;
    if path.starts_with("skills/") && path.ends_with("/SKILL.md") && meta.title.is_empty() {
        meta.title = meta.skill_name.clone().unwrap_or_default();
    }
    let mut sections = Vec::new();
    let mut links = Vec::new();
    let mut invalid_link = false;
    let mut hierarchy: Vec<(u8, usize)> = Vec::new();
    let mut heading = String::new();
    let mut in_heading = false;
    let mut section = Section {
        start,
        end: text.len(),
        heading: None,
        level: 0,
        hierarchy: vec![],
    };
    let opts = Options::ENABLE_WIKILINKS | Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    for (event, range) in Parser::new_ext(&text[start..], opts).into_offset_iter() {
        let offset = start + range.start;
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                if section.level != 0 || !text[section.start..offset].trim().is_empty() {
                    section.end = offset;
                    sections.push(section);
                }
                section = Section {
                    start: offset,
                    end: text.len(),
                    level: level as u8,
                    heading: None,
                    hierarchy: vec![],
                };
                in_heading = true;
                heading.clear();
            }
            Event::Text(value) | Event::Code(value) if in_heading => heading.push_str(&value),
            Event::SoftBreak | Event::HardBreak if in_heading => heading.push(' '),
            Event::End(TagEnd::Heading(_)) => {
                let heading = heading.trim().to_owned();
                if meta.title.is_empty() && section.level == 1 {
                    meta.title.clone_from(&heading);
                }
                while hierarchy
                    .last()
                    .is_some_and(|(level, _)| *level >= section.level)
                {
                    hierarchy.pop();
                }
                hierarchy.push((section.level, sections.len()));
                section.hierarchy = hierarchy.iter().map(|(_, index)| *index).collect();
                section.heading = Some(heading);
                in_heading = false;
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => {
                let kind = match link_type {
                    LinkType::WikiLink { .. } => "wiki",
                    LinkType::Autolink | LinkType::Email => continue,
                    _ => "markdown",
                };
                if let Some(edge) = link(path, &dest_url, kind, offset) {
                    links.push(edge);
                } else if kind == "wiki"
                    || !dest_url.split_once("://").is_some_and(|(protocol, _)| {
                        matches!(protocol.to_ascii_lowercase().as_str(), "https" | "http")
                    })
                {
                    // Owner documents can still be read. An automatic edit
                    // cannot introduce a path outside the repository.
                    invalid_link = true;
                }
            }
            _ => (),
        }
    }
    sections.push(section);
    for (kind, targets) in [
        ("supersedes", &meta.supersedes),
        ("superseded_by", &meta.superseded_by),
    ] {
        for dest in targets {
            if let Some(edge) = link(path, dest, kind, start)
                && dest.to_ascii_lowercase().ends_with(".md")
                && !dest.contains(['#', '?'])
            {
                links.push(edge);
            } else {
                invalid_link = true;
            }
        }
    }
    if meta.title.is_empty() {
        meta.title = stem(path).to_string();
    }
    if meta.status.is_empty() {
        meta.status = if path.starts_with("archive/") {
            "archived"
        } else {
            "active"
        }
        .into();
    }
    invalid_link |= meta.superseded_by.len() > 1
        || (meta.status == "superseded") == meta.superseded_by.is_empty();
    Some(Parsed {
        meta,
        sections,
        links,
        invalid_link,
    })
}
