//! Only the bot's integration checkout is eligible here. Its sources,
//! Git directory, sibling projects and bot folder have no deletion path.

use super::{BuildKind, BuildSweep, Git, R, Reclaim, Scope, Sweep, checkout, disk, read};
use crate::pool::windows_lifecycle;
use std::path::Path;

pub(super) async fn sweep(
    users: &mut BuildSweep<'_>,
    git: &Git,
    scope: &Scope,
    cutoff: u64,
    total: &mut Sweep,
) -> R<()> {
    for path in users.control.integration_folders() {
        crate::disk::tree::live(scope)?;
        if !users.current() {
            match BuildSweep::read(users.ctx).await {
                Ok(fresh) => *users = fresh,
                Err(error) => {
                    total.fail_at("integration-users", &path, None, &error);
                    continue;
                }
            }
        }
        let result = match inspect(users, git, &path, cutoff, scope).await {
            Ok(Reclaim::Ready(aside)) => aside.free_report(scope).await,
            Ok(Reclaim::Keep(reason)) => {
                total.keep(reason);
                continue;
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(result) => total.merge(result),
            Err(error) => {
                crate::disk::tree::live(scope)?;
                total.fail_at("integration-build", &path, None, &error);
            }
        }
    }
    Ok(())
}

async fn inspect(
    users: &BuildSweep<'_>,
    git: &Git,
    path: &Path,
    cutoff: u64,
    scope: &Scope,
) -> R<Reclaim<crate::disk::Confirmed>> {
    let Some(_ownership) = users.control.hold_integration(path) else {
        return Ok(Reclaim::Keep("integration_owner"));
    };
    let Ok(identity) = disk::directory_identity(path) else {
        return Ok(Reclaim::Keep("integration_identity"));
    };
    let Some(dir) = path.to_str() else {
        return Ok(Reclaim::Keep("integration_path"));
    };
    let real = || {
        disk::directory_identity(path).is_ok_and(|id| id == identity)
            && path
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|meta| !disk::linked(&meta) && (meta.is_dir() || meta.is_file()))
    };
    if !real() || read::repo_root(git, dir).await?.as_deref() != Some(dir) {
        return Ok(Reclaim::Keep("integration_repository"));
    }
    let primary = read::primary_root(git, dir).await?;
    let _lock = checkout::lock(&primary).await;
    users
        .idle_artifacts(
            git,
            &primary,
            dir,
            BuildKind::Integration(cutoff),
            scope,
            &|turns| {
                turns.is_empty()
                    && real()
                    && !windows_lifecycle::pending_exit_in(users.ctx.out.id(), dir)
            },
        )
        .await
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::super::{BuildKind, BuildSweep, Reclaim, Scope, tests::own_control};
    use crate::git::{repo_at, run::test_support::git, sh};
    use crate::pool::desktop_resume::test_desktop_without_omp;
    use std::{fs, path::Path};

    fn checkout(dir: &Path) {
        repo_at(dir);
        fs::write(dir.join(".gitignore"), "target/\n").unwrap();
        fs::create_dir_all(dir.join("native/momo")).unwrap();
        fs::write(dir.join("native/momo/Cargo.toml"), "[workspace]\n").unwrap();
        sh(dir, &["add", "-A"]);
        sh(dir, &["commit", "-qm", "integrate here"]);
        for name in ["native/momo/target", "personal/target"] {
            let target = dir.join(name);
            fs::create_dir_all(target.join("debug")).unwrap();
            fs::write(target.join("debug/obj.o"), "compiled").unwrap();
            fs::write(target.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n# For information about cache directory tags see https://bford.info/cachedir/\n").unwrap();
        }
    }

    #[tokio::test]
    async fn bot_integration_reclaims_a_dormant_cargo_build_not_the_primary_or_another_target() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("integration");
        checkout(&dir);
        let (git, scope) = (git(), Scope::detached());
        let (_owner, ctx) = test_desktop_without_omp();
        let control = own_control(&ctx, None);
        let users = BuildSweep::holding(&ctx, control.clone(), |control| control.build_users())
            .await
            .unwrap();
        let repo = dir.to_str().unwrap();
        let run = async || {
            let outcome = users
                .idle_artifacts(
                    &git,
                    repo,
                    repo,
                    BuildKind::Integration(u64::MAX),
                    &scope,
                    &|_| true,
                )
                .await?;
            Ok::<_, crate::server::Fault>(match outcome {
                Reclaim::Keep(_) => 0,
                Reclaim::Ready(aside) => aside.free(&scope).await?.1,
            })
        };
        let target = dir.join("native/momo/target");
        for marker in [
            ".git/index.lock",
            ".git/MERGE_HEAD",
            "native/momo/target/private.db",
            "native/momo/target/.env",
            "native/momo/target/notes.rs",
            "native/momo/target/debug/handwritten.rs",
        ] {
            let path = dir.join(marker);
            fs::write(&path, "busy").unwrap();
            assert_eq!(run().await.unwrap_or(0), 0, "{marker}");
            assert!(target.exists() && path.exists());
            fs::remove_file(&path).unwrap();
        }
        let reader = fs::File::open(target.join("debug/obj.o")).unwrap();
        assert_eq!(run().await.unwrap_or(0), 0);
        assert!(target.exists());
        drop(reader);
        assert_eq!(run().await.unwrap(), 1);
        assert!(!target.exists());
        assert!(dir.join("personal/target/debug/obj.o").exists());
        assert!(dir.join(".git").is_dir() && dir.join("native/momo/Cargo.toml").exists());
        control.host.port().close();
    }
}
