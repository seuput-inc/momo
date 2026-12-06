//! Automatic install decisions. The hub supplies epoch milliseconds and samples all facts in its own turn.
use serde::Deserialize;
use serde_json::{Value, json};

pub const MINUTE: u64 = 60_000;
pub const CARD_HOLD: u64 = 10 * MINUTE;

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Facts {
    pub enabled: bool,
    pub installable: bool,
    pub start_failed_before: bool,
    pub resumes: bool,
    pub busy: bool,
    pub asking: bool,
    pub compacting: bool,
    pub opening: bool,
    pub opening_until: u64,
    pub focused: bool,
    pub idle_ms: u64,
}

impl Facts {
    pub(super) fn quiet(&self) -> bool {
        !self.busy && (!self.focused || self.idle_ms >= 2 * MINUTE)
    }

    fn wait_reason(&self) -> &'static str {
        if !self.busy {
            "focused+active input"
        } else if self.asking {
            "open ask"
        } else if self.compacting {
            "compaction"
        } else {
            "busy turn"
        }
    }

    fn unsafe_reason(&self) -> Option<&'static str> {
        if self.asking {
            Some("open ask")
        } else if self.compacting {
            Some("compaction")
        } else if self.opening {
            Some("opening session")
        } else {
            None
        }
    }
}

#[derive(Default)]
pub(super) struct Decision {
    pub logs: Vec<Value>,
    pub install: bool,
}

#[derive(Clone, Default)]
pub(super) struct Scheduler {
    pub restart_at: Option<u64>,
    installed: bool,
    postponed: bool,
    waiting_since: Option<u64>,
    logged_wait: Option<&'static str>,
    logged_hold: Option<&'static str>,
    card_since: Option<u64>,
    card_gave_way: bool,
    logged_failure: bool,
}

impl Scheduler {
    pub fn install_started(&mut self, trigger: &str, logs: &mut Vec<Value>) {
        if self.installed {
            return;
        }
        self.installed = true;
        self.restart_at = None;
        self.logged_hold = None;
        self.postponed = false;
        logs.push(json!({"event":"install","trigger":trigger}));
    }

    pub fn postpone(&mut self, now: u64) -> Decision {
        let mut d = Decision::default();
        if self.restart_at.take().is_some() {
            self.postponed = true;
            self.logged_hold = None;
            self.logged_wait = None;
            self.waiting_since = Some(now);
            d.logs.push(json!({"event":"postponed","by":"user"}));
        }
        d
    }

    fn unattended(&mut self, f: &Facts, now: u64, logs: &mut Vec<Value>) -> bool {
        let held = now.saturating_sub(self.card_since.unwrap_or(now));
        let away = !f.compacting && held >= CARD_HOLD && f.idle_ms >= CARD_HOLD;
        if away && !self.card_gave_way {
            logs.push(json!({"event":"unattended","heldMs":held,"idleMs":f.idle_ms}));
        }
        self.card_gave_way = away;
        away
    }

    fn announce(&mut self, at: u64, logs: &mut Vec<Value>) {
        self.restart_at = Some(at);
        logs.push(json!({"event":"countdown","restartAt":at}));
    }

    pub fn tick(&mut self, now: u64, f: &Facts, countdown: u64, max_wait: u64) -> Decision {
        let mut d = Decision::default();
        let logs = &mut d.logs;
        if !f.enabled || !f.installable || f.start_failed_before {
            let held = f.enabled && f.installable && f.start_failed_before;
            let reason = if !f.enabled {
                "pref off"
            } else if !f.installable {
                "update not ready"
            } else {
                "start failed before"
            };
            if self.restart_at.is_some() || (held && !self.logged_failure) {
                logs.push(json!({"event":"withdrawn","reason":reason}));
            }
            *self = Self {
                logged_failure: held,
                ..Self::default()
            };
            return d;
        }
        self.logged_failure = false;
        if self.installed {
            return d;
        }
        let waited = now.saturating_sub(*self.waiting_since.get_or_insert(now));
        if f.asking {
            self.card_since.get_or_insert(now);
        } else {
            self.card_since = None;
            self.card_gave_way = false;
        }

        if let Some(deadline) = self.restart_at {
            if now < deadline {
                return d;
            }
            if !f.resumes && f.busy {
                self.restart_at = None;
                self.waiting_since = Some(now);
                self.logged_wait = None;
                logs.push(json!({"event":"withdrawn","reason":"work started, resume off"}));
                return d;
            }
            if let Some(reason) = f.unsafe_reason().filter(|_| f.resumes) {
                if reason != "open ask" || !self.unattended(f, now, logs) {
                    if self.logged_hold != Some(reason) {
                        logs.push(json!({"event":"held","reason":reason}));
                    }
                    self.logged_hold = Some(reason);
                    return d;
                }
                if self.logged_hold.take().is_some() {
                    self.announce(now + countdown, logs);
                    return d;
                }
            }
            self.install_started("auto", logs);
            d.install = true;
            return d;
        }

        let wait = if f.resumes && !self.postponed {
            match f.unsafe_reason() {
                Some("open ask") if self.unattended(f, now, logs) => None,
                None => {
                    logs.push(
                        json!({"event":"safe","waitedMs":waited,"running":f.busy,"resume":true}),
                    );
                    None
                }
                reason => reason,
            }
        } else if f.quiet() {
            logs.push(
                json!({"event":"quiet","waitedMs":waited,"idleMs":f.idle_ms,"focused":f.focused}),
            );
            None
        } else if f.resumes && waited >= max_wait {
            logs.push(json!({"event":"forced","waitedMs":waited,"maxWaitMs":max_wait,"resume":true,"reason":f.wait_reason()}));
            None
        } else {
            Some(f.wait_reason())
        };
        if let Some(reason) = wait {
            if self.logged_wait != wait {
                logs.push(json!({"event":"waiting","reason":reason,"waitedMs":waited}));
            }
        } else {
            self.announce(now + countdown, logs);
        }
        self.logged_wait = wait;
        d
    }
}
