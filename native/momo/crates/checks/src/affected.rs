//! `momo check affected [BASE] [--run] [--dependents] [--json]`: the tests a change reaches, in any project.
//!
//! The change is the work tree (commits, staged, unstaged and untracked files) against where it left BASE. Each
//! changed file goes to the nearest project that holds it, and that project's own tool picks the tests:
//!
//! - Rust: `cargo test -p <crate>` for the crates holding a changed file, per workspace (`cargo metadata --no-deps`
//!   says which). `--dependents` adds the workspace crates that depend on them; without it they are only named.
//! - JavaScript and TypeScript: `vitest related --run <files>` or `jest --findRelatedTests <files>`, whichever the
//!   nearest `package.json` that has one depends on, started by the package manager its lockfile names.
//! - Python: `pytest` on the changed test files, the ones named after a changed module and the ones importing it.
//! - Go: `go test` on the packages holding a changed file.
//!
//! A project whose `package.json` has a script for this (`OWN_SCRIPTS`) is left to it: it knows its hubs, where
//! `related` would run most of the suite. What reaches a whole project (a lockfile, a manifest, a runner's config) is named with the full command and not
//! picked, and a changed file no rule covers is listed. A pick follows names and imports, so it is a quick pass and
//! never the verdict: `check.rs` still reuses results only by a check's inputs, whatever was picked here.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::Serialize;
use serde_json::Value;

use crate::cli::{EXIT_FAILED, EXIT_USAGE, refuse};
use crate::inputs::{git, root_of};
use crate::sys::child_command;

/// Files one command names at most: Windows takes 32,767 characters, and a change this wide is for the full suite.
const MAX_FILES: usize = 200;
const REACHES_ALL: &str = "can reach the whole project";
const OWN_PICK: &str = "left to the project's own pick";
/// Unmatched files the text lists; `--json` has them all.
const LISTED: usize = 10;

/// One command to run, in the folder `cwd` (relative to the checkout, `.` for its root).
#[derive(Serialize, Debug, PartialEq)]
struct Pick {
    runner: &'static str,
    cwd: String,
    argv: Vec<String>,
}

/// Changed files nothing was picked for, why, and the command that covers them.
#[derive(Serialize, Debug, PartialEq)]
struct Wide {
    files: Vec<String>,
    reason: &'static str,
    cwd: String,
    argv: Vec<String>,
}

#[derive(Serialize, Debug, Default)]
struct Plan {
    /// The commit the change is measured from.
    base: String,
    changed: usize,
    picks: Vec<Pick>,
    wide: Vec<Wide>,
    /// Crates that depend on a picked one and are not picked themselves.
    dependents: Vec<String>,
    /// Changed files no rule covers.
    unmatched: Vec<String>,
    notes: Vec<String>,
}

fn lines(bytes: &[u8], separator: char) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .split(separator)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

fn git_line(root: &Path, args: &[&str]) -> Option<String> {
    git(root, args).and_then(|out| lines(&out, '\n').into_iter().next())
}

/// Where HEAD left `base`. Without one: the closest of the usual integration branches, local or on origin (the fewest
/// commits since), never the branch checked out itself; HEAD when there is none.
fn merge_base(root: &Path, base: Option<&str>) -> Result<String, String> {
    let fork = |reference: &str| {
        let commit = format!("{reference}^{{commit}}");
        git_line(root, &["rev-parse", "--verify", "--quiet", &commit])
            .and_then(|_| git_line(root, &["merge-base", reference, "HEAD"]))
    };
    if let Some(base) = base {
        // A value git would read as an option names no commit.
        return (!base.starts_with('-'))
            .then(|| fork(base))
            .flatten()
            .ok_or_else(|| format!("no common commit of HEAD and {base}"));
    }
    let current = git_line(root, &["symbolic-ref", "--quiet", "--short", "HEAD"]);
    let mut references = vec!["origin/HEAD".to_owned()];
    for branch in ["main", "master", "dev", "develop"] {
        references.push(format!("origin/{branch}"));
        if current.as_deref() != Some(branch) {
            references.push(branch.to_owned());
        }
    }
    references
        .iter()
        .filter_map(|reference| fork(reference))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|commit| {
            let ahead = git_line(root, &["rev-list", "--count", &format!("{commit}..HEAD")])?;
            Some((ahead.parse::<u64>().ok()?, commit))
        })
        .min()
        .map(|(_, commit)| commit)
        .or_else(|| git_line(root, &["rev-parse", "HEAD"]))
        .ok_or_else(|| "not a git checkout with a commit".to_owned())
}

