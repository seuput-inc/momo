//! Real local stub recipes: a script whose "VM" is a file `<res>/<instance>.vm` holding its state, so every step is
//! checked against what really exists on disk as well as against the ledger's count of owned VMs.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::ipc::{Request, refuse_remote};
use super::*;
use crate::ipc::Caller;

const WAIT: Duration = Duration::from_secs(60);

#[cfg(windows)]
const STUB: &str = r#"@echo off
setlocal
set "MODE=%~1"
set "DIR=%~2"
set "VM=%~3"
set "FILE=%DIR%\%VM%.vm"
if "%MODE%"=="create" goto create
if "%MODE%"=="create-slow" goto createslow
if "%MODE%"=="create-fail" goto createfail
if "%MODE%"=="create-badhandle" goto createbad
if "%MODE%"=="destroy" goto destroy
if "%MODE%"=="destroy-fail" goto destroyfail
if "%MODE%"=="stop" goto stop
if "%MODE%"=="resume" goto resume
if "%MODE%"=="status" goto status
exit /b 9
:create
>"%FILE%" echo running
echo momo-vm-handle: h-%VM%
exit /b 0
:createslow
>"%FILE%" echo partial
ping -n 60 127.0.0.1 >nul
>"%FILE%" echo running
echo momo-vm-handle: h-%VM%
exit /b 0
:createfail
>"%FILE%" echo partial
echo provisioning broke 1>&2
exit /b 3
:createbad
>"%FILE%" echo running
echo momo-vm-handle: ../evil
exit /b 0
:destroy
if exist "%FILE%" del /f /q "%FILE%"
exit /b 0
:destroyfail
echo cannot destroy 1>&2
exit /b 4
:stop
>"%FILE%" echo stopped
exit /b 0
:resume
>"%FILE%" echo running
exit /b 0
:status
if not exist "%FILE%" goto missing
set /p STATE=<"%FILE%"
echo momo-vm-status: %STATE%
exit /b 0
:missing
echo momo-vm-status: missing
exit /b 0
"#;

#[cfg(unix)]
const STUB: &str = r#"#!/bin/sh
MODE="$1"; DIR="$2"; VM="$3"; FILE="$DIR/$VM.vm"
case "$MODE" in
create) echo running > "$FILE"; echo "momo-vm-handle: h-$VM" ;;
create-slow) echo partial > "$FILE"; sleep 60; echo running > "$FILE"; echo "momo-vm-handle: h-$VM" ;;
create-fail) echo partial > "$FILE"; echo "provisioning broke" >&2; exit 3 ;;
create-badhandle) echo running > "$FILE"; echo "momo-vm-handle: ../evil" ;;
destroy) rm -f "$FILE" ;;
destroy-fail) echo "cannot destroy" >&2; exit 4 ;;
stop) echo stopped > "$FILE" ;;
resume) echo running > "$FILE" ;;
status) if [ -f "$FILE" ]; then echo "momo-vm-status: $(cat "$FILE")"; else echo "momo-vm-status: missing"; fi ;;
*) exit 9 ;;
esac
"#;

struct World {
    _root: tempfile::TempDir,
    user: PathBuf,
    res: PathBuf,
    stub: PathBuf,
    told: Arc<Mutex<Vec<VmsState>>>,
}

