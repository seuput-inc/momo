//! Local decisions shared by the native adapters and the stock omp bridge. Stock's
//! auto-thinking classifier calls a model and cannot run in the native tool loop.
use crate::accounts::models::ladder_rank;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Chat,
    Coordinator,
    Worker,
    Review,
    FastHelper,
}

impl Role {
    pub fn for_session(role: Option<&str>, bot: bool, worker: bool) -> Self {
        match role {
            Some("fastHelper") => Self::FastHelper,
            Some("review") => Self::Review,
            Some("worker") => Self::Worker,
            _ if worker => Self::Worker,
            _ if bot => Self::Coordinator,
            _ => Self::Chat,
        }
    }
}

// Use the actual account/model catalog (or stock's active model), including
// non-contiguous ladders. Never manufacture an effort for a fixed/unknown model.
pub fn clamp(wanted: &str, levels: &[String]) -> Option<String> {
    let target = ladder_rank(wanted);
    levels
        .iter()
        .filter(|l| l.as_str() != "off" && ladder_rank(l) <= ladder_rank("ultra"))
        .min_by_key(|l| {
            let rank = ladder_rank(l);
            (rank.abs_diff(target), rank)
        })
        .cloned()
}

fn contains(text: &str, hints: &[&str]) -> bool {
    hints.iter().any(|h| text.contains(h))
}

fn sample(text: &str) -> String {
    const LIMIT: usize = 4096;
    if text.len() <= LIMIT {
        return text.to_ascii_lowercase();
    }
    let mut sample = text[..text.floor_char_boundary(LIMIT / 2)].to_ascii_lowercase();
    sample.push('\n');
    sample.push_str(&text[text.ceil_char_boundary(text.len() - LIMIT / 2)..].to_ascii_lowercase());
    sample
}

fn trimmed(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || "!.?~。".contains(c))
}

fn status_request(text: &str) -> bool {
    matches!(
        text,
        "status update"
            | "git status"
            | "check the result"
            | "결과 확인해줘"
            | "상태 알려줘"
            | "진행 상황 알려줘"
            | "상태 확인"
            | "결과 보고"
    )
}

/// A disposable session can still be assigned complex work. Prefer a smaller
/// model only when the whole request is a routine check.
pub fn routine_check(prompt: &str) -> bool {
    status_request(trimmed(&sample(prompt)))
}

pub fn classify(prompt: &str, images: bool, role: Role, levels: &[String]) -> Option<String> {
    let text = sample(prompt);
    let text = trimmed(&text);
    let words = || text.split(|c: char| !c.is_alphanumeric() && c != '_');
    if words().any(|w| w == "ultrathink") {
        return clamp("ultra", levels);
    }
    if words().any(|w| w == "chillax") {
        return clamp("none", levels);
    }
    if !images
        && matches!(
            text,
            "hi" | "hello"
                | "hey"
                | "ok"
                | "okay"
                | "yes"
                | "no"
                | "thanks"
                | "thank you"
                | "안녕"
                | "안녕하세요"
                | "네"
                | "응"
                | "ㅇㅇ"
                | "확인"
                | "알겠어"
                | "고마워"
                | "감사합니다"
        )
    {
        return clamp("minimal", levels);
    }

    let architecture = contains(
        text,
        &[
            "architect",
            "system design",
            "design trade",
            "아키텍처",
            "구조 설계",
            "시스템 설계",
        ],
    );
    let debug = contains(
        text,
        &[
            "root cause",
            "debug",
            "intermittent",
            "stack trace",
            "stacktrace",
            "compile error",
            "compilation failed",
            "failing test",
            "test failure",
            "traceback (most recent",
            "exception:",
            "error[e",
            "panicked at",
            "\n    at ",
            "원인",
            "디버깅",
            "간헐",
            "스택 트레이스",
            "테스트 실패",
            "컴파일 오류",
        ],
    );
    let risk = contains(
        text,
        &[
            "concurren",
            "deadlock",
            "race condition",
            "thread safe",
            "thread-safe",
            "race-condition",
            "security",
            "vulnerability",
            "동시성",
            "교착",
            "경쟁 상태",
            "보안",
            "취약점",
        ],
    );
    let multi = contains(
        text,
        &[
            "multi-file",
            "multiple files",
            "across files",
            "multi file",
            "여러 파일",
            "다중 파일",
        ],
    ) || text
        .split_whitespace()
        .filter(|token| contains(token, &[".rs", ".ts", ".py", ".js", ".go", ".java", ".cpp"]))
        .take(2)
        .count()
        == 2;
    let code = ["fn ", "def ", "class ", "pub fn ", "const ", "function "]
        .iter()
        .any(|prefix| text.starts_with(prefix))
        || contains(
            text,
            &[
                "```",
                "\nfn ",
                "function ",
                "=>",
                "\nclass ",
                "\ndef ",
                "impl ",
            ],
        );
    // Count only up to the largest threshold, before byte sampling shortens multi-byte text.
    let size = prompt.chars().take(1200).count();
    let hard = [architecture, debug, risk]
        .into_iter()
        .filter(|x| *x)
        .count();
    let lookup = contains(
        text,
        &[
            "show ",
            "list ",
            "look up",
            "where is",
            "git status",
            "summarize",
            "final report",
            "조회",
            "보여",
            "목록",
            "요약",
            "어디",
            "상태 확인",
            "결과 보고",
        ],
    );
    // English verbs must be whole words ("latest result" is not a test request).
    let coding = words().any(|word| {
        matches!(
            word,
            "fix"
                | "implement"
                | "add"
                | "write"
                | "refactor"
                | "create"
                | "rename"
                | "patch"
                | "update"
                | "change"
                | "test"
        )
    }) || contains(
        text,
        &[
            "수정",
            "고쳐",
            "만들어",
            "테스트",
            "구현",
            "변경",
            "추가",
            "작성",
            "리팩터",
            "코딩",
        ],
    );
    // Dispatch briefs often include long instructions and file lists. Neither
    // alone supplies a second independent difficulty for a delegated task.
    let delegated = matches!(role, Role::Worker | Role::FastHelper | Role::Review);
    let difficult = hard > 0 || multi;
    let evidence = hard + usize::from(multi && !delegated);
    let level = if !images && status_request(text) {
        "low"
    } else if evidence >= 2 || (evidence == 1 && ((!delegated && size >= 1200) || (code && images)))
    {
        "xhigh"
    } else if difficult || size >= 900 || (code && size > 300) || role == Role::Review {
        "high"
    } else if code || images || coding || size >= 220 {
        "medium"
    } else if lookup || role == Role::FastHelper {
        "low"
    } else if role == Role::Coordinator {
        "high"
    } else if role == Role::Worker || size > 40 {
        "medium"
    } else {
        "low"
    };
    clamp(level, levels)
}