/// Every file that differs from `base`, a deleted one included, relative to the checkout.
fn changed_files(root: &Path, base: &str) -> Result<BTreeSet<String>, String> {
    let read = |args: &[&str]| {
        git(root, args)
            .map(|out| lines(&out, '\0'))
            .ok_or_else(|| format!("git {} failed", args[0]))
    };
    let mut files: BTreeSet<String> =
        read(&["diff", "--name-only", "--no-renames", "-z", base, "--"])?
            .into_iter()
            .collect();
    files.extend(read(&["ls-files", "--others", "--exclude-standard", "-z"])?);
    Ok(files)
}

fn name_of(file: &str) -> &str {
    file.rsplit('/').next().unwrap_or(file)
}

fn parent_of(file: &str) -> &str {
    file.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn extension(file: &str) -> &str {
    name_of(file).rsplit_once('.').map_or("", |(_, ext)| ext)
}

/// `file`'s folder and each one above it up to the checkout's root (`""`).
fn folders_above(file: &str) -> impl Iterator<Item = &str> {
    let mut next = Some(parent_of(file));
    std::iter::from_fn(move || {
        let folder = next?;
        next = (!folder.is_empty()).then(|| parent_of(folder));
        Some(folder)
    })
}

fn joined(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// `file` as seen from `folder`, never read as an option.
fn within(folder: &str, file: &str) -> String {
    let relative = file
        .strip_prefix(folder)
        .map_or(file, |rest| rest.trim_start_matches('/'));
    if relative.starts_with('-') {
        format!("./{relative}")
    } else {
        relative.to_owned()
    }
}

fn shown(folder: &str) -> String {
    if folder.is_empty() { "." } else { folder }.to_owned()
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

/// The first folder at or above `file` that holds one of `names`.
fn holder<'f>(root: &Path, file: &'f str, names: &[&str]) -> Option<&'f str> {
    folders_above(file).find(|folder| {
        names
            .iter()
            .any(|name| root.join(joined(folder, name)).is_file())
    })
}

#[derive(Debug, Clone)]
struct Crate {
    name: String,
    /// Relative to the checkout.
    dir: String,
    /// Folders of the workspace crates it depends on, dev- and build-dependencies included.
    needs: BTreeSet<String>,
}

struct Workspace {
    /// Relative to the checkout.
    root: String,
    crates: Vec<Crate>,
}

/// `path` relative to the checkout with `/`, when it is in it.
fn relative_to(root: &Path, path: &str) -> Option<String> {
    let path = PathBuf::from(path);
    let real = fs::canonicalize(&path).unwrap_or(path);
    let relative = real.strip_prefix(root).ok()?;
    Some(relative.to_string_lossy().replace('\\', "/"))
}

/// The workspace the crate at `dir` belongs to, as cargo reads it (no network, no lock, nothing written).
fn workspace_of(root: &Path, dir: &str) -> Option<Workspace> {
    let out = child_command("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
        ])
        .current_dir(root.join(dir))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    let read: Value = serde_json::from_slice(&out.stdout).ok()?;
    let crates = read["packages"]
        .as_array()?
        .iter()
        .filter_map(|package| {
            let manifest = relative_to(root, package["manifest_path"].as_str()?)?;
            let needs = package["dependencies"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|needed| relative_to(root, needed["path"].as_str()?))
                .collect();
            Some(Crate {
                name: package["name"].as_str()?.to_owned(),
                dir: parent_of(&manifest).to_owned(),
                needs,
            })
        })
        .collect();
    Some(Workspace {
        root: relative_to(root, read["workspace_root"].as_str()?)?,
        crates,
    })
}

/// The crates of `workspace` that reach one of `picked` through their dependencies, `picked` left out.
fn dependents(workspace: &Workspace, picked: &BTreeSet<String>) -> BTreeSet<String> {
    let mut reached = picked.clone();
    loop {
        let more: Vec<String> = workspace
            .crates
            .iter()
            .filter(|krate| !reached.contains(&krate.dir) && !krate.needs.is_disjoint(&reached))
            .map(|krate| krate.dir.clone())
            .collect();
        if more.is_empty() {
            return reached.difference(picked).cloned().collect();
        }
        reached.extend(more);
    }
}

