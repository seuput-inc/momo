//! One local pass before attestation, deduplication or curator inference.
//! This type never crosses a transport. The queue holds admitted text only.
use super::{Error, Kind, Proposal, Submission, firewall, sha256_hex};
use regex::Regex;
use std::sync::LazyLock;

pub enum Admission {
    Ready {
        submission: Submission,
        healed: bool,
    },
    Rejected {
        key: String,
        kind: Kind,
        error: Error,
    },
}

impl From<Submission> for Admission {
    fn from(mut submission: Submission) -> Self {
        let Err(reason) = submission.check() else {
            return Self::Ready {
                submission,
                healed: false,
            };
        };
        // A missing citation or invalid host proof is never repairable.
        if reason != Error::Forbidden
            && let Some(clean) = repair(&submission.proposal)
        {
            let raw = std::mem::replace(&mut submission.proposal, clean);
            if submission.check().is_ok() {
                return Self::Ready {
                    submission,
                    healed: true,
                };
            }
            submission.proposal = raw;
        }
        // A rejection has a separate namespace and no source text. Replaying
        // it cannot enqueue a placeholder or shadow an admitted proposal.
        let data = serde_json::to_vec(&submission.proposal).expect("serializable proposal");
        Self::Rejected {
            key: format!("rejected-{}", sha256_hex(&data)),
            kind: submission.proposal.kind,
            error: reason,
        }
    }
}

fn prose(redactor: &firewall::Redactor, text: &str, limit: usize) -> Option<String> {
    static LOG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)^\s* (?:[\dT:.+Z\[\]-]+\s+)? \[?(?:TRACE|DEBUG|INFO|WARN|ERROR)\]?(?:\s|:)",
        )
        .unwrap()
    });
    // Filter only after discarding sensitive spans. Keep a useful sentence
    // after a long run of log lines within the same local input window.
    let mut safe = redactor.sanitize_lines(text, |line| !LOG.is_match(line))?;
    if safe.len() > limit {
        // Cut only after inspecting the entire sensitive span. Do not keep
        // the first bytes of an opaque value or a long machine log line.
        let prefix = &safe[..safe.floor_char_boundary(limit)];
        let end = prefix
            .rfind('\n')
            .or_else(|| prefix.rfind(char::is_whitespace))?;
        safe.truncate(end);
    }
    (!safe.trim().is_empty()).then_some(safe)
}

fn solution(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start();
        if line.starts_with("```") || line.starts_with("~~~") || line.starts_with('#') {
            return false;
        }
        // Fail closed on a path, marker, opaque token or repeated log word.
        // A sentence in a language without word breaks can be a single token.
        let mut words = line.split_whitespace().filter(|word| {
            !word.contains("<home>")
                && !word.contains(['/', '\\'])
                && !word.eq_ignore_ascii_case(momo_base::redact::REDACTED_SECRET)
                && !word.eq_ignore_ascii_case("[redacted]")
                && word.chars().any(char::is_alphabetic)
        });
        words.next().is_some_and(|first| {
            words.any(|word| !word.eq_ignore_ascii_case(first))
                || line.contains("<home>/")
                || first
                    .chars()
                    .filter(|c| !c.is_ascii() && c.is_alphabetic())
                    .count()
                    >= 4
        })
    })
}

fn repair(p: &Proposal) -> Option<Proposal> {
    let mut redactor = firewall::Redactor::default();
    for field in [&p.title, &p.problem, &p.resolution]
        .into_iter()
        .chain(&p.evidence)
        .chain(&p.applies_to)
        .chain(&p.suggested_links)
    {
        redactor.observe(field).ok()?;
    }
    if p.applies_to.iter().any(|scope| redactor.contains(scope)) {
        return None;
    }
    let prose = |text, limit| prose(&redactor, text, limit);
    let resolution = prose(&p.resolution, 16 * 1024)?;
    if !solution(&resolution) {
        return None;
    }
    let problem = prose(&p.problem, 4096).or_else(|| prose(&p.title, 512))?;
    let title = prose(&p.title, 512).or_else(|| prose(&problem, 512))?;
    Some(Proposal {
        kind: p.kind,
        title,
        problem,
        resolution,
        // Keep native scope and supporting proof intact. Never invent a
        // replacement citation, widen scope or map an unsafe link elsewhere.
        applies_to: p.applies_to.clone(),
        evidence: p
            .evidence
            .iter()
            .map(|s| redactor.sanitize(s))
            .collect::<Option<_>>()?,
        suggested_links: p
            .suggested_links
            .iter()
            .filter(|path| !redactor.contains(path) && firewall::validate_path(path).is_ok())
            .cloned()
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_alone_is_not_a_solution_and_logs_do_not_displace_a_later_fix() {
        for noise in [
            "<home>/work/tree",
            "[redacted-secret]",
            "[redacted]",
            "# How to fix it",
            "fixturevalue",
            "0000",
            "noise noise noise",
            "~~~text",
        ] {
            assert!(!solution(noise), "{noise}");
        }
        let input = format!(
            "token=private-value\n{}Rebuild the search index in /home/person/src.",
            "[DEBUG] retrying background check\n".repeat(9000)
        );
        let redactor = firewall::Redactor::default();
        let safe = prose(&redactor, &input, 16 * 1024).unwrap();
        assert_eq!(safe, "Rebuild the search index in <home>/src.");
        assert!(solution(&safe));
        assert!(solution("Rebuild <home>/cache"));
        assert!(solution("캐시를 지운 후 다시 빌드합니다."));
        assert!(
            prose(
                &redactor,
                "[INFO] retry this service\npassword=private-value",
                512
            )
            .is_none()
        );
    }
}
