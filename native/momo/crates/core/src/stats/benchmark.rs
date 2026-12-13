//! Runs the selected omp with the existing benchmark supervisor. Its private first stdout line
//! attests whether the launcher started. Stock's summary and stderr cannot attest that fact.
use momo_base::relock::Relock;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::process::{Output, Stdio};
use std::sync::{Arc, LazyLock, Mutex};

use serde_json::{Map, Value, json};
use tokio::process::Command;

use super::runners;
use crate::fs::order::js_trim;
use crate::server::{Fault, Scope};

pub(super) const TIMEOUT_MS: u64 = 15 * 60 * 1000;

fn deadline() -> u64 {
    crate::clock::now_ms().saturating_add(TIMEOUT_MS)
}

fn profile(name: &str) -> bool {
    matches!(name, "mix" | "chat" | "prefill" | "generation")
}

fn bounded(options: &Value, name: &str, max: u32) -> Result<String, Fault> {
    options[name]
        .as_f64()
        .filter(|n| n.fract() == 0.0 && (1.0..=f64::from(max)).contains(n))
        .map(|n| (n as u32).to_string())
        .ok_or_else(|| {
            Fault::new(
                "benchmark_invalid_option",
                format!("{name} must be between 1 and {max}"),
            )
        })
}

/// Validate before reserving model calls. The host, never the sender, sets the weight.
pub(crate) fn weight(options: &Value) -> Result<u64, Fault> {
    args(options)?;
    Ok(options["models"].as_array().unwrap().len() as u64
        * options["runs"].as_f64().unwrap() as u64)
}

/// The supervisor supplies argv[0] and the fixed 'bench' subcommand.
fn args(options: &Value) -> Result<Vec<String>, Fault> {
    let models = options["models"]
        .as_array()
        .filter(|items| (1..=8).contains(&items.len()))
        .ok_or_else(|| Fault::new("benchmark_model_count", "Select between 1 and 8 models"))?;
    let kind = options["profile"]
        .as_str()
        .filter(|s| profile(s))
        .ok_or_else(|| Fault::new("benchmark_invalid_option", "Invalid benchmark profile"))?;
    let mut args = Vec::new();
    for model in models {
        let model = model
            .as_str()
            .map(js_trim)
            .filter(|s| !s.is_empty() && !s.starts_with('-') && s.encode_utf16().count() <= 200)
            .ok_or_else(|| Fault::new("benchmark_invalid_model", "Invalid model selector"))?;
        if !args.iter().any(|s| s == model) {
            args.push(model.to_owned());
        }
    }
    args.extend([
        "--profile".into(),
        kind.into(),
        "--runs".into(),
        bounded(options, "runs", 20)?,
        "--par".into(),
        bounded(options, "parallel", 8)?,
        "--json".into(),
    ]);
    if options.get("maxTokens").is_some() {
        args.extend(["--max-tokens".into(), bounded(options, "maxTokens", 8192)?]);
    }
    Ok(args)
}

// Keep stock's order and JSON numbers. Zod's old object shapes exposed only the named fields.
fn fields<'a>(value: &'a mut Value, names: &[&str]) -> Option<&'a mut Map<String, Value>> {
    let object = value.as_object_mut()?;
    object.retain(|key, _| names.contains(&key.as_str()));
    Some(object)
}

fn numbers(object: &Map<String, Value>, names: &[&str]) -> Option<()> {
    names
        .iter()
        .all(|key| object.get(*key).is_some_and(Value::is_number))
        .then_some(())
}

fn metrics(value: &mut Value) -> Option<()> {
    const METRICS: [&str; 5] = [
        "ttftMs",
        "durationMs",
        "tokensPerSecond",
        "generationTps",
        "prefillTps",
    ];
    const QUANTILES: [&str; 5] = ["mean", "min", "p50", "p95", "max"];
    const TOTALS: [&str; 3] = ["inputTokens", "outputTokens", "cost"];
    let stats = value.as_object_mut()?;
    stats.retain(|key, _| METRICS.contains(&key.as_str()) || TOTALS.contains(&key.as_str()));
    for name in METRICS {
        numbers(fields(stats.get_mut(name)?, &QUANTILES)?, &QUANTILES)?;
    }
    numbers(stats, &TOTALS)
}

fn report(value: &mut Value) -> Option<()> {
    let model = fields(
        value,
        &["selector", "model", "stats", "byChallenge", "results"],
    )?;
    model.get("selector")?.as_str()?;
    model.get("model")?.as_str()?;
    let stats = model.get_mut("stats")?;
    if !stats.is_null() {
        metrics(stats)?;
    }
    let challenges = model
        .entry("byChallenge")
        .or_insert_with(|| json!({}))
        .as_object_mut()?;
    // z.record skips these two keys, including their values.
    challenges.shift_remove("__proto__");
    challenges.shift_remove("constructor");
    for stats in challenges.values_mut() {
        metrics(stats)?;
    }
    for trial in model.get_mut("results")?.as_array_mut()? {
        let trial = fields(trial, &["ok", "error"])?;
        trial.get("ok")?.as_bool()?;
        if let Some(error) = trial.get("error") {
            error.as_str()?;
        }
    }
    Some(())
}

