use super::tests::invoke;
use super::*;

async fn call(executor: &LocalToolExecutor, name: &str, args: Value) -> ToolExecutionResult {
    executor
        .execute(invoke(
            executor.workspace_root.as_ref().unwrap(),
            name,
            args,
        ))
        .await
        .unwrap()
}

#[tokio::test]
async fn existing_files_require_current_read_for_each_mutator() {
    let ws = tempfile::tempdir().unwrap();
    let file = ws.path().join("src");
    let executor = LocalToolExecutor::with_root(ws.path());
    for (name, args) in [
        ("write_file", json!({"path":"src","content":"new"})),
        (
            "edit_file",
            json!({"path":"src","old_string":"old","new_string":"new"}),
        ),
        (
            "apply_patch",
            json!({"path":"src","patch":"--- src\n+++ src\n@@ -1 +1 @@\n-old\n+new\n"}),
        ),
    ] {
        fs::write(&file, "old\n").unwrap();
        let denied = call(&executor, name, args.clone()).await;
        assert!(
            denied.is_error && denied.output.contains("read_file"),
            "{denied:?}"
        );
        assert_eq!(
            call(&executor, "read_file", json!({"path":"./src"}))
                .await
                .output,
            "old\n"
        );
        fs::write(&file, "old\nx\n").unwrap();
        assert!(call(&executor, name, args.clone()).await.is_error);
        assert_eq!(fs::read_to_string(&file).unwrap(), "old\nx\n");
        assert!(
            !call(&executor, "read_file", json!({"path":"src"}))
                .await
                .is_error
        );
        let ok = call(&executor, name, args).await;
        assert!(!ok.is_error, "{ok:?}");
        fs::remove_file(&file).unwrap();
    }
}

#[tokio::test]
async fn unique_line_edits_and_shifted_patches_preserve_context() {
    let ws = tempfile::tempdir().unwrap();
    let file = ws.path().join("src");
    let executor = LocalToolExecutor::with_root(ws.path());
    fs::write(&file, "head\r\n  before  \r\n  old  \r\n").unwrap();
    call(&executor, "read_file", json!({"path":"src"})).await;
    let result = call(
        &executor,
        "apply_patch",
        json!({"path":"src","patch":"--- src\n+++ src\n@@ -1,2 +1,2 @@\n before\n-old\n+  new\n"}),
    )
    .await;
    assert!(!result.is_error, "{result:?}");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "head\r\n  before  \r\n  new\r\n"
    );
    let result = call(
        &executor,
        "edit_file",
        json!({"path":"src","old_string":"before\nnew","new_string":"after\ndone"}),
    )
    .await;
    assert!(!result.is_error, "{result:?}");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "head\r\n  after\r\n  done\r\n"
    );
}

