//! F9: a tab that goes on in another session holds both until its omp says which one it is in, so nothing deletes,
//! opens or overwrites either meanwhile.
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::pool::desktop_gui::page;
use crate::pool::state::{Ctx, Entry};
use crate::pool::windows_lifecycle;
use crate::sidecar::{LocalLane, TestRequest};

const A: &str = "/work/a.jsonl";
const B: &str = "/work/b.jsonl";

struct Rig {
    _profile: tempfile::TempDir,
    ctx: Ctx,
    seen: UnboundedReceiver<TestRequest>,
    lane: LocalLane,
}

async fn rig(name: &str) -> Rig {
    let (profile, ctx) = crate::pool::desktop_resume::test_desktop();
    // The fixture numbers its tab itself; the pool's own numbers go on from there, as they do in the app.
    ctx.with(|p| p.next_seq());
    let seen = crate::sidecar::register_test_scripted_lane(name);
    ctx.name_lane("held", Some(name.into()));
    crate::sidecar::unregister_test_lane(name);
    ctx.register_session_file("held", A).await.unwrap();
    let lane = ctx.with(|p| p.entries[0].local_lane.clone().unwrap());
    Rig {
        _profile: profile,
        ctx,
        seen,
        lane,
    }
}

fn switch(path: &str, timeout_ms: u64) -> Value {
    json!({"command":{"type":"switch_session","sessionPath":path},"win":6,"timeoutMs":timeout_ms})
}

fn owner(ctx: &Ctx, path: &str) -> Value {
    ctx.session_owner(path, None)["tabId"].clone()
}

/// What a deletion asks before it goes on.
fn busy(ctx: &Ctx, path: &str) -> Value {
    windows_lifecycle::inspect(ctx, path, None)["busy"].clone()
}

/// Drives the work this thread's pool started on its own until `ready` gives something.
async fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            crate::hub::run_here();
            if let Some(found) = ready() {
                return found;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never came: {what}"))
}

/// The next request the lane is sent.
async fn next(seen: &mut UnboundedReceiver<TestRequest>, kind: &str) -> TestRequest {
    let request = until(kind, || seen.try_recv().ok()).await;
    assert_eq!(request.kind, kind);
    request
}

#[tokio::test]
async fn a_switch_holds_both_sessions_until_the_omp_names_the_one_it_is_in() {
    let mut rig = rig("switch-holds-both").await;
    let ctx = rig.ctx.clone();
    let command = switch(B, 5000);
    let (answer, ()) = tokio::join!(page(&ctx, "held", &command), async {
        let asked = next(&mut rig.seen, "switch_session").await;
        for path in [A, B] {
            assert_eq!(owner(&ctx, path), "held", "{path}");
            assert_eq!(busy(&ctx, path), true, "{path}");
        }
        // Another command that would leave the session waits for this one's end.
        let second = page(
            &ctx,
            "held",
            &json!({"command":{"type":"new_session"},"win":6}),
        )
        .await
        .unwrap();
        assert_eq!(second["success"], false, "{second}");
        asked.answer(json!({"cancelled":false}));
        next(&mut rig.seen, "get_state")
            .await
            .answer(json!({"sessionFile":B}));
    });
    assert_eq!(answer.unwrap()["success"], true);
    assert_eq!(owner(&ctx, A), Value::Null);
    assert_eq!(owner(&ctx, B), "held");
    assert_eq!(busy(&ctx, B), false);
    ctx.name_lane("held", None);
}

#[tokio::test]
async fn a_switch_never_takes_a_session_another_tab_holds() {
    let mut rig = rig("switch-foreign-owner").await;
    let ctx = rig.ctx.clone();
    ctx.with(|p| {
        let seq = p.next_seq() + 100;
        let mut other = Entry::new(seq, "other".into(), 6, "agent".into(), "ready".into());
        other.cwd = Some("/work".into());
        p.entries.push(other);
    });
    ctx.register_session_file("other", B).await.unwrap();
    let command = switch(B, 1000);
    let answer = {
        let call = page(&ctx, "held", &command);
        tokio::pin!(call);
        tokio::select! {
            answer = &mut call => answer.unwrap(),
            Some(sent) = rig.seen.recv() => panic!("the lane was asked: {}", sent.kind),
        }
    };
    assert_eq!(answer["code"], "session_owned_elsewhere", "{answer}");
    assert_eq!(answer["data"], json!({"ownerTabId":"other","ownerWinId":6}));
    assert_eq!(owner(&ctx, B), "other");
    assert_eq!(owner(&ctx, A), "held");
    ctx.name_lane("held", None);
}