/// One instance per turn. Fold a parallel batch before deciding, so a successful
/// read cannot hide a failed build or count as a separate recovery round.
pub struct Adaptive {
    baseline: String,
    failures: u8,
    failed: bool,
    routine: bool,
    observed: bool,
}

impl Adaptive {
    pub fn new(initial: &str) -> Self {
        Self {
            baseline: initial.into(),
            failures: 0,
            failed: false,
            routine: true,
            observed: false,
        }
    }

    pub fn observe(&mut self, tool: &str, arguments: &str, output: &str, failed: bool) {
        let shell = matches!(
            tool,
            "bash" | "shell" | "run_command" | "exec_command" | "terminal"
        );
        let check = (shell
            && contains(
                arguments,
                &[
                    "test", "check", "build", "clippy", "lint", "tsc", "make ", "compile",
                ],
            ))
            || matches!(
                tool,
                "test" | "run_tests" | "compile" | "build" | "diagnostics"
            );
        self.observed = true;
        self.failed |= failed
            || (check
                && contains(
                    &sample(output),
                    &[
                        "error:",
                        "error[",
                        "error ts",
                        "test result: failed",
                        "tests failed",
                        "build failed",
                        "failed to compile",
                        "fail ",
                        "테스트 실패",
                    ],
                ));
        self.routine &= check
            || matches!(
                tool,
                "read"
                    | "read_file"
                    | "list_dir"
                    | "list_directory"
                    | "list_files"
                    | "ls"
                    | "find"
                    | "grep"
                    | "search"
                    | "search_files"
                    | "glob"
                    | "report"
                    | "momo_report"
            )
            || (shell
                && ["git status", "git log", "ls", "cat", "rg", "pwd"]
                    .iter()
                    .any(|cmd| {
                        arguments
                            .trim_start()
                            .strip_prefix(cmd)
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
                    }));
    }

