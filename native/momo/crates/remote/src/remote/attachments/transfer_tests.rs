use super::super::{Folders, Selection, Store};
use super::*;
use std::{fs, path::Path};
use tempfile::TempDir;

const QUICK: Timing = Timing {
    reconnect: Duration::from_millis(400),
    retry: Duration::from_millis(5),
    poll: Duration::from_millis(5),
};

/// What the link does to the next requests, in order. The rest go through.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    None,
    /// The request never arrives.
    Lost,
    /// The receiver acts and its reply is lost.
    ReplyLost,
}

#[derive(Clone)]
struct Wire {
    store: Store,
    faults: Arc<Mutex<Vec<(&'static str, Fault)>>>,
    seen: Arc<Mutex<Vec<String>>>,
    cancelled: Arc<tokio::sync::Notify>,
}

fn op(command: &Command) -> &'static str {
    match command {
        Command::Begin { .. } => "begin",
        Command::Resume { .. } => "resume",
        Command::Part { .. } => "part",
        Command::Finish => "finish",
        Command::Cancel => "cancel",
    }
}

impl Wire {
    fn new(profile: &Path, faults: &[(&'static str, Fault)]) -> Self {
        Self {
            store: Store::roomy(profile),
            faults: Arc::new(Mutex::new(faults.to_vec())),
            seen: Arc::default(),
            cancelled: Arc::default(),
        }
    }
    fn seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.relock())
    }
}

impl Sink for Wire {
    async fn ask(&self, request: Request) -> Result<Answer, Refusal> {
        let op = op(&request.command);
        self.seen.relock().push(op.into());
        let fault = {
            let mut faults = self.faults.relock();
            match faults.first() {
                Some((at, fault)) if *at == op => {
                    let fault = *fault;
                    faults.remove(0);
                    fault
                }
                _ => Fault::None,
            }
        };
        if fault == Fault::Lost {
            return Err(Refusal::Disconnected);
        }
        let answer = self.store.answer("sender", "session", request).await;
        if op == "cancel" {
            self.cancelled.notify_one();
        }
        if fault == Fault::ReplyLost {
            return Err(Refusal::Disconnected);
        }
        Ok(answer)
    }
}

fn folder(big: bool) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    fs::create_dir_all(docs.join("empty")).unwrap();
    fs::write(docs.join("한글.md"), "내용").unwrap();
    fs::write(docs.join(".env"), "TOKEN=fixture").unwrap();
    if big {
        // Random enough to stay above two parts once compressed.
        let mut state = 7u64;
        let data: Vec<u8> = (0..(PART_BYTES * 2 + 1000))
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        fs::write(docs.join("data.bin"), data).unwrap();
    }
    dir
}

async fn pack(dir: &Path) -> Packed {
    Folders::pack(dir.to_owned(), vec!["docs".into()])
        .await
        .unwrap()
        .packed
}

async fn send(source: &mut impl Source, wire: &Wire) -> Result<Delivered, Refusal> {
    deliver(source, wire, "sender", "session", QUICK, |_| {}).await
}