impl World {
    fn new() -> World {
        let root = tempfile::tempdir().unwrap();
        let user = root.path().join("user");
        let res = root.path().join("res");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&res).unwrap();
        #[cfg(windows)]
        let stub = root.path().join("stub.cmd");
        #[cfg(unix)]
        let stub = root.path().join("stub.sh");
        // cmd finds a label in a script only with CRLF line ends.
        #[cfg(windows)]
        std::fs::write(&stub, STUB.replace('\n', "\r\n")).unwrap();
        #[cfg(unix)]
        std::fs::write(&stub, STUB).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        World {
            _root: root,
            user,
            res,
            stub,
            told: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn open(&self) -> Arc<Vms> {
        let told = Arc::clone(&self.told);
        Vms::open(
            Vms::dir_of(&self.user),
            Box::new(move |state: &VmsState| told.lock().unwrap().push(state.clone())),
        )
        .unwrap()
    }

    fn cmd(&self, mode: &str) -> ArgvInput {
        ArgvInput::Argv(vec![
            self.stub.to_string_lossy().into_owned(),
            mode.to_owned(),
            self.res.to_string_lossy().into_owned(),
            "{instance}".to_owned(),
        ])
    }

    fn recipe(&self, create: &str, destroy: &str, timeout: u64) -> RecipeInput {
        RecipeInput {
            id: None,
            name: "Stub VM".to_owned(),
            create: self.cmd(create),
            destroy: self.cmd(destroy),
            status: Some(self.cmd("status")),
            stop: Some(self.cmd("stop")),
            resume: Some(self.cmd("resume")),
            timeout_secs: Some(timeout),
            max_instances: Some(2),
        }
    }

    /// The VMs that really exist: the stub's files.
    fn files(&self) -> Vec<String> {
        let mut files: Vec<String> = std::fs::read_dir(&self.res)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        files
    }

    fn vm_state(&self, id: &str) -> Option<String> {
        std::fs::read_to_string(self.res.join(format!("{id}.vm")))
            .ok()
            .map(|text| text.trim().to_owned())
    }

    /// Waits for a file the stub writes (the create is underway).
    fn wait_file(&self, id: &str) {
        let deadline = Instant::now() + WAIT;
        while self.vm_state(id).is_none() {
            assert!(Instant::now() < deadline, "the stub never wrote {id}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn instance<'a>(state: &'a VmsState, id: &str) -> Option<&'a Instance> {
    state.instances.iter().find(|instance| instance.id == id)
}

fn settled(vms: &Vms, id: &str) -> Instance {
    assert!(
        vms.wait_until(WAIT, |state| instance(state, id)
            .is_none_or(|i| i.op.is_none())),
        "{id} never settled: {:?}",
        vms.state()
    );
    instance(&vms.state(), id).cloned().expect("still listed")
}

fn gone(vms: &Vms, id: &str) {
    assert!(
        vms.wait_until(WAIT, |state| instance(state, id).is_none()),
        "{id} was not removed: {:?}",
        vms.state()
    );
}

fn code(fault: &Fault) -> &str {
    &fault.code
}

// ── Pure rules ───────────────────────────────────────────────────────────────────────────────────────────────────

#[test]
fn a_typed_command_splits_into_argv_without_any_shell() {
    assert_eq!(
        split_argv(r#"limactl  start --name "{instance}" 'a b' C:\tools\vm.exe"#).unwrap(),
        [
            "limactl",
            "start",
            "--name",
            "{instance}",
            "a b",
            r"C:\tools\vm.exe"
        ]
    );
    assert_eq!(
        split_argv(r#"echo "say \"hi\"" """#).unwrap(),
        ["echo", r#"say "hi""#, ""]
    );
    // Shell syntax stays literal words: nothing is expanded, piped or redirected.
    assert_eq!(
        split_argv("rm $(HOME) ; echo > out | x").unwrap(),
        ["rm", "$(HOME)", ";", "echo", ">", "out", "|", "x"]
    );
    assert_eq!(
        code(&split_argv("a \"open").unwrap_err()),
        "vm_recipe_invalid"
    );
}

#[test]
fn ids_and_handles_admit_no_traversal_options_or_shell_words() {
    for good in ["multipass", "dev-vm-2", "0a"] {
        assert!(valid_recipe_id(good), "{good}");
    }
    for bad in [
        "",
        "../x",
        "a/b",
        r"a\b",
        "Dev",
        "-x",
        "con",
        "a b",
        &"a".repeat(41),
    ] {
        assert!(!valid_recipe_id(bad), "{bad}");
    }
    assert!(valid_instance_id("vm-0123456789abcdef"));
    for bad in [
        "vm-0123",
        "vm-0123456789ABCDEF",
        "../vm-0123456789abcdef",
        "vm-0123456789abcdeg",
    ] {
        assert!(!valid_instance_id(bad), "{bad}");
    }
    for good in ["h-vm-1", "i-0abc.def:1", "x_y"] {
        assert!(valid_handle(good), "{good}");
    }
    for bad in [
        "",
        "../evil",
        "a/b",
        r"a\b",
        "-rf",
        "a b",
        "$(x)",
        "a;b",
        "a..b",
        ".hidden",
        &"h".repeat(129),
    ] {
        assert!(!valid_handle(bad), "{bad}");
    }
    assert_eq!(
        fill(
            &[
                "x".into(),
                "--vm={instance}".into(),
                "{handle}".into(),
                "{recipe}".into()
            ],
            "vm-0123456789abcdef",
            "h-1",
            "dev"
        ),
        ["x", "--vm=vm-0123456789abcdef", "h-1", "dev"]
    );
}

#[test]
fn a_recipe_needs_create_destroy_and_paired_stop_resume() {
    let world = World::new();
    let vms = world.open();
    let mut input = world.recipe("create", "destroy", 5);
    input.create = ArgvInput::Line("   ".into());
    assert_eq!(
        code(&vms.save_recipe(&input).unwrap_err()),
        "vm_recipe_invalid"
    );
    let mut input = world.recipe("create", "destroy", 5);
    input.resume = None;
    assert_eq!(
        code(&vms.save_recipe(&input).unwrap_err()),
        "vm_recipe_invalid"
    );
    let mut input = world.recipe("create", "destroy", 5);
    input.timeout_secs = Some(MAX_TIMEOUT_SECS + 1);
    assert_eq!(
        code(&vms.save_recipe(&input).unwrap_err()),
        "vm_recipe_invalid"
    );
    let mut input = world.recipe("create", "destroy", 5);
    input.id = Some("../escape".into());
    assert_eq!(code(&vms.save_recipe(&input).unwrap_err()), "vm_id_invalid");
    assert!(vms.state().recipes.is_empty());
}

// ── Lifecycle ────────────────────────────────────────────────────────────────────────────────────────────────────

#[test]
fn create_stop_resume_destroy_keeps_one_instance_and_leaves_nothing() {
    let world = World::new();
    let vms = world.open();
    let (state, recipe) = vms
        .save_recipe(&world.recipe("create", "destroy", 30))
        .unwrap();
    assert_eq!(recipe, "stub-vm");
    assert!(
        state.recipes[0].trusted,
        "a recipe the person saved is approved as saved"
    );
    assert_eq!(state.owned, 0);

    let (state, id) = vms.create(&recipe).unwrap();
    // Recorded (owned, counted) before its command could finish.
    let creating = instance(&state, &id).unwrap();
    assert_eq!(creating.status, Status::Creating);
    assert_eq!(creating.op, Some(Op::Create));
    assert!(creating.owned);
    assert_eq!(state.owned, 1);
    let on_disk: InstancesFile =
        serde_json::from_slice(&std::fs::read(Vms::dir_of(&world.user).join(INSTANCES)).unwrap())
            .unwrap();
    assert_eq!(
        on_disk.instances[0].id, id,
        "the ledger is written before the command runs"
    );

    let running = settled(&vms, &id);
    assert_eq!(running.status, Status::Running);
    assert_eq!(running.handle.as_deref(), Some(format!("h-{id}").as_str()));
    assert_eq!(vms.state().owned, 1);
    assert_eq!(world.vm_state(&id).as_deref(), Some("running"));
    assert_eq!(world.files().len(), 1);

    vms.stop(&id).unwrap();
    let stopped = settled(&vms, &id);
    assert_eq!(stopped.status, Status::Stopped);
    assert_eq!(world.vm_state(&id).as_deref(), Some("stopped"));
    assert_eq!(vms.state().owned, 1, "a stopped VM is still owned");

    vms.resume(&id).unwrap();
    let resumed = settled(&vms, &id);
    assert_eq!(resumed.status, Status::Running);
    assert_eq!(resumed.handle, running.handle, "the same VM came back");
    assert_eq!(world.vm_state(&id).as_deref(), Some("running"));
    assert!(resumed.generation > running.generation);

    vms.refresh(&id).unwrap();
    assert_eq!(settled(&vms, &id).status, Status::Running);

    assert_eq!(
        code(&vms.destroy(&id, None).unwrap_err()),
        "vm_confirm_required"
    );
    vms.destroy(&id, Some(&id)).unwrap();
    gone(&vms, &id);
    assert_eq!(vms.state().owned, 0);
    assert!(
        world.files().is_empty(),
        "destroy really destroyed: {:?}",
        world.files()
    );
    // Nothing archived beside the ledger.
    let mut kept: Vec<String> = std::fs::read_dir(Vms::dir_of(&world.user))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    kept.sort();
    assert_eq!(kept, [INSTANCES, RECIPES, WORK]);
}

#[test]
fn interrupting_a_create_ends_it_and_cleans_up_what_it_provisioned() {
    let world = World::new();
    let vms = world.open();
    let (_, recipe) = vms
        .save_recipe(&world.recipe("create-slow", "destroy", 120))
        .unwrap();
    let (_, id) = vms.create(&recipe).unwrap();
    world.wait_file(&id);
    assert_eq!(world.vm_state(&id).as_deref(), Some("partial"));
    assert_eq!(vms.state().owned, 1);

    let state = vms.cancel(&id).unwrap();
    let cancelling = instance(&state, &id).unwrap();
    assert_eq!(cancelling.status, Status::Destroying);
    assert_eq!(cancelling.op, Some(Op::Destroy));
    assert!(cancelling.owned, "counted until the cleanup succeeded");
    gone(&vms, &id);
    assert_eq!(vms.state().owned, 0);
    assert!(
        world.files().is_empty(),
        "partial VM leaked: {:?}",
        world.files()
    );
    assert_eq!(code(&vms.cancel(&id).unwrap_err()), "vm_not_found");

    // The cut-off create never finishes later: its tree ended before the cleanup ran.
    let (_, next) = vms.create(&recipe).unwrap();
    world.wait_file(&next);
    vms.destroy(&next, Some(&next)).unwrap();
    gone(&vms, &next);
    assert!(world.files().is_empty());
    assert_eq!(vms.state().owned, 0);
}

#[test]
fn a_failed_create_is_cleaned_up_and_shown_until_dismissed() {
    let world = World::new();
    let vms = world.open();
    let (_, recipe) = vms
        .save_recipe(&world.recipe("create-fail", "destroy", 30))
        .unwrap();
    let (_, id) = vms.create(&recipe).unwrap();
    let failed = settled(&vms, &id);
    assert_eq!(failed.status, Status::Failed);
    assert!(!failed.owned);
    let error = failed.error.unwrap();
    assert!(
        error.contains("create exited with 3") && error.contains("provisioning broke"),
        "{error}"
    );
    assert!(world.files().is_empty(), "partial VM leaked");
    assert_eq!(vms.state().owned, 0);
    assert_eq!(code(&vms.resume(&id).unwrap_err()), "vm_state");
    vms.dismiss(&id).unwrap();
    assert!(vms.state().instances.is_empty());
}

#[test]
fn a_create_past_its_timeout_is_ended_and_cleaned_up() {
    let world = World::new();
    let vms = world.open();
    let (_, recipe) = vms
        .save_recipe(&world.recipe("create-slow", "destroy", 1))
        .unwrap();
    let (_, id) = vms.create(&recipe).unwrap();
    let failed = settled(&vms, &id);
    assert_eq!(failed.status, Status::Failed);
    assert!(failed.error.unwrap().contains("timed out after 1 s"));
    assert!(!failed.owned);
    assert!(world.files().is_empty());
}

#[test]
fn a_handle_that_could_escape_is_refused_and_the_vm_cleaned_up() {
    let world = World::new();
    let vms = world.open();
    let (_, recipe) = vms
        .save_recipe(&world.recipe("create-badhandle", "destroy", 30))
        .unwrap();
    let (_, id) = vms.create(&recipe).unwrap();
    let failed = settled(&vms, &id);
    assert_eq!(failed.status, Status::Failed);
    assert_eq!(
        failed.error.as_deref(),
        Some("create reported an invalid handle")
    );
    assert_eq!(failed.handle, None);
    assert!(world.files().is_empty());
}

#[test]
fn a_failed_destroy_keeps_the_vm_counted_until_it_succeeds() {
    let world = World::new();
    let vms = world.open();
    let (_, recipe) = vms
        .save_recipe(&world.recipe("create", "destroy-fail", 30))
        .unwrap();
    let (_, id) = vms.create(&recipe).unwrap();
    settled(&vms, &id);
    vms.destroy(&id, Some(&id)).unwrap();
    let failed = settled(&vms, &id);
    assert_eq!(failed.status, Status::Failed);
    assert!(failed.owned, "a VM whose destroy failed still exists");
    let error = failed.error.unwrap();
    assert!(error.contains("destroy exited with 4"), "{error}");
    assert_eq!(vms.state().owned, 1);
    assert_eq!(world.files().len(), 1);
    assert_eq!(
        code(&vms.delete_recipe(&recipe).unwrap_err()),
        "vm_recipe_in_use"
    );

    let mut fixed = world.recipe("create", "destroy", 30);
    fixed.id = Some(recipe.clone());
    vms.save_recipe(&fixed).unwrap();
    vms.destroy(&id, Some(&id)).unwrap();
    gone(&vms, &id);
    assert_eq!(vms.state().owned, 0);
    assert!(world.files().is_empty());
    vms.delete_recipe(&recipe).unwrap();
    assert!(vms.state().recipes.is_empty());
}

#[test]
fn owned_vms_are_counted_against_the_recipe_limit() {
    let world = World::new();
    let vms = world.open();
    let mut input = world.recipe("create", "destroy", 30);
    input.max_instances = Some(1);
    let (_, recipe) = vms.save_recipe(&input).unwrap();
    let (_, first) = vms.create(&recipe).unwrap();
    assert_eq!(code(&vms.create(&recipe).unwrap_err()), "vm_limit");
    settled(&vms, &first);
    assert_eq!(code(&vms.create(&recipe).unwrap_err()), "vm_limit");
    assert_eq!(vms.state().recipes[0].owned, 1);
    vms.destroy(&first, Some(&first)).unwrap();
    gone(&vms, &first);
    let (_, second) = vms.create(&recipe).unwrap();
    settled(&vms, &second);
    vms.destroy(&second, Some(&second)).unwrap();
    gone(&vms, &second);
    assert!(world.files().is_empty());
}

// ── Generation fence ─────────────────────────────────────────────────────────────────────────────────────────────

#[test]
fn a_late_create_answer_after_cancel_is_fenced_and_its_vm_destroyed() {
    let world = World::new();
    let vms = world.open();
    let (_, recipe) = vms
        .save_recipe(&world.recipe("create-slow", "destroy", 120))
        .unwrap();
    let (_, id) = vms.create(&recipe).unwrap();
    world.wait_file(&id);
    vms.cancel(&id).unwrap();
    gone(&vms, &id);
    assert!(world.files().is_empty());
    // `gone` sees the ledger; the cancel's destroy tells its state just after releasing it. Clearing before that told
    // state lands puts it ahead of the orphan's (CI run 48432968876: "an orphan record" missing from the first).
    let deadline = Instant::now() + WAIT;
    while !world
        .told
        .lock()
        .unwrap()
        .last()
        .is_some_and(|state| instance(state, &id).is_none())
    {
        assert!(
            Instant::now() < deadline,
            "the destroy's state was never told"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // The create that was cancelled answers after all, having made its VM.
    std::fs::write(world.res.join(format!("{id}.vm")), "running").unwrap();
    let late = Ticket {
        id: id.clone(),
        vm: id.clone(),
        recipe: recipe.clone(),
        generation: 1,
        op: Op::Create,
        timeout: Duration::from_secs(120),
    };
    world.told.lock().unwrap().clear();
    vms.complete(
        &late,
        &run::Outcome::Exited {
            code: Some(0),
            stdout: format!("momo-vm-handle: h-{id}\n"),
            stderr: String::new(),
        },
    );
    // It never became the cancelled instance again; an orphan record counted it until its destroy ran.
    let told = world.told.lock().unwrap().clone();
    let first = told.first().expect("the orphan was told");
    let orphan = first
        .instances
        .iter()
        .find(|i| i.orphan)
        .expect("an orphan record");
    assert_ne!(orphan.id, id);
    assert_eq!(orphan.vm, id);
    assert!(orphan.owned);
    assert_eq!(orphan.status, Status::Destroying);
    assert_eq!(first.owned, 1);
    assert!(instance(first, &id).is_none());
    gone(&vms, &orphan.id);
    assert_eq!(vms.state().owned, 0);
    assert!(
        world.files().is_empty(),
        "the late VM leaked: {:?}",
        world.files()
    );
}

#[test]
fn a_late_answer_under_an_old_generation_changes_nothing() {
    let world = World::new();
    let vms = world.open();
    let (_, recipe) = vms
        .save_recipe(&world.recipe("create", "destroy", 30))
        .unwrap();
    let (_, id) = vms.create(&recipe).unwrap();
    vms.stop(&settled(&vms, &id).id).unwrap();
    let stopped = settled(&vms, &id);
    assert_eq!(stopped.status, Status::Stopped);
    let before = vms.state();
    // A resume answering from an attempt that was superseded, and a failed create from the first attempt.
    for (generation, op, outcome) in [
        (
            stopped.generation - 1,
            Op::Resume,
            run::Outcome::Exited {
                code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            },
        ),
        (1, Op::Create, run::Outcome::TimedOut),
        (stopped.generation, Op::Resume, run::Outcome::Cancelled),
    ] {
        vms.complete(
            &Ticket {
                id: id.clone(),
                vm: id.clone(),
                recipe: recipe.clone(),
                generation,
                op,
                timeout: Duration::from_secs(30),
            },
            &outcome,
        );
        assert_eq!(
            vms.state(),
            before,
            "{op:?} under generation {generation} was not fenced"
        );
    }
    vms.destroy(&id, Some(&id)).unwrap();
    gone(&vms, &id);
    // An answer for a VM already destroyed is refused too.
    vms.complete(
        &Ticket {
            id: id.clone(),
            vm: id.clone(),
            recipe,
            generation: stopped.generation + 1,
            op: Op::Resume,
            timeout: Duration::from_secs(30),
        },
        &run::Outcome::Exited {
            code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        },
    );
    assert!(vms.state().instances.is_empty());
    assert!(world.files().is_empty());
}

#[test]
fn destroy_supersedes_a_resume_in_flight() {
    let world = World::new();
    let vms = world.open();
    let mut input = world.recipe("create", "destroy", 120);
    // A resume that hangs (the slow create's mode stands in for it).
    input.resume = Some(world.cmd("create-slow"));
    let (_, recipe) = vms.save_recipe(&input).unwrap();
    let (_, id) = vms.create(&recipe).unwrap();
    settled(&vms, &id);
    vms.stop(&id).unwrap();
    settled(&vms, &id);
    vms.resume(&id).unwrap();
    assert_eq!(code(&vms.stop(&id).unwrap_err()), "vm_busy");
    let deadline = Instant::now() + WAIT;
    while world.vm_state(&id).as_deref() != Some("partial") {
        assert!(Instant::now() < deadline, "the resume never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    vms.destroy(&id, Some(&id)).unwrap();
    gone(&vms, &id);
    assert!(world.files().is_empty());
    assert_eq!(vms.state().owned, 0);
}

// ── Restart ──────────────────────────────────────────────────────────────────────────────────────────────────────

#[test]
fn a_running_vm_is_the_same_instance_after_a_restart() {
    let world = World::new();
    let (recipe, id, handle) = {
        let vms = world.open();
        let (_, recipe) = vms
            .save_recipe(&world.recipe("create", "destroy", 30))
            .unwrap();
        let (_, id) = vms.create(&recipe).unwrap();
        let running = settled(&vms, &id);
        vms.stop(&id).unwrap();
        settled(&vms, &id);
        (recipe, id, running.handle)
    };
    let vms = world.open();
    let state = vms.state();
    let restored = instance(&state, &id).unwrap();
    assert_eq!(restored.status, Status::Stopped);
    assert_eq!(restored.handle, handle);
    assert_eq!(state.owned, 1);
    assert!(state.recipes[0].trusted);
    vms.resume(&id).unwrap();
    assert_eq!(settled(&vms, &id).status, Status::Running);
    vms.destroy(&id, Some(&id)).unwrap();
    gone(&vms, &id);
    assert!(world.files().is_empty());
    vms.delete_recipe(&recipe).unwrap();
}

/// Writes a ledger as a previous run of the core left it.
fn leave_ledger(world: &World, recipe: &str, instances: Vec<Instance>) {
    let vms = world.open();
    let mut input = world.recipe("create", "destroy", 30);
    input.id = Some(recipe.to_owned());
    vms.save_recipe(&input).unwrap();
    drop(vms);
    let file = Vms::dir_of(&world.user).join(INSTANCES);
    std::fs::write(
        file,
        serde_json::to_vec(&InstancesFile {
            version: VERSION,
            instances,
        })
        .unwrap(),
    )
    .unwrap();
}

fn left(id: &str, recipe: &str, status: Status, op: Option<Op>) -> Instance {
    Instance {
        id: id.to_owned(),
        vm: id.to_owned(),
        recipe: recipe.to_owned(),
        status,
        op,
        generation: 3,
        owned: true,
        handle: None,
        error: None,
        keep_failed: false,
        orphan: false,
        process: None,
        created_at: 1,
        updated_at: 1,
    }
}

#[test]
fn a_restart_cleans_up_an_interrupted_create_and_rechecks_an_interrupted_resume() {
    let world = World::new();
    let creating = "vm-00000000000000c1";
    let resuming = "vm-00000000000000c2";
    let destroying = "vm-00000000000000c3";
    leave_ledger(
        &world,
        "dev",
        vec![
            left(creating, "dev", Status::Creating, Some(Op::Create)),
            left(resuming, "dev", Status::Stopped, Some(Op::Resume)),
            left(destroying, "dev", Status::Destroying, Some(Op::Destroy)),
        ],
    );
    std::fs::write(world.res.join(format!("{creating}.vm")), "partial").unwrap();
    std::fs::write(world.res.join(format!("{resuming}.vm")), "running").unwrap();
    std::fs::write(world.res.join(format!("{destroying}.vm")), "running").unwrap();

    let vms = world.open();
    let failed = settled(&vms, creating);
    assert_eq!(failed.status, Status::Failed);
    assert!(!failed.owned);
    assert!(failed.generation > 3, "the old attempt is fenced off");
    assert!(failed.error.unwrap().contains("interrupted while creating"));
    let rechecked = settled(&vms, resuming);
    assert_eq!(
        rechecked.status,
        Status::Running,
        "status said what became of it"
    );
    assert!(rechecked.owned);
    gone(&vms, destroying);
    assert_eq!(world.files(), [format!("{resuming}.vm")]);
    assert_eq!(vms.state().owned, 1);
    vms.destroy(resuming, Some(resuming)).unwrap();
    gone(&vms, resuming);
    assert!(world.files().is_empty());
}

#[test]
fn a_restart_never_runs_a_recipe_that_lost_its_approval() {
    let world = World::new();
    let creating = "vm-00000000000000d1";
    leave_ledger(
        &world,
        "dev",
        vec![left(creating, "dev", Status::Creating, Some(Op::Create))],
    );
    // The recipe file was changed behind the app's back: its approval no longer matches.
    let file = Vms::dir_of(&world.user).join(RECIPES);
    let mut recipes: RecipesFile = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    recipes.recipes[0].commands.destroy = vec!["something-else".into()];
    std::fs::write(&file, serde_json::to_vec(&recipes).unwrap()).unwrap();
    std::fs::write(world.res.join(format!("{creating}.vm")), "partial").unwrap();

    let vms = world.open();
    let state = vms.state();
    let blocked = instance(&state, creating).unwrap();
    assert_eq!(blocked.status, Status::Failed);
    assert_eq!(blocked.op, None);
    assert!(blocked.owned, "still counted: nothing cleaned it up");
    assert_eq!(state.owned, 1);
    assert!(
        blocked
            .error
            .as_deref()
            .unwrap()
            .contains("vm_recipe_untrusted")
    );
    assert_eq!(world.files().len(), 1, "nothing ran");
    assert_eq!(
        code(&vms.destroy(creating, Some(creating)).unwrap_err()),
        "vm_recipe_untrusted"
    );
}

#[test]
fn an_unreadable_ledger_is_refused_not_replaced() {
    let world = World::new();
    let dir = Vms::dir_of(&world.user);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(INSTANCES), "{ not json").unwrap();
    let Err(fault) = Vms::open(dir.clone(), Box::new(|_| {})) else {
        panic!("an unreadable ledger was opened");
    };
    assert_eq!(code(&fault), "vm_unreadable");
    assert_eq!(
        std::fs::read_to_string(dir.join(INSTANCES)).unwrap(),
        "{ not json"
    );
}

#[test]
fn a_linked_vm_folder_is_refused() {
    let world = World::new();
    let elsewhere = world.res.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let dir = Vms::dir_of(&world.user);
    #[cfg(windows)]
    crate::sys::junction(&elsewhere, &dir).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
    let Err(fault) = Vms::open(dir, Box::new(|_| {})) else {
        panic!("a linked folder was opened");
    };
    assert_eq!(code(&fault), "vm_path_invalid");
}

// ── Trust and confinement ────────────────────────────────────────────────────────────────────────────────────────

fn write_repo(project: &Path, world: &World, create_mode: &str) {
    let argv = |mode: &str| {
        json!([
            world.stub.to_string_lossy(),
            mode,
            world.res.to_string_lossy(),
            "{instance}"
        ])
    };
    std::fs::create_dir_all(project.join(".momo")).unwrap();
    std::fs::write(
        project.join(REPO_FILE),
        json!({ "recipes": [{
            "id": "repo-vm",
            "name": "Project VM",
            "create": argv(create_mode),
            "destroy": argv("destroy"),
        }] })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn a_project_recipe_never_runs_until_its_shown_commands_are_approved() {
    let world = World::new();
    let project = world.res.join("project");
    write_repo(&project, &world, "create");
    let vms = world.open();
    let (state, ids) = vms.import_repo(&project.to_string_lossy()).unwrap();
    assert_eq!(ids, ["repo-vm"]);
    let view = &state.recipes[0];
    assert_eq!(view.recipe.source, Source::Repo);
    assert!(!view.trusted);
    assert_eq!(
        code(&vms.create("repo-vm").unwrap_err()),
        "vm_recipe_untrusted"
    );
    assert!(vms.state().instances.is_empty());
    assert!(
        world.files().iter().all(|file| file == "project"),
        "nothing ran"
    );

    assert_eq!(
        code(&vms.approve("repo-vm", "0").unwrap_err()),
        "vm_recipe_changed"
    );
    let shown = view.fingerprint.clone();
    // The file changes between showing and approving: the old fingerprint approves nothing.
    write_repo(&project, &world, "create-fail");
    vms.import_repo(&project.to_string_lossy()).unwrap();
    assert_eq!(
        code(&vms.approve("repo-vm", &shown).unwrap_err()),
        "vm_recipe_changed"
    );

    let shown = vms.state().recipes[0].fingerprint.clone();
    write_repo(&project, &world, "create");
    vms.import_repo(&project.to_string_lossy()).unwrap();
    let shown_now = vms.state().recipes[0].fingerprint.clone();
    assert_ne!(shown, shown_now);
    let state = vms.approve("repo-vm", &shown_now).unwrap();
    assert!(state.recipes[0].trusted);
    let (_, id) = vms.create("repo-vm").unwrap();
    assert_eq!(settled(&vms, &id).status, Status::Running);

    // A changed file takes the approval away; the running VM is still counted and waits for a new approval.
    write_repo(&project, &world, "create-slow");
    let (state, _) = vms.import_repo(&project.to_string_lossy()).unwrap();
    assert!(!state.recipes[0].trusted);
    assert_eq!(state.owned, 1);
    assert_eq!(
        code(&vms.destroy(&id, Some(&id)).unwrap_err()),
        "vm_recipe_untrusted"
    );
    let fingerprint = state.recipes[0].fingerprint.clone();
    vms.approve("repo-vm", &fingerprint).unwrap();
    vms.destroy(&id, Some(&id)).unwrap();
    gone(&vms, &id);
    assert_eq!(vms.state().owned, 0);

    // A recipe the person saved under the same id is never replaced by a project's.
    let other = world.res.join("other");
    write_repo(&other, &world, "create");
    assert_eq!(
        code(&vms.import_repo(&other.to_string_lossy()).unwrap_err()),
        "vm_recipe_conflict"
    );
    let mut mine = world.recipe("create", "destroy", 5);
    mine.id = Some("repo-vm".into());
    assert_eq!(
        code(&vms.save_recipe(&mine).unwrap_err()),
        "vm_recipe_conflict"
    );
}

#[test]
fn requests_with_invalid_ids_or_paths_are_refused() {
    let world = World::new();
    let vms = world.open();
    for id in [
        "../../etc/passwd",
        "vm-../../x",
        "",
        "vm-0123456789abcdef/..",
    ] {
        assert_eq!(code(&vms.stop(id).unwrap_err()), "vm_id_invalid", "{id}");
        assert_eq!(
            code(&vms.destroy(id, Some(id)).unwrap_err()),
            "vm_id_invalid",
            "{id}"
        );
    }
    assert_eq!(
        code(&vms.resume("vm-0123456789abcdef").unwrap_err()),
        "vm_not_found"
    );
    assert_eq!(
        code(&vms.create("nope").unwrap_err()),
        "vm_recipe_not_found"
    );
    assert_eq!(
        code(&vms.import_repo("relative/project").unwrap_err()),
        "vm_path_invalid"
    );
    assert_eq!(
        code(&vms.import_repo(&world.res.to_string_lossy()).unwrap_err()),
        "vm_repo_missing"
    );
}

#[test]
fn only_this_computers_own_windows_may_run_recipes() {
    let caller = |conn: Option<&str>, device: Option<&str>, native: Option<bool>| Caller {
        key: "w1".into(),
        window: Some(1),
        conn_id: conn.map(str::to_owned),
        device_id: device.map(str::to_owned),
        schedule_reservation_id: None,
        native_window: native,
    };
    assert!(refuse_remote(&caller(None, None, None)).is_ok());
    for refused in [
        caller(Some("c1"), None, None),
        caller(None, Some("phone"), None),
        caller(Some("c1"), Some("phone"), None),
        caller(None, None, Some(false)),
    ] {
        assert_eq!(
            code(&refuse_remote(&refused).unwrap_err()),
            "vm_remote_refused"
        );
    }
    // Paired callers are refused before the request is read: an unknown action never reaches the runner.
    let request: Request =
        serde_json::from_value(json!({ "action": "destroy", "id": "vm-0123456789abcdef" }))
            .unwrap();
    assert!(matches!(request, Request::Destroy { confirm: None, .. }));
    assert!(
        serde_json::from_value::<Request>(json!({ "action": "shell", "line": "rm -rf /" }))
            .is_err()
    );
}

#[test]
fn the_page_request_runs_through_the_same_rules() {
    let world = World::new();
    let vms = world.open();
    let answer = super::ipc::run(
        &vms,
        serde_json::from_value(json!({
            "action": "saveRecipe",
            "recipe": {
                "name": "Typed",
                "create": format!("\"{}\" create \"{}\" {{instance}}", world.stub.display(), world.res.display()),
                "destroy": format!("\"{}\" destroy \"{}\" {{instance}}", world.stub.display(), world.res.display()),
                "status": "",
            }
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(answer["id"], "typed");
    assert_eq!(answer["state"]["recipes"][0]["trusted"], true);
    assert_eq!(
        answer["state"]["recipes"][0]["commands"]["create"][1],
        "create"
    );
    assert!(
        answer["state"]["recipes"][0]["commands"]
            .get("status")
            .is_none()
    );
    let answer = super::ipc::run(
        &vms,
        serde_json::from_value(json!({ "action": "create", "recipe": "typed" })).unwrap(),
    )
    .unwrap();
    let id = answer["id"].as_str().unwrap().to_owned();
    assert_eq!(settled(&vms, &id).status, Status::Running);
    let answer = super::ipc::run(
        &vms,
        serde_json::from_value(json!({ "action": "destroy", "id": id, "confirm": id })).unwrap(),
    )
    .unwrap();
    assert_eq!(answer["state"]["instances"][0]["status"], "destroying");
    gone(&vms, &id);
    assert!(world.files().is_empty());
}

#[test]
fn nothing_runs_or_is_cancelled_unless_the_ledger_saying_so_is_saved() {
    let world = World::new();
    let vms = world.open();
    let (_, recipe) = vms
        .save_recipe(&world.recipe("create-slow", "destroy", 120))
        .unwrap();
    let ledger = Vms::dir_of(&world.user).join(INSTANCES);
    let block = |on: bool| {
        if on {
            let _ = std::fs::remove_file(&ledger);
            std::fs::create_dir_all(&ledger).unwrap();
        } else {
            std::fs::remove_dir_all(&ledger).unwrap();
        }
    };

    // Write-ahead: a create whose record cannot be saved starts nothing.
    block(true);
    assert!(vms.create(&recipe).is_err());
    assert!(vms.state().instances.is_empty());
    assert_eq!(vms.state().owned, 0);
    block(false);

    let (_, id) = vms.create(&recipe).unwrap();
    world.wait_file(&id);
    // A cancel whose record cannot be saved leaves the create running and owned, untouched.
    block(true);
    assert!(vms.cancel(&id).is_err());
    let state = vms.state();
    let still = instance(&state, &id).unwrap();
    assert_eq!(still.op, Some(Op::Create));
    assert_eq!(still.generation, 1);
    assert_eq!(state.owned, 1);
    block(false);
    vms.cancel(&id).unwrap();
    gone(&vms, &id);
    assert!(world.files().is_empty());
    assert_eq!(vms.state().owned, 0);
}