    pub fn next_round(&mut self, levels: &[String]) -> Option<String> {
        if self.observed {
            self.failures = if self.failed {
                self.failures.saturating_add(1)
            } else {
                0
            };
        }
        let wanted = match self.failures {
            2.. => "xhigh",
            1 if ladder_rank(&self.baseline) < ladder_rank("high") => "high",
            0 if self.observed && self.routine => "low",
            _ => &self.baseline,
        };
        self.failed = false;
        self.routine = true;
        self.observed = false;
        clamp(wanted, levels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{BackendId, DirectApiProvider, ProviderCliKind};

    fn levels() -> Vec<String> {
        ["minimal", "low", "medium", "high", "xhigh"]
            .map(String::from)
            .into()
    }

    #[test]
    fn routing_reserves_xhigh_for_independent_difficulties_on_delegated_work() {
        let levels = levels();
        let long = format!("debug the parser\n{}", "context ".repeat(180));
        let cases = [
            ("check the result", "low"),
            ("상태 알려줘", "low"),
            ("fix a.rs and b.rs after a failing test", "high"),
            ("implement a concurrent queue in a.rs and b.rs", "high"),
            (&long, "high"),
            ("debug the deadlock", "xhigh"),
            ("implement a parser", "medium"),
            ("keep going", "medium"),
            ("ultrathink check the result", "xhigh"),
        ];
        let actual = cases.map(|(body, _)| classify(body, false, Role::Worker, &levels).unwrap());
        assert_eq!(actual, cases.map(|(_, expected)| expected));
    }

    #[test]
    fn requests_use_intent_size_evidence_and_session_role() {
        use Role::*;
        for (text, images, role, expected) in [
            ("안녕하세요!", false, Chat, "minimal"),
            ("OK", false, Worker, "minimal"),
            ("git status 보여줘", false, Coordinator, "low"),
            ("show the latest result", false, Chat, "low"),
            ("update the label", false, Worker, "medium"),
            ("keep going", false, Worker, "medium"),
            ("버튼 추가해줘", false, Chat, "medium"),
            ("버그 고쳐줘", false, Chat, "medium"),
            ("fn parse() {}", false, Chat, "medium"),
            ("check this", true, Chat, "medium"),
            ("check this", false, Review, "high"),
            ("plan the next release", false, Coordinator, "high"),
            ("summarize the logs", false, FastHelper, "low"),
            ("check this", false, FastHelper, "low"),
            (
                "give me the current state of yesterday's changes",
                false,
                FastHelper,
                "low",
            ),
            ("```rust\nfn f() {}\n```", false, Chat, "medium"),
            ("Traceback (most recent call last):", false, Chat, "high"),
            ("아키텍처 설계", false, Chat, "high"),
            ("fix foo.rs and bar.rs", false, Chat, "high"),
            ("security review", false, FastHelper, "high"),
            ("동시성 문제의 근본 원인", false, Chat, "xhigh"),
            ("debug the deadlock", false, Worker, "xhigh"),
        ] {
            assert_eq!(
                classify(text, images, role, &levels()).as_deref(),
                Some(expected),
                "{text}"
            );
        }
        let huge = "한🦀".repeat(5000);
        assert_eq!(
            classify(&huge, false, Chat, &levels()).as_deref(),
            Some("high")
        );
        assert_eq!(
            classify(&format!("{huge} debug"), false, Chat, &levels()).as_deref(),
            Some("xhigh")
        );
    }

    #[test]
    fn five_backend_catalogs_map_only_to_offered_efforts() {
        use ProviderCliKind::*;
        for (backend, offered, easy, complex) in [
            (
                BackendId::ProviderCli(Antigravity),
                vec!["high", "low"],
                "low",
                "high",
            ),
            (
                BackendId::ProviderCli(ClaudeCode),
                vec!["low", "medium", "high", "max"],
                "low",
                "high",
            ),
            (
                BackendId::ProviderCli(Codex),
                vec!["none", "minimal", "medium", "high", "xhigh", "max", "ultra"],
                "minimal",
                "xhigh",
            ),
            (
                BackendId::DirectApi(DirectApiProvider::OpenAi),
                vec!["low", "medium", "high", "xhigh"],
                "low",
                "xhigh",
            ),
            (
                BackendId::Omp,
                vec!["auto", "off", "minimal", "low", "high"],
                "minimal",
                "high",
            ),
        ] {
            let levels: Vec<_> = offered.into_iter().map(String::from).collect();
            for (prompt, expected) in [("hi", easy), ("debug concurrency", complex)] {
                assert_eq!(
                    classify(prompt, false, Role::Chat, &levels).as_deref(),
                    Some(expected),
                    "{backend}"
                );
            }
        }
        assert_eq!(
            clamp("low", &["auto".into(), "off".into(), "unknown".into()]),
            None
        );
    }

    #[test]
    fn batch_failures_escalate_then_recover_to_the_current_phase() {
        let mut auto = Adaptive::new("medium");
        let levels = levels();
        auto.observe(
            "bash",
            "cargo check",
            "error[E0308]: mismatched types",
            false,
        );
        auto.observe("read", "", "ok", false);
        assert_eq!(auto.next_round(&levels).as_deref(), Some("high"));
        auto.observe("run_command", "cargo test", "test result: FAILED", false);
        assert_eq!(auto.next_round(&levels).as_deref(), Some("xhigh"));
        auto.observe("bash", "cargo test", "test result: ok. 0 failed", false);
        assert_eq!(auto.next_round(&levels).as_deref(), Some("low"));
        auto.observe("edit", "", "done", false);
        assert_eq!(auto.next_round(&levels).as_deref(), Some("medium"));
        auto.observe("momo_report", "", "done", false);
        assert_eq!(auto.next_round(&levels).as_deref(), Some("low"));
    }
}
