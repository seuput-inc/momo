use super::*;
use crate::agent::adapter::{AgentAdapter, AgentSession, BoxFuture};
use crate::agent::types::{
    AgentCapabilities, AgentError, AgentEvent, ApprovalMode, DirectApiProvider, DiscoverySource,
    InstalledBackend, SessionSpec, TurnFinishReason, TurnInput,
};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::{Notify, mpsc};

/// Two providers offer the same concrete model. The worker, coordinator and
/// default fallback all have a third account with a different model.
fn fixture(curator: bool) -> (tempfile::TempDir, Arc<AccountRegistry>) {
    let folder = tempfile::tempdir().unwrap();
    let registry = Arc::new(AccountRegistry::new(folder.path()));
    let account = |id: &str, provider: &str, model: &str, name: &str| {
        json!({
            "id":id,"label":format!("private {id}"),"enabled":true,"kind":"direct_api",
            "backend":{"kind":"direct_api", "provider":provider},
            "storageSpec":{"kind":"encrypted_secret", "secret_ref":format!("ref_{id}")},
            "cachedModels":[{"id":model,"name":name,"provider":provider,"reasoningEfforts":["low","high"]}],
            "modelsSource":"live","status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1
        })
    };
    std::fs::write(
        registry.accounts_file(),
        json!({
            "version":2, "revision":1, "accounts":[
                account("acc_a", "open_ai", "folio", "Folio"),
                account("acc_b", "google", "folio", "Folio Mirror"),
                account("acc_c", "open_ai", "other", "Other")
            ]
        })
        .to_string(),
    )
    .unwrap();
    let other = json!({"accountId":"acc_c","modelId":"other"});
    let mut config = json!({
        "worker":other,"defaultCoordinator":other,"fastHelper":other,
        "fallback":{"enabled":true,"triggers":["rate_limit"],"defaultChain":[other],"roleChains":{}}
    });
    if curator {
        config["curator"] = json!({"accountId":"acc_a","modelId":"folio","effort":"high"});
    }
    let saved = registry.orchestration_update(serde_json::from_value(config).unwrap());
    assert!(saved.ok, "{:?}", saved.error);
    (folder, registry)
}

#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<Vec<AgentEvent>>>,
    specs: Mutex<Vec<SessionSpec>>,
    sent: Notify,
    stopped: Notify,
    stops: AtomicU64,
    hang: bool,
}

struct Fake(BackendId, Arc<Script>);

impl AgentAdapter for Fake {
    fn id(&self) -> BackendId {
        self.0
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::direct_api()
    }

    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
        Box::pin(async { InstalledBackend::available(self.id(), DiscoverySource::UserInstall) })
    }

    fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        Box::pin(async move {
            let (tx, rx) = mpsc::channel(8);
            for event in self
                .1
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default()
            {
                tx.try_send(event).unwrap();
            }
            assert_eq!(spec.cwd.read_dir().unwrap().count(), 0);
            let session =
                AgentSession::new(spec.session_id.clone(), self.id(), self.capabilities(), rx);
            self.1.specs.lock().unwrap().push(spec);
            Ok(session)
        })
    }

    fn send_turn<'a>(
        &'a self,
        _: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            assert_eq!(input.prompt, "proposal");
            self.1.sent.notify_one();
            if self.1.hang {
                std::future::pending::<()>().await;
            }
            Ok(())
        })
    }

    fn interrupt<'a>(&'a self, _: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async { Ok(()) })
    }

    fn stop<'a>(&'a self, _: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async {
            self.1.stops.fetch_add(1, Ordering::Relaxed);
            self.1.stopped.notify_one();
            Ok(())
        })
    }
}

fn adapters(script: &Arc<Script>) -> Arc<AdapterRegistry> {
    let mut adapters = AdapterRegistry::new();
    for provider in [DirectApiProvider::OpenAi, DirectApiProvider::Google] {
        adapters.register(Arc::new(Fake(
            BackendId::DirectApi(provider),
            script.clone(),
        )));
    }
    Arc::new(adapters)
}

fn exhausted() -> AgentEvent {
    AgentEvent::Error {
        code: "usage_limit_reached".into(),
        message: "quota exhausted".into(),
        retryable: false,
    }
}

fn delta(text: impl Into<String>) -> AgentEvent {
    AgentEvent::TextDelta {
        text: text.into(),
        block_index: None,
    }
}

fn done(reason: TurnFinishReason) -> AgentEvent {
    AgentEvent::TurnFinished {
        turn_id: None,
        reason,
        resume_handle: None,
    }
}

#[tokio::test]
async fn empty_pool_and_different_profile_cannot_use_other_roles() {
    let (folder, registry) = fixture(false);
    let script = Arc::new(Script::default());
    assert!(select(&registry, false).is_none());
    assert!(
        run(registry, adapters(&script), "proposal".into(), TIMEOUT)
            .await
            .is_none()
    );
    assert!(script.specs.lock().unwrap().is_empty());
    assert!(
        crate::usage::book_for_dir(folder.path())
            .assignments_snapshot()
            .is_empty()
    );
    let (other, _) = fixture(true);
    assert!(curator_model(other.path()).is_none());
    assert!(curate(other.path(), "proposal".into()).await.is_none());
}

