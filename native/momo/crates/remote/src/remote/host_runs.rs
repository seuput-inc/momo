//! Autopilot runs a paired device started on this computer, by worktree root (native-rust ledger "R-H, second
//! unit"; was `host-services.ts`' `#runCharges`, `#charges`, `#saveCharges`, `chargeRun`, `endRun` and
//! `#chargedSession`). A run a device starts here is a tab of this computer's window, not the device's tab, so its
//! replies would spend this computer's models outside the device's quota: until it ends, its replies and its
//! children's count against the device (main's `runEvents` reads `of` and records the tokens on the quota instance).
//!
//! Opened with `{file?}` (`autopilot-device-runs.json` in userData; none: kept in memory only). The file is read when
//! the instance opens, so a run started before a relaunch is still the device's, and written (0600, kept and retried
//! on a full disk) before a change is answered. Methods: `charge {root, device, session?}`, `end {root}` → whether it
//! was charged, `of {root}` → `{device, session?}` or null, `charged {session, root?}` → whether the session belongs
//! to a charged run (its root, when main knows the window tab's run, or the run's own session).

use momo_base::relock::Relock;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::disk::saves::write_kept;
use crate::hub::{Kind, Outcome, params};
use crate::server::Fault;

pub const KIND: Kind = Kind {
    name: "hostRuns",
    open,
    call,
    close: |id| {
        INSTANCES.relock().remove(&id);
    },
};

static INSTANCES: LazyLock<Mutex<HashMap<u64, Arc<Mutex<Runs>>>>> = LazyLock::new(Mutex::default);

/// One run's charge as stored: the device that started it and, when known, the run's session file.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Charge {
    device: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
}

#[derive(Debug, Default)]
struct Runs {
    file: Option<PathBuf>,
    charges: BTreeMap<String, Charge>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Opts {
    #[serde(default)]
    file: Option<PathBuf>,
}

impl Runs {
    /// The stored charges; a missing, unreadable or malformed file is none, as `RunChargesSchema.safeParse` read it.
    fn open(file: Option<PathBuf>) -> Self {
        let charges = file
            .as_deref()
            .and_then(|file| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, Charge>>(&bytes).ok())
            .filter(|charges| charges.values().all(|charge| !charge.device.is_empty()))
            .unwrap_or_default();
        Self { file, charges }
    }

    /// Writes the charges as main wrote them (tab-indented JSON, a trailing newline). A full disk keeps them in
    /// memory and retries; a failure is logged, never answered: a charge changes on a run's start or end.
    fn save(&self) {
        let Some(file) = &self.file else { return };
        let text = match pretty(&self.charges) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("momo-core: run charges not rendered: {error}");
                return;
            }
        };
        if let Err(fault) = write_kept(file, text.as_bytes(), Some(0o600), 0o700) {
            eprintln!("momo-core: run charges not saved: {}", fault.message);
        }
    }

    fn charge(&mut self, root: String, device: String, session: Option<String>) {
        self.charges.insert(root, Charge { device, session });
        self.save();
    }

    fn end(&mut self, root: &str) -> bool {
        let ended = self.charges.remove(root).is_some();
        if ended {
            self.save();
        }
        ended
    }

    fn of(&self, root: &str) -> Option<&Charge> {
        self.charges.get(root)
    }

    fn charged(&self, session: &str, root: Option<&str>) -> bool {
        root.is_some_and(|root| self.charges.contains_key(root))
            || self
                .charges
                .values()
                .any(|charge| charge.session.as_deref() == Some(session))
    }
}

fn pretty(charges: &BTreeMap<String, Charge>) -> serde_json::Result<String> {
    let mut out = Vec::new();
    let mut writer = serde_json::Serializer::with_formatter(
        &mut out,
        serde_json::ser::PrettyFormatter::with_indent(b"\t"),
    );
    charges.serialize(&mut writer)?;
    out.push(b'\n');
    Ok(String::from_utf8(out).unwrap_or_default())
}

