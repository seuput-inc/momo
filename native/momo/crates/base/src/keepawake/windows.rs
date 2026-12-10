//! Only the active scheme's AC lid action changes. Save its original value before the first write,
//! so a killed core or an older Momo can recover it from the same lid-awake.json.

use super::lid::Backend;
use super::powercfg::{active_scheme, is_guid, lid_action};
use crate::{clock, disk::tree::write_atomic_if};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const BUTTONS: &str = "4f971e89-eebd-4455-a8de-9e59040e7347";
const LID: &str = "5ca83367-6e45-459f-a27b-476b1d01c936";

#[derive(Clone, Deserialize)]
struct Original {
    scheme: String,
    ac: u64,
}

pub(super) struct Windows {
    marker: PathBuf,
    held: Option<Original>,
    #[cfg(test)]
    fake: Option<tests::Powercfg>,
}

impl Windows {
    pub(super) fn new(user_data: &Path) -> Self {
        Self {
            marker: user_data.join("lid-awake.json"),
            held: None,
            #[cfg(test)]
            fake: None,
        }
    }

    async fn run(&mut self, args: &[&str]) -> Result<String, String> {
        #[cfg(test)]
        if let Some(powercfg) = &mut self.fake {
            return powercfg.run(args);
        }
        #[cfg(windows)]
        {
            let system = crate::sys::wsl::system_directory().map_err(|e| e.to_string())?;
            let mut command = tokio::process::Command::new(system.join("powercfg.exe"));
            super::battery::output(
                command.args(args),
                &format!("powercfg {}", args.join(" ")),
                std::time::Duration::from_secs(5),
            )
            .await
        }
        #[cfg(not(windows))]
        Err("powercfg requires Windows".to_owned())
    }

    async fn ac(&mut self, scheme: &str) -> Result<u64, String> {
        lid_action(&self.run(&["/query", scheme, BUTTONS, LID]).await?)
    }

    async fn set_ac(&mut self, scheme: &str, ac: u64) -> Result<(), String> {
        self.run(&["/setacvalueindex", scheme, BUTTONS, LID, &ac.to_string()])
            .await?;
        Ok(())
    }

