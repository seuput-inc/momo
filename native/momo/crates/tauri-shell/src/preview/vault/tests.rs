use super::*;
use base64::Engine;
use shell_preview::{
    AttachedPage, PageInitializer, PausedRequest, RequestDisposition, RequestHandler,
};

const ID: &str = "1a3456789abcdef0123456789abcdef0";
const URL: &str = "https://login.example.test/password";
const SECRET: &str = "vault-synthetic-<only>-123";

fn record() -> Record {
    Record {
        entry: Entry {
            id: ID.into(),
            url: URL.into(),
            account: "Sample".into(),
            field: "pass".into(),
        },
        secret: SECRET.into(),
    }
}

#[test]
fn exact_site_and_opaque_id_are_the_only_relay_selection() {
    let row = record();
    assert!(row.valid(ID));
    assert!(!row.valid("00000000000000000000000000000000"));
    for url in [
        "http://login.example.test/password",
        "https://user@login.example.test/",
        "https://example.test/?id=1",
        "https://example.test/#id",
        "file:///index.html",
    ] {
        assert!(address(url).is_none());
    }
    for url in [
        "https://login.example.test/password2",
        "https://login.example.test:444/password",
        "https://login.example.test.other.test/password",
    ] {
        assert!(references(vec![record().entry], url).is_empty());
    }
    assert_eq!(references(vec![row.entry], URL), [ID]);
    let mut invalid = record();
    invalid.entry.account.push('\n');
    assert!(!invalid.valid(ID));
    let mut invalid = record();
    invalid.entry.field = "*".into();
    assert!(!invalid.valid(ID));
}

#[test]
fn approval_defaults_to_deny_and_never_contains_the_password() {
    for lang in [labels::Lang::En, labels::Lang::Ko] {
        let row = record();
        let spec = question(lang, &row.entry);
        assert_eq!((spec.default_id, spec.cancel_id), (0, 0));
        assert_eq!(spec.buttons.len(), 2);
        for expected in [URL, &row.entry.account, &row.entry.field] {
            assert!(spec.detail.contains(expected));
        }
        for text in [spec.detail, spec.message, json!(row.entry).to_string()] {
            assert!(!text.contains(SECRET));
        }
    }
}

#[test]
fn tools_and_errors_carry_only_a_boolean() {
    let command = password_call("test", &record());
    assert!(
        !command["functionDeclaration"]
            .as_str()
            .unwrap()
            .contains(SECRET)
    );
    for result in [
        json!({"result":{"value":SECRET}}),
        json!({"result":{"value":true},"exceptionDetails":{"text":SECRET}}),
        json!({"error":SECRET}),
    ] {
        assert!(!filled(&result));
    }
    assert!(filled(&json!({"result":{"value":true}})));
    let caller = Caller::Main {
        key: "fixture".into(),
        window: Some(1),
        conn_id: None,
        device_id: None,
        schedule_reservation_id: None,
        native_window: Some(true),
    };
    let failure = manage(&caller, &json!([{"action":"vaultSave","secret":SECRET}])).unwrap_err();
    assert!(!failure.to_string().contains(SECRET));
}

// Synthetic HTTPS documents supplied entirely by the test host. Never connect
// to a real website or to an existing profile or Keychain.
struct Fixture;
impl PageInitializer for Fixture {
    fn initialize(
        &self,
        _: AttachedPage,
    ) -> Pin<Box<dyn Future<Output = shell_preview::Result<()>> + Send>> {
        Box::pin(async { Ok(()) })
    }
}

impl RequestHandler for Fixture {
    fn handle(
        &self,
        request: PausedRequest,
    ) -> Pin<Box<dyn Future<Output = shell_preview::Result<RequestDisposition>> + Send>> {
        Box::pin(async move {
            let html = r#"<!doctype html><body><form method=post><input type=password name=pass></form>
            <script>document.addEventListener('input',e=>{
                document.title=e.target.value;
                document.body.append(e.target.value);
                console.log(e.target.value);
                fetch('/fixture',{method:'POST',body:e.target.value});
            });</script>"#;
            let body = base64::engine::general_purpose::STANDARD.encode(html);
            request
                .page
                .command(
                    "Fetch.fulfillRequest",
                    json!({
                        "requestId":request.request_id,"responseCode":200,
                        "responseHeaders":[{"name":"Content-Type","value":"text/html"}],"body":body
                    }),
                )
                .await?;
            Ok(RequestDisposition::Handled)
        })
    }
}