/// Files that change how every crate at or below their folder builds.
fn cargo_wide(file: &str) -> bool {
    matches!(
        name_of(file),
        "Cargo.lock" | "rust-toolchain.toml" | "rust-toolchain"
    ) || file.ends_with(".cargo/config.toml")
}

/// A crate's manifest: `[package]` is what tells it from a workspace's own.
fn is_crate(root: &Path, dir: &str) -> bool {
    fs::read_to_string(root.join(joined(dir, "Cargo.toml")))
        .is_ok_and(|text| text.lines().any(|line| line.trim() == "[package]"))
}

fn rust(root: &Path, left: &mut BTreeSet<String>, with_dependents: bool, plan: &mut Plan) {
    let mut wide: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut held: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for file in left.iter() {
        let Some(dir) = holder(root, file, &["Cargo.toml"]) else {
            continue;
        };
        if cargo_wide(file) || (name_of(file) == "Cargo.toml" && !is_crate(root, dir)) {
            wide.entry(dir.to_owned()).or_default().push(file.clone());
        } else if extension(file) != "md" && is_crate(root, dir) {
            held.entry(dir.to_owned()).or_default().push(file.clone());
        }
    }
    let mut workspaces: Vec<Workspace> = Vec::new();
    let mut picked: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    for (dir, files) in held {
        let holds = |workspace: &Workspace| workspace.crates.iter().any(|krate| krate.dir == dir);
        let at = workspaces.iter().position(holds).or_else(|| {
            let workspace = workspace_of(root, &dir).filter(holds)?;
            workspaces.push(workspace);
            Some(workspaces.len() - 1)
        });
        let Some(at) = at else {
            plan.notes.push(format!(
                "cargo could not read the workspace of {}: its crate is not picked",
                shown(&dir)
            ));
            continue;
        };
        for file in files {
            left.remove(&file);
        }
        picked.entry(at).or_default().insert(dir);
    }
    for (at, mut dirs) in picked {
        let workspace = &workspaces[at];
        let reached = dependents(workspace, &dirs);
        let names = |dirs: &BTreeSet<String>| -> Vec<String> {
            workspace
                .crates
                .iter()
                .filter(|krate| dirs.contains(&krate.dir))
                .map(|krate| krate.name.clone())
                .collect()
        };
        if with_dependents {
            dirs.extend(reached);
        } else {
            plan.dependents.extend(names(&reached));
        }
        let mut argv = cargo_test(root, &workspace.root);
        for name in names(&dirs) {
            argv.extend(["-p".to_owned(), name]);
        }
        plan.picks.push(Pick {
            runner: "cargo",
            cwd: shown(&workspace.root),
            argv,
        });
    }
    for (dir, files) in wide {
        for file in &files {
            left.remove(file);
        }
        let mut argv = cargo_test(root, &dir);
        argv.push("--workspace".to_owned());
        plan.wide.push(Wide {
            files,
            reason: REACHES_ALL,
            cwd: shown(&dir),
            argv,
        });
    }
}

fn cargo_test(root: &Path, workspace: &str) -> Vec<String> {
    let mut argv = words("cargo test");
    if root.join(joined(workspace, "Cargo.lock")).is_file() {
        argv.push("--locked".to_owned());
    }
    argv
}

/// The names projects give a script that tests what changed.
const OWN_SCRIPTS: [&str; 4] = [
    "check:changed",
    "test:changed",
    "check:affected",
    "test:affected",
];

fn js_manifest(root: &Path, dir: &str) -> Option<Value> {
    let text = fs::read_to_string(root.join(joined(dir, "package.json"))).ok()?;
    serde_json::from_str(&text).ok()
}

/// The runner a `package.json` depends on.
fn js_runner(root: &Path, dir: &str) -> Option<&'static str> {
    let manifest = js_manifest(root, dir)?;
    ["vitest", "jest"].into_iter().find(|runner| {
        ["devDependencies", "dependencies"]
            .iter()
            .any(|table| manifest[table].get(runner).is_some())
    })
}

/// How the package manager whose lockfile is nearest starts an installed binary.
fn js_launcher(root: &Path, dir: &str) -> &'static str {
    const LOCKS: [(&str, &str); 5] = [
        ("bun.lock", "bunx"),
        ("bun.lockb", "bunx"),
        ("pnpm-lock.yaml", "pnpm exec"),
        ("yarn.lock", "yarn run"),
        ("package-lock.json", "npx --no-install"),
    ];
    // `folders_above` starts at a file's folder: any name in `dir` will do.
    folders_above(&joined(dir, "package.json"))
        .find_map(|folder| {
            LOCKS
                .iter()
                .find(|(lock, _)| root.join(joined(folder, lock)).is_file())
        })
        .map_or("npx --no-install", |(_, launcher)| launcher)
}

