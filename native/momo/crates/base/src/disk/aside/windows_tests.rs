//! `aside/windows.rs` on made-up builds: its own steps on every system, the whole path from a merged worker to the
//! deletion on Windows with real handles, programs and junctions. No test reads a folder it did not make.

#[cfg(windows)]
use super::at;
#[cfg(unix)]
use super::windows as at;
use super::{CARGO_TAG, Place, Proof};
use crate::server::Scope;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const TARGET: &str = "native/target";
const AWAY: &str = ".momo-aside-token-worker";

struct World {
    _temp: tempfile::TempDir,
    root: PathBuf,
    tree: PathBuf,
    target: PathBuf,
}

fn put(root: &Path, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

/// As the checks spell it: no `\\?\` before it on Windows.
fn real(path: &Path) -> PathBuf {
    crate::fs::disk::spelled(&path.canonicalize().unwrap()).into()
}

fn build(target: &Path) {
    put(target, "CACHEDIR.TAG", CARGO_TAG);
    put(target, ".rustc_info.json", "{}");
    put(target, "debug/.cargo-lock", "");
    put(target, "debug/deps/app.d", "deps");
    put(target, "debug/incremental/unit/query-cache.bin", "fresh");
    let unit = "debug/build/serde_core/894b4f864ae5c3a2";
    put(target, &format!("{unit}/out/private.rs"), "generated");
    let run = format!("{unit}/fingerprint/run-build-script-build-script-build");
    put(target, &run, "3c7726660e727e64");
}

fn world() -> World {
    world_of("worker")
}

fn world_of(name: &str) -> World {
    let temp = tempfile::tempdir().unwrap();
    let root = real(temp.path());
    let tree = root.join(name);
    put(&tree, "native/Cargo.toml", "[workspace]\n");
    let target = tree.join(TARGET);
    build(&target);
    World {
        _temp: temp,
        root,
        tree,
        target,
    }
}

impl World {
    fn keeps_before(&self, cutoff: u64) -> std::io::Result<Option<String>> {
        let place = Place {
            worktree: &self.tree,
            entry: TARGET,
            cutoff,
            proof: Proof::Cargo,
            merged: true,
            moved: &[],
        };
        let at = (self.tree.as_path(), TARGET);
        let mut locks = Vec::new();
        at::keeps(at, Some(&place), None, Some(&mut locks), &Scope::detached())
    }

    fn keeps(&self) -> Option<String> {
        self.keeps_before(u64::MAX).unwrap()
    }
}

#[test]
fn a_cargo_build_goes_only_without_links_personal_files_or_sources() {
    let world = world();
    assert_eq!(world.keeps(), None);
    for name in [
        "notes.txt",
        "debug/.env.local",
        "debug/local.sqlite3",
        "debug/private.pem",
        "debug/.git",
        "debug/main.rs",
        "debug/build/serde_core/894b4f864ae5c3a2/other.rs",
    ] {
        let path = put(&world.target, name, "mine");
        assert!(world.keeps().is_some(), "{name}");
        fs::remove_file(path).unwrap();
    }
    assert_eq!(world.keeps(), None);
    // Written by hand after the build script ended.
    let run =
        "debug/build/serde_core/894b4f864ae5c3a2/fingerprint/run-build-script-build-script-build";
    let marker = File::options()
        .write(true)
        .open(world.target.join(run))
        .unwrap();
    let ended = marker.metadata().unwrap().modified().unwrap();
    marker
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(9))
        .unwrap();
    assert!(world.keeps().unwrap().contains("private.rs"));
    marker.set_modified(ended + Duration::from_secs(1)).unwrap();
    drop(marker);
    assert_eq!(world.keeps(), None);
    put(&world.target, "CACHEDIR.TAG", "Signature: somebody else's");
    assert_eq!(world.keeps().unwrap(), "unverified Cargo build");
    put(&world.target, "CACHEDIR.TAG", CARGO_TAG);
    fs::remove_file(world.tree.join("native/Cargo.toml")).unwrap();
    assert_eq!(world.keeps().unwrap(), "unverified Cargo build");
}

