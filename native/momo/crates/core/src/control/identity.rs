//! A local lane owns its credential. Dropping it also disconnects every authenticated socket.
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex};

use tokio::sync::watch;

pub(crate) const ENV: &str = "MOMO_SESSION_TOKEN";

struct Grant {
    tab: String,
    lifetime: watch::Sender<()>,
}

static GRANTS: LazyLock<Mutex<HashMap<String, Grant>>> = LazyLock::new(Mutex::default);

pub(crate) struct SessionToken(String);

impl SessionToken {
    pub(crate) fn issue(tab: &str) -> std::io::Result<Self> {
        let mut bytes = [0; 32];
        crate::sys::random(&mut bytes)?;
        let token = crate::hex(&bytes);
        GRANTS.lock().unwrap().insert(
            token.clone(),
            Grant {
                tab: tab.to_owned(),
                lifetime: watch::channel(()).0,
            },
        );
        Ok(Self(token))
    }

    pub(crate) fn for_backend(
        tab: Option<&str>,
        backend: crate::agent::BackendId,
        env: &mut BTreeMap<String, String>,
    ) -> std::io::Result<Option<Self>> {
        env.retain(|key, _| !key.eq_ignore_ascii_case(ENV));
        let Some(tab) = tab.filter(|_| backend.uses_session_cli()) else {
            return Ok(None);
        };
        let token = Self::issue(tab)?;
        env.insert(ENV.into(), token.value().into());
        Ok(Some(token))
    }

    pub(crate) fn value(&self) -> &str {
        &self.0
    }
}

impl Drop for SessionToken {
    fn drop(&mut self) {
        GRANTS.lock().unwrap().remove(&self.0);
    }
}

pub(crate) fn authenticate(token: &str) -> Option<(String, watch::Receiver<()>)> {
    let grants = GRANTS.lock().unwrap();
    let grant = grants.get(token)?;
    Some((grant.tab.clone(), grant.lifetime.subscribe()))
}