#[tokio::test]
async fn a_switch_that_was_refused_gives_the_other_session_back() {
    let mut rig = rig("switch-cancelled").await;
    let ctx = rig.ctx.clone();
    let command = switch(B, 5000);
    let (answer, ()) = tokio::join!(page(&ctx, "held", &command), async {
        let asked = next(&mut rig.seen, "switch_session").await;
        assert_eq!(owner(&ctx, B), "held");
        asked.answer(json!({"cancelled":true}));
        next(&mut rig.seen, "get_state")
            .await
            .answer(json!({"sessionFile":A}));
    });
    assert_eq!(answer.unwrap()["data"]["cancelled"], true);
    assert_eq!(owner(&ctx, A), "held");
    assert_eq!(owner(&ctx, B), Value::Null);
    assert_eq!(busy(&ctx, A), false);
    ctx.name_lane("held", None);
}

/// No answer says nothing about which session the omp is in: both stay held until it does.
#[tokio::test]
async fn a_switch_with_no_answer_holds_both_until_the_omp_answers_again() {
    let mut rig = rig("switch-timeout").await;
    let ctx = rig.ctx.clone();
    let command = switch(B, 30);
    let (answer, unanswered) = tokio::join!(
        page(&ctx, "held", &command),
        next(&mut rig.seen, "switch_session")
    );
    assert_eq!(answer.unwrap()["code"], "timeout");
    let read = next(&mut rig.seen, "get_state").await;
    for path in [A, B] {
        assert_eq!(busy(&ctx, path), true, "{path}");
    }
    unanswered.answer(json!({"cancelled":false}));
    read.answer(json!({"sessionFile":B}));
    until("the end of the switch", || {
        (busy(&ctx, B) == false).then_some(())
    })
    .await;
    assert_eq!(owner(&ctx, A), Value::Null);
    ctx.name_lane("held", None);
}

/// A state read before the switch can be handled after it: it never puts the left session back under the tab.
#[tokio::test]
async fn a_state_read_before_a_switch_never_puts_the_left_session_back() {
    let mut rig = rig("switch-stale-state").await;
    let ctx = rig.ctx.clone();
    ctx.register_session_file("held", B).await.unwrap();
    let stale = crate::pool::turn::page_state_on(
        &ctx,
        6,
        "held".into(),
        rig.lane.clone(),
        None,
        Some(A.into()),
    );
    let (kept, ()) = tokio::join!(stale, async {
        if let Ok(Some(read)) =
            tokio::time::timeout(Duration::from_millis(200), rig.seen.recv()).await
        {
            assert_eq!(read.kind, "get_state");
            read.answer(json!({"sessionFile":B}));
        }
    });
    kept.unwrap();
    assert_eq!(owner(&ctx, B), "held");
    assert_eq!(owner(&ctx, A), Value::Null);
    ctx.name_lane("held", None);
}

/// A tab closed in the middle of a switch leaves no session held by a tab that is gone.
#[tokio::test]
async fn a_tab_closed_during_a_switch_leaves_neither_session_held() {
    let mut rig = rig("switch-closed-tab").await;
    let ctx = rig.ctx.clone();
    let command = switch(B, 5000);
    let (_, ()) = tokio::join!(page(&ctx, "held", &command), async {
        let asked = next(&mut rig.seen, "switch_session").await;
        ctx.unregister_session_file("held").await.unwrap();
        ctx.with(|p| p.entries.retain(|e| e.tab_id != "held"));
        drop(asked);
    });
    assert_eq!(owner(&ctx, A), Value::Null);
    assert_eq!(owner(&ctx, B), Value::Null);
}

/// A new session has no file until its omp names one. The name is no second change: a turn asked for in between goes on.
#[tokio::test]
async fn a_new_session_keeps_its_generation_when_its_file_is_named() {
    let mut rig = rig("switch-new-session").await;
    let ctx = rig.ctx.clone();
    let generation = |ctx: &Ctx| ctx.with(|p| p.entries[0].session_generation);
    let first = generation(&ctx);
    let command = json!({"command":{"type":"new_session"},"win":6,"timeoutMs":5000});
    let (answer, ()) = tokio::join!(page(&ctx, "held", &command), async {
        next(&mut rig.seen, "new_session")
            .await
            .answer(json!({"cancelled":false}));
        next(&mut rig.seen, "get_state").await.answer(json!({}));
    });
    assert_eq!(answer.unwrap()["success"], true);
    let unnamed = generation(&ctx);
    assert_ne!(unnamed, first);
    ctx.register_session_file("held", B).await.unwrap();
    assert_eq!(generation(&ctx), unnamed);
    ctx.register_session_file("held", A).await.unwrap();
    assert_ne!(generation(&ctx), unnamed);
    ctx.name_lane("held", None);
}

