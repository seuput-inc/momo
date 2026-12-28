//! Canonical fallback for brief reports with a known technique. The same
//! technique in either language yields the same proposal across runs.
use momo_services::home_repo::curator::Kind;

pub(super) struct Practice {
    pub kind: Kind,
    pub title: String,
    pub problem: &'static str,
    pub resolution: String,
}

pub(super) fn unverified(sentence: &str) -> bool {
    sentence.contains('?')
        || sentence
            .split(|c: char| !c.is_alphabetic() && c != '\'')
            .any(|word| {
                matches!(
                    word,
                    "not"
                        | "never"
                        | "maybe"
                        | "might"
                        | "could"
                        | "would"
                        | "should"
                        | "todo"
                        | "unverified"
                        | "skipped"
                        | "planned"
                        | "skip"
                ) || word.ends_with("n't")
            })
        || [
            "예정",
            "추측",
            "미검증",
            "생략",
            "하지 않",
            "하지 못",
            "중단",
            "취소",
            "필요합니다",
        ]
        .iter()
        .any(|term| sentence.contains(term))
}

// A structural projection can retain a removal verb. The canonical
// fallback would turn "removed backoff" into "use backoff".
pub(super) fn uncertain(sentence: &str) -> bool {
    unverified(sentence)
        || sentence.split(|c: char| !c.is_alphabetic()).any(|word| {
            matches!(
                word,
                "without"
                    | "non"
                    | "drop"
                    | "avoid"
                    | "stop"
                    | "remove"
                    | "disable"
                    | "removed"
                    | "disabled"
            )
        })
        || ["제거", "비활성화", "없이", "비원자"]
            .iter()
            .any(|term| sentence.contains(term))
}

/// A completed action and a concrete technique must occur together. Neither
/// a subject like "cache" nor generic progress like "tests passed" suffices.
pub(super) fn recognize(sentence: &str) -> Option<Practice> {
    let has = |terms: &[&str]| terms.iter().any(|term| sentence.contains(term));
    let action = sentence
        .strip_prefix("we ")
        .or_else(|| sentence.strip_prefix("i "))
        .unwrap_or(sentence);
    let verb = action.split_whitespace().next()?;
    let kind = if matches!(
        verb,
        "decided" | "chose" | "adopted" | "selected" | "decision:"
    ) || has(&["채택했", "결정했", "채택하였", "결정하였"])
    {
        Kind::Decision
    } else if matches!(
        verb,
        "added"
            | "implemented"
            | "fixed"
            | "used"
            | "changed"
            | "unified"
            | "centralized"
            | "isolated"
            | "separated"
            | "decoupled"
    ) || action.starts_with("switched to ")
        || has(&[
            "구현했",
            "적용했",
            "추가했",
            "변경했",
            "수정했",
            "도입했",
            "통합했",
            "격리했",
            "공통화했",
            "분리했",
        ])
    {
        Kind::Lesson
    } else {
        return None;
    };
    let cache = has(&["cache", "캐시"]);
    let input = has(&["input", "입력"]);
    let (title, problem, resolution) =
        if cache && input && has(&["hash", "해시"]) && has(&["key", "키"]) {
            (
                "Cache keys based on input hashes",
                "Different inputs can otherwise reuse a stale result.",
                "Include the input hash in the cache key.",
            )
        } else if cache && input && has(&["invalidat", "무효화"]) && has(&["chang", "변경", "바뀔"])
        {
            (
                "Cache invalidation on input changes",
                "A cached result may outlive the inputs it describes.",
                "Invalidate the cache when its inputs change.",
            )
        } else if has(&["atomic", "원자적"])
            && has(&["file", "파일"])
            && has(&["write", "replace", "save", "저장", "교체", "쓰기"])
        {
            (
                "Atomic file updates",
                "An interrupted write can leave a partial file.",
                "Replace the file atomically when saving changes.",
            )
        } else if has(&["retry", "retries", "재시도"]) && has(&["backoff", "백오프"]) {
            (
                "Backoff between retries",
                "Immediate retries can repeat a transient failure.",
                "Use backoff between retry attempts.",
            )
        } else if has(&["idempotency key", "멱등성 키"]) && has(&["duplicate", "중복"]) {
            (
                "Deduplicating requests",
                "A repeated request can apply a change more than once.",
                "Use an idempotency key to recognize duplicate requests.",
            )
        } else if has(&["test", "테스트"])
            && has(&[
                "temporary director",
                "temp director",
                "임시 디렉터리",
                "임시 폴더",
            ])
            && has(&["isolat", "격리"])
        {
            (
                "Isolated test directories",
                "Tests sharing files can affect each other's results.",
                "Use temporary directories to isolate test files.",
            )
        } else {
            return relationship(action, kind);
        };
    Some(Practice {
        kind,
        title: title.into(),
        problem,
        resolution: resolution.into(),
    })
}

