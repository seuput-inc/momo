//! Spawn-time locators are available synchronously, even while the listener is still binding.
//! Only the selected listener can withdraw them. A replacement core reuses the same address.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::hub::{Kind, Outcome, params};
use crate::relock::Relock;
use crate::server::Fault;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Endpoint {
    pub dir: String,
    pub socket: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket_dir: Option<String>,
}

static SELECTED: Mutex<Option<(u64, Endpoint)>> = Mutex::new(None);

pub const KIND: Kind = Kind {
    name: "controlEndpoint",
    open: |_, _, _| Ok(()),
    close: |_| {},
    call: |_, method, args| Outcome::Now(step(method, args)),
};

fn step(method: &str, args: &RawValue) -> Result<serde_json::Value, Fault> {
    match method {
        "name" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Name {
                user_data: String,
                windows: bool,
                uid: Option<u32>,
                server: Option<u64>,
                cli: String,
            }
            let name: Name = params(args)?;
            let endpoint = endpoint(&name.user_data, name.windows, name.uid)?;
            if let Some(server) = name.server {
                *SELECTED.relock() = Some((server, endpoint.clone()));
            }
            Ok(serde_json::json!({"endpoint": endpoint, "env": spawn_env(name.cli)}))
        }
        "select" => {
            #[derive(Deserialize)]
            struct Select {
                endpoint: Option<Endpoint>,
                cli: String,
            }
            let Select { endpoint, cli } = params(args)?;
            *SELECTED.relock() = endpoint.map(|endpoint| (0, endpoint));
            Ok(serde_json::json!(spawn_env(cli)))
        }
        _ => Err(Fault::new("unknown_method", method)),
    }
}

/// The projection a host can keep using while a replacement core rebinds this same address.
pub fn spawn_env(cli: String) -> BTreeMap<&'static str, String> {
    let mut vars = BTreeMap::from([("MOMO_CLI_COMMAND", cli)]);
    if let Some((_, endpoint)) = SELECTED.relock().as_ref() {
        vars.insert("MOMO_SOCKET", endpoint.socket.clone());
        vars.insert("MOMO_CONTROL_DIR", endpoint.dir.clone());
    }
    vars
}

pub(super) fn restore(server: u64, endpoint: &Endpoint) {
    SELECTED
        .relock()
        .get_or_insert_with(|| (server, endpoint.clone()));
}

pub(super) fn started(server: u64, failure: &Option<String>) {
    let mut selected = SELECTED.relock();
    if selected.as_ref().is_some_and(|(owner, _)| *owner == server) {
        super::START_FAILURE.relock().clone_from(failure);
        if failure.is_some() {
            *selected = None;
        }
    }
}

pub(super) fn withdraw(server: u64) {
    let mut selected = SELECTED.relock();
    if selected.as_ref().is_some_and(|(owner, _)| *owner == server) {
        *selected = None;
    }
}

pub(super) fn endpoint(
    user_data: &str,
    windows: bool,
    uid: Option<u32>,
) -> Result<Endpoint, Fault> {
    let dir = crate::fs::path::host_join(&[user_data, "control"]);
    let mut socket_dir = None;
    let socket = if windows {
        let mut bytes = [0; 16];
        crate::sys::random(&mut bytes).map_err(|error| Fault::new("io", error.to_string()))?;
        format!(r"\\.\pipe\momo-{}", crate::hex(&bytes))
    } else {
        let path = Path::new(&dir).join("control.sock");
        // sockaddr_un.sun_path on macOS holds 104 bytes including the terminating NUL.
        if path.as_os_str().len() <= 103 {
            path.to_string_lossy().into_owned()
        } else {
            let tag = crate::sha256_hex(user_data.as_bytes());
            let socket = crate::control::socket_temp_path(&format!(
                "momo-{}-{}/control.sock",
                uid.unwrap_or(0),
                &tag[..12]
            ))
            .map_err(Fault::io)?;
            socket_dir = Path::new(&socket)
                .parent()
                .map(|dir| dir.to_string_lossy().into_owned());
            socket
        }
    };
    Ok(Endpoint {
        dir,
        socket,
        socket_dir,
    })
}
