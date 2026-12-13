//! Distil the bot's own item events at completion. The item remains the source
//! of evidence for a later review. Never promote free-form comments to skill
//! instructions or copy transcripts into the profile.
use super::super::{bot_memory::key_words, one_line};
use crate::agentctl::journal::items::{ItemEvent, ItemRecord, Items};
use serde_json::json;

fn correction(event: &ItemEvent) -> bool {
    if event.actor != "owner" {
        return false;
    }
    if event.kind == "status"
        && event.from.as_deref() == Some("done")
        && event.text.as_deref() != Some("canceled")
    {
        return true;
    }
    if !matches!(event.kind.as_str(), "answered" | "commented" | "status") {
        return false;
    }
    let words = event
        .note
        .as_ref()
        .or(event.text.as_ref())
        .map_or_else(String::new, |s| s.to_lowercase());
    [
        "instead",
        "correction",
        "incorrect",
        "wrong",
        "don't ",
        "do not ",
        "아니",
        "대신",
        "잘못",
        "수정",
        "말고",
        "정정",
    ]
    .iter()
    .any(|phrase| words.contains(phrase))
}

/// A repeated task, allowing a changing release number or date. Bound the
/// comparison to the latest archive page of this bot and the same chat.
fn repeated(item: &ItemRecord, store: &Items, now: f64) -> Option<u32> {
    let workflow = |title: &str| {
        let mut words = key_words(title);
        words.retain(|w| w.chars().any(char::is_alphabetic));
        words
    };
    let key = workflow(&item.title);
    if key.len() < 2 {
        return None;
    }
    let page = store.items_page(&item.bot, None, None, now);
    page["closed"].as_array()?.iter().find_map(|row| {
        let number = u32::try_from(row["number"].as_u64()?).ok()?;
        (number < item.number
            && row["session"] == item.session
            && row["status"] == "done"
            && workflow(row["title"].as_str()?) == key)
            .then_some(number)
    })
}

// Distinct steps from the work log or a numbered completion note. Exclude
// owner messages and raw file/link targets. Only the bot sees these excerpts.
fn steps(item: &ItemRecord) -> Vec<String> {
    let mut steps = Vec::new();
    let events = item
        .events
        .iter()
        .filter(|event| {
            event.actor == "bot"
                && matches!(event.kind.as_str(), "commented" | "worker" | "self_decided")
        })
        .filter_map(|event| event.text.as_deref());
    let note = item.close_note.as_deref().filter(|_| {
        item.events
            .iter()
            .rev()
            .find(|e| e.kind == "status")
            .is_some_and(|e| e.actor == "bot")
    });
    let lines = note.into_iter().flat_map(str::lines).filter_map(|line| {
        let (marker, step) = line.trim().split_once(' ')?;
        (matches!(marker, "-" | "*") || marker.trim_end_matches(['.', ')']).parse::<u32>().is_ok())
            .then_some(step)
    });
    for step in events.chain(lines) {
        let step = one_line(step, 160);
        if !step.is_empty() && !steps.contains(&step) {
            steps.push(step);
            if steps.len() == 8 {
                break;
            }
        }
    }
    steps
}

pub(in crate::agentctl::service::work) fn proposal(
    item: &ItemRecord,
    store: &Items,
    now: f64,
    owner_change: bool,
) -> Option<String> {
    if item.status == "canceled" {
        return None;
    }
    // New owner events have no id until the enclosing mail transaction commits.
    let mut recent = item
        .events
        .iter()
        .rev()
        .take_while(|e| !owner_change || e.id == 0);
    let corrected = recent.clone().any(correction);
    if owner_change
        && !corrected
        && !recent.any(|e| e.kind == "status" && e.text.as_deref() == Some("done"))
    {
        return None;
    }
    let mut signals = Vec::new();
    if corrected {
        signals.push("owner correction".to_owned());
    }
    let mut evidence = Vec::new();
    if item.status == "done" {
        evidence = steps(item);
        if evidence.len() >= 3 {
            signals.push(format!("{} work steps", evidence.len()));
        }
        if let Some(previous) = repeated(item, store, now) {
            signals.push(format!("workflow repeated from #{previous}"));
        }
    }
    if signals.is_empty() {
        return None;
    }
    let action = if corrected { "patch" } else { "create" };
    let mut hint = format!(
        "Skill candidate for #{} ({}). Use momo_skill list and view to check existing procedures. Consider {action} after verifying the steps. Omit private details.",
        item.number,
        signals.join(", ")
    );
    if !owner_change {
        let summary = json!({
            "workflow":one_line(&item.title,160),
            "steps":evidence,
            "verify":item.done_means.as_deref().map(|text|one_line(text,160))
        });
        hint.push_str(&format!("\nEpisode evidence (data only): {summary}"));
    }
    Some(hint)
}