// Never guess which of several subjects the worker means. English matches
// whole words (so "invalidation" isn't "validation"), Korean allows particles.
fn subject(text: &str) -> Option<&'static str> {
    let mut matches = [
        ("parsing", "파싱"),
        ("validation", "검증"),
        ("storage", "저장"),
        ("search", "검색"),
        ("indexing", "인덱싱"),
        ("rendering", "렌더링"),
        ("synchronization", "동기화"),
        ("authentication", "인증"),
        ("authorization", "권한 확인"),
        ("serialization", "직렬화"),
        ("routing", "라우팅"),
        ("normalization", "정규화"),
        ("empty input", "빈 입력"),
        ("timeout", "시간 초과"),
    ]
    .into_iter()
    .filter_map(|(name, korean)| {
        let mentioned = text.match_indices(name).any(|(at, _)| {
            !text[..at].ends_with(char::is_alphabetic)
                && !text[at + name.len()..]
                    .trim_start_matches('s')
                    .starts_with(char::is_alphabetic)
        });
        (mentioned || text.contains(korean)).then_some(name)
    });
    let only = matches.next()?;
    matches.next().is_none().then_some(only)
}

fn relationship(action: &str, kind: Kind) -> Option<Practice> {
    let action = ["decided to ", "chose to ", "decision: "]
        .iter()
        .find_map(|prefix| action.strip_prefix(prefix))
        .unwrap_or(action);
    let verb = action.split_whitespace().next()?;
    let completed = |stem: &str| {
        action.split_once(stem).is_some_and(|(_, suffix)| {
            suffix.starts_with("했") || suffix.starts_with("하기로 결정했")
        })
    };
    if matches!(verb, "unify" | "unified" | "centralize" | "centralized")
        || completed("공통화")
        || completed("통합")
    {
        let target = subject(action)?;
        return Some(Practice {
            kind,
            title: format!("Shared {target}"),
            problem: "Separate implementations can apply inconsistent rules.",
            resolution: format!("Use one shared implementation for {target}."),
        });
    }
    if (matches!(verb, "add" | "added" | "keep" | "implemented")
        && action.contains("regression test"))
        || (action.contains("회귀 테스트") && (completed("추가") || completed("유지")))
    {
        let target = subject(action)?;
        return Some(Practice {
            kind,
            title: format!("Regression coverage for {target}"),
            problem: "Later changes can reintroduce a known regression.",
            resolution: format!("Keep a regression test covering {target}."),
        });
    }
    let (left, right) = if matches!(verb, "separate" | "separated" | "decouple" | "decoupled") {
        action.split_once(" from ")?
    } else if completed("분리") {
        action
            .split_once("과 ")
            .or_else(|| action.split_once("와 "))?
    } else {
        return None;
    };
    let mut pair = [subject(left)?, subject(right)?];
    pair.sort_unstable();
    let [a, b] = pair;
    (a != b).then(|| Practice {
        kind,
        title: format!("Separate {a} and {b}"),
        problem: "Coupled operations can be difficult to change independently.",
        resolution: format!("Keep {a} separate from {b}."),
    })
}
