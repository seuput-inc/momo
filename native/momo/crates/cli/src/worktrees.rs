//! `momo worktree ps|show`: the core's `momo_sessions {scope: "worktrees"}` document as a table, and the one row a
//! selector names. The core matches the selector (`select`: exact address, else path, worktree name, branch or folder
//! name, every spelling of a Windows folder alike) among all checkouts before it cuts to a page; this only tells one
//! match from none or several. An address is `<computer>:<path>` (`local`, or a paired device's id), so the same
//! folder on two computers never resolves to one row.

use serde_json::{Value, json};

/// A selector that names no row, or more than one: the refusal `--json` prints, and its exit.
#[derive(Debug, PartialEq)]
pub struct Refusal {
    pub error: Value,
}

fn rows(doc: &Value) -> &[Value] {
    doc["worktrees"].as_array().map_or(&[], Vec::as_slice)
}

fn text<'v>(row: &'v Value, key: &str) -> &'v str {
    row[key].as_str().unwrap_or("")
}

fn age(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds else {
        return "-".into();
    };
    let s = seconds as u64;
    match s {
        0..60 => "now".into(),
        60..3_600 => format!("{}m", s / 60),
        3_600..86_400 => format!("{}h", s / 3_600),
        _ => format!("{}d", s / 86_400),
    }
}

fn owner(row: &Value) -> String {
    match (text(&row["owner"], "kind"), row["owner"]["name"].as_str()) {
        ("bot", Some(name)) => format!("bot:{name}"),
        (kind, _) if !kind.is_empty() => kind.to_owned(),
        _ => "-".into(),
    }
}

/// The table `worktree ps` prints: one line per row, its address first so it can be copied whole.
pub fn table(doc: &Value) -> String {
    let lines: Vec<[String; 6]> = rows(doc)
        .iter()
        .map(|row| {
            [
                text(row, "address").to_owned(),
                format!(
                    "{}{}",
                    text(row, "repo"),
                    row["branch"]
                        .as_str()
                        .map_or(String::new(), |b| format!("@{b}"))
                ),
                owner(row),
                text(&row["latest"], "state").to_owned(),
                age(row["ageSeconds"].as_f64()),
                text(&row["latest"], "title").chars().take(48).collect(),
            ]
        })
        .collect();
    let mut out = String::new();
    if lines.is_empty() {
        out.push_str("No checkouts match.\n");
    } else {
        let head = ["ADDRESS", "REPO@BRANCH", "OWNER", "STATE", "AGE", "LATEST"];
        let widths: Vec<usize> = (0..5)
            .map(|at| {
                lines
                    .iter()
                    .map(|line| line[at].chars().count())
                    .chain([head[at].len()])
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        for line in std::iter::once(head.map(str::to_owned)).chain(lines) {
            for (at, cell) in line.iter().enumerate() {
                if at < 5 {
                    let pad = widths[at] - cell.chars().count();
                    out.push_str(&format!("{cell}{}  ", " ".repeat(pad)));
                } else {
                    out.push_str(cell);
                }
            }
            out.truncate(out.trim_end().len());
            out.push('\n');
        }
    }
    out.push_str(&format!(
        "{} of {} shown{}.\n",
        doc["shown"].as_u64().unwrap_or(0),
        doc["total"].as_u64().unwrap_or(0),
        doc["since"]
            .as_str()
            .map_or(String::new(), |since| format!(", active within {since}"))
    ));
    out.push_str(&notes(doc));
    out
}

/// What the listing could not see, for a person: each notice, and that the list is partial even when no notice says
/// why. `ps` and `show` both end with it.
pub fn notes(doc: &Value) -> String {
    let mut out = String::new();
    let notices: Vec<&str> = doc["notices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    for notice in &notices {
        out.push_str(&format!("note: {notice}\n"));
    }
    if doc["partial"] == true && !notices.iter().any(|notice| notice.contains("partial")) {
        out.push_str(
            "note: partial result: a computer did not answer, so its checkouts are missing.\n",
        );
    }
    out
}

/// One row's lines for `worktree show`.
pub fn show_text(row: &Value) -> String {
    let mut out = format!(
        "{}\n  device {} ({}); {} {}; repo {}{}; branch {}; owner {}; last activity {}\n",
        text(row, "address"),
        text(row, "deviceName"),
        text(row, "device"),
        text(row, "kind"),
        text(row, "path"),
        text(row, "repo"),
        row["repoRoot"]
            .as_str()
            .map_or(String::new(), |root| format!(" ({root})")),
        row["branch"].as_str().unwrap_or("-"),
        owner(row),
        row["lastActivity"].as_str().unwrap_or("-"),
    );
    for session in row["sessions"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "  - {} {}  {}{}\n",
            text(session, "session"),
            text(session, "state"),
            text(session, "title"),
            session["tab"]
                .as_str()
                .map_or(String::new(), |tab| format!("  (tab {tab})")),
        ));
    }
    out
}

fn step(argv: &[&str], why: &str) -> Value {
    json!({ "argv": argv, "why": why })
}