fn js_wide(file: &str) -> bool {
    let name = name_of(file);
    matches!(
        name,
        "package.json"
            | "bun.lock"
            | "bun.lockb"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "package-lock.json"
    ) || [
        "vitest.config.",
        "vitest.workspace.",
        "vite.config.",
        "jest.config.",
    ]
    .iter()
    .any(|config| name.starts_with(config))
        || (name.starts_with("tsconfig") && extension(name) == "json")
}

fn javascript(root: &Path, left: &mut BTreeSet<String>, plan: &mut Plan) {
    const SOURCES: [&str; 10] = [
        "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "vue", "svelte",
    ];
    let mut wide: BTreeMap<(String, &str), Vec<String>> = BTreeMap::new();
    let mut held: BTreeMap<(String, &str), Vec<String>> = BTreeMap::new();
    for file in left.iter() {
        let is_wide = js_wide(file);
        // No runner is given a file that is gone; what imported it changed too, or fails to load in the full suite.
        let source = SOURCES.contains(&extension(file)) && root.join(file).is_file();
        if !is_wide && !source {
            continue;
        }
        let Some(project) =
            folders_above(file).find_map(|dir| Some((dir.to_owned(), js_runner(root, dir)?)))
        else {
            continue;
        };
        let into = if is_wide { &mut wide } else { &mut held };
        into.entry(project).or_default().push(file.clone());
    }
    for (project, files) in &held {
        if files.len() > MAX_FILES {
            wide.entry(project.clone())
                .or_default()
                .extend(files.iter().cloned());
        }
    }
    for ((dir, runner), files) in held {
        if files.len() > MAX_FILES {
            continue;
        }
        let manifest = js_manifest(root, &dir).unwrap_or_default();
        let own = OWN_SCRIPTS
            .iter()
            .find(|name| manifest["scripts"].get(name).is_some());
        if let Some(script) = own {
            for file in &files {
                left.remove(file);
            }
            let manager = js_launcher(root, &dir).split(' ').next().unwrap_or("npm");
            let manager = match manager {
                "bunx" => "bun",
                "npx" => "npm",
                other => other,
            };
            plan.wide.push(Wide {
                files,
                reason: OWN_PICK,
                cwd: shown(&dir),
                argv: words(&format!("{manager} run {script}")),
            });
            continue;
        }
        let mut argv = words(js_launcher(root, &dir));
        argv.push(runner.to_owned());
        argv.extend(words(if runner == "vitest" {
            "related --run --passWithNoTests"
        } else {
            "--passWithNoTests --findRelatedTests"
        }));
        for file in &files {
            left.remove(file);
            argv.push(within(&dir, file));
        }
        plan.picks.push(Pick {
            runner,
            cwd: shown(&dir),
            argv,
        });
    }
    for ((dir, runner), files) in wide {
        for file in &files {
            left.remove(file);
        }
        let mut argv = words(js_launcher(root, &dir));
        argv.push(runner.to_owned());
        if runner == "vitest" {
            argv.push("run".to_owned());
        }
        plan.wide.push(Wide {
            files,
            reason: REACHES_ALL,
            cwd: shown(&dir),
            argv,
        });
    }
}

fn is_python_test(file: &str) -> bool {
    extension(file) == "py"
        && (name_of(file).starts_with("test_") || name_of(file).ends_with("_test.py"))
}

/// Whether a Python line imports a module whose dotted path has the part `module`.
fn imports(line: &str, module: &str) -> bool {
    let line = line.trim_start();
    (line.starts_with("import ") || line.starts_with("from "))
        && line
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|word| word == module)
}

