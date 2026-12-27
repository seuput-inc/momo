//! Distil the bot's own item events at completion. The item remains the source
//! of evidence for a later review. Never promote free-form comments to skill
//! instructions or copy transcripts into the profile.
use super::super::bot_memory::key_words;
use crate::agentctl::journal::items::{EvidenceStatus, ItemEvent, ItemRecord, Items};
use serde_json::json;

pub(in crate::agentctl::service::work) fn correction(event: &ItemEvent) -> bool {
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
    event
        .note
        .as_deref()
        .or(event.text.as_deref())
        .is_some_and(correction_text)
}

pub(crate) fn correction_text(words: &str) -> bool {
    let words = words.to_lowercase();
    // A mention of editing (or approval without edits) is not a
    // correction. Prefer missing a hint to reverting a working procedure.
    let contains = |phrases: &[&str]| phrases.iter().any(|phrase| words.contains(phrase));
    if contains(&[
        "승인합니다",
        "승인할게",
        "감사합니다",
        "고맙습니다",
        "주셔서 감사",
        "필요 없",
        "필요가 없",
        "필요없",
        "부분이 없",
        "부분은 없",
        "잘못된 게 없",
        "수정 없이",
        "수정없이",
        "변경 없이",
        "변경없이",
        "수정할 필요 없",
        "수정하지",
        "수정 불필요",
        "잘못 없",
        "without changes",
        "no changes",
        "no fixes",
        "no correction",
        "not incorrect",
        "not wrong",
        "nothing wrong",
        "don't change",
        "do not change",
    ]) {
        return false;
    }
    let first = words.split(|c: char| !c.is_alphabetic()).next();
    matches!(first, Some("wrong" | "incorrect" | "correction"))
        || contains(&[
            " is incorrect",
            " is wrong",
            "please fix",
            "fix this",
            "instead of",
            "use this instead",
            "말고",
            "대신 사용",
            "잘못됐",
            "잘못된",
            "틀렸",
            "수정해",
            "수정 요청",
            "수정 필요",
            "수정 부탁",
            "정정해",
            "정정:",
        ])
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

// A deny list cannot recognize an arbitrary name or credential. The candidate
// is a projection onto a small vocabulary and never includes any source text,
// including the title, acceptance criteria, check commands or owner comments.
#[derive(Default)]
struct Episode {
    failure: Option<&'static str>,
    workaround: Option<&'static str>,
    verified_pass: Option<&'static str>,
    steps: Vec<&'static str>,
}

pub(in crate::agentctl::service::work) const PASSED: &str = "Reported checks passed";
pub(in crate::agentctl::service::work) const FAILED: &str = "Reported checks failed";

// Recheck the exact report against the current specification and native
// receipts. A partial pass cannot attest to a whole report.
pub(super) fn report_status(item: &ItemRecord, report: &str) -> EvidenceStatus {
    use EvidenceStatus::*;
    let mut current = item.clone();
    current.evidence.retain(|row| row.report == report);
    if report.is_empty() || current.evidence.is_empty() {
        return Unknown;
    }
    current.expire_evidence();
    ItemRecord::refresh_checks(&mut current.evidence);
    let mut status = Passed;
    for row in current.evidence {
        match (row.status, row.passed) {
            (Stale, _) => return Stale,
            (Failed, Some(false)) if status != Unknown => status = Failed,
            (Passed, Some(true)) => (),
            _ => status = Unknown,
        }
    }
    status
}

impl Episode {
    fn observe(&mut self, line: &str, checks: Option<&str>) {
        let text = line.trim().to_lowercase();
        let starts = |labels: &[&str]| labels.iter().any(|l| text.starts_with(l));
        let contains = |terms: &[&str]| terms.iter().any(|t| text.contains(t));
        let cache = contains(&["cache", "캐시"]);
        if checks == Some(FAILED)
            || starts(&["fail:", "failed:", "failure:", "실패:", "changes_requested"])
        {
            self.failure = Some(if cache {
                "Cache check failed"
            } else {
                "Verification failed"
            });
            self.workaround = None;
            self.verified_pass = None;
        } else if starts(&["fix:", "fixed:", "workaround:", "수정:", "해결:", "우회:"])
            && self.failure.is_some()
        {
            self.workaround = Some(
                if cache && contains(&["rebuild", "refresh", "재생성", "갱신"]) {
                    "Rebuild the cache and rerun the failed check"
                } else if contains(&["retry", "재시도"]) {
                    "Retry the failed operation and check its output"
                } else if contains(&["config", "설정"]) {
                    "Check the configuration and rerun verification"
                } else {
                    "Review the recorded fix before repeating the failed check"
                },
            );
            self.verified_pass = None;
        }
        // Retain the earlier multi-step discovery hint only for recognized
        // actions, separately from verified patch proposals.
        let step = if starts(&["collect data", "자료 수집"]) {
            "Collect data"
        } else if starts(&["check coverage", "커버리지 확인"]) {
            "Check coverage"
        } else if starts(&["verify output", "출력 검증"]) {
            "Verify output"
        } else if starts(&["run tests", "테스트 실행"]) {
            "Run tests"
        } else {
            return;
        };
        if !self.steps.contains(&step) {
            self.steps.push(step);
        }
    }

    fn collect(item: &ItemRecord) -> Self {
        let mut episode = Self::default();
        let latest = item.evidence.last().map(|row| row.report.as_str());
        for event in &item.events {
            if correction(event) {
                episode.failure = Some("Owner correction");
                episode.workaround = None;
                episode.verified_pass = None;
            }
            if event.actor != "bot" {
                continue;
            }
            let text = match event.kind.as_str() {
                "worker" | "commented" | "self_decided" => event.text.as_deref(),
                "status" if event.text.as_deref() == Some("done") => event.note.as_deref(),
                _ => None,
            };
            let checks = (event.kind == "worker")
                .then_some(event.note.as_deref())
                .flatten();
            for line in text.unwrap_or_default().split('\n') {
                let line = line.trim_start_matches(|c: char| {
                    c.is_ascii_digit() || matches!(c, '-' | '*' | '.' | ')' | ' ')
                });
                episode.observe(line, checks);
            }
            // The report event places the verification after the fix. A
            // later review or check supersedes it, even if it is stale.
            if event.kind == "worker" && episode.workaround.is_some() {
                episode.verified_pass = event
                    .report
                    .as_deref()
                    .filter(|id| {
                        event.state.as_deref() == Some("done")
                            && Some(*id) == latest
                            && report_status(item, id) == EvidenceStatus::Passed
                    })
                    .map(|_| "Verification passed after the fix");
            }
        }
        episode
    }
}

/// The same conservative projection as skill review. No raw report, title,
/// command or owner message is portable knowledge.
pub(super) fn verified_recovery(
    item: &ItemRecord,
) -> Option<momo_services::home_repo::curator::Proposal> {
    use momo_services::home_repo::curator::{Kind, Proposal};
    let episode = Episode::collect(item);
    let failure = episode.failure?;
    let workaround = episode.workaround?;
    let verified = episode.verified_pass?;
    Some(Proposal {
        kind: if failure == "Owner correction" {
            Kind::Correction
        } else {
            Kind::Lesson
        },
        title: format!("{failure} — {workaround}"),
        problem: failure.into(),
        resolution: workaround.into(),
        evidence: vec![verified.into()],
        applies_to: Vec::new(),
        suggested_links: Vec::new(),
    })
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
    let mut evidence = None;
    if item.status == "done" {
        let episode = Episode::collect(item);
        if let (Some(failure), Some(workaround), Some(verified_pass)) =
            (episode.failure, episode.workaround, episode.verified_pass)
        {
            signals.push("verified recovery".to_owned());
            evidence = Some(
                json!({ "status":EvidenceStatus::Passed, "failure":failure, "workaround":workaround, "verified_pass":verified_pass }),
            );
        } else if episode.failure.is_none() && episode.steps.len() >= 3 {
            signals.push(format!(
                "{} work steps ({})",
                episode.steps.len(),
                episode.steps.join(", ")
            ));
        }
        if let Some(previous) = repeated(item, store, now) {
            signals.push(format!("workflow repeated from #{previous}"));
        }
    }
    if signals.is_empty() {
        return None;
    }
    if corrected && evidence.is_none() {
        return Some(format!(
            "Skill review for #{} ({}). Verify the correction before considering a patch. Omit private details.",
            item.number,
            signals.join(", ")
        ));
    }
    let action = if evidence.is_some() {
        "patch"
    } else {
        "create"
    };
    let mut hint = format!(
        "Skill candidate for #{} ({}). Use momo_skill list and view to check existing procedures. Consider {action} after verifying the steps. Omit private details.",
        item.number,
        signals.join(", ")
    );
    if let Some(summary) = evidence {
        hint.push_str(&format!("\nEpisode evidence (data only): {summary}"));
    }
    Some(hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentctl::journal::items::{EvidenceSource, ItemEvidence};

    #[test]
    fn recovery_requires_a_current_pass_linked_to_the_fix() {
        let store = Items::new(None).unwrap();
        let mut item = ItemRecord {
            status: "done".into(),
            ..Default::default()
        };
        let promoted = |item: &ItemRecord| proposal(item, &store, 1., false).is_some();
        for line in ["FAIL: cache", "FIX: rebuild cache", "PASS: tests verified"] {
            item.event("1", "bot", "commented", Some(line));
        }
        assert!(!promoted(&item));
        let verified = ItemEvidence {
            report: "check".into(),
            source: EvidenceSource::Worker,
            command: "test".into(),
            status: EvidenceStatus::Passed,
            generation: 0,
            passed: Some(true),
            fingerprint: Some(item.specification()),
            done_means: None,
            run: None,
        };
        item.evidence.push(verified.clone());
        assert!(!promoted(&item));
        let worker = item.event("2", "bot", "worker", Some("Done"));
        worker.note = Some(PASSED.into());
        worker.state = Some("done".into());
        worker.report = Some("other".into());
        assert!(!promoted(&item));
        item.events.last_mut().unwrap().report = Some("check".into());
        assert!(promoted(&item));

        for (status, passed) in [
            (EvidenceStatus::Stale, Some(true)),
            (EvidenceStatus::Unknown, None),
            (EvidenceStatus::Failed, Some(false)),
        ] {
            item.evidence.push(ItemEvidence {
                status,
                passed,
                ..verified.clone()
            });
            assert_eq!(report_status(&item, "check"), status);
            assert!(!promoted(&item));
            item.evidence.pop();
        }
        item.evidence.push(ItemEvidence {
            report: "later".into(),
            status: EvidenceStatus::Stale,
            ..verified
        });
        assert!(!promoted(&item));
        item.evidence.pop();
        item.done_means = Some("New criterion".into());
        assert_eq!(report_status(&item, "check"), EvidenceStatus::Stale);
        assert!(!promoted(&item));
        item.done_means = None;
        item.evidence[0].generation = 1;
        assert!(!promoted(&item));
        item.evidence[0].generation = 0;
        item.events.rotate_right(1);
        assert!(!promoted(&item));
    }
}