#[tokio::test]
async fn ambiguous_patch_rejected_even_at_header_line() {
    let ws = tempfile::tempdir().unwrap();
    let file = ws.path().join("src");
    let executor = LocalToolExecutor::with_root(ws.path());
    fs::write(&file, "old\nold\n").unwrap();
    call(&executor, "read_file", json!({"path":"src"})).await;
    let result = call(
        &executor,
        "apply_patch",
        json!({"path":"src","patch":"--- src\n+++ src\n@@ -1 +1 @@\n-old\n+new\n"}),
    )
    .await;
    assert!(result.is_error, "{result:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "old\nold\n");
}

#[tokio::test]
async fn syntax_diagnostics_are_advisory_after_save() {
    let ws = tempfile::tempdir().unwrap();
    let executor = LocalToolExecutor::with_root(ws.path());
    for (ext, content) in [
        ("json", "{]"),
        ("toml", "[bad"),
        ("yaml", "a: [1"),
        ("ts", "function f(}"),
        ("js", "const a = [}"),
        ("rs", "fn f() {"),
        ("py", "print(]"),
    ] {
        let path = format!("bad.{ext}");
        let result = call(
            &executor,
            "write_file",
            json!({"path":path,"content":content}),
        )
        .await;
        assert!(
            !result.is_error && result.output.contains("syntax"),
            "{result:?}"
        );
        assert_eq!(fs::read_to_string(ws.path().join(path)).unwrap(), content);
    }
}

#[tokio::test]
async fn sqlite_read_shows_schema_without_writing() {
    let ws = tempfile::tempdir().unwrap();
    let path = ws.path().join("db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE books(title TEXT); INSERT INTO books VALUES ('novel')")
        .unwrap();
    let before = fs::read(&path).unwrap();
    let executor = LocalToolExecutor::with_root(ws.path());
    let result = call(&executor, "read_file", json!({"path":"db"})).await;
    assert!(
        !result.is_error && result.output.contains("books") && result.output.contains("title"),
        "{result:?}"
    );
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(fs::read_dir(ws.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn pdf_read_returns_text_only() {
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("test.pdf"),b"%PDF-1.4\n%\xff\n1 0 obj\n<< /Length 26 >>\nstream\nBT (Hello PDF) Tj ET\nendstream\nendobj\n%%EOF").unwrap();
    let executor = LocalToolExecutor::with_root(ws.path());
    let result = call(&executor, "read_file", json!({"path":"test.pdf"})).await;
    assert!(
        !result.is_error
            && result.output.contains("Hello PDF")
            && !result.output.contains("stream"),
        "{result:?}"
    );
}

#[tokio::test]
async fn office_packages_read_their_text() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let ws = tempfile::tempdir().unwrap();
    let executor = LocalToolExecutor::with_root(ws.path());
    // Deflated OOXML text parts, with a shared string in the spreadsheet.
    for (ext, archive) in [
        (
            "docx",
            "UEsDBBQAAAAIAABnn12VLT0QQwAAAFcAAAARAAAAd29yZC9kb2N1bWVudC54bWyzKbdKyU8uzU3NK1GoyM3JK7Yqt1UqV7KzKbcqABFFIKLEziM1JydfQS0xt8BaITy/KCfFRh8kDCKLwGQBmIQZZQcAUEsBAhQDFAAAAAgAAGefXZUtPRBDAAAAVwAAABEAAAAAAAAAAAAAAIABAAAAAHdvcmQvZG9jdW1lbnQueG1sUEsFBgAAAAABAAEAPwAAAHIAAAAAAA==",
        ),
        (
            "xlsx",
            "UEsDBBQAAAAIAABnn10nfpr8KAAAACwAAAAUAAAAeGwvc2hhcmVkU3RyaW5ncy54bWyzKS4usbMpzrSzKbHzSM3JyVdQS8wtsFYIzy/KSbHRB8rpgyT1QcoAUEsDBBQAAAAIAABnn12Jt1nALAAAADcAAAAYAAAAeGwvd29ya3NoZWV0cy9zaGVldDEueG1ssynPL8ouzkhNLbGzKcovt7NJViixVSpWsrMpszOw0S+zs9FPBmKwlD5CLQBQSwECFAMUAAAACAAAZ59dJ36a/CgAAAAsAAAAFAAAAAAAAAAAAAAAgAEAAAAAeGwvc2hhcmVkU3RyaW5ncy54bWxQSwECFAMUAAAACAAAZ59dibdZwCwAAAA3AAAAGAAAAAAAAAAAAAAAgAFaAAAAeGwvd29ya3NoZWV0cy9zaGVldDEueG1sUEsFBgAAAAACAAIAiAAAALwAAAAAAA==",
        ),
        (
            "pptx",
            "UEsDBBQAAAAIAABnn11neXQrRQAAAFkAAAAVAAAAcHB0L3NsaWRlcy9zbGlkZTEueG1ssymwKs5JUajIzckrtiqwVSpQgrITbZUSlexsEq0KQEQRiCix80jNyclXUEvMLbBWCM8vykmx0QcJg8giMAlUrA820Q4AUEsBAhQDFAAAAAgAAGefXWd5dCtFAAAAWQAAABUAAAAAAAAAAAAAAIABAAAAAHBwdC9zbGlkZXMvc2xpZGUxLnhtbFBLBQYAAAAAAQABAEMAAAB4AAAAAAA=",
        ),
    ] {
        let path = format!("file.{ext}");
        fs::write(ws.path().join(&path), STANDARD.decode(archive).unwrap()).unwrap();
        let result = call(&executor, "read_file", json!({"path":path})).await;
        assert!(
            !result.is_error && result.output.contains("Hello & World"),
            "{ext}: {result:?}"
        );
    }
}

#[tokio::test]
async fn read_receipts_do_not_transfer_or_come_from_empty_ranges() {
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("old"), "글").unwrap();
    let exec = LocalToolExecutor::with_root(ws.path());
    let write = json!({"path":"old","content":"new"});
    for args in [
        json!({"path":"old","max_bytes":1}),
        json!({"path":"old","start_line":9}),
        json!({"path":"old","start_line":3,"end_line":1}),
    ] {
        call(&exec, "read_file", args).await;
        assert!(call(&exec, "write_file", write.clone()).await.is_error);
    }
    let mut read = invoke(ws.path(), "read_file", json!({"path":"old"}));
    read.control_env
        .insert(crate::procs::SESSION_TAG_ENV.into(), "session-a".into());
    assert!(!exec.execute(read).await.unwrap().is_error);
    assert!(call(&exec, "write_file", write).await.is_error);
}

#[tokio::test]
async fn read_file_keeps_plain_text_and_ranges_and_rejects_oversized_documents() {
    let ws = tempfile::tempdir().unwrap();
    let exec = LocalToolExecutor::with_root(ws.path());
    let path = ws.path().join("report.pdf");
    fs::write(&path, "가\n나\n").unwrap();
    let read = json!({"path":"report.pdf","start_line":2,"end_line":2});
    assert_eq!(call(&exec, "read_file", read.clone()).await.output, "나\n");
    fs::write(
        &path,
        b"%PDF-1.4\nstream\nBT (one) Tj (two) Tj ET\nendstream\n%%EOF",
    )
    .unwrap();
    assert_eq!(call(&exec, "read_file", read.clone()).await.output, "two\n");
    assert!(
        call(
            &exec,
            "write_file",
            json!({"path":"report.pdf","content":"lost"})
        )
        .await
        .is_error
    );
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(9 * 1024 * 1024)
        .unwrap();
    assert!(call(&exec, "read_file", read).await.is_error);
}

#[test]
fn relaxed_matches_keep_tokens_and_reject_ambiguity() {
    for (source, old) in [
        ("  foo\n  bar\nfoo\nbar\n", " foo\n bar"),
        ("x   y\n", "x y"),
        ("ababa", "aba"),
        ("  a\n    b\n", "a\nb"),
    ] {
        assert!(matching::replace(source, old, "z", false, 512).is_err());
    }
    assert!(matching::replace("  foo\n", "foo \n", "x", true, 512).is_err());
    assert!(apply_diff("x\nx\n", "--- a/s\n+++ b/s\n@@ -1 +1 @@\n- x\n+y\n", "s").is_err());
}

#[test]
fn valid_delimiters_skip_comments_and_strings() {
    for (file, source) in [
        ("a.py", "print(']') # ("),
        ("a.ts", "console.log(\"]\"); // ("),
        ("a.rs", "fn main() { /* ] */ }"),
        ("a.toml", "[package]\nname='a'"),
        ("a.yaml", "key: [1, 2]"),
        ("a.json", r#"{"key":[1,2]}"#),
    ] {
        assert!(
            syntax::diagnostic(Path::new(file), source).is_none(),
            "{file}"
        );
    }
}

#[tokio::test]
async fn invalid_edits_return_warnings_and_keep_the_new_content() {
    let ws = tempfile::tempdir().unwrap();
    let exec = LocalToolExecutor::with_root(ws.path());
    let file = ws.path().join("data.json");
    fs::write(&file, "[]\n").unwrap();
    call(&exec, "read_file", json!({"path":"data.json"})).await;
    let edited = call(
        &exec,
        "edit_file",
        json!({"path":"data.json","old_string":"[]","new_string":"["}),
    )
    .await;
    assert!(!edited.is_error && edited.output.contains("syntax"));
    let patched = call(
        &exec,
        "apply_patch",
        json!({"path":"data.json","patch":"--- data.json\n+++ data.json\n@@ -1 +1 @@\n-[\n+{\n"}),
    )
    .await;
    assert!(!patched.is_error && patched.output.contains("syntax"));
    assert_eq!(fs::read_to_string(file).unwrap(), "{\n");
}

#[tokio::test]
async fn compressed_pdf_reads_literal_escapes_arrays_and_unicode() {
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    let ws = tempfile::tempdir().unwrap();
    let exec = LocalToolExecutor::with_root(ws.path());
    let mut body = ZlibEncoder::new(Vec::new(), Compression::fast());
    body.write_all(br"BT [(part\040) 5 (\(2\))] TJ <FEFFAC00> Tj ET")
        .unwrap();
    let mut file = b"%PDF-1.4\n1 0 obj\n<< /Filter /FlateDecode >>\nstream\n".to_vec();
    file.extend(body.finish().unwrap());
    file.extend_from_slice(b"\nendstream\nendobj\n%%EOF");
    fs::write(ws.path().join("doc"), file).unwrap();
    let result = call(&exec, "read_file", json!({"path":"doc"})).await;
    assert_eq!(result.output, "part (2)\n가\n");
}