fn python(root: &Path, left: &mut BTreeSet<String>, plan: &mut Plan) {
    const PROJECT: [&str; 5] = [
        "pyproject.toml",
        "pytest.ini",
        "setup.cfg",
        "tox.ini",
        "setup.py",
    ];
    let changed: Vec<String> = left
        .iter()
        .filter(|file| extension(file) == "py")
        .cloned()
        .collect();
    if changed.is_empty() {
        return;
    }
    let tests: Vec<String> = git(
        root,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            "*.py",
        ],
    )
    .map(|out| lines(&out, '\0'))
    .unwrap_or_default()
    .into_iter()
    .filter(|file| is_python_test(file) && root.join(file).is_file())
    .collect();
    let texts: Vec<(&String, String)> = tests
        .iter()
        .map(|test| {
            let text = fs::read(root.join(test)).unwrap_or_default();
            (test, String::from_utf8_lossy(&text).into_owned())
        })
        .collect();
    let mut held: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for file in changed {
        let stem = name_of(&file).trim_end_matches(".py");
        let picked: Vec<String> = if tests.contains(&file) {
            vec![file.clone()]
        } else if stem == "conftest" {
            // Its fixtures reach every test below its folder.
            vec![parent_of(&file).to_owned()]
        } else {
            let module = if stem == "__init__" {
                name_of(parent_of(&file))
            } else {
                stem
            };
            texts
                .iter()
                .filter(|(test, text)| {
                    let named = name_of(test).trim_end_matches(".py");
                    named.strip_prefix("test_") == Some(module)
                        || named.strip_suffix("_test") == Some(module)
                        || text.lines().any(|line| imports(line, module))
                })
                .map(|(test, _)| (*test).clone())
                .collect()
        };
        if picked.is_empty() {
            continue;
        }
        left.remove(&file);
        for test in picked {
            let probe = joined(&test, "x");
            let from = if root.join(&test).is_dir() {
                &probe
            } else {
                &test
            };
            let project = holder(root, from, &PROJECT).unwrap_or("").to_owned();
            held.entry(project).or_default().insert(test);
        }
    }
    for (dir, tests) in held {
        let has = |name: &str| root.join(joined(&dir, name)).is_file();
        let mut argv = words(if has("uv.lock") {
            "uv run pytest"
        } else if has("poetry.lock") {
            "poetry run pytest"
        } else if cfg!(windows) {
            "python -m pytest"
        } else {
            "python3 -m pytest"
        });
        let whole = tests.len() > MAX_FILES || tests.contains(&dir);
        if whole && !tests.contains(&dir) {
            plan.wide.push(Wide {
                files: tests.into_iter().collect(),
                reason: REACHES_ALL,
                cwd: shown(&dir),
                argv,
            });
            continue;
        }
        if !whole {
            // A picked folder already runs the files in it.
            let alone = |test: &&String| !folders_above(test).any(|folder| tests.contains(folder));
            argv.extend(tests.iter().filter(alone).map(|test| within(&dir, test)));
        }
        plan.picks.push(Pick {
            runner: "pytest",
            cwd: shown(&dir),
            argv,
        });
    }
}

fn go(root: &Path, left: &mut BTreeSet<String>, plan: &mut Plan) {
    let mut wide: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut held: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut taken = Vec::new();
    for file in left.iter() {
        let module_file = matches!(name_of(file), "go.mod" | "go.sum");
        if !module_file && extension(file) != "go" {
            continue;
        }
        let Some(module) = holder(root, file, &["go.mod"]) else {
            continue;
        };
        if module_file {
            wide.entry(module.to_owned())
                .or_default()
                .push(file.clone());
        } else {
            // A package whose last file went has nothing to test.
            let folder = parent_of(file);
            let kept = fs::read_dir(root.join(folder)).is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|entry| extension(&entry.file_name().to_string_lossy()) == "go")
            });
            if !kept {
                continue;
            }
            let package = within(module, folder);
            held.entry(module.to_owned())
                .or_default()
                .insert(match package.as_str() {
                    "" => ".".to_owned(),
                    _ => format!("./{}", package.trim_start_matches("./")),
                });
        }
        taken.push(file.clone());
    }
    for file in taken {
        left.remove(&file);
    }
    for (dir, packages) in held {
        let mut argv = words("go test");
        argv.extend(packages);
        plan.picks.push(Pick {
            runner: "go",
            cwd: shown(&dir),
            argv,
        });
        plan.notes.push(
            "go: packages that import the changed ones are not picked (go test ./...)".to_owned(),
        );
    }
    for (dir, files) in wide {
        plan.wide.push(Wide {
            files,
            reason: REACHES_ALL,
            cwd: shown(&dir),
            argv: words("go test ./..."),
        });
    }
}

fn plan(root: &Path, base: Option<&str>, with_dependents: bool) -> Result<Plan, String> {
    // Cargo names real paths.
    let root = &fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let base = merge_base(root, base)?;
    let mut left = changed_files(root, &base)?;
    let mut plan = Plan {
        base,
        changed: left.len(),
        ..Plan::default()
    };
    rust(root, &mut left, with_dependents, &mut plan);
    javascript(root, &mut left, &mut plan);
    python(root, &mut left, &mut plan);
    go(root, &mut left, &mut plan);
    plan.unmatched = left.into_iter().collect();
    Ok(plan)
}

