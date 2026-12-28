//! Distil a checked completion separately from the bot's own item events.
//! Never promote free-form comments to skill instructions or copy transcripts.
mod practice;
mod report;
pub(in crate::agentctl::service) use report::Completion;

use super::super::bot_memory::key_words;
use crate::agentctl::journal::items::{EvidenceStatus, ItemEvent, ItemRecord, Items};
use momo_services::home_repo::curator::{Kind, Proposal};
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

// Private skill-review hints over item history use only recognized actions.
// Only the current, checked final answer may supply a more specific principle.
#[derive(Default)]
struct Episode {
    failure: Option<&'static str>,
    workaround: Option<&'static str>,
    verified_pass: Option<&'static str>,
    steps: Vec<&'static str>,
}

pub(in crate::agentctl::service::work) const PASSED: &str = "Reported checks passed";
pub(in crate::agentctl::service::work) const FAILED: &str = "Reported checks failed";
const UNKNOWN_FIX: &str = "Review the recorded fix before repeating the failed check";

fn strip_bullet(line: &str) -> &str {
    let line = line.trim_start_matches(['-', '*', ' ']);
    if let Some((number, rest)) = line.split_once(['.', ')'])
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        return rest.trim_start();
    }
    line
}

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
    fn observe(&mut self, text: &str, checks: Option<&str>) {
        let starts = |labels: &[&str]| labels.iter().any(|l| text.starts_with(l));
        let contains = |terms: &[&str]| terms.iter().any(|t| text.contains(t));
        let cache = contains(&["cache", "캐시"]);
        let failed = checks == Some(FAILED)
            || starts(&[
                "fail:",
                "failed:",
                "failure:",
                "실패:",
                "changes_requested",
                "the cache check failed",
                "cache check failed",
                "check failed",
                "tests failed",
                "the check failed",
                "verification failed",
            ])
            || contains(&["검증에 실패", "검사에 실패", "테스트에 실패"]);
        if failed {
            self.failure = Some(if cache {
                "Cache check failed"
            } else {
                "Verification failed"
            });
            self.workaround = None;
            self.verified_pass = None;
        }
        let rebuilt = cache && contains(&["rebuilt", "refreshed", "재생성했", "갱신했"]);
        let retried = contains(&["retried", "재시도했"]);
        let configured = contains(&["updated the config", "changed the config", "설정을 변경했"]);
        if !failed
            && self.failure.is_some()
            && (rebuilt
                || retried
                || configured
                || starts(&["fix:", "fixed:", "workaround:", "수정:", "해결:", "우회:"]))
        {
            self.workaround = Some(
                if rebuilt || cache && contains(&["rebuild", "refresh", "재생성", "갱신"]) {
                    "Rebuild the cache and rerun the failed check"
                } else if retried || contains(&["retry", "재시도"]) {
                    "Retry the failed operation and check its output"
                } else if contains(&["config", "설정"]) {
                    "Check the configuration and rerun verification"
                } else {
                    UNKNOWN_FIX
                },
            );
            self.verified_pass = None;
        }
        // Retain the earlier multi-step discovery hint only for recognized
        // actions, separately from verified patch proposals.
        let step = if starts(&["collect data", "collected data", "자료 수집"]) {
            "Collect data"
        } else if starts(&["check coverage", "checked coverage", "커버리지 확인"]) {
            "Check coverage"
        } else if starts(&["verify output", "verified output", "출력 검증"]) {
            "Verify output"
        } else if starts(&["run tests", "ran tests", "테스트 실행"]) {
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
                episode.observe(&strip_bullet(line).trim().to_lowercase(), checks);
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

/// The caller must first verify the turn's edit and check, or the current
/// worker's report. Text never supplies a pass. The flag denotes a repair.
pub(in crate::agentctl::service) fn distill(
    completion: Completion,
    corrected: bool,
    recovered: bool,
) -> Option<(Proposal, bool)> {
    if let Some(proposal) = completion.project(corrected, recovered) {
        return Some((proposal, corrected || recovered));
    }
    let mut episode = Episode {
        failure: if corrected {
            Some("Owner correction")
        } else {
            recovered.then_some("Verification failed")
        },
        ..Default::default()
    };
    let mut technique = None;
    for line in completion.prose {
        for sentence in line.split(". ") {
            let sentence = sentence.trim().to_lowercase();
            if practice::uncertain(&sentence) {
                // A disclaimer about unrelated work (for instance, "not
                // pushed") cannot disprove a checked implementation.
                if ["test", "check", "verif", "검사", "검증", "테스트"]
                    .iter()
                    .any(|word| sentence.contains(word))
                {
                    return None;
                }
                continue;
            }
            episode.observe(&sentence, None);
            technique = technique.or_else(|| practice::recognize(&sentence));
        }
    }
    let (kind, title, problem, resolution, repair) = if let (Some(failure), Some(fix)) =
        (episode.failure, episode.workaround)
        && fix != UNKNOWN_FIX
    {
        (
            if failure == "Owner correction" {
                Kind::Correction
            } else {
                Kind::Lesson
            },
            format!("{failure} — {fix}"),
            failure,
            fix.into(),
            true,
        )
    } else if let Some(practice) = technique
        && (episode.failure.is_none() || corrected || recovered)
    {
        (
            practice.kind,
            practice.title,
            practice.problem,
            practice.resolution,
            false,
        )
    } else if episode.failure.is_none() && episode.steps.len() >= 3 {
        (
            Kind::Playbook,
            "Repeatable verification steps".into(),
            "Repeat the checks for a similar change.",
            episode.steps.join("\n"),
            false,
        )
    } else {
        return None;
    };
    let verified = if repair {
        "Verification passed after the fix"
    } else {
        "Native checks passed for the completed work."
    };
    Some((
        Proposal {
            kind,
            title,
            problem: problem.into(),
            resolution,
            evidence: vec![verified.into()],
            applies_to: Vec::new(),
            suggested_links: Vec::new(),
        },
        repair,
    ))
}

#[cfg(test)]
pub(in crate::agentctl::service) fn checked_report(
    text: &str,
    corrected: bool,
    recovered: bool,
) -> Option<(Proposal, bool)> {
    distill(Completion::parse(text).ok()?, corrected, recovered)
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

    // This exercises projection in isolation. The ledger must first validate a
    // native check for the same worker report, covered by work/tests/home_repo.
    fn project(text: &str) -> Option<Proposal> {
        checked_report(text, false, false).map(|(proposal, _)| proposal)
    }

    #[test]
    fn checked_first_success_projects_a_lesson_decision_or_procedure() {
        let lesson = project("Implemented cache invalidation when inputs change.\nResult: ok")
            .expect("first success");
        assert_eq!(lesson.kind, Kind::Lesson);
        assert!(lesson.resolution.contains("cache"));
        let korean = project("입력이 바뀔 때 캐시를 무효화하도록 구현했습니다.\nResult: ok")
            .expect("Korean completion");
        assert_eq!(korean, lesson);
        assert_eq!(
            project("Implemented cache invalidation when inputs change.\nNot pushed."),
            Some(lesson.clone())
        );
        let key = |proposal, source: &str| {
            momo_services::home_repo::curator::Submission {
                proposal,
                source: source.into(),
                proof: "native-check".into(),
            }
            .key()
            .unwrap()
        };
        assert_eq!(key(korean, "worker-a"), key(lesson, "worker-b"));
        let decision = project(
            "Decided to key the cache by the input hash to prevent stale results.\nPrivate Name",
        )
        .unwrap();
        assert_eq!(decision.kind, Kind::Decision);
        assert!(decision.resolution.contains("hash"));
        let encoded = serde_json::to_string(&decision).unwrap();
        for private in ["Decided", "Private Name"] {
            assert!(!encoded.contains(private), "{encoded}");
        }
        let procedure = project("1. Collect data\n2. Check coverage\n3. Verify output").unwrap();
        assert_eq!(procedure.kind, Kind::Playbook);
        assert!(
            procedure.resolution.find("Collect data").unwrap()
                < procedure.resolution.find("Verify output").unwrap()
        );
    }

    #[test]
    fn completed_actions_combine_known_subjects_without_copying_user_terms() {
        for (english, korean, kind, subject) in [
            (
                "Unified response parsing across private providers.",
                "응답 파싱 로직을 공통화했습니다.",
                Kind::Lesson,
                "parsing",
            ),
            (
                "Decided to separate search from indexing.",
                "검색과 인덱싱을 분리하기로 결정했습니다.",
                Kind::Decision,
                "indexing",
            ),
            (
                "Decoupled validation from storage.",
                "저장과 검증을 분리했습니다.",
                Kind::Lesson,
                "storage",
            ),
            (
                "Added regression tests for timeouts.",
                "시간 초과 회귀 테스트를 추가했습니다.",
                Kind::Lesson,
                "timeout",
            ),
        ] {
            let learned = project(english).expect(english);
            assert_eq!(learned.kind, kind);
            assert!(learned.resolution.contains(subject));
            assert!(!serde_json::to_string(&learned).unwrap().contains("private"));
            assert_eq!(project(korean), Some(learned), "{korean}");
        }
        for text in [
            "Unified parsing and validation across providers.",
            "Decided to separate search from search.",
            "Separated storage from both indexing and rendering.",
            "Unified something for all providers.",
            "Separate search from indexing.",
            "Decided to drop regression tests for timeouts.",
            "검색과 인덱싱의 분리를 되돌리기로 결정했습니다.",
            "파싱 공통화를 미루기로 결정했습니다.",
            "검색과 인덱싱 분리 예정입니다.",
            "검색과 인덱싱이 불필요해서 제거했습니다.",
        ] {
            assert!(project(text).is_none(), "{text}");
        }
    }

    #[test]
    fn checked_recovery_does_not_require_markers() {
        let expected = project("FAIL: cache check\nFIX: rebuild cache").unwrap();
        assert_eq!(
            project("The cache check failed. Rebuilt the cache and reran the check."),
            Some(expected)
        );
        let (lesson, repair) = checked_report("Rebuilt the cache.", false, true).unwrap();
        assert!(repair);
        assert_eq!(lesson.problem, "Verification failed");
        let (lesson, repair) = checked_report("설정을 변경했습니다.", true, false).unwrap();
        assert!(repair);
        assert_eq!(lesson.kind, Kind::Correction);
    }

    #[test]
    fn only_repairs_count_toward_repeated_recovery() {
        for text in [
            "Implemented atomic file replacement.",
            "파일을 원자적으로 저장하도록 변경했습니다.",
            "Decided to retry with exponential backoff.",
            "Used an idempotency key for duplicate requests.",
            "Added temporary directories to isolate the tests.",
            "자료 수집\n커버리지 확인\n출력 검증",
            "빈 입력에 대한 회귀 테스트를 추가했습니다.",
            "Unified input validation across entry points.",
        ] {
            let (lesson, repair) = checked_report(text, false, false).expect(text);
            assert!(!repair, "{text}");
            assert!(lesson.evidence[0].contains("Native checks passed"));
            assert!(!lesson.resolution.contains(text), "{text}");
        }
    }

    #[test]
    fn checked_noise_secrets_and_conjecture_do_not_become_lessons() {
        for text in [
            "All checks passed.\nResult: ok",
            "Checked cache status. 12 cache hits.",
            "캐시 200개, 적중률 80%.",
            "Maybe implement cache invalidation when inputs change.",
            "We have not implemented cache invalidation when inputs change.",
            "Implemented non-atomic file writes.",
            "캐시를 무효화하도록 구현하지 않았습니다.",
            "Added retry support without backoff.",
            "0 tests failed. Rebuilt the cache.",
            "Tests failed. Implemented atomic file replacement.",
            "The cache check failed after we rebuilt the cache.",
            "Implemented cache invalidation when inputs change.\nTests skipped.",
            "1. Run tests\n2. Run tests\n3. Run tests",
            "FAIL: 1\nFIX: 2",
            "Example\n```\nImplemented atomic file replacement.\n```",
            "> Implemented atomic file replacement.",
            "Implemented cache invalidation when inputs change.\napi_key=fake-value",
            "Implemented cache invalidation when inputs change.\nsession_id: fixture",
            "Implemented cache invalidation when inputs change.\ntoken%3Dfixture",
            "FAIL: cache check\nFIX: rebuild cache\ntoken=fixture-only",
        ] {
            assert!(project(text).is_none(), "{text}");
        }
    }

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
