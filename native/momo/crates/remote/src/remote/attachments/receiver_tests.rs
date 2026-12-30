use super::super::{Folders, Offer};
use super::*;
use crate::remote::attachments::transfer::Source;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{fs, path::Path};

async fn fixture() -> (Offer, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("docs")).unwrap();
    for n in 0..300 {
        fs::write(dir.path().join(format!("docs/{n}.txt")), format!("{n}")).unwrap();
    }
    let mut packed = Folders::pack(dir.path().to_owned(), vec!["docs".into()])
        .await
        .unwrap()
        .packed;
    let bytes = packed.offer.archive_bytes as usize;
    let data = packed.read(0, bytes).await.unwrap();
    (packed.offer, data)
}

fn request(command: Command) -> Request {
    Request {
        id: "transfer-1".into(),
        command,
    }
}

async fn received(store: &Store) {
    let (offer, data) = fixture().await;
    let begin = request(Command::Begin { offer });
    let answer = store.answer("a", "b", begin).await;
    assert_eq!(answer, Reply::Ready { received: 0 }.into());
    let part = request(Command::Part {
        offset: 0,
        sha256: crate::sha256_hex(&data),
        data_base64: STANDARD.encode(data),
    });
    store.answer("a", "b", part).await;
}

#[tokio::test]
async fn a_long_extraction_answers_in_time_and_finishes_without_the_sender() {
    let to = tempfile::tempdir().unwrap();
    let store = Store::roomy(to.path());
    received(&store).await;
    let finish = || request(Command::Finish);
    let soon = store
        .answer_within("a", "b", finish(), Duration::ZERO)
        .await;
    assert!(matches!(soon.reply, Reply::Extracting { .. }), "{soon:?}");
    assert_eq!(soon.directory, None, "no path before it is complete");
    // Another sender's request with the same id is not told about this one.
    let stranger = store.answer("other", "b", finish()).await;
    assert_eq!(stranger, Refusal::RestartRequired.into());
    // Asking again joins the same extraction instead of starting a second one.
    let done = store.answer("a", "b", finish()).await;
    let directory = done.directory.clone().expect("the finished folder");
    assert!(matches!(done.reply, Reply::Complete { .. }));
    assert!(Path::new(&directory).join("docs/299.txt").is_file());
    // The reply was lost: the receipt says the same thing again.
    assert_eq!(store.answer("a", "b", finish()).await, done);
}

#[tokio::test]
async fn a_copy_its_owner_moved_away_can_be_sent_again() {
    let to = tempfile::tempdir().unwrap();
    let store = Store::roomy(to.path());
    received(&store).await;
    let done = store.answer("a", "b", request(Command::Finish)).await;
    let directory = done.directory.unwrap();
    assert!(store.holds(Path::new(&directory)).await);
    assert!(!store.holds(to.path()).await, "only its own copies");
    fs::rename(&directory, to.path().join("moved")).unwrap();
    assert!(!store.holds(Path::new(&directory)).await);
    let again = store.answer("a", "b", request(Command::Finish)).await;
    assert_eq!(again, Refusal::RestartRequired.into());
}

#[tokio::test]
async fn an_unusable_id_or_scope_is_refused() {
    let to = tempfile::tempdir().unwrap();
    let store = Store::roomy(to.path());
    let mut bad = request(Command::Finish);
    bad.id = "../x".into();
    assert_eq!(
        store.answer("a", "b", bad).await,
        Refusal::AccessDenied.into()
    );
    assert_eq!(
        store.answer("", "b", request(Command::Finish)).await,
        Refusal::AccessDenied.into()
    );
}

#[test]
fn the_wire_shape_is_fixed() {
    let shape = |answer: Answer| serde_json::to_value(answer).unwrap();
    assert_eq!(
        shape(Reply::Extracting { written: 3 }.into()),
        serde_json::json!({"reply":{"status":"extracting","written":3}})
    );
    assert_eq!(
        shape(Refusal::OutOfOrder { expected: 5 }.into()),
        serde_json::json!({"reply":{"status":"refused","error":{"reason":"outOfOrder","expected":5}}})
    );
    assert_eq!(
        shape(Answer {
            reply: Reply::Cancelled,
            directory: Some("/x".into())
        }),
        serde_json::json!({"reply":{"status":"cancelled"},"directory":"/x"})
    );
}