#[test]
fn a_recent_write_a_running_cargo_or_a_cancelled_pass_keeps_the_build() {
    let world = world();
    assert!(world.keeps_before(0).is_err(), "recent");
    let cargo = File::open(world.target.join("debug/.cargo-lock")).unwrap();
    cargo.try_lock().unwrap();
    assert!(world.keeps_before(u64::MAX).is_err(), "locked");
    cargo.unlock().unwrap();
    drop(cargo);
    assert_eq!(world.keeps(), None);
    let at = (world.tree.as_path(), TARGET);
    let (scope, _gone) = Scope::watched();
    scope.cancel();
    assert!(at::keeps(at, None, None, None, &scope).is_err());
    assert!(at::in_use(at, false, &scope).unwrap());
}

#[test]
fn an_open_file_in_the_build_is_seen_and_our_own_cargo_lock_is_not() {
    let world = world();
    let at = (world.tree.as_path(), TARGET);
    let used = |locked| at::in_use(at, locked, &Scope::detached()).unwrap();
    assert!(!used(false));
    // `alone` sees any open file on Windows and a locked one here.
    let open = |name: &str| {
        let file = File::open(world.target.join(name)).unwrap();
        file.try_lock().unwrap();
        file
    };
    let lock = open("debug/.cargo-lock");
    assert!(used(false));
    assert!(!used(true));
    let file = open("debug/deps/app.d");
    assert!(used(true));
    drop((lock, file));
}

#[test]
fn a_build_moves_out_and_back_and_never_over_or_instead_of_another() {
    let world = world();
    let inside = (world.tree.as_path(), TARGET);
    let beside = (world.root.as_path(), AWAY);
    let id = at::id(inside).unwrap();
    assert!(
        !id.text().contains('-'),
        "`confirmed` splits at the first dash"
    );
    // A name that is taken stays what it is.
    let taken = put(&world.root, "taken/mine", "mine");
    assert!(at::rename(inside, (&world.root, "taken"), id).is_err());
    assert_eq!(fs::read(&taken).unwrap(), b"mine");
    at::rename(inside, beside, id).unwrap();
    assert!(!world.target.exists());
    assert!(at::id(beside).unwrap() == id);
    // A build that began meanwhile keeps its new folder, and the old one its other name.
    build(&world.target);
    assert!(at::put_back(beside, inside, id).is_err());
    assert!(world.root.join(AWAY).join("CACHEDIR.TAG").exists());
    fs::remove_dir_all(&world.target).unwrap();
    at::put_back(beside, inside, id).unwrap();
    assert_eq!(world.keeps(), None);
    // Another folder under the judged name is not the judged one.
    fs::rename(&world.target, world.root.join("first")).unwrap();
    build(&world.target);
    assert!(at::rename(inside, beside, id).is_err());
    assert!(at::remove(inside, id, &Scope::detached()).is_err());
    assert_eq!(world.keeps(), None);
}

#[test]
fn a_folder_swapped_in_right_before_the_move_goes_back_untouched() {
    let world = world();
    let inside = (world.tree.as_path(), TARGET);
    let beside = (world.root.as_path(), AWAY);
    let id = at::id(inside).unwrap();
    let (target, first) = (world.target.clone(), world.root.join("first"));
    crate::disk::facts::tests::at_stage("moving", &world.tree, move || {
        fs::rename(&target, first).unwrap();
        put(&target, "mine.txt", "mine");
    });
    assert!(at::rename(inside, beside, id).is_err());
    assert_eq!(fs::read(world.target.join("mine.txt")).unwrap(), b"mine");
    assert!(world.root.join("first/CACHEDIR.TAG").exists());
    assert!(!world.root.join(AWAY).exists());
}

#[test]
fn a_deletion_takes_the_very_folder_with_its_read_only_files() {
    let world = world();
    let inside = (world.tree.as_path(), TARGET);
    let id = at::id(inside).unwrap();
    let file = put(&world.target, "debug/read-only", "x");
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    at::remove(inside, id, &Scope::detached()).unwrap();
    assert!(!world.target.exists());
    assert!(world.tree.join("native/Cargo.toml").exists());
    at::remove(inside, id, &Scope::detached()).expect("another pass finished it");
}

#[cfg(unix)]
fn link(to: &Path, at: &Path) {
    std::os::unix::fs::symlink(to, at).unwrap();
}