/// The one row of `doc` (the core's answer to `select: selector`) the selector names; none or several is a refusal
/// that lists what to run next.
pub fn resolve(doc: &Value, selector: &str, device: Option<&str>) -> Result<Value, Refusal> {
    let found: Vec<&Value> = rows(doc).iter().collect();
    match found.as_slice() {
        [row] => Ok((*row).clone()),
        [] => {
            let mut message = format!("No checkout matches \"{selector}\"");
            if let Some(device) = device {
                message.push_str(&format!(" on {device}"));
            }
            message.push('.');
            let mut next = vec![step(
                &["momo", "worktree", "ps", "--since", "all"],
                "List every checkout with its exact address.",
            )];
            if doc["partial"] == true {
                message.push_str(" Some devices did not answer, so their checkouts are missing.");
                next.push(step(
                    &["momo", "agent-context", "--json"],
                    "See which devices are connected.",
                ));
            }
            Err(Refusal {
                error: json!({
                    "code": "not_found",
                    "reason": "unknown_selector",
                    "message": message,
                    "partial": doc["partial"],
                    "notices": doc["notices"],
                    "nextSteps": next,
                }),
            })
        }
        many => {
            let addresses: Vec<&str> = many.iter().map(|row| text(row, "address")).collect();
            let total = doc["total"].as_u64().unwrap_or(many.len() as u64);
            let next: Vec<Value> = addresses
                .iter()
                .map(|address| {
                    step(
                        &["momo", "worktree", "show", address],
                        "Read this one by its exact address.",
                    )
                })
                .collect();
            Err(Refusal {
                error: json!({
                    "code": "ambiguous",
                    "reason": "ambiguous_selector",
                    "message": format!(
                        "\"{selector}\" names {total} checkouts: {}{}. Give an exact address.",
                        addresses.join(", "),
                        if total > many.len() as u64 { ", ..." } else { "" }
                    ),
                    "candidates": addresses,
                    "partial": doc["partial"],
                    "notices": doc["notices"],
                    "nextSteps": next,
                }),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two computers with the same folder and name, as the core lists them.
    fn doc() -> Value {
        let row = |device: &str, name: &str, branch: &str, age: f64| {
            json!({
                "address": format!("{device}:/repo/app"), "device": device, "deviceName": name,
                "path": "/repo/app", "kind": "worktree", "name": "app", "repo": "repo", "branch": branch,
                "owner": { "kind": "user" }, "latest": { "session": "s", "title": "Fix", "state": "idle" },
                "ageSeconds": age, "sessions": [{ "session": "s", "state": "idle", "title": "Fix" }],
            })
        };
        json!({
            "total": 3, "shown": 3, "truncated": false, "partial": false, "since": "7d", "notices": [],
            "worktrees": [
                row("d1", "Desk", "feat", 30.0),
                row("d2", "Mini", "main", 7_200.0),
                { "address": "local:C:\\w\\other", "device": "local", "deviceName": "this computer",
                  "path": "C:\\w\\other", "kind": "checkout", "repo": "other", "owner": { "kind": "bot", "name": "Ops" },
                  "latest": { "state": "working", "title": "T" }, "ageSeconds": 0 },
            ],
        })
    }

    /// The core's answer to `select`: these rows of `doc()`, and whether a computer was missing.
    fn matched(rows: &[usize], partial: bool) -> Value {
        let all = doc();
        let worktrees: Vec<Value> = rows
            .iter()
            .map(|at| all["worktrees"][*at].clone())
            .collect();
        let notices = if partial {
            json!(["Mini (d2) is offline: its checkouts are not listed (partial result)."])
        } else {
            json!([])
        };
        json!({ "total": worktrees.len(), "shown": worktrees.len(), "partial": partial, "notices": notices,
                "worktrees": worktrees })
    }

    #[test]
    fn one_match_is_the_row() {
        assert_eq!(
            resolve(&matched(&[1], false), "d2:/repo/app", None).unwrap()["deviceName"],
            "Mini"
        );
    }

    #[test]
    fn several_matches_or_none_list_what_to_run() {
        let ambiguous = resolve(&matched(&[0, 1], false), "app", None)
            .unwrap_err()
            .error;
        assert_eq!(ambiguous["code"], "ambiguous");
        assert_eq!(ambiguous["reason"], "ambiguous_selector");
        assert_eq!(
            ambiguous["candidates"],
            json!(["d1:/repo/app", "d2:/repo/app"])
        );
        assert_eq!(
            ambiguous["nextSteps"][1]["argv"],
            json!(["momo", "worktree", "show", "d2:/repo/app"])
        );
        let missing = resolve(&matched(&[], true), "nope", None)
            .unwrap_err()
            .error;
        assert_eq!(missing["code"], "not_found");
        assert_eq!(missing["reason"], "unknown_selector");
        assert_eq!(missing["partial"], true);
        assert_eq!(
            missing["nextSteps"][0]["argv"],
            json!(["momo", "worktree", "ps", "--since", "all"])
        );
        assert_eq!(
            missing["nextSteps"][1]["argv"],
            json!(["momo", "agent-context", "--json"])
        );
    }

    #[test]
    fn a_partial_listing_says_so_in_text_even_without_a_notice() {
        let said = notes(&matched(&[0], true));
        assert!(said.contains("note: Mini (d2) is offline"), "{said}");
        let bare = notes(&json!({ "partial": true, "notices": [] }));
        assert!(bare.contains("partial result"), "{bare}");
        assert_eq!(notes(&matched(&[0], false)), "");
    }

    #[test]
    fn the_table_puts_the_copyable_address_first() {
        let table = table(&doc());
        let lines: Vec<&str> = table.lines().collect();
        assert!(lines[0].starts_with("ADDRESS"));
        assert!(lines[1].starts_with("d1:/repo/app "), "{table}");
        assert!(
            lines[1].contains("repo@feat") && lines[1].contains(" now "),
            "{table}"
        );
        assert!(lines[2].starts_with("d2:/repo/app ") && lines[2].contains(" 2h "));
        assert!(lines[3].contains("bot:Ops"));
        assert_eq!(lines[4], "3 of 3 shown, active within 7d.");
        let shown = show_text(&doc()["worktrees"][0]);
        assert!(shown.starts_with("d1:/repo/app\n  device Desk (d1); worktree /repo/app"));
        assert!(shown.contains("\n  - s idle  Fix\n"));
    }
}