fn open(id: u64, opts: &RawValue, _: crate::hub::Out) -> Result<(), Fault> {
    let opts: Opts = params(opts)?;
    INSTANCES
        .relock()
        .insert(id, Arc::new(Mutex::new(Runs::open(opts.file))));
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Args {
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    device: Option<String>,
    #[serde(default)]
    session: Option<String>,
}

fn required(value: Option<String>, name: &str) -> Result<String, Fault> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Fault::new("invalid_params", format!("{name} must not be empty")))
}

fn call(id: u64, method: &str, raw: &RawValue) -> Outcome {
    let run = || -> Result<Value, Fault> {
        let runs = INSTANCES
            .relock()
            .get(&id)
            .cloned()
            .ok_or_else(|| Fault::new("no_instance", "No such hostRuns instance"))?;
        let args: Args = params(raw)?;
        let mut runs = runs.relock();
        match method {
            "charge" => {
                let root = required(args.root, "root")?;
                let device = required(args.device, "device")?;
                let session = args.session.filter(|session| !session.is_empty());
                runs.charge(root, device, session);
                Ok(Value::Null)
            }
            "end" => Ok(Value::Bool(runs.end(&required(args.root, "root")?))),
            "of" => {
                let root = required(args.root, "root")?;
                serde_json::to_value(runs.of(&root)).map_err(Fault::internal)
            }
            "charged" => {
                let session = required(args.session, "session")?;
                Ok(Value::Bool(runs.charged(&session, args.root.as_deref())))
            }
            _ => Err(Fault::new("no_method", format!("hostRuns has no {method}"))),
        }
    };
    Outcome::Now(run())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn a_charge_outlives_a_reopen_until_its_run_ends() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("autopilot-device-runs.json");
        let mut first = Runs::open(Some(file.clone()));
        first.charge(
            "/wt/run".into(),
            "device-x".into(),
            Some("/s/run.jsonl".into()),
        );
        first.charge("/wt/other".into(), "device-y".into(), None);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{\n\t\"/wt/other\": {\n\t\t\"device\": \"device-y\"\n\t},\n\t\"/wt/run\": {\n\t\t\"device\": \"device-x\",\n\t\t\"session\": \"/s/run.jsonl\"\n\t}\n}\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let mut second = Runs::open(Some(file.clone()));
        assert_eq!(
            second.of("/wt/run").map(|c| c.device.as_str()),
            Some("device-x")
        );
        assert!(second.end("/wt/run"));
        assert!(!second.end("/wt/run"));
        assert!(second.of("/wt/run").is_none());

        let third = Runs::open(Some(file));
        assert!(third.of("/wt/run").is_none());
        assert_eq!(
            third.of("/wt/other").map(|c| c.device.as_str()),
            Some("device-y")
        );
    }

    #[test]
    fn a_session_is_charged_by_its_run_root_or_as_the_runs_own_session() {
        let mut runs = Runs::open(None);
        runs.charge(
            "/wt/run".into(),
            "device-x".into(),
            Some("/s/run.jsonl".into()),
        );
        assert!(runs.charged("/s/run.jsonl", None));
        assert!(runs.charged("/s/child.jsonl", Some("/wt/run")));
        assert!(!runs.charged("/s/child.jsonl", None));
        assert!(!runs.charged("/s/child.jsonl", Some("/wt/elsewhere")));
    }

    #[test]
    fn a_malformed_file_is_no_charge() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("autopilot-device-runs.json");
        for text in [
            "not json",
            "[]",
            "{\"/wt/run\": {\"device\": \"d\", \"extra\": 1}}",
        ] {
            std::fs::write(&file, text).unwrap();
            assert!(Runs::open(Some(file.clone())).charges.is_empty(), "{text}");
        }
        // One charge with no device makes the whole file unreadable, as main's schema did.
        std::fs::write(
            &file,
            "{\"/wt/a\": {\"device\": \"\"}, \"/wt/b\": {\"device\": \"d\"}}",
        )
        .unwrap();
        assert!(Runs::open(Some(file.clone())).charges.is_empty());
        std::fs::write(&file, "{\"/wt/b\": {\"device\": \"d\"}}").unwrap();
        assert!(Runs::open(Some(file)).of("/wt/b").is_some());
    }
}