/// A junction, which needs no right a symlink does.
#[cfg(windows)]
fn link(to: &Path, at: &Path) {
    let plain = |path: &Path| path.to_str().unwrap().replace('/', "\\");
    let made = std::process::Command::new("cmd")
        .args(["/D", "/C", "mklink", "/J", &plain(at), &plain(to)])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

#[test]
fn a_link_keeps_the_build_and_is_never_followed() {
    let world = world();
    let outside = world.root.join("outside");
    let mine = put(&outside, "mine.txt", "mine");
    let inside = (world.tree.as_path(), TARGET);
    let id = at::id(inside).unwrap();
    let alias = world.target.join("debug/alias");
    // One that stays in the build too: Cargo makes none.
    for to in [&outside, &world.target.join("debug/deps")] {
        link(to, &alias);
        assert!(world.keeps().unwrap().contains("a link"));
        // One that comes after the last look: what is behind it stays.
        if to == &outside {
            assert!(at::remove(inside, id, &Scope::detached()).is_err());
            assert!(alias.symlink_metadata().is_ok());
            assert_eq!(fs::read(&mine).unwrap(), b"mine");
        }
        #[cfg(unix)]
        fs::remove_file(&alias).unwrap();
        #[cfg(windows)]
        fs::remove_dir(&alias).unwrap();
        if world.target.exists() {
            fs::remove_dir_all(&world.target).unwrap();
        }
        build(&world.target);
    }
    // On the way to the build, and in its place.
    fs::rename(world.tree.join("native"), world.root.join("native")).unwrap();
    link(&world.root.join("native"), &world.tree.join("native"));
    assert!(at::id(inside).is_err());
    assert!(at::keeps(inside, None, None, None, &Scope::detached()).is_err());
    let beside = (world.root.as_path(), AWAY);
    assert!(at::rename(inside, beside, id).is_err());
    assert!(at::remove(inside, id, &Scope::detached()).is_err());
    assert!(world.root.join(TARGET).join("CACHEDIR.TAG").exists());
}

/// The whole pass. macOS runs what asks for no Windows handle, with its own steps.
#[cfg(any(windows, target_os = "macos"))]
mod merged {
    use super::*;
    use crate::disk::facts::tests::at_stage;
    #[cfg(windows)]
    use crate::disk::facts::tests::open_as_cwd;
    use crate::disk::facts::{Reclaim, inspect_merged};
    #[cfg(windows)]
    use crate::disk::facts::{inspect_artifacts, judge_worker};
    #[cfg(target_os = "macos")]
    use crate::disk::open_files::{Files, show};
    use crate::git::{repo_at, run::test_support::git, sh};
    #[cfg(windows)]
    use std::process::{Command, Stdio};

    const BRANCH: &str = "momo/agent/worker";

    struct Worker {
        world: World,
        main: PathBuf,
    }

    /// A worker whose commit is in `dev`, with a build beside its tracked manifest.
    fn worker() -> Worker {
        worker_of("worker")
    }

    fn worker_of(name: &str) -> Worker {
        let world = world_of(name);
        fs::remove_dir_all(&world.tree).unwrap();
        let main = world.root.join("main");
        repo_at(&main);
        sh(&main, &["checkout", "-B", "dev"]);
        let tree = world.tree.to_str().unwrap();
        sh(&main, &["worktree", "add", "-qb", BRANCH, tree]);
        put(&world.tree, ".gitignore", "target/\n.env\n");
        put(&world.tree, "native/Cargo.toml", "[workspace]\n");
        sh(&world.tree, &["add", "-A"]);
        sh(&world.tree, &["commit", "-qm", "worker"]);
        put(&world.tree, ".env", "mine");
        build(&world.target);
        Worker { world, main }
    }

    impl Worker {
        fn land(&self) {
            sh(&self.main, &["merge", "--ff-only", BRANCH]);
        }

        /// The steps the desktop takes, and how many folders went.
        async fn sweep(&self) -> Result<usize, String> {
            self.sweep_while(usize::MAX).await
        }

        /// `sweep` where the desktop says yes only the first `allowed` times it is asked.
        async fn sweep_while(&self, allowed: usize) -> Result<usize, String> {
            self.sweep_asking(|asked| asked <= allowed).await
        }

        /// `sweep` where `answer` is the desktop's to the first, second and later question. For one build the first
        /// comes before the move, the second after it and the third right before the deletion.
        async fn sweep_asking(&self, answer: impl Fn(usize) -> bool) -> Result<usize, String> {
            // These cases assume an idle checkout. Unrelated descriptors can
            // disappear during either of the two user-wide macOS listings.
            #[cfg(target_os = "macos")]
            let _listed = show(&self.world.tree, &[Files::Unused]);
            self.run_sweep(answer).await
        }

        async fn run_sweep(&self, answer: impl Fn(usize) -> bool) -> Result<usize, String> {
            let asked = std::cell::Cell::new(0);
            let go = || {
                asked.set(asked.get() + 1);
                answer(asked.get())
            };
            let (git, scope) = (git(), Scope::detached());
            let tip = sh(&self.world.tree, &["rev-parse", "HEAD"]);
            let (main, tree) = (real(&self.main), &self.world.tree);
            let (main, tree) = (main.to_str().unwrap(), tree.to_str().unwrap());
            let judged = inspect_merged(&git, main, tree, BRANCH, &tip, &scope).await;
            let judged = match judged.map_err(|error| error.message)? {
                Reclaim::Ready(judged) => judged,
                Reclaim::Keep(reason) => return Err(reason.to_owned()),
            };
            let aside = judged.set_aside(&go).ok_or("state")?;
            let settled = aside.settle(&git, &scope).await;
            let settled = settled.map_err(|error| error.message)?;
            let confirmed = settled.ok_or("used after the move")?.confirm(&go);
            let freed = confirmed.ok_or("no")?.free(&scope).await;
            Ok(freed.map_err(|error| error.message)?.1)
        }

        async fn stays(&self, why: &str) {
            let swept = self.sweep().await;
            assert!(!matches!(swept, Ok(1..)), "{why}: {swept:?}");
            // That would keep any build, whatever `why` is about.
            assert_ne!(swept, Err("recent_activity".to_owned()), "{why}");
            let app = self.world.target.join("debug/deps/app.d");
            assert_eq!(fs::read(app).unwrap(), b"deps", "{why}");
            self.nothing_beside(why);
        }

        fn nothing_beside(&self, why: &str) {
            let beside = beside(&self.world.root);
            assert!(beside.is_empty(), "{why}: {beside:?}");
        }

        /// The old build stands whole beside the checkout, under the name no pass deletes.
        fn old_one_is_held(&self, why: &str) {
            let beside = beside(&self.world.root);
            assert_eq!(beside.len(), 1, "{why}: {beside:?}");
            let name = beside[0].file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with(".momo-aside-"), "{why}: {name}");
            let app = beside[0].join("debug/deps/app.d");
            assert_eq!(fs::read(app).unwrap(), b"deps", "{why}");
            assert!(beside[0].join("CACHEDIR.TAG").exists(), "{why}");
        }

        fn new_one_stays(&self, why: &str) {
            let app = self.world.target.join("debug/deps/app.d");
            assert_eq!(fs::read(app).unwrap(), b"new", "{why}");
            assert!(self.world.target.join("CACHEDIR.TAG").exists(), "{why}");
        }
    }

    /// The folders this pass moved out of a checkout below `root`.
    fn beside(root: &Path) -> Vec<PathBuf> {
        let entries = fs::read_dir(root).unwrap().map(|entry| entry.unwrap());
        entries
            .filter(|entry| entry.file_name().to_str().unwrap().starts_with(".momo-"))
            .map(|entry| entry.path())
            .collect()
    }

    /// A build that began after the old one moved out.
    fn build_anew(target: &Path) {
        assert!(!target.exists(), "the old one had moved");
        build(target);
        put(target, "debug/deps/app.d", "new");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn both_builds_stay_when_the_second_listing_cannot_rule_out_a_reader() {
        for (after_move, reads) in [(Files::Partial, 4), (Files::Failed, 2), (Files::Reader, 2)] {
            let worker = worker();
            worker.land();
            let listed = show(&worker.world.tree, &[Files::Unused, after_move]);
            let target = worker.world.target.clone();
            at_stage("moved", &worker.world.tree, move || build_anew(&target));
            assert_eq!(
                worker.run_sweep(|_| true).await,
                Err("used after the move".to_owned())
            );
            assert_eq!(listed.reads(), reads);
            worker.new_one_stays("second listing");
            worker.old_one_is_held("second listing");
        }
    }

    #[tokio::test]
    async fn a_new_build_under_the_old_name_stays_whatever_becomes_of_the_old_one() {
        // Nobody uses the checkout: the judged folder goes, and only that one.
        let first = worker();
        first.land();
        let target = first.world.target.clone();
        at_stage("moved", &first.world.tree, move || build_anew(&target));
        assert_eq!(first.sweep().await, Ok(1));
        first.new_one_stays("built after the move");
        first.nothing_beside("built after the move");

        // It comes with the last word.
        let last = worker();
        last.land();
        let swept = last.sweep_asking(|asked| {
            if asked == 3 {
                build_anew(&last.world.target);
            }
            true
        });
        assert_eq!(swept.await, Ok(1));
        last.new_one_stays("built at the last word");
        last.nothing_beside("built at the last word");

        // The pass is called off by then: the old one has no way back, and neither is lost.
        let off = worker();
        off.land();
        let target = off.world.target.clone();
        at_stage("moved", &off.world.tree, move || build_anew(&target));
        assert_eq!(off.sweep_while(2).await, Err("no".to_owned()));
        off.new_one_stays("called off");
        off.old_one_is_held("called off");
        // A later pass takes the new one, idle by now, and never the held one.
        assert_eq!(off.sweep().await, Ok(1));
        assert!(!off.world.target.exists());
        off.old_one_is_held("a later pass");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_loses_neither_build_when_somebody_builds_anew_after_the_move() {
        let worker = worker();
        worker.land();
        let cwd = std::sync::Arc::new(std::sync::Mutex::new(None));
        at_stage("moved", &worker.world.tree, {
            let (cwd, tree) = (cwd.clone(), worker.world.tree.clone());
            let target = worker.world.target.clone();
            move || {
                build_anew(&target);
                *cwd.lock().unwrap() = Some(open_as_cwd(&tree).unwrap());
            }
        });
        let swept = worker.sweep().await;
        assert_eq!(swept, Err("used after the move".to_owned()));
        worker.new_one_stays("in use");
        worker.old_one_is_held("in use");
        // Its user goes on: nothing goes in a later pass either.
        let swept = worker.sweep().await;
        assert!(!matches!(swept, Ok(1..)), "{swept:?}");
        worker.new_one_stays("still in use");
        worker.old_one_is_held("still in use");
        cwd.lock().unwrap().take().expect("somebody came");
    }

    /// Somebody reads a file of the build under its other name, after the move and at the last word.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_never_deletes_a_moved_build_with_an_open_file() {
        use std::io::Read;
        let open = |root: &Path| {
            let away = beside(root).pop().expect("the build had moved");
            File::open(away.join("debug/deps/app.d")).unwrap()
        };
        for at in ["after the move", "the last word"] {
            let worker = worker();
            worker.land();
            let reader = std::sync::Arc::new(std::sync::Mutex::new(None));
            let swept = if at == "after the move" {
                at_stage("moved", &worker.world.tree, {
                    let (reader, root) = (reader.clone(), worker.world.root.clone());
                    move || *reader.lock().unwrap() = Some(open(&root))
                });
                worker.sweep().await
            } else {
                let come = |asked| {
                    if asked == 3 {
                        *reader.lock().unwrap() = Some(open(&worker.world.root));
                    }
                    true
                };
                worker.sweep_asking(come).await
            };
            assert!(!matches!(swept, Ok(1..)), "{at}: {swept:?}");
            // Windows moves no folder with an open file, so it cannot go back either.
            worker.old_one_is_held(at);
            let mut reader = reader.lock().unwrap().take().expect("somebody came");
            let mut text = String::new();
            reader.read_to_string(&mut text).unwrap();
            assert_eq!(text, "deps", "{at}");
            drop(reader);
            let later = worker.sweep().await;
            assert!(!matches!(later, Ok(1..)), "{at}: {later:?}");
            worker.old_one_is_held(at);
        }
    }

    #[tokio::test]
    async fn windows_takes_a_merged_workers_idle_build_and_nothing_else() {
        let worker = worker();
        worker.stays("not merged").await;
        worker.land();
        sh(
            &worker.main,
            &["worktree", "lock", worker.world.tree.to_str().unwrap()],
        );
        worker.stays("locked by git").await;
        sh(
            &worker.main,
            &["worktree", "unlock", worker.world.tree.to_str().unwrap()],
        );
        assert_eq!(worker.sweep().await, Ok(1));
        assert!(!worker.world.target.exists());
        assert_eq!(fs::read(worker.world.tree.join(".env")).unwrap(), b"mine");
        assert!(worker.world.tree.join("native/Cargo.toml").exists());
        worker.nothing_beside("done");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_keeps_a_build_somebody_uses() {
        use std::os::windows::fs::OpenOptionsExt;
        let worker = worker();
        worker.land();
        let target = &worker.world.target;
        for share in [0, 1, 7] {
            let app = target.join("debug/deps/app.d");
            let reader = File::options()
                .read(true)
                .share_mode(share)
                .open(app)
                .unwrap();
            let swept = worker.sweep().await;
            assert!(!matches!(swept, Ok(1..)), "share {share}: {swept:?}");
            drop(reader);
            assert!(target.join("debug/deps/app.d").exists(), "share {share}");
            worker.nothing_beside("a reader");
        }
        for folder in ["native/target/debug", "native", ""] {
            let cwd = open_as_cwd(&worker.world.tree.join(folder)).unwrap();
            worker.stays(folder).await;
            drop(cwd);
        }
        let cargo = File::open(target.join("debug/.cargo-lock")).unwrap();
        cargo.try_lock().unwrap();
        worker.stays("cargo runs").await;
        drop(cargo);
        let system = std::env::var("SystemRoot").unwrap();
        let program = target.join("debug/app.exe");
        fs::copy(Path::new(&system).join("System32/cmd.exe"), &program).unwrap();
        // It waits for a line until its input closes.
        let mut running = Command::new(&program)
            .args(["/D", "/Q", "/K"])
            .current_dir(&worker.world.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        worker.stays("a program of the build runs").await;
        assert!(running.try_wait().unwrap().is_none(), "it ran all along");
        running.kill().unwrap();
        running.wait().unwrap();
        assert_eq!(worker.sweep().await, Ok(1));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_keeps_a_build_with_links_tracked_or_personal_files() {
        let worker = worker();
        worker.land();
        let World {
            root, tree, target, ..
        } = &worker.world;
        let mine = put(&root.join("outside"), "mine.txt", "mine");
        let alias = target.join("debug/alias");
        link(mine.parent().unwrap(), &alias);
        worker.stays("a junction in the build").await;
        fs::remove_dir(&alias).unwrap();
        for name in ["debug/.env", "debug/local.db", "notes.txt", "debug/main.rs"] {
            let path = put(target, name, "mine");
            worker.stays(name).await;
            fs::remove_file(path).unwrap();
        }
        sh(tree, &["add", "-f", "native/target/debug/deps/app.d"]);
        worker.stays("tracked").await;
        sh(
            tree,
            &["rm", "-q", "--cached", "native/target/debug/deps/app.d"],
        );
        // The build itself behind a junction.
        fs::rename(target, root.join("moved")).unwrap();
        link(&root.join("moved"), target);
        worker.stays("a junction in its place").await;
        assert_eq!(fs::read(mine).unwrap(), b"mine");
        assert!(root.join("moved/CACHEDIR.TAG").exists());
    }

    /// Between the last look and the move, and between the look at the folder and the move itself.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_leaves_a_build_somebody_comes_to_right_before_the_move() {
        let worker = worker();
        worker.land();
        let (tree, target) = (&worker.world.tree, &worker.world.target);
        for stage in ["judged", "moving"] {
            for folder in [false, true] {
                let held = std::sync::Arc::new(std::sync::Mutex::new(None));
                at_stage(stage, tree, {
                    let (held, target) = (held.clone(), target.clone());
                    move || {
                        let file = if folder {
                            open_as_cwd(&target.join("debug"))
                        } else {
                            File::open(target.join("debug/deps/app.d"))
                        };
                        *held.lock().unwrap() = Some(file.unwrap());
                    }
                });
                worker.stays(stage).await;
                held.lock().unwrap().take().expect("somebody came");
            }
        }
        // The desktop's own last word, before the move and before the deletion.
        for allowed in [0, 1, 2] {
            assert!(worker.sweep_while(allowed).await.is_err(), "{allowed}");
            assert!(target.join("debug/deps/app.d").exists(), "{allowed}");
            worker.nothing_beside("called off");
        }
        assert_eq!(worker.sweep().await, Ok(1));
    }

    #[tokio::test]
    async fn windows_records_each_build_it_deletes() {
        use crate::relock::Relock;
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let profile = tempfile::tempdir().unwrap();
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let rows = log.clone();
        crate::disk::open_desktop(profile.path(), false, true, move |row| {
            rows.relock().push(row)
        })
        .unwrap();
        // Tests beside this one report here too.
        let worker = worker_of("recorded");
        let removed = || -> Vec<_> {
            let rows = log.relock();
            let mine = rows.iter().filter(|row| {
                row["message"] == "removed" && row["details"]["worker"] == "recorded"
            });
            mine.map(|row| row["details"].clone()).collect()
        };
        worker.stays("not merged").await;
        assert!(removed().is_empty());
        worker.land();
        assert_eq!(worker.sweep().await, Ok(1));
        let rows = removed();
        crate::disk::close_desktop().await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["step"], "worker-builds");
        assert_eq!(rows[0]["folder"], TARGET);
        assert!(rows[0]["sizeBytes"].as_u64().unwrap() > 0);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_puts_a_build_back_when_somebody_comes_after_the_move() {
        let worker = worker();
        worker.land();
        let (tree, target) = (worker.world.tree.clone(), worker.world.target.clone());
        // Somebody starts to work in the checkout.
        let cwd = std::sync::Arc::new(std::sync::Mutex::new(None));
        at_stage("moved", &tree, {
            let (cwd, tree, target) = (cwd.clone(), tree.clone(), target.clone());
            move || {
                assert!(!target.exists());
                *cwd.lock().unwrap() = Some(open_as_cwd(&tree).unwrap());
            }
        });
        worker.stays("a process came").await;
        cwd.lock().unwrap().take().expect("the build had moved");
        // The file is tracked by then: git asks by the old name.
        at_stage("moved", &tree, {
            let tree = tree.clone();
            move || {
                let id = sh(&tree, &["hash-object", "-w", "native/Cargo.toml"]);
                let row = format!("100644,{id},native/target/debug/deps/app.d");
                sh(&tree, &["update-index", "--add", "--cacheinfo", &row]);
            }
        });
        worker.stays("tracked after the move").await;
        let row = "native/target/debug/deps/app.d";
        sh(&tree, &["rm", "-qf", "--cached", row]);
        // A link comes into it: the second look sees it.
        at_stage("moved", &tree, {
            let root = worker.world.root.clone();
            move || {
                let mut names = fs::read_dir(&root).unwrap().flatten().map(|e| e.path());
                let away = names.find(|path| path.to_str().unwrap().contains(".momo-aside-"));
                link(&root.join("main"), &away.unwrap().join("debug/alias"));
            }
        });
        worker.stays("a link after the move").await;
        fs::remove_dir(target.join("debug/alias")).unwrap();
        assert_eq!(worker.sweep().await, Ok(1));
        assert!(worker.world.root.join("main/.git").exists());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_finishes_a_decided_deletion_and_no_other_folder() {
        let worker = worker();
        worker.land();
        let (root, target) = (&worker.world.root, &worker.world.target);
        let id = at::id((&worker.world.tree, TARGET)).unwrap();
        let decided = root.join(format!(".momo-freed-{}-worker", id.text()));
        fs::rename(target, &decided).unwrap();
        // The same name for another folder, and one that was only moved out.
        let other = put(root, ".momo-freed-1.2.3.4.5-worker/mine.txt", "mine");
        let held = put(root, ".momo-aside-token-worker/mine.txt", "mine");
        let reader = File::open(decided.join("debug/deps/app.d")).unwrap();
        assert_eq!(worker.sweep().await, Ok(0));
        assert!(decided.exists(), "somebody reads it");
        drop(reader);
        assert_eq!(worker.sweep().await, Ok(0));
        assert!(!decided.exists());
        assert!(other.exists() && held.exists());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_never_opens_the_way_to_a_whole_checkout_or_an_idle_build() {
        let worker = worker();
        worker.land();
        fs::remove_file(worker.world.tree.join(".env")).unwrap();
        let (git, scope) = (git(), Scope::detached());
        let main = real(&worker.main);
        let (main, tree) = (main.to_str().unwrap(), worker.world.tree.to_str().unwrap());
        let whole = judge_worker(&git, main, tree, u64::MAX).await.unwrap();
        assert!(whole.is_none());
        let idle = inspect_artifacts(&git, main, tree, u64::MAX, &scope).await;
        assert!(matches!(idle.unwrap(), Reclaim::Keep("unsupported_build")));
        assert!(worker.world.target.exists());
    }
}
