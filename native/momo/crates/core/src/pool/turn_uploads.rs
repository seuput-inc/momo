//! Stock reads file mentions only once the prompt reaches omp. Check the paths in
//! our upload store first so a missing file leaves the person's draft intact.

use std::collections::HashSet;
use std::path::Path;

use crate::agentctl::service::js::{is_space, trim};

/// Stock's `utils/file-mentions.extractFileMentions`, as in `src/shared/file-mentions.ts`.
/// Neither the page's JavaScript nor stock runs in the core before submission.
pub(super) fn mentions(text: &str) -> Vec<&str> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once('@') {
        let before = &text[..text.len() - after.len() - 1];
        let boundary = before
            .chars()
            .next_back()
            .is_none_or(|ch| is_space(ch) || "([{<\"'`".contains(ch));
        let quoted = after
            .chars()
            .next()
            .filter(|ch| matches!(ch, '"' | '\''))
            .and_then(|quote| after[1..].split_once(quote))
            .filter(|(path, _)| !path.is_empty());
        let path = if let Some((path, tail)) = quoted {
            rest = tail;
            trim(path)
        } else {
            let end = after
                .find(|ch| is_space(ch) || ch == '@')
                .unwrap_or(after.len());
            let (path, tail) = after.split_at(end);
            rest = tail;
            trim(
                path.trim_start_matches(|ch| "`\"'([{<".contains(ch))
                    .trim_end_matches(|ch| ")]}>.,;:!?\"'`".contains(ch)),
            )
        };
        if boundary && !path.is_empty() && seen.insert(path) {
            paths.push(path);
        }
    }
    paths
}

pub(super) async fn for_turn(
    user_data: &Path,
    cwd: &str,
    command: &serde_json::Value,
    backend: crate::agent::BackendId,
    session: Option<String>,
) -> Result<Vec<String>, crate::server::Fault> {
    let text = command["message"].as_str().unwrap_or_default();
    let root = crate::web::uploads::folder(user_data);
    let files: Vec<_> = mentions(text)
        .into_iter()
        .map(|path| crate::fs::path::resolve(cfg!(windows), path, cwd))
        .filter(|path| Path::new(path).starts_with(&root))
        .collect();
    // Agent mail and pasted paths can refer to an upload without an @ mention.
    // Bind the folder even when the filename has spaces or punctuation. Only
    // stock mentions should cause a missing-attachment refusal.
    let mut folders: Vec<_> = command["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|image| Path::new(image["path"].as_str()?).parent())
        .filter(|folder| folder.starts_with(&root))
        .map(Path::to_owned)
        .collect();
    for tail in text.split(root.to_string_lossy().as_ref()).skip(1) {
        let mut parts = Path::new(tail).components();
        use std::path::Component::{Normal, RootDir};
        if let (Some(RootDir), Some(Normal(device)), Some(Normal(id))) =
            (parts.next(), parts.next(), parts.next())
            && id.len() == 36
        {
            folders.push(root.join(device).join(id));
        }
    }
    if files.is_empty() && folders.is_empty() {
        return Ok(Vec::new());
    }
    crate::web::uploads::open(user_data)
        .for_turn(files, folders, backend.canonical_name(), session)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_file_mentions() {
        // The cases checked against the installed stock function in file-mentions.test.ts.
        for (text, expected) in [
            ("read @src/a.ts please", vec!["src/a.ts"]),
            ("(see @docs/My.md), then @b.ts.", vec!["docs/My.md", "b.ts"]),
            (
                r#"@"/Users/me/My Report.pdf" and @'it"s.txt'"#,
                vec!["/Users/me/My Report.pdf", "it\"s.txt"],
            ),
            ("mail me at a@b.com, ping @x", vec!["x"]),
            ("@@bad @a@b", vec!["a"]),
            ("@a.ts @a.ts `@c.ts`", vec!["a.ts", "c.ts"]),
            ("@ alone, @... and @)", vec![]),
        ] {
            assert_eq!(mentions(text), expected, "{text}");
        }
    }

    #[tokio::test]
    async fn mentions_plain_paths_image_originals_and_refused_drafts_each_hold_the_file() {
        use crate::agent::BackendId;
        use crate::web::uploads::{self, Limits, TTL_MS};
        let dir = tempfile::tempdir().unwrap();
        let store = uploads::open(dir.path());
        let now = crate::clock::now_ms() as i64;
        let upload = store
            .store(now, Limits::default(), "phone", "two words", vec![1])
            .await
            .ok()
            .unwrap();
        let mut deleted = HashSet::new();
        use serde_json::json;
        let quoted = format!(r#"@"{}""#, upload.path);
        for (session, command) in [
            ("first", json!({"message": quoted})),
            (
                "second",
                json!({"message":format!("Attached: {}", upload.path)}),
            ),
            ("picture", json!({"images":[{"path":upload.path}]})),
            (
                "draft",
                json!({"message":format!(r#"{quoted} @"{}""#, dir.path().join("web-uploads/gone").display())}),
            ),
        ] {
            let gone = for_turn(
                dir.path(),
                "",
                &command,
                BackendId::Omp,
                Some(session.into()),
            )
            .await
            .unwrap();
            assert_eq!(gone.is_empty(), session != "draft");
            deleted.insert(uploads::owner("omp", session));
        }
        let later = now + TTL_MS + 60_000;
        for remaining in &deleted {
            let mut others = deleted.clone();
            others.remove(remaining);
            assert_eq!(store.sweep_deleted(later, TTL_MS, others).await.count, 0);
        }
        assert_eq!(store.sweep_deleted(later, TTL_MS, deleted).await.count, 1);
    }

    #[tokio::test]
    async fn only_missing_uploads_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("web-uploads");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("kept"), []).unwrap();
        let text = format!(
            r#"@"{}" @web-uploads/kept @web-uploads/../other @web-uploads-mine/x @web-uploads/gone."#,
            root.join("my file").display()
        );
        assert_eq!(
            for_turn(
                dir.path(),
                dir.path().to_str().unwrap(),
                &serde_json::json!({"message":text}),
                crate::agent::BackendId::Omp,
                None
            )
            .await
            .unwrap(),
            ["my file", "gone"]
        );
    }
}