/// One argument as a shell takes it back.
fn quoted(argument: &str) -> String {
    let plain = !argument.is_empty()
        && argument
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./:=@%+,".contains(c));
    if plain {
        argument.to_owned()
    } else if cfg!(windows) {
        format!("\"{argument}\"")
    } else {
        format!("'{}'", argument.replace('\'', r"'\''"))
    }
}

fn command_line(cwd: &str, argv: &[String]) -> String {
    let command = argv
        .iter()
        .map(|argument| quoted(argument))
        .collect::<Vec<_>>()
        .join(" ");
    if cwd == "." {
        command
    } else {
        format!("cd {} && {command}", quoted(cwd))
    }
}

fn text(plan: &Plan) -> String {
    let mut out = format!(
        "{} changed file(s) since {}\n",
        plan.changed,
        plan.base.get(..12).unwrap_or(&plan.base)
    );
    let some = |files: &[String]| {
        let more = files.len().saturating_sub(LISTED);
        let mut line = files[..files.len() - more].join(", ");
        if more > 0 {
            line.push_str(&format!(" and {more} more"));
        }
        line
    };
    if plan.picks.is_empty() {
        out.push_str("No test picked.\n");
    } else {
        out.push_str("Run from the checkout's root:\n");
    }
    for pick in &plan.picks {
        out.push_str(&format!("  {}\n", command_line(&pick.cwd, &pick.argv)));
    }
    for wide in &plan.wide {
        out.push_str(&format!(
            "Not picked: {} {}: {}\n",
            some(&wide.files),
            wide.reason,
            command_line(&wide.cwd, &wide.argv)
        ));
    }
    if !plan.dependents.is_empty() {
        out.push_str(&format!(
            "Not picked: {} depend on these crates (--dependents adds them)\n",
            plan.dependents.join(", ")
        ));
    }
    if !plan.unmatched.is_empty() {
        out.push_str(&format!("No rule for: {}\n", some(&plan.unmatched)));
    }
    for note in &plan.notes {
        out.push_str(&format!("Note: {note}\n"));
    }
    out.push_str("A quick pick by dependencies, imports and names, not a verdict: the project's full check decides.\n");
    out
}

/// Each pick as its own `momo check`, one after the other: the first failure's exit code, 0 when all passed.
fn run(root: &Path, plan: &Plan) -> i32 {
    let mut failed = 0;
    for pick in &plan.picks {
        if let Err(e) = std::env::set_current_dir(root.join(&pick.cwd)) {
            eprintln!("momo check affected: {}: {e}", pick.cwd);
            return EXIT_FAILED;
        }
        let code = crate::check::start(crate::check::Start {
            argv: pick.argv.clone(),
            full: false,
            light: false,
            release: false,
        });
        if failed == 0 {
            failed = code;
        }
    }
    failed
}