fn summary(output: &[u8]) -> Option<Value> {
    const SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    let mut value = serde_json::from_str(&String::from_utf8_lossy(output)).ok()?;
    let result = fields(&mut value, &["runs", "models", "failures", "profile"])?;
    for (name, min) in [("runs", 1.0), ("failures", 0.0)] {
        let count = result.get(name)?.as_f64()?;
        (count.fract() == 0.0 && (min..=SAFE_INTEGER).contains(&count)).then_some(())?;
    }
    if let Some(kind) = result.get("profile") {
        profile(kind.as_str()?).then_some(())?;
    }
    for model in result.get_mut("models")?.as_array_mut()? {
        report(model)?;
    }
    Some(value)
}

fn failure(message: impl ToString) -> Value {
    json!({"success":false,"error":message.to_string()})
}

fn outcome(out: &Output, cancelled: bool, stderr: &mut String) -> (Value, bool) {
    let split = out.stdout.iter().position(|byte| *byte == b'\n');
    if !out.status.success() {
        return (
            failure(format!("Benchmark supervisor exited with {}", out.status)),
            false,
        );
    }
    let Some((header, stdout)) = split.and_then(|i| {
        Some((
            serde_json::from_slice::<Value>(&out.stdout[..i]).ok()?,
            &out.stdout[i + 1..],
        ))
    }) else {
        return (
            failure("Benchmark supervisor returned an invalid header"),
            false,
        );
    };
    if let Some(error) = header["notStarted"].as_str() {
        return (failure(error), true);
    }
    if let Some(error) = header["error"].as_str() {
        return (failure(error), false);
    }
    if cancelled {
        return (failure("Benchmark cancelled"), false);
    }
    *stderr = js_trim(stderr).to_string();
    match summary(stdout) {
        Some(summary) => (
            json!({"success":true, "summary":summary, "exitCode":header["exitCode"]}),
            false,
        ),
        None => (failure("Benchmark returned malformed JSON"), false),
    }
}

fn answer(out: Output, cancelled: bool) -> (Value, bool) {
    let mut stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let (mut result, not_started) = outcome(&out, cancelled, &mut stderr);
    if !stderr.is_empty() {
        result["stderr"] = Value::String(stderr);
    }
    (result, not_started)
}

struct Slot {
    stop: Arc<Scope>,
    // A withdrawn reservation can be reused at once. Once it starts, keep it until the tree exits.
    started: bool,
}

static CALLERS: LazyLock<Mutex<HashMap<String, Slot>>> = LazyLock::new(Default::default);

struct Reservation {
    caller: String,
    stop: Arc<Scope>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // A cancelled reservation can already have a replacement.
        let mut callers = CALLERS.relock();
        if callers
            .get(&self.caller)
            .is_some_and(|s| Arc::ptr_eq(&self.stop, &s.stop))
        {
            callers.remove(&self.caller);
        }
    }
}

pub(super) fn abort_for(caller: &str) -> bool {
    let mut callers = CALLERS.relock();
    let Some(slot) = callers.get(caller) else {
        return false;
    };
    slot.stop.cancel();
    if !slot.started {
        callers.remove(caller);
    }
    true
}

fn supervisor(spec: Value, env: &BTreeMap<String, String>) -> io::Result<tokio::process::Child> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--supervise").env_clear();
    crate::run::Runner::apply_environment(env, &mut cmd);
    cmd.env("MOMO_SETUP_SPEC", spec.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd.spawn()
}

pub(super) fn busy() -> Value {
    json!({"success":false,"error":"A benchmark is already running","code":"benchmark_running"})
}

/// Reserve in the call's synchronous part, before another run or abort from that caller is read.
pub(super) fn run_for(
    caller: String,
    options: Value,
    cwd: impl Future<Output = Result<Option<String>, Fault>> + Send,
    stop: Scope,
) -> impl Future<Output = Result<(Value, bool), Fault>> + Send {
    use std::collections::hash_map::Entry;
    let reserved = match CALLERS.relock().entry(caller.clone()) {
        Entry::Occupied(_) => None,
        Entry::Vacant(entry) => {
            let stop = Arc::new(stop);
            entry.insert(Slot {
                stop: stop.clone(),
                started: false,
            });
            Some(Reservation { caller, stop })
        }
    };
    async move {
        let Some(reservation) = reserved else {
            return Ok((busy(), true));
        };
        let cwd = tokio::select! {
            biased;
            _ = reservation.stop.on_cancel() => return Ok((failure("Benchmark cancelled"), true)),
            cwd = cwd => cwd?,
        };
        let Some(cwd) = cwd.filter(|dir| !dir.is_empty()) else {
            return Ok((
                json!({"success":false,"error":"No active workspace","code":"no_workspace"}),
                true,
            ));
        };
        let prepare = async {
            let launch = runners::launch().await?;
            let env = crate::run::omp_run_env(&launch.bin, &launch.env).await;
            Ok::<_, Fault>((launch.bin, env))
        };
        let (bin, env) = tokio::select! {
            biased;
            _ = reservation.stop.on_cancel() => return Ok((failure("Benchmark cancelled"), true)),
            outcome = prepare => match outcome {
                Ok(ready) => ready,
                Err(error) => return Ok((failure(error.message), true)),
            },
        };
        {
            let mut callers = CALLERS.relock();
            if reservation.stop.cancelled() {
                return Ok((failure("Benchmark cancelled"), true));
            }
            callers
                .get_mut(&reservation.caller)
                .expect("holds the reservation")
                .started = true;
        }
        Ok(run(&bin, &cwd, &options, &env, deadline(), &reservation.stop).await)
    }
}

