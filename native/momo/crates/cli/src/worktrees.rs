//! `momo worktree ps|show`: the core's `momo_sessions {scope: "worktrees"}` document as a table, and a selector
//! resolved to exactly one of its rows. An address is `<computer>:<path>` (`local`, or a paired device's id), so the
//! same folder on two computers never resolves to one row.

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

fn trimmed(path: &str) -> &str {
    let cut = path.trim_end_matches(['/', '\\']);
    if cut.is_empty() { path } else { cut }
}

fn same_path(a: &str, b: &str) -> bool {
    let (a, b) = (trimmed(a), trimmed(b));
    a == b
        || (a
            .replace('\\', "/")
            .eq_ignore_ascii_case(&b.replace('\\', "/"))
            && a.contains(':'))
}

fn base_name(path: &str) -> &str {
    trimmed(path).rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Whether `row` is on the computer `device` names (its id, `local`, or its name in any case).
fn on_device(row: &Value, device: &str) -> bool {
    text(row, "device") == device || text(row, "deviceName").eq_ignore_ascii_case(device)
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
    for notice in doc["notices"].as_array().into_iter().flatten() {
        out.push_str(&format!("note: {}\n", notice.as_str().unwrap_or("")));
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

/// The one row `selector` names among `doc`'s: its exact address first; else, on the computer `device` names (or
/// the one an address-like `computer:` prefix names), its path, its worktree name, its branch or its folder's name.
/// None or several is a refusal that lists what to run next.
pub fn resolve(doc: &Value, selector: &str, device: Option<&str>) -> Result<Value, Refusal> {
    let all = rows(doc);
    if let Some(row) = all.iter().find(|row| text(row, "address") == selector) {
        return Ok(row.clone());
    }
    let mut scoped: Vec<&Value> = all
        .iter()
        .filter(|row| device.is_none_or(|device| on_device(row, device)))
        .collect();
    let mut wanted = selector;
    if let Some((computer, rest)) = selector.split_once(':')
        && !rest.is_empty()
        && scoped.iter().any(|row| on_device(row, computer))
    {
        scoped.retain(|row| on_device(row, computer));
        wanted = rest;
    }
    let by_path: Vec<&Value> = scoped
        .iter()
        .copied()
        .filter(|row| same_path(text(row, "path"), wanted))
        .collect();
    let found = if by_path.is_empty() {
        scoped
            .into_iter()
            .filter(|row| {
                row["name"].as_str() == Some(wanted)
                    || row["branch"].as_str() == Some(wanted)
                    || base_name(text(row, "path")) == wanted
            })
            .collect()
    } else {
        by_path
    };
    match found.as_slice() {
        [row] => Ok((*row).clone()),
        [] => {
            let mut message = format!("No checkout matches \"{selector}\"");
            if let Some(device) = device {
                message.push_str(&format!(" on {device}"));
            }
            if doc["truncated"] == true {
                message.push_str(" among the newest rows listed");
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
                    "nextSteps": next,
                }),
            })
        }
        many => {
            let addresses: Vec<&str> = many.iter().map(|row| text(row, "address")).collect();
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
                        "\"{selector}\" names {} checkouts: {}. Give an exact address.",
                        many.len(),
                        addresses.join(", ")
                    ),
                    "candidates": addresses,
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

    #[test]
    fn an_exact_address_resolves_even_when_another_computer_has_the_folder() {
        let doc = doc();
        assert_eq!(
            resolve(&doc, "d1:/repo/app", None).unwrap()["deviceName"],
            "Desk"
        );
        assert_eq!(
            resolve(&doc, "d2:/repo/app", None).unwrap()["deviceName"],
            "Mini"
        );
        // A device by name narrows a path or a branch to one.
        assert_eq!(
            resolve(&doc, "/repo/app", Some("mini")).unwrap()["device"],
            "d2"
        );
        assert_eq!(resolve(&doc, "feat", None).unwrap()["device"], "d1");
        assert_eq!(
            resolve(&doc, "Desk:/repo/app", None).unwrap()["device"],
            "d1"
        );
        // A Windows path is not a computer prefix.
        assert_eq!(
            resolve(&doc, "C:\\w\\other", None).unwrap()["repo"],
            "other"
        );
        assert_eq!(resolve(&doc, "c:/w/other/", None).unwrap()["repo"], "other");
    }

    #[test]
    fn an_ambiguous_or_unknown_selector_lists_what_to_run() {
        let doc = doc();
        let ambiguous = resolve(&doc, "/repo/app", None).unwrap_err().error;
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
        assert_eq!(
            resolve(&doc, "app", None).unwrap_err().error["code"],
            "ambiguous"
        );
        let missing = resolve(&doc, "nope", None).unwrap_err().error;
        assert_eq!(missing["reason"], "unknown_selector");
        assert_eq!(
            missing["nextSteps"][0]["argv"],
            json!(["momo", "worktree", "ps", "--since", "all"])
        );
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
