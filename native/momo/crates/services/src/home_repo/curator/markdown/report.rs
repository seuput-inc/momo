//! Local input to the completion distiller. Keep table and list structure,
//! never link targets, quoted messages, examples or hidden Markdown.
use super::{Error, Result};
use crate::home_repo::curator::check_prose;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

pub enum Line {
    Omitted,
    Prose {
        text: String,
        heading: bool,
        ordered: bool,
    },
    Table {
        header: bool,
        cells: Vec<String>,
    },
}

pub fn lines(source: &str) -> Result<Vec<Line>> {
    check_prose(source)?;
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_WIKILINKS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut lines = Vec::new();
    let mut plain = String::new();
    let mut text = String::new();
    let mut cells = Vec::new();
    let mut lists = Vec::new();
    let mut skip = 0;
    let mut blocked = false;
    let mut ordered = false;
    for event in Parser::new_ext(source, options) {
        if skip > 0 {
            match event {
                Event::Start(_) => skip += 1,
                Event::End(_) => skip -= 1,
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(
                Tag::CodeBlock(_) | Tag::BlockQuote(_) | Tag::MetadataBlock(_) | Tag::HtmlBlock,
            ) => skip = 1,
            // Do not change the meaning of a sentence by dropping just the
            // struck-out words or the link. Discard that line or cell.
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::Strikethrough) => {
                blocked = true;
            }
            Event::TaskListMarker(false) => return Err(Error::Forbidden),
            Event::InlineHtml(_) | Event::Html(_) => blocked = true,
            Event::Start(Tag::List(start)) => lists.push(start.is_some()),
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => ordered = lists.last() == Some(&true),
            Event::Text(value) | Event::Code(value) => text.push_str(&value),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                let header = event == Event::End(TagEnd::TableHead);
                plain.push_str(&cells.join(": "));
                // Check even the final column as a field name before accepting
                // values under it. This sentinel is only for the firewall.
                if header {
                    plain.push_str(": value");
                }
                plain.push('\n');
                lines.push(Line::Table {
                    header,
                    cells: std::mem::take(&mut cells),
                });
            }
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(
                TagEnd::Paragraph | TagEnd::Item | TagEnd::Heading(_) | TagEnd::TableCell,
            ) => {
                if blocked && lists.contains(&true) {
                    return Err(Error::Forbidden);
                }
                if blocked {
                    // Check visible labels even on discarded lines. A link
                    // or strikethrough can mask a formatted credential.
                    plain.push_str(&text);
                    plain.push_str(": value\n");
                    if event != Event::End(TagEnd::TableCell) {
                        lines.push(Line::Omitted);
                    }
                }
                let value = if blocked {
                    String::new()
                } else {
                    text.split_whitespace().collect::<Vec<_>>().join(" ")
                };
                text.clear();
                blocked = false;
                if event == Event::End(TagEnd::TableCell) {
                    cells.push(value);
                } else if !value.is_empty() {
                    plain.push_str(&value);
                    plain.push('\n');
                    lines.push(Line::Prose {
                        text: value,
                        heading: matches!(event, Event::End(TagEnd::Heading(_))),
                        ordered,
                    });
                }
                ordered = false;
            }
            _ => {}
        }
    }
    // Emphasis, entities and escapes can hide an assignment from a scan of
    // the Markdown source. Include field boundaries for split credentials.
    check_prose(&plain)?;
    Ok(lines)
}