fn copies(profile: &Path) -> usize {
    fs::read_dir(profile.join("received-attachments"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().join("payload").is_dir())
        .count()
}

#[tokio::test]
async fn a_folder_arrives_whole_and_the_same_send_finds_the_same_copy() {
    let (from, to) = (folder(true), tempfile::tempdir().unwrap());
    let wire = Wire::new(to.path(), &[]);
    let steps = Arc::new(Mutex::new(Vec::new()));
    let log = steps.clone();
    let first = deliver(
        &mut pack(from.path()).await,
        &wire,
        "sender",
        "session",
        QUICK,
        move |step| log.relock().push(step),
    )
    .await
    .unwrap();
    assert_eq!(wire.seen(), ["begin", "part", "part", "part", "finish"]);
    let docs = Path::new(&first.directory).join("docs");
    assert_eq!(fs::read_to_string(docs.join("한글.md")).unwrap(), "내용");
    assert_eq!(
        fs::read(docs.join("data.bin")).unwrap(),
        fs::read(from.path().join("docs/data.bin")).unwrap()
    );
    assert!(docs.join("empty").is_dir());
    assert!(!docs.join(".env").exists());
    assert_eq!(first.omitted.secrets, 1);
    let total = match steps.relock()[0] {
        Progress::Sending { sent: 0, total } => total,
        ref other => panic!("{other:?}"),
    };
    assert!(steps.relock().contains(&Progress::Sending {
        sent: PART_BYTES,
        total
    }));

    // The source is packed again from scratch: the content alone names the transfer.
    let again = send(&mut pack(from.path()).await, &wire).await.unwrap();
    assert_eq!(again, first);
    assert_eq!(wire.seen(), ["begin"]);
    assert_eq!(copies(to.path()), 1);

    // Changed content is another transfer, and the first copy stays as it was.
    fs::write(from.path().join("docs/한글.md"), "새 내용").unwrap();
    let changed = send(&mut pack(from.path()).await, &wire).await.unwrap();
    assert_ne!(changed.id, first.id);
    assert_eq!(fs::read_to_string(docs.join("한글.md")).unwrap(), "내용");
    assert_eq!(copies(to.path()), 2);
}

#[tokio::test]
async fn lost_requests_and_replies_resume_without_a_second_copy() {
    for (at, fault) in [
        ("begin", Fault::Lost),
        ("begin", Fault::ReplyLost),
        ("part", Fault::Lost),
        ("part", Fault::ReplyLost),
        ("finish", Fault::Lost),
        ("finish", Fault::ReplyLost),
    ] {
        let (from, to) = (folder(true), tempfile::tempdir().unwrap());
        let wire = Wire::new(to.path(), &[(at, fault)]);
        send(&mut pack(from.path()).await, &wire).await.unwrap();
        let seen = wire.seen();
        let parts = seen.iter().filter(|op| *op == "part").count();
        // A part whose reply was lost is not sent again.
        let expected = if (at, fault) == ("part", Fault::Lost) {
            4
        } else {
            3
        };
        assert_eq!(parts, expected, "{at} {fault:?}: {seen:?}");
        assert_eq!(copies(to.path()), 1, "{at} {fault:?}");
    }
}

#[tokio::test]
async fn a_link_that_stays_away_keeps_the_part_for_the_next_send() {
    let (from, to) = (folder(true), tempfile::tempdir().unwrap());
    let mut faults = vec![("part", Fault::None), ("part", Fault::Lost)];
    faults.extend([("resume", Fault::Lost); 1000]);
    let wire = Wire::new(to.path(), &faults);
    assert_eq!(
        send(&mut pack(from.path()).await, &wire).await,
        Err(Refusal::Disconnected)
    );
    assert_eq!(copies(to.path()), 0, "an unfinished copy is never visible");
    assert!(!wire.seen().contains(&"cancel".to_owned()));
    wire.faults.relock().clear();
    send(&mut pack(from.path()).await, &wire).await.unwrap();
    assert_eq!(wire.seen(), ["begin", "part", "part", "finish"]);
}

#[tokio::test]
async fn a_stopped_call_discards_the_part_and_a_new_send_starts_over() {
    let (from, to) = (folder(true), tempfile::tempdir().unwrap());
    let mut faults = vec![("part", Fault::None), ("part", Fault::Lost)];
    faults.extend([("resume", Fault::Lost); 1000]);
    let wire = Wire::new(to.path(), &faults);
    let mut source = pack(from.path()).await;
    let reached = Arc::new(tokio::sync::Notify::new());
    let away = reached.clone();
    tokio::select! {
        _ = deliver(&mut source, &wire, "sender", "session", QUICK, move |step| {
            if step == Progress::Reconnecting { away.notify_one() }
        }) => panic!("the call was stopped"),
        () = reached.notified() => {}
    }
    wire.cancelled.notified().await;
    wire.faults.relock().clear();
    wire.seen();
    let sent = send(&mut source, &wire).await.unwrap();
    assert_eq!(
        sent.id,
        transfer_id("sender", "session", &source.offer, 1),
        "the discarded id stays closed"
    );
    assert_eq!(
        wire.seen(),
        ["begin", "begin", "part", "part", "part", "finish"]
    );
    assert_eq!(copies(to.path()), 1);
}

#[tokio::test]
async fn two_calls_for_the_same_folder_make_one_copy() {
    let (from, to) = (folder(true), tempfile::tempdir().unwrap());
    let wire = Wire::new(to.path(), &[]);
    let (mut a, mut b) = (pack(from.path()).await, pack(from.path()).await);
    let (a, b) = tokio::join!(send(&mut a, &wire), send(&mut b, &wire));
    assert_eq!(a.unwrap(), b.unwrap());
    let seen = wire.seen();
    assert_eq!(seen.iter().filter(|op| *op == "part").count(), 3);
    assert_eq!(copies(to.path()), 1);
}

struct Broken {
    packed: Packed,
    error: Refusal,
}
impl Source for Broken {
    fn offer(&self) -> &Offer {
        &self.packed.offer
    }
    async fn read(&mut self, offset: u64, bytes: usize) -> Result<Vec<u8>, Refusal> {
        if offset > 0 {
            return Err(self.error.clone());
        }
        self.packed.read(offset, bytes).await
    }
}

#[tokio::test]
async fn a_changed_source_discards_the_part_and_publishes_nothing() {
    let (from, to) = (folder(true), tempfile::tempdir().unwrap());
    let wire = Wire::new(to.path(), &[]);
    let mut source = Broken {
        packed: pack(from.path()).await,
        error: Refusal::SourceChanged,
    };
    assert_eq!(send(&mut source, &wire).await, Err(Refusal::SourceChanged));
    assert_eq!(wire.seen(), ["begin", "part", "cancel"]);
    assert_eq!(copies(to.path()), 0);
    let left = fs::read_dir(to.path().join("received-attachments"))
        .unwrap()
        .flatten()
        .any(|entry| entry.path().join("incoming.zip").exists());
    assert!(!left);
}

/// A receiver that only ever gives one answer.
#[derive(Clone)]
struct Says(Answer);
impl Sink for Says {
    async fn ask(&self, _: Request) -> Result<Answer, Refusal> {
        Ok(self.0.clone())
    }
}

#[tokio::test]
async fn a_receiver_that_refuses_or_misbehaves_ends_the_send() {
    let from = folder(false);
    let offer = pack(from.path()).await.offer;
    let complete = Reply::Complete {
        sha256: offer.sha256.clone(),
        omitted: offer.omitted,
    };
    let other = Reply::Complete {
        sha256: crate::sha256_hex(b"other"),
        omitted: offer.omitted,
    };
    let full = Refusal::InsufficientSpace {
        required: 2,
        available: 1,
    };
    for (answer, error) in [
        (Refusal::UpdateRequired.into(), Refusal::UpdateRequired),
        (full.clone().into(), full),
        (Reply::Ready { received: 0 }.into(), Refusal::Integrity),
        (
            Reply::Ready { received: u64::MAX }.into(),
            Refusal::Integrity,
        ),
        // Done, but without a folder to name in the message.
        (complete.into(), Refusal::Integrity),
        (other.into(), Refusal::Integrity),
        (Reply::Cancelled.into(), Refusal::RestartRequired),
    ] {
        let mut source = pack(from.path()).await;
        let sink = Says(answer);
        let ended = tokio::time::timeout(
            Duration::from_secs(20),
            deliver(&mut source, &sink, "sender", "session", QUICK, |_| {}),
        )
        .await
        .expect("a stalled receiver cannot hold the call");
        assert_eq!(ended, Err(error), "{:?}", sink.0);
    }
}

#[tokio::test]
async fn the_id_follows_sender_destination_and_content_only() {
    let from = folder(false);
    let offer = pack(from.path()).await.offer;
    // Touching a file does not change what is sent.
    let path = from.path().join("docs/한글.md");
    fs::write(&path, "내용").unwrap();
    assert_eq!(pack(from.path()).await.offer, offer);
    let id = |sender: &str, to: &str, offer: &Offer, n| transfer_id(sender, to, offer, n);
    let base = id("a", "b", &offer, 0);
    let mut fewer = offer.clone();
    fewer.omitted = Omissions::default();
    let all = [
        base.clone(),
        id("ab", "", &offer, 0),
        id("a", "c", &offer, 0),
        id("a", "b", &fewer, 0),
        id("a", "b", &offer, 1),
    ];
    assert_eq!(
        all.iter().collect::<std::collections::HashSet<_>>().len(),
        all.len()
    );
    assert!(crate::remote::handoff::valid_id(&base));
}

#[tokio::test]
async fn only_folders_inside_the_working_folder_are_read() {
    let outer = tempfile::tempdir().unwrap();
    let cwd = outer.path().join("work");
    fs::create_dir_all(cwd.join("docs/in")).unwrap();
    fs::create_dir_all(outer.path().join("work-other")).unwrap();
    fs::write(cwd.join("docs/in/a.txt"), "a").unwrap();
    fs::write(cwd.join("file.txt"), "a").unwrap();
    fs::write(outer.path().join("work-other/b.txt"), "b").unwrap();
    let absolute = |path: &str| outer.path().join(path).to_string_lossy().into_owned();
    for path in [
        "..".into(),
        "../work-other".into(),
        "docs/../../work-other".into(),
        absolute("work-other"),
        absolute(""),
        " ".into(),
    ] {
        let error = Folders::pack(cwd.clone(), vec![path]).await.err().unwrap();
        assert_eq!(error.error, Refusal::AccessDenied);
    }
    // A single file goes the same way, but never as a folder.
    let file = Folders::pack(cwd.clone(), vec!["file.txt".into(), "docs".into()])
        .await
        .unwrap();
    assert_eq!(file.names, ["file.txt", "docs"]);
    assert_eq!(file.files, ["file.txt"]);
    let folder = super::super::is_folder(cwd.clone(), "file.txt".into()).await;
    assert_eq!(folder, Err(Refusal::UnsafePath));
    let found = super::super::sendable(cwd.clone(), "file.txt".into()).await;
    assert_eq!(
        found,
        Ok((cwd.canonicalize().unwrap().join("file.txt"), true))
    );
    // A root that is left out is not named beside what arrives. Alone, it is refused.
    fs::create_dir_all(cwd.join("node_modules/x")).unwrap();
    fs::create_dir_all(cwd.join(".ssh")).unwrap();
    fs::write(cwd.join("server.key"), "fixture").unwrap();
    let all = [".ssh", "file.txt", "node_modules", "server.key", "docs"];
    let mixed = Folders::pack(cwd.clone(), all.map(str::to_owned).to_vec())
        .await
        .unwrap();
    assert_eq!(mixed.names, ["file.txt", "docs"]);
    assert_eq!(mixed.files, ["file.txt"]);
    let left: Vec<_> = mixed.excluded.iter().map(|e| e.source.as_str()).collect();
    assert_eq!(left, [".ssh", "node_modules", "server.key"]);
    let unsent = Folders::pack(
        cwd.clone(),
        vec!["server.key".into(), "node_modules".into()],
    )
    .await
    .err()
    .unwrap();
    let omitted = Omissions {
        secrets: 1,
        regenerable: 1,
        links: 0,
    };
    assert_eq!(unsent.error, Refusal::NothingToSend { omitted });
    assert_eq!(unsent.excluded.len(), 2);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outer.path().join("work-other"), cwd.join("link")).unwrap();
        for path in ["link", "link/.."] {
            let refused = Folders::pack(cwd.clone(), vec![path.into()]).await;
            assert!(refused.is_err(), "{path}");
        }
        let error = super::super::is_folder(cwd.clone(), "link".into()).await;
        assert_eq!(error, Err(Refusal::Link));
    }
    for (path, name) in [
        ("docs", "docs"),
        ("./docs/in", "in"),
        (".", "work"),
        (&absolute("work/docs"), "docs"),
    ] {
        let folders = Folders::pack(cwd.clone(), vec![path.into()]).await.unwrap();
        assert_eq!(folders.names, [name], "{path}");
    }
    let both = Folders::pack(cwd.clone(), vec!["docs".into(), "docs".into()])
        .await
        .unwrap();
    assert_eq!(both.names, ["docs"], "the same folder twice goes once");
    let local = super::super::is_folder(cwd.clone(), "docs/in".into())
        .await
        .unwrap();
    assert_eq!(local, cwd.canonicalize().unwrap().join("docs/in"));
}