/// The claim marks its target as wanted. A switch that was refused, or cancelled, opened nothing: the mark goes with it,
/// or the session would be kept from every automatic cleanup until the next launch.
#[tokio::test]
async fn a_switch_that_opened_nothing_leaves_no_mark_on_its_target() {
    use crate::sessions::deleted::asked;
    let mut rig = rig("switch-marks").await;
    let ctx = rig.ctx.clone();
    let foreign = "/work/marks-foreign.jsonl";
    ctx.with(|p| {
        let seq = p.next_seq() + 100;
        let mut other = Entry::new(seq, "other".into(), 6, "agent".into(), "ready".into());
        other.cwd = Some("/work".into());
        p.entries.push(other);
    });
    ctx.register_session_file("other", foreign).await.unwrap();
    let refused = page(&ctx, "held", &switch(foreign, 1000)).await.unwrap();
    assert_eq!(refused["code"], "session_owned_elsewhere");
    assert!(!asked(foreign), "refused");

    for (target, cancelled) in [
        ("/work/marks-cancelled.jsonl", true),
        ("/work/marks-opened.jsonl", false),
    ] {
        let command = switch(target, 5000);
        let (answer, ()) = tokio::join!(page(&ctx, "held", &command), async {
            let sent = next(&mut rig.seen, "switch_session").await;
            assert!(asked(target), "{target}: under way");
            sent.answer(json!({"cancelled":cancelled}));
            let file = if cancelled { A } else { target };
            next(&mut rig.seen, "get_state")
                .await
                .answer(json!({"sessionFile":file}));
        });
        assert_eq!(answer.unwrap()["success"], true);
        assert!(!asked(target), "{target}");
    }
    ctx.name_lane("held", None);
}

/// `formal/worker-reopen`: a switch refused because its target is being deleted leaves the target asked for, whatever
/// else would have refused it too. An automatic retirement asks for the mark after it refuses new opens, and would
/// delete the session the person just chose.
#[tokio::test]
async fn a_switch_refused_by_a_retirement_keeps_its_target_asked_for() {
    use crate::sessions::{deleted::asked, test_mutating};
    let rig = rig("switch-retiring").await;
    let ctx = rig.ctx.clone();
    let own = "/work/retiring-own.jsonl";
    ctx.register_session_file("held", own).await.unwrap();
    for (target, own_too) in [
        ("/work/retiring.jsonl", false),
        ("/work/retiring-both.jsonl", true),
    ] {
        let retirement = test_mutating(target);
        let own_deletion = own_too.then(|| test_mutating(own));
        let refused = page(&ctx, "held", &switch(target, 1000)).await.unwrap();
        assert_eq!(refused["code"], "session_mutating", "{refused}");
        assert_eq!(owner(&ctx, target), Value::Null);
        assert!(asked(target), "{target}: the retirement goes on");
        drop((retirement, own_deletion));
        assert!(asked(target), "{target}: the next retirement takes it");
        crate::sessions::deleted::opened(target);
    }
    // Only the tab's own session is being deleted: nothing threatens the target, so no mark stays.
    let target = "/work/retiring-not.jsonl";
    let _own = test_mutating(own);
    let refused = page(&ctx, "held", &switch(target, 1000)).await.unwrap();
    assert_eq!(refused["code"], "session_mutating", "{refused}");
    assert!(!asked(target));
    ctx.name_lane("held", None);
}

/// A switch that names no file claims none: nothing is held under an empty path.
#[tokio::test]
async fn a_switch_with_an_empty_path_claims_no_target() {
    let mut rig = rig("switch-empty").await;
    let ctx = rig.ctx.clone();
    let command = switch("", 5000);
    let (_, seen) = tokio::join!(page(&ctx, "held", &command), async {
        let sent = next(&mut rig.seen, "switch_session").await;
        let seen = (owner(&ctx, ""), busy(&ctx, A));
        sent.answer(json!({"cancelled":true}));
        next(&mut rig.seen, "get_state")
            .await
            .answer(json!({"sessionFile":A}));
        seen
    });
    assert_eq!(seen, (Value::Null, json!(true)));
    assert_eq!(owner(&ctx, A), "held");
    ctx.name_lane("held", None);
}
