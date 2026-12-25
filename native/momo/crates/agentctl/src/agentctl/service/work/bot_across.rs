//! What the owner does with a paired host's bot beyond changing its row: its package file (export, import), and the
//! first message's Try again. The bot lives on its host, so the host reads and makes it; a package file is picked, read
//! and written on the computer the owner sits at.

use std::path::Path;

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::bot_package::{self, Package};

impl AgentControl {
    /// `export`, `importPackage` and `importSources` for a paired host. `None`: this computer's own.
    pub(super) async fn package_command_across(&self, request: &mut Value) -> R<Option<Value>> {
        let action = request["action"].as_str().unwrap_or_default().to_owned();
        if action == "export" {
            let Some(device) = self.bots_owner(request) else {
                return Ok(None);
            };
            let asked = json!({ "action": "packageExport", "id": request["id"] });
            let mut answer = self.bots_command_on(&device, asked).await?;
            let package = bot_package::parse(answer["package"].take())?;
            let file = request["file"].as_str().unwrap_or_default();
            bot_package::write(file, &package)?;
            return Ok(Some(json!({ "file": file })));
        }
        if !matches!(action.as_str(), "importPackage" | "importSources") {
            return Ok(None);
        }
        let device = match request.as_object_mut().and_then(|map| map.remove("device")) {
            None => return Ok(None),
            Some(Value::String(id)) if !id.is_empty() => id,
            Some(_) => return fail("Select a connected computer."),
        };
        if action == "importPackage" {
            let package = picked_package(request)?;
            *request = json!({ "action": "packageImport", "package": package });
        }
        self.bots_command_on(&device, request.take())
            .await
            .map(Some)
    }

    /// A paired device's `kickoff`, `packageExport` or `packageImport` for a bot of this computer.
    pub(super) async fn bot_across(&self, action: &str, request: &Value) -> R<Value> {
        let id = request["id"].as_str().unwrap_or_default();
        match action {
            "kickoff" => {
                // Whether a turn starts: the caller's reserved model request goes back when none does.
                let sent = self.kickoff_retry(id, request["asked"] == true).await?;
                let mut share = self.bots_share();
                share["kickoffSent"] = json!(sent);
                Ok(share)
            }
            "packageExport" => Ok(json!({ "package": bot_package::export(&self.bot_named(id)?)? })),
            "packageImport" => {
                self.import_package(&bot_package::parse(request["package"].clone())?)?;
                Ok(self.bots_share())
            }
            other => fail(format!("bots: no action {other}")),
        }
    }

    /// A new bot from `package`, its name made unique; nothing stays of one whose parts could not be written.
    pub(super) fn import_package(&self, package: &Package) -> R<()> {
        let base = package.name.trim().to_owned();
        let mut name = base.clone();
        let mut n = 2;
        while self.bots().find(&name).is_some() {
            name = format!("{base} {n}");
            n += 1;
        }
        let bot = self.create_bot(&name, None, None)?;
        if let Err(error) = bot_package::seed(Path::new(&bot.folder), &bot.name, package) {
            self.bots().remove(&bot.id).map_err(Fail::Tool)?;
            let _ = std::fs::remove_dir_all(&bot.folder);
            self.bots_changed();
            return Err(error);
        }
        self.change_bot(&bot.id, |record| {
            record.stale_days = package.stale_days.filter(|days| *days > 0.0);
        })?;
        Ok(())
    }
}

/// The package file the owner picked in `caller`'s window (`pickPackage`), read once.
pub(super) fn picked_package(request: &Value) -> R<Package> {
    let selected = request["caller"]
        .as_str()
        .zip(request["selectionId"].as_str());
    let Some(file) =
        selected.and_then(|(caller, id)| crate::fs::bot_package_pick::take(caller, id))
    else {
        return fail("Choose the bot package again.");
    };
    bot_package::read(file)
}