#[tokio::test]
async fn quota_rejection_rotates_across_providers_and_never_uses_the_default_chain() {
    for spent in [false, true] {
        let (folder, registry) = fixture(true);
        let book = crate::usage::book_for_dir(folder.path());
        for _ in 0..2 {
            assert_eq!(select(&registry, false).unwrap().1, "Folio");
        }
        assert!(book.assignments_snapshot().is_empty());
        let second = if spent {
            vec![exhausted()]
        } else {
            vec![delta("{}"), done(TurnFinishReason::Completed)]
        };
        let script = Arc::new(Script::default());
        script
            .replies
            .lock()
            .unwrap()
            .extend([vec![exhausted()], second]);
        let answer = run(
            registry.clone(),
            adapters(&script),
            "proposal".into(),
            TIMEOUT,
        )
        .await;
        assert_eq!(
            answer,
            (!spent).then(|| ("Folio Mirror".into(), "{}".into()))
        );
        assert_eq!(select(&registry, false).is_none(), spent);
        assert_eq!(
            book.active_cooldowns(crate::clock::now_ms()).len(),
            if spent { 2 } else { 1 }
        );
        assert_eq!(script.stops.load(Ordering::Relaxed), 2);
        let specs = script.specs.lock().unwrap();
        assert_eq!(
            specs
                .iter()
                .map(|s| s.account_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["acc_a", "acc_b"]
        );
        for spec in specs.iter() {
            assert!(
                spec.ephemeral && spec.disable_tools && !spec.hosted && !spec.allow_session_grants
            );
            assert_eq!(spec.approval_mode, ApprovalMode::ReadOnly);
            assert!(spec.resume.is_none() && !spec.cwd.exists());
            assert_eq!(spec.model.as_deref(), Some("folio"));
            assert_eq!(spec.effort.as_deref(), Some("high"));
            assert_eq!(
                spec.api_config.as_ref().unwrap().max_output_tokens,
                Some(8192)
            );
        }
    }
}

#[tokio::test]
async fn rejects_partial_oversized_and_tool_replies_without_a_second_charge() {
    for reply in [
        vec![delta("{}"), exhausted()],
        vec![delta("{}"), done(TurnFinishReason::MaxTokens)],
        vec![delta("x".repeat(65537)), done(TurnFinishReason::Completed)],
        vec![AgentEvent::ToolCallStarted {
            call_id: "1".into(),
            name: "read".into(),
            arguments: None,
        }],
        vec![AgentEvent::Error {
            code: "transport".into(),
            message: "offline".into(),
            retryable: true,
        }],
    ] {
        let (_folder, registry) = fixture(true);
        let script = Arc::new(Script::default());
        script.replies.lock().unwrap().push_back(reply);
        assert!(
            run(registry, adapters(&script), "proposal".into(), TIMEOUT)
                .await
                .is_none()
        );
        assert_eq!(script.specs.lock().unwrap().len(), 1);
        assert_eq!(script.stops.load(Ordering::Relaxed), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn deadline_and_caller_cancellation_both_stop_the_one_off_session() {
    for cancel in [false, true] {
        let (_folder, registry) = fixture(true);
        let script = Arc::new(Script {
            hang: true,
            ..Default::default()
        });
        let task = tokio::spawn(run(registry, adapters(&script), "proposal".into(), TIMEOUT));
        tokio::time::timeout(TIMEOUT * 2, script.sent.notified())
            .await
            .unwrap();
        if cancel {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        } else {
            tokio::time::advance(TIMEOUT).await;
            assert!(task.await.unwrap().is_none());
        }
        tokio::time::timeout(TIMEOUT, script.stopped.notified())
            .await
            .unwrap();
        assert_eq!(script.stops.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn the_local_engine_name_never_includes_an_account_or_a_secret() {
    let (_folder, registry) = fixture(true);
    let (mut choice, _) = select(&registry, false).unwrap();
    let mut account = registry.get_account(&choice.account_id).unwrap();
    for name in [
        "private acc_a",
        "user@example.test",
        "https://example.test/api",
        "password: private",
        "a\nb",
    ] {
        account.cached_models[0].name = name.into();
        assert_eq!(display_name(&account, &choice), "folio");
    }
    choice.model_id = "vendor/folio:free".into();
    let model = &mut account.cached_models[0];
    model.id.clone_from(&choice.model_id);
    model.name = "Vendor: Folio".into();
    assert_eq!(display_name(&account, &choice), "Vendor: Folio");
    account.cached_models.clear();
    assert_eq!(display_name(&account, &choice), "folio:free");
    for value in ["https://example.test/api", "../private", "vendor/path/file"] {
        choice.model_id = value.into();
        assert_eq!(
            display_name(&account, &choice),
            crate::agent::backend_display_name(account.backend)
        );
    }
}
