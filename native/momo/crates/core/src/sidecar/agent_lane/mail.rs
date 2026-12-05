//! Native adapter delivery uses the same sender outbox as the stock bridge. Its acknowledgement is
//! the marker in the receiving conversation's persisted user input, never a successful model call.
use super::*;

pub(super) struct Delivery {
    pub session: String,
    pub marker: String,
    pub text: String,
    pub images: Vec<Value>,
    pub wake: bool,
}

impl Delivery {
    pub fn read(
        command: &Value,
        tab: &str,
        backend: BackendId,
        session: &str,
    ) -> Result<Self, Fault> {
        let refuse = |why| Fault::new("invalid_delivery", why);
        let details = &command["details"];
        let (id, text, images, wake) = if command["type"] == "agent_control_item_mail" {
            let id = command["key"]
                .as_str()
                .ok_or_else(|| refuse("Missing item-mail key"))?;
            let message = command["message"]
                .as_str()
                .ok_or_else(|| refuse("Missing item message"))?;
            let granted = crate::agentctl::service::native_lane(tab, backend, Some(session))
                .is_some_and(|(ctl, _)| {
                    command["session"] == session
                        && ctl.permits_item_mail(
                            command["item"].as_str().unwrap_or(""),
                            command["generation"].as_u64().unwrap_or(0),
                            session,
                            None,
                            id,
                            &crate::sha256_hex(message.as_bytes()),
                        )
                });
            if !granted {
                return Err(refuse("This worker no longer holds the item mail."));
            }
            (id, message.to_owned(), vec![], true)
        } else {
            if details.get("peerBotHome").is_some() || details.get("turnScope").is_some() {
                return Err(refuse(
                    "This delivery requires a verified bot-home or scoped wake.",
                ));
            }
            if details.get("itemSession").is_some_and(|s| s != session)
                || details
                    .get("quotaRecipient")
                    .is_some_and(|r| r["sessionPath"] != session || r["sessionId"] != session)
            {
                return Err(refuse("The receiver's conversation changed."));
            }
            let id = details["id"]
                .as_str()
                .ok_or_else(|| refuse("Missing mail id"))?;
            if id.starts_with("item-mail:") {
                return Err(refuse("Item mail requires its receiver fence."));
            }
            let mut text = vec![];
            let mut images = vec![];
            match &command["content"] {
                Value::String(s) => text.push(s.as_str()),
                Value::Array(blocks) => {
                    for block in blocks {
                        match block["type"].as_str() {
                            Some("image") => images.push(block.clone()),
                            Some("text") => text.push(
                                block["text"]
                                    .as_str()
                                    .ok_or_else(|| refuse("Invalid mail text"))?,
                            ),
                            _ => return Err(refuse("Invalid mail content")),
                        }
                    }
                }
                _ => return Err(refuse("Invalid mail content")),
            }
            (id, text.join("\n"), images, command["triggerTurn"] == true)
        };
        if id.is_empty() || text.is_empty() && images.is_empty() {
            return Err(refuse("Empty mail"));
        }
        let marker = format!("[momo mail {}]", crate::sha256_hex(id.as_bytes()));
        Ok(Self {
            session: session.to_owned(),
            text: format!("{marker}\n{text}"),
            marker,
            images,
            wake,
        })
    }
}

pub(super) fn has_marker(history: &[Value], marker: &str) -> bool {
    history
        .iter()
        .filter(|entry| entry["role"] == "user")
        .any(|entry| {
            let found = |s: &str| s.contains(marker);
            match &entry["content"] {
                Value::String(text) => found(text),
                Value::Array(parts) => parts
                    .iter()
                    .any(|part| part["text"].as_str().is_some_and(found)),
                _ => false,
            }
        })
}