async fn run(
    bin: &str,
    cwd: &str,
    options: &Value,
    env: &BTreeMap<String, String>,
    deadline_ms: u64,
    stop: &Scope,
) -> (Value, bool) {
    let args = match args(options) {
        Ok(args) => args,
        Err(error) => {
            let error = error.marked();
            return (
                json!({"success":false,"error":error.message,"code":error.code}),
                true,
            );
        }
    };
    if stop.cancelled() {
        return (failure("Benchmark cancelled"), true);
    }
    let spec = json!({"benchmark":{"bin":bin,"cwd":cwd,"args":args,"deadlineMs":deadline_ms}});
    let mut child = match supervisor(spec, env) {
        Ok(child) => child,
        Err(error) => return (failure(error), true),
    };
    // The supervisor caps both output streams together and kills the launcher's tree when this
    // pipe closes. Keep reading through cancellation until the supervisor has reaped the tree.
    let stdin = child.stdin.take();
    let output = child.wait_with_output();
    tokio::pin!(output);
    let out = tokio::select! {
        biased;
        _ = stop.on_cancel() => {
            drop(stdin);
            output.await
        },
        out = &mut output => out,
    };
    match out {
        Ok(out) => answer(out, stop.cancelled()),
        Err(error) => (failure(error), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_bounded_argv_with_unique_trimmed_selectors() {
        let mut options = json!({"models":["a"," b","\u{feff}b "],"profile":"mix","runs":3,"parallel":2,"maxTokens":17});
        assert_eq!(
            args(&options).unwrap(),
            [
                "a",
                "b",
                "--profile",
                "mix",
                "--runs",
                "3",
                "--par",
                "2",
                "--json",
                "--max-tokens",
                "17"
            ]
        );
        for (key, value, code) in [
            ("models", json!([]), "benchmark_model_count"),
            ("models", json!(["--help"]), "benchmark_invalid_model"),
            (
                "models",
                json!(["😀".repeat(101)]),
                "benchmark_invalid_model",
            ),
            ("profile", Value::Null, "benchmark_invalid_option"),
            ("runs", json!(1.2), "benchmark_invalid_option"),
            ("maxTokens", Value::Null, "benchmark_invalid_option"),
        ] {
            let original = options[key].clone();
            options[key] = value;
            assert_eq!(args(&options).unwrap_err().code, code);
            options[key] = original;
        }
    }

    #[test]
    fn validates_each_nested_measurement_and_challenge() {
        let metric = json!({"mean":-0.25,"min":-1,"p50":1.5,"p95":2,"max":3});
        let stats = json!({
            "ttftMs":metric,"durationMs":metric,"tokensPerSecond":metric,"generationTps":metric,
            "prefillTps":metric,"inputTokens":2,"outputTokens":3,"cost":0.5
        });
        let mut report = json!({"runs":1,"profile":"generation","failures":0,"models":[{
            "selector":"local/a","model":"a","results":[{"ok":true}],"stats":stats,
            "byChallenge":{"generation":stats}
        }]});
        let read = |v: &Value| summary(&serde_json::to_vec(v).unwrap());
        let expected = report.clone();
        report["models"][0]["byChallenge"]["constructor"] = Value::Null;
        report["models"][0]["stats"]["durationMs"]["extra"] = json!("ignored");
        assert_eq!(read(&report), Some(expected));
        report["models"][0]["byChallenge"]["generation"]["ttftMs"]["mean"] = json!("1");
        assert!(read(&report).is_none());
    }

    #[test]
    fn checks_each_report_and_exposes_only_the_fields_the_gui_consumes() {
        let mut report = json!({"runs":1,"models":[{"model":"b","selector":"a","stats":null,"results":[{"ok":true,"debug":42}]}],"extra":17,"failures":0});
        let read = |report: &Value| summary(&serde_json::to_vec(report).unwrap());
        assert_eq!(
            read(&report).unwrap(),
            json!({"runs":1,"failures":0,"models":[{"model":"b","selector":"a","stats":null,"results":[{"ok":true}],"byChallenge":{}}]})
        );
        for (key, value) in [
            ("results", Value::Null),
            ("stats", json!({})),
            ("byChallenge", Value::Null),
        ] {
            let mut malformed = report.clone();
            malformed["models"][0][key] = value;
            assert!(read(&malformed).is_none());
        }
        report["models"][0].as_object_mut().unwrap().remove("stats");
        assert!(read(&report).is_none());
        assert!(summary(b"null").is_none());
    }
}