pub fn command(base: Option<&str>, run_picks: bool, with_dependents: bool, json: bool) -> i32 {
    if run_picks && json {
        return refuse(
            json,
            EXIT_USAGE,
            "bad_arguments",
            "check affected: --run prints the checks' output, so it takes no --json",
            &[],
        );
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root = root_of(&cwd);
    let plan = match plan(&root, base, with_dependents) {
        Ok(plan) => plan,
        Err(message) => {
            let message = format!("check affected: {message}");
            return refuse(json, EXIT_FAILED, "no_base", &message, &[]);
        }
    };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&plan).expect("a plan of strings")
        );
        return 0;
    }
    print!("{}", text(&plan));
    if run_picks { run(&root, &plan) } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Repo(PathBuf);

    impl Repo {
        fn new(name: &str, files: &[(&str, &str)]) -> Repo {
            let root =
                std::env::temp_dir().join(format!("momo-affected-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let repo = Repo(fs::canonicalize(root).unwrap());
            repo.git(&["init", "-q", "-b", "main"]);
            repo.git(&["config", "user.name", "t"]);
            repo.git(&["config", "user.email", "t@example.com"]);
            repo.git(&["config", "core.autocrlf", "false"]);
            repo.commit(files);
            repo.git(&["checkout", "-qb", "work"]);
            repo
        }

        fn git(&self, args: &[&str]) {
            assert!(super::git(&self.0, args).is_some(), "git {args:?}");
        }

        fn write(&self, files: &[(&str, &str)]) {
            for (file, text) in files {
                let path = self.0.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
        }

        fn commit(&self, files: &[(&str, &str)]) {
            self.write(files);
            self.git(&["add", "-A"]);
            self.git(&["commit", "-qm", "c"]);
        }

        fn plan(&self) -> Plan {
            plan(&self.0, None, false).unwrap()
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn commands(plan: &Plan) -> Vec<String> {
        plan.picks
            .iter()
            .map(|pick| command_line(&pick.cwd, &pick.argv))
            .collect()
    }

    const VITEST: &str = r#"{"devDependencies":{"vitest":"4"}}"#;

    #[test]
    fn the_change_is_the_work_tree_since_the_closest_integration_branch() {
        let repo = Repo::new("base", &[("package.json", VITEST), ("a.ts", "1")]);
        repo.git(&["checkout", "-qb", "dev"]);
        repo.commit(&[("only-on-dev.ts", "1")]);
        repo.git(&["checkout", "-qb", "feature"]);
        repo.commit(&[("committed.ts", "1"), ("gone.ts", "1")]);
        repo.write(&[("a.ts", "2"), ("new [id].ts", "1")]);
        fs::remove_file(repo.0.join("gone.ts")).unwrap();
        let plan = repo.plan();
        // A file made and removed since then is no change.
        assert_eq!(plan.changed, 3);
        let new = quoted("new [id].ts");
        assert_eq!(
            commands(&plan),
            [format!(
                "npx --no-install vitest related --run --passWithNoTests a.ts committed.ts {new}"
            )]
        );
        let from_main = super::plan(&repo.0, Some("main"), false).unwrap();
        assert_eq!(from_main.changed, 4);
        assert!(super::plan(&repo.0, Some("no-such"), false).is_err());
        assert!(super::plan(&repo.0, Some("--output=x"), false).is_err());
    }

    fn krate(name: &str, needs: &str) -> String {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n{needs}"
        )
    }

    #[test]
    fn a_rust_change_picks_its_crates_and_names_the_ones_that_depend_on_them() {
        let repo = Repo::new(
            "rust",
            &[
                (
                    "native/app/Cargo.toml",
                    "[workspace]\nmembers = [\"crates/*\"]\n",
                ),
                ("native/app/Cargo.lock", "version = 4\n"),
                ("native/app/crates/low/Cargo.toml", &krate("app-low", "")),
                ("native/app/crates/low/src/lib.rs", ""),
                (
                    "native/app/crates/mid/Cargo.toml",
                    &krate("app-mid", "app-low = { path = \"../low\" }\n"),
                ),
                ("native/app/crates/mid/src/lib.rs", ""),
                (
                    "native/app/crates/top/Cargo.toml",
                    &krate("app-top", "app-mid = { path = \"../mid\" }\n"),
                ),
                ("native/app/crates/top/src/lib.rs", ""),
                ("native/app/crates/alone/Cargo.toml", &krate("alone", "")),
                ("native/app/crates/alone/src/lib.rs", ""),
            ],
        );
        repo.commit(&[
            ("native/app/crates/low/src/lib.rs", "// 2"),
            ("native/app/crates/low/table.json", "{}"),
            ("native/app/crates/alone/README.md", "words"),
        ]);
        let plan = repo.plan();
        assert_eq!(
            commands(&plan),
            ["cd native/app && cargo test --locked -p app-low"]
        );
        assert_eq!(plan.dependents, ["app-mid", "app-top"]);
        assert_eq!(plan.unmatched, ["native/app/crates/alone/README.md"]);
        assert!(plan.wide.is_empty() && plan.notes.is_empty());

        let all = super::plan(&repo.0, None, true).unwrap();
        assert_eq!(
            commands(&all),
            ["cd native/app && cargo test --locked -p app-low -p app-mid -p app-top"]
        );
        assert!(all.dependents.is_empty());

        repo.commit(&[("native/app/Cargo.lock", "version = 4\n# moved\n")]);
        let plan = repo.plan();
        assert_eq!(plan.wide.len(), 1);
        assert_eq!(plan.wide[0].files, ["native/app/Cargo.lock"]);
        assert_eq!(plan.wide[0].argv, words("cargo test --locked --workspace"));
        assert_eq!(plan.picks.len(), 1);
    }

    #[test]
    fn javascript_goes_to_the_nearest_package_with_a_runner_and_its_package_manager() {
        let repo = Repo::new(
            "js",
            &[
                ("package.json", VITEST),
                ("pnpm-lock.yaml", ""),
                ("src/a.ts", "1"),
                ("src/gone.ts", "1"),
                (
                    "packages/old/package.json",
                    r#"{"devDependencies":{"jest":"30"}}"#,
                ),
                ("packages/old/lib/b.js", "1"),
                ("packages/plain/package.json", "{}"),
                ("packages/plain/c.tsx", "1"),
                ("docs/x.md", "1"),
            ],
        );
        repo.write(&[
            ("src/a.ts", "2"),
            ("packages/old/lib/b.js", "2"),
            ("packages/plain/c.tsx", "2"),
            ("docs/x.md", "2"),
            ("vitest.config.ts", "1"),
        ]);
        fs::remove_file(repo.0.join("src/gone.ts")).unwrap();
        let plan = repo.plan();
        assert_eq!(
            commands(&plan),
            [
                "pnpm exec vitest related --run --passWithNoTests packages/plain/c.tsx src/a.ts",
                "cd packages/old && pnpm exec jest --passWithNoTests --findRelatedTests lib/b.js",
            ]
        );
        assert_eq!(plan.wide.len(), 1);
        assert_eq!(plan.wide[0].files, ["vitest.config.ts"]);
        assert_eq!(plan.wide[0].argv, words("pnpm exec vitest run"));
        // A deleted file is said, never dropped in silence.
        assert_eq!(plan.unmatched, ["docs/x.md", "src/gone.ts"]);

        let own = r#"{"devDependencies":{"vitest":"4"},"scripts":{"test:changed":"x"}}"#;
        repo.commit(&[("package.json", own)]);
        repo.git(&["checkout", "-qB", "main"]);
        repo.git(&["checkout", "-qb", "next"]);
        repo.write(&[("src/a.ts", "3")]);
        let plan = repo.plan();
        assert!(plan.picks.is_empty());
        assert_eq!(plan.wide[0].reason, OWN_PICK);
        assert_eq!(plan.wide[0].argv, words("pnpm run test:changed"));
    }

    #[test]
    fn python_and_go_changes_pick_what_names_or_holds_them() {
        let repo = Repo::new(
            "py-go",
            &[
                ("py/pyproject.toml", ""),
                ("py/uv.lock", ""),
                ("py/app/price.py", "1"),
                ("py/app/tax.py", "1"),
                ("py/app/lonely.py", "1"),
                ("py/tests/test_price.py", "import os"),
                ("py/tests/test_total.py", "from app.tax import rate"),
                ("py/tests/test_other.py", "# tax\nimport taxi"),
                ("svc/go.mod", "module x"),
                ("svc/main.go", "package main"),
                ("svc/store/db.go", "package store"),
                ("svc/old/old.go", "package old"),
            ],
        );
        repo.write(&[
            ("py/app/price.py", "2"),
            ("py/app/tax.py", "2"),
            ("py/app/lonely.py", "2"),
            ("svc/main.go", "package main // 2"),
            ("svc/store/db.go", "package store // 2"),
        ]);
        fs::remove_file(repo.0.join("svc/old/old.go")).unwrap();
        let plan = repo.plan();
        assert_eq!(
            commands(&plan),
            [
                "cd py && uv run pytest tests/test_price.py tests/test_total.py",
                "cd svc && go test . ./store",
            ]
        );
        assert_eq!(plan.unmatched, ["py/app/lonely.py", "svc/old/old.go"]);

        repo.write(&[("py/tests/conftest.py", "1")]);
        // `tests` holds the two files picked by name: once is enough.
        assert_eq!(commands(&repo.plan())[0], "cd py && uv run pytest tests");
    }

    #[test]
    fn the_text_says_what_was_left_out_and_that_it_is_no_verdict() {
        let repo = Repo::new("text", &[("a.txt", "1")]);
        let clean = text(&repo.plan());
        assert!(clean.starts_with("0 changed file(s) since "), "{clean}");
        repo.write(&[("a.txt", "2")]);
        let shown = text(&repo.plan());
        assert!(
            shown.contains("No test picked.\nNo rule for: a.txt\n"),
            "{shown}"
        );
        assert!(
            shown.ends_with("the project's full check decides.\n"),
            "{shown}"
        );
        assert_eq!(command(None, true, false, true), EXIT_USAGE);
    }
}
