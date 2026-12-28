//! A Git subject and an ordinary Markdown list are legible on every device.
//! An imported list is display metadata only. It grants no authority, check
//! credit, document access or right to revert a change.
use super::{Error, Result, firewall};
use crate::home_repo::curator::{Kind, Submission, valid_project_id};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Learned<'a> {
    title: &'a str,
    kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_project: Option<&'a str>,
}

const LABELS: [(Kind, &str); 6] = [
    (Kind::Lesson, "Lesson"),
    (Kind::Decision, "Decision"),
    (Kind::Playbook, "Playbook"),
    (Kind::Skill, "Skill"),
    (Kind::Reference, "Reference"),
    (Kind::Correction, "Correction"),
];

pub(in crate::home_repo) fn learning_message(batch: &[Submission]) -> Result<String> {
    let mut message = String::new();
    for item in batch {
        let p = &item.proposal;
        let title = p.title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() || title.len() > 512 {
            return Err(Error::Forbidden);
        }
        if message.is_empty() {
            message.push_str(&title);
            message.push('\n');
        }
        let (_, label) = LABELS
            .iter()
            .find(|(kind, _)| *kind == p.kind)
            .ok_or(Error::Forbidden)?;
        message.push_str("\n- ");
        message.push_str(label);
        if let Some(scope) = p.source_project().filter(|id| valid_project_id(id)) {
            message.push_str(&format!(" ({scope})"));
        }
        message.push_str(" — ");
        message.push_str(&title);
    }
    firewall::validate_learning(&message)?;
    Ok(message)
}

pub(super) fn knowledge<'a>(subject: &str, body: &'a str) -> Option<Vec<Learned<'a>>> {
    if body.is_empty() || body.len() > 8192 {
        return None;
    }
    firewall::validate_learning(body).ok()?;
    let mut items = Vec::new();
    for line in body.lines() {
        let (label, title) = line.strip_prefix("- ")?.split_once(" — ")?;
        if title.is_empty()
            || title.len() > 512
            || title.chars().any(char::is_control)
            || (items.is_empty() && subject != title)
        {
            return None;
        }
        let (label, source_project) = if let Some((label, scope)) = label.split_once(" (") {
            let id = scope.strip_suffix(')')?;
            if !valid_project_id(id) {
                return None;
            }
            (label, Some(id))
        } else {
            (label, None)
        };
        let (kind, _) = LABELS.iter().find(|(_, name)| *name == label)?;
        items.push(Learned {
            title,
            kind: *kind,
            source_project,
        });
    }
    (!items.is_empty()).then_some(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_lists_are_descriptive_only_and_never_expose_untrusted_body_text() {
        for body in [
            "Notes from an unrelated commit",
            "- Decision (example/search) — Other",
            "- Decision (../private) — Title",
            "- Decision — Title\n- Review — Unknown kind",
            "- Decision — Title\n- Lesson — Customer name Alice",
            "- Decision — Title\n- Skill — 고객별 기록",
            "- Decision — Title\n- Playbook — Example api_key=fixture-token",
            "- Decision — Title\n- Reference — c&#117;stomer name",
        ] {
            assert!(knowledge("Title", body).is_none());
        }
        let facts = knowledge("Title", "- Decision — Title\n- Skill — Practice\n").unwrap();
        assert_eq!(facts.len(), 2);
        assert!(facts[1].source_project.is_none());
    }
}
