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

pub(super) async fn missing(user_data: &Path, cwd: &str, text: &str) -> Vec<String> {
    if !text.contains('@') {
        return Vec::new();
    }
    let root = user_data.join("web-uploads");
    let files: Vec<_> = mentions(text)
        .into_iter()
        .map(|path| crate::fs::path::resolve(cfg!(windows), path, cwd))
        .filter(|path| Path::new(path).starts_with(&root))
        .collect();
    if files.is_empty() {
        return Vec::new();
    }
    crate::web::uploads::open(user_data).missing(files).await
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
            missing(dir.path(), dir.path().to_str().unwrap(), &text).await,
            ["my file", "gone"]
        );
    }
}