#[tokio::test]
async fn what_stays_behind_is_named_only_to_the_sender() {
    let from = folder(false);
    let folders = Folders::pack(from.path().to_owned(), vec!["docs".into()])
        .await
        .unwrap();
    let local = super::super::left_out(&folders.excluded).unwrap();
    assert!(local.contains("docs/.env"), "{local}");
    let offer = serde_json::to_string(&folders.packed.offer).unwrap();
    assert!(!offer.contains(".env"), "{offer}");
    assert_eq!(folders.packed.offer.omitted.summary(), "1 possible secret");

    // Nothing but a secret: the send is refused and says why, by count to anyone else.
    let only = tempfile::tempdir().unwrap();
    fs::create_dir(only.path().join("keys")).unwrap();
    fs::write(only.path().join("keys/id_rsa"), "fixture").unwrap();
    let selection = Selection::scan(
        only.path().canonicalize().unwrap(),
        vec!["keys/id_rsa".into()],
        Default::default(),
        "transfer-1".into(),
        "session".into(),
    )
    .await
    .unwrap();
    let (packed, excluded) = selection.pack_listed().await;
    let unsent = super::super::Unsent {
        error: packed.err().unwrap(),
        problems: vec![],
        excluded,
    };
    assert!(matches!(unsent.error, Refusal::NothingToSend { .. }));
    assert!(unsent.local_reason().contains("keys/id_rsa"));
    assert!(!unsent.error.reason().contains("id_rsa"));
}

