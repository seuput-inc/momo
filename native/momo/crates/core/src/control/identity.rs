//! A local lane owns its credential. Dropping it also disconnects every authenticated socket.
use std::collections::HashMap;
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