    async fn original(&mut self) -> Result<Option<Original>, String> {
        if self.held.is_none() {
            let bytes = match tokio::fs::read(&self.marker).await {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            self.held = serde_json::from_slice::<Original>(&bytes)
                .ok()
                .filter(|m| is_guid(&m.scheme));
            if self.held.is_none() {
                self.clear().await?;
            }
        }
        Ok(self.held.clone())
    }

    async fn clear(&mut self) -> Result<(), String> {
        match tokio::fs::remove_file(&self.marker).await {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
        self.held = None;
        Ok(())
    }

    async fn restore(&mut self, original: &Original) -> Result<bool, String> {
        let ac = self.ac(&original.scheme).await?;
        if ac == 0 {
            self.set_ac(&original.scheme, original.ac).await?;
        }
        // The previous restore may have written its value but failed to activate it. Leave an
        // unrelated value chosen by the user alone, and activate only the scheme that is current.
        if ac == 0 || ac == original.ac {
            self.run(&["/setactive", "SCHEME_CURRENT"]).await?;
        }
        self.clear().await?;
        Ok(ac == 0)
    }
}

impl Backend for Windows {
    const NAME: &'static str = "powercfg";

    async fn recover(&mut self) -> Result<Option<Value>, String> {
        let Some(original) = self.original().await? else {
            return Ok(None);
        };
        let restored = self.restore(&original).await?;
        Ok(Some(
            json!({"scheme": original.scheme, "ac": original.ac, "restored": restored}),
        ))
    }

    async fn hold(&mut self) -> Result<Value, String> {
        // A failed release still owns the original value.
        let original = match self.original().await? {
            Some(original) => original,
            None => {
                let scheme = active_scheme(&self.run(&["/getactivescheme"]).await?)?;
                let ac = self.ac(&scheme).await?;
                if ac == 0 {
                    return Ok(json!({"changed": false, "scheme": scheme, "ac": ac}));
                }
                let bytes = json!({"scheme": scheme, "ac": ac, "at": clock::now_ms()}).to_string();
                let marker = self.marker.clone();
                tokio::task::spawn_blocking(move || {
                    write_atomic_if(&marker, bytes.as_bytes(), Some(0o600), 0o700, &|| true)
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(|fault| fault.message)?;
                let original = Original { scheme, ac };
                self.held = Some(original.clone());
                original
            }
        };
        let apply = async {
            self.set_ac(&original.scheme, 0).await?;
            self.run(&["/setactive", "SCHEME_CURRENT"]).await
        }
        .await;
        if let Err(e) = apply {
            let _ = self.restore(&original).await;
            return Err(e);
        }
        Ok(json!({"changed": true, "scheme": original.scheme, "ac": original.ac}))
    }

    async fn release(&mut self) -> Result<(), String> {
        if let Some(original) = self.original().await? {
            self.restore(&original).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, fs};
    use tempfile::{TempDir, tempdir};

    const SCHEME: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";

    #[derive(Default)]
    pub(super) struct Powercfg {
        ac: u64,
        dc: u64,
        writes: usize,
        failures: VecDeque<&'static str>,
    }

    impl Powercfg {
        pub(super) fn run(&mut self, args: &[&str]) -> Result<String, String> {
            if self.failures.front() == args.first() {
                self.failures.pop_front();
                return Err(format!("powercfg {} failed", args[0]));
            }
            match args {
                ["/getactivescheme"] => Ok(format!("Power Scheme GUID: {SCHEME} (Balanced)")),
                ["/query", SCHEME, BUTTONS, LID] => Ok(format!(
                    "현재 AC 전원 설정 인덱스: 0x{:08x}\r\n현재 DC 전원 설정 인덱스: 0x{:08x}",
                    self.ac, self.dc
                )),
                ["/setacvalueindex", SCHEME, BUTTONS, LID, value] => {
                    self.ac = value.parse().unwrap();
                    self.writes += 1;
                    Ok(String::new())
                }
                ["/setactive", "SCHEME_CURRENT"] => {
                    self.writes += 1;
                    Ok(String::new())
                }
                _ => panic!("unexpected powercfg arguments {args:?}"),
            }
        }
    }

    fn setup(ac: u64) -> (TempDir, Windows) {
        let dir = tempdir().unwrap();
        let mut win = Windows::new(dir.path());
        win.fake = Some(Powercfg {
            ac,
            dc: 1,
            ..Default::default()
        });
        (dir, win)
    }

    #[tokio::test]
    async fn release_undoes_only_the_owned_ac_action() {
        let (_dir, mut win) = setup(2);
        assert_eq!(
            win.hold().await.unwrap(),
            json!({"changed": true, "scheme": SCHEME, "ac": 2})
        );
        assert_eq!(win.fake.as_ref().unwrap().ac, 0);
        let marker: Value = serde_json::from_slice(&fs::read(&win.marker).unwrap()).unwrap();
        assert_eq!(marker["scheme"], SCHEME);
        assert_eq!(marker["ac"], 2);
        assert!(marker["at"].is_u64());
        win.fake.as_mut().unwrap().dc = 3;
        win.release().await.unwrap();
        let cfg = win.fake.as_ref().unwrap();
        assert_eq!((cfg.ac, cfg.dc, cfg.writes), (2, 3, 4));
        assert!(!win.marker.exists());

        win.hold().await.unwrap();
        win.fake.as_mut().unwrap().ac = 1;
        win.release().await.unwrap();
        assert_eq!(win.fake.as_ref().unwrap().ac, 1);

        win.fake.as_mut().unwrap().ac = 0;
        assert_eq!(win.hold().await.unwrap()["changed"], false);
        win.release().await.unwrap();
        assert_eq!(win.fake.as_ref().unwrap().writes, 6);
        assert!(!win.marker.exists());
    }

    #[tokio::test]
    async fn recovers_an_old_marker_but_never_guesses_from_invalid_data() {
        let (_dir, mut win) = setup(0);
        fs::write(
            &win.marker,
            json!({"scheme": SCHEME, "ac": 2, "at":1000}).to_string(),
        )
        .unwrap();
        assert_eq!(
            win.recover().await.unwrap(),
            Some(json!({"scheme": SCHEME, "ac": 2, "restored":true}))
        );
        assert_eq!(win.fake.as_ref().unwrap().ac, 2);
        assert_eq!(win.recover().await.unwrap(), None);
        for malformed in [
            "{bad".to_string(),
            json!({"scheme": format!("/{SCHEME}"), "ac": 1}).to_string(),
        ] {
            fs::write(&win.marker, malformed).unwrap();
            assert!(win.recover().await.unwrap().is_none());
            assert!(!win.marker.exists());
        }
        assert_eq!(win.fake.as_ref().unwrap().writes, 2);
    }

    #[tokio::test]
    async fn an_inaccessible_marker_never_admits_a_power_plan_change() {
        let (dir, mut win) = setup(2);
        win.marker = dir.path().join("file").join("lid-awake.json");
        fs::write(dir.path().join("file"), "not a directory").unwrap();
        assert!(win.hold().await.is_err());
        assert_eq!(win.fake.as_ref().unwrap().writes, 0);
    }

    #[tokio::test]
    async fn a_partial_hold_rolls_back_and_a_failed_rollback_is_retried_at_quit() {
        for rollback_fails in [false, true] {
            let (_dir, mut win) = setup(1);
            let failures = &mut win.fake.as_mut().unwrap().failures;
            failures.push_back("/setactive");
            if rollback_fails {
                failures.push_back("/query");
            }
            assert!(win.hold().await.unwrap_err().contains("/setactive"));
            assert_eq!(win.marker.exists(), rollback_fails);
            win.release().await.unwrap();
            assert_eq!(win.fake.as_ref().unwrap().ac, 1);
            assert!(!win.marker.exists());
        }
    }

    #[tokio::test]
    async fn failed_restores_keep_the_original_through_another_hold_and_restart() {
        let (dir, mut win) = setup(2);
        win.hold().await.unwrap();
        win.fake
            .as_mut()
            .unwrap()
            .failures
            .push_back("/setacvalueindex");
        assert!(win.release().await.is_err());
        assert_eq!(win.hold().await.unwrap()["ac"], 2);
        win.fake.as_mut().unwrap().failures.push_back("/setactive");
        assert!(win.release().await.is_err());
        assert_eq!(win.fake.as_ref().unwrap().ac, 2);
        assert!(win.marker.exists());
        let mut next = Windows::new(dir.path());
        next.fake = win.fake.take();
        let prior = next.fake.as_ref().unwrap().writes;
        next.recover().await.unwrap();
        assert_eq!(next.fake.as_ref().unwrap().writes, prior + 1);
        assert!(!next.marker.exists());
    }
}