/// A source on another device whose link fails for `lost` reads after its first part.
struct Away {
    packed: Packed,
    reads: usize,
    lost: std::ops::Range<usize>,
}

impl Source for Away {
    fn offer(&self) -> &Offer {
        self.packed.offer()
    }
    async fn read(&mut self, offset: u64, bytes: usize) -> Result<Vec<u8>, Refusal> {
        self.reads += 1;
        if self.lost.contains(&(self.reads - 1)) {
            return Err(Refusal::Disconnected);
        }
        self.packed.read(offset, bytes).await
    }
}

// Count retry delays on Tokio's clock so disk I/O on each Resume cannot exhaust QUICK.
#[tokio::test(start_paused = true)]
async fn a_source_that_stays_away_ends_the_call_though_the_receiver_answers() {
    let (from, to) = (folder(true), tempfile::tempdir().unwrap());
    // A distinct offer keeps the paused timeout from racing another test's global transfer turn.
    fs::write(from.path().join("docs/away.txt"), "away").unwrap();
    let wire = Wire::new(to.path(), &[]);
    let away = async |lost| Away {
        packed: pack(from.path()).await,
        reads: 0,
        lost,
    };
    let mut gone = away(1..usize::MAX).await;
    let ended = tokio::time::timeout(Duration::from_secs(20), send(&mut gone, &wire)).await;
    assert_eq!(ended.expect("it gives up"), Err(Refusal::Disconnected));
    let seen = wire.seen();
    assert_eq!(seen.iter().filter(|op| *op == "part").count(), 1);
    assert!(seen.iter().filter(|op| *op == "resume").count() > 4);
    assert!(!seen.contains(&"cancel".into()), "the part stays");
    assert_eq!(copies(to.path()), 0);

    // The next call goes on from there, and a link that comes back in time costs nothing.
    let mut back = away(1..8).await;
    let parts = back.offer().archive_bytes.div_ceil(PART_BYTES) as usize;
    let done = send(&mut back, &wire).await.unwrap();
    assert!(Path::new(&done.directory).join("docs/data.bin").is_file());
    let seen = wire.seen();
    assert_eq!(seen.iter().filter(|op| *op == "resume").count(), 7);
    let sent = seen.iter().filter(|op| *op == "part").count();
    assert_eq!(sent, parts - 1, "nothing is sent twice");
    assert_eq!(copies(to.path()), 1);
}