#[tokio::test]
#[ignore = "requires MOMO_PREVIEW_TEST_BROWSER and MOMO_PREVIEW_TEST_SCRATCH"]
async fn private_fill_is_not_observable_from_the_shared_browser() {
    let root =
        tempfile::tempdir_in(std::env::var_os("MOMO_PREVIEW_TEST_SCRATCH").unwrap()).unwrap();
    let launch = || {
        Browser::launch_with_request_handler(
            LaunchConfig {
                executable: std::env::var_os("MOMO_PREVIEW_TEST_BROWSER")
                    .unwrap()
                    .into(),
                profile_root: root.path().to_owned(),
                command_timeout: LaunchConfig::COMMAND_TIMEOUT,
            },
            Arc::new(Site(Url::parse(URL).unwrap().origin())),
            Arc::new(Fixture),
            Arc::new(Fixture),
        )
    };
    let shared = launch().await.unwrap();
    let private = launch().await.unwrap();
    let row = record();
    let public = private_page(&shared, &row.entry).await.unwrap();
    let page = private_page(&private, &row.entry).await.unwrap();
    let mut events = shared.subscribe();
    let target = Target::new(&private, &page.session_id);
    let object = accessibility::password_object(&target, URL, "pass")
        .await
        .unwrap();
    assert!(
        accessibility::password_object(&target, URL, "other")
            .await
            .is_none()
    );
    assert!(
        accessibility::password_object(&target, "https://other.test/", "pass")
            .await
            .is_none()
    );
    let screenshot = public.capture(json!({"format":"png"})).await.unwrap();
    // The approved element can change between inspection and the pipe write.
    // No value or event may go to a changed, duplicated or hidden input.
    for (change, restore) in [
        ("p.type='text'", "p.type='password'"),
        ("p.name='other'", "p.name='pass'"),
        ("p.hidden=true", "p.hidden=false"),
        ("p.disabled=true", "p.disabled=false"),
        ("p.readOnly=true", "p.readOnly=false"),
        ("p.after(p.cloneNode())", "p.nextSibling.remove()"),
        ("p.form.method='get'", "p.form.method='post'"),
        (
            "p.form.action='https://other.test/'",
            "p.form.removeAttribute('action')",
        ),
    ] {
        let mutate = |code: &str| {
            format!(
                "(()=>{{const p=document.querySelector('input');{code};return p.value==='' && document.title===''}})()"
            )
        };
        assert_eq!(page.evaluate(&mutate(change), false).await.unwrap(), true);
        let result = page
            .command("Runtime.callFunctionOn", password_call(&object, &row))
            .await
            .unwrap();
        assert!(!filled(&result));
        assert_eq!(page.evaluate(&mutate(restore), false).await.unwrap(), true);
    }
    let reply = page
        .command("Runtime.callFunctionOn", password_call(&object, &row))
        .await
        .unwrap();
    assert!(filled(&reply));
    assert_eq!(
        page.evaluate(
            "document.title === document.querySelector('input').value && document.title.length > 0",
            false
        )
        .await
        .unwrap(),
        true
    );
    let again = page
        .command("Runtime.callFunctionOn", password_call(&object, &row))
        .await
        .unwrap();
    assert!(!filled(&again));
    assert!(public.capture(json!({"format":"png"})).await.unwrap() == screenshot);
    assert!(
        !shared
            .command("Target.getTargets", json!({}), None)
            .await
            .unwrap()
            .to_string()
            .contains(&page.target_id)
    );
    for (method, params) in [
        (
            "Runtime.evaluate",
            json!({"expression":"document.body.innerText + document.querySelector('input').value","returnByValue":true}),
        ),
        ("DOM.getDocument", json!({"depth":-1})),
        ("DOMSnapshot.captureSnapshot", json!({"computedStyles":[]})),
        ("Accessibility.getFullAXTree", json!({})),
        ("Network.getCookies", json!({})),
    ] {
        assert!(
            !public
                .command(method, params)
                .await
                .unwrap()
                .to_string()
                .contains(SECRET)
        );
    }
    public
        .evaluate("console.log('fixture-complete')", false)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            let data = event.params.to_string();
            assert!(!data.contains(SECRET));
            if event.method == "Runtime.consoleAPICalled" && data.contains("fixture-complete") {
                break;
            }
        }
    })
    .await
    .unwrap();
    private.shutdown().await.unwrap();
    shared.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "requires MOMO_PREVIEW_TEST_BROWSER and MOMO_PREVIEW_TEST_SCRATCH"]
async fn private_window_discards_events_and_closes_on_revocation() {
    let root =
        tempfile::tempdir_in(std::env::var_os("MOMO_PREVIEW_TEST_SCRATCH").unwrap()).unwrap();
    let browser = Browser::launch_private_window(
        LaunchConfig {
            executable: std::env::var_os("MOMO_PREVIEW_TEST_BROWSER")
                .unwrap()
                .into(),
            profile_root: root.path().to_owned(),
            command_timeout: LaunchConfig::COMMAND_TIMEOUT,
        },
        Arc::new(Site(Url::parse(URL).unwrap().origin())),
    )
    .await
    .unwrap();
    let partition = browser.create_partition().await.unwrap();
    let page = browser
        .create_page(
            &partition,
            Viewport {
                width: 640,
                height: 480,
                device_scale_factor: 1.0,
            },
        )
        .await
        .unwrap();
    let events = browser.subscribe();
    let mut observer = browser.subscribe();
    page.evaluate("console.log('synthetic-fixture')", false)
        .await
        .unwrap();
    let (revoke, receiver) = broadcast::channel(1);
    revoke.send(ID.to_owned()).unwrap();
    keep_private(browser, page, ID.into(), receiver, events).await;
    while let Ok(event) = observer.recv().await {
        assert_eq!(event.method, "Target.detachedFromTarget");
        assert!(!event.params.to_string().contains("synthetic-fixture"));
    }
    assert_eq!(root.path().read_dir().unwrap().count(), 0);
}
