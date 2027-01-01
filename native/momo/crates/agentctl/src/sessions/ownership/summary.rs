//! Read-only previews. Only logical IDs and fixed reason codes leave this module.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HomeReason {
    NotSet,
    Unverified,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSummary {
    pub home: Option<String>,
    pub rooms: Vec<String>,
    pub other: Vec<String>,
    pub home_reason: Option<HomeReason>,
    #[serde(skip)]
    pub(crate) home_issue: Option<String>,
}

impl ChatSummary {
    fn new(reason: HomeReason) -> Self {
        Self {
            home: None,
            rooms: Vec::new(),
            other: Vec::new(),
            home_reason: Some(reason),
            home_issue: None,
        }
    }

    fn add(&mut self, id: String, home: bool, room: bool) {
        if home {
            if room || self.home.is_some() || self.home_reason == Some(HomeReason::Unverified) {
                self.home = None;
                self.home_reason = Some(HomeReason::Unverified);
            } else {
                self.home = Some(id);
                self.home_reason = None;
            }
        } else if room {
            self.rooms.push(id);
        } else {
            self.other.push(id);
        }
    }
}

/// Project a captured Bundle.chats without cloning the transcript or loading accounts.
/// The receiver still calls check before accepting a bundle.
pub fn summary(chats: &Value) -> io::Result<BTreeMap<String, ChatSummary>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Role<'a> {
        logical_id: &'a str,
        home: bool,
        room: bool,
    }

    let mut seen = BTreeSet::new();
    let mut result = BTreeMap::new();
    for (bot, rows) in chats.as_object().ok_or_else(invalid)? {
        if !valid_bot_id(bot) {
            return Err(invalid());
        }
        let mut entry = ChatSummary::new(HomeReason::NotSet);
        for row in rows.as_array().ok_or_else(invalid)? {
            let role = Role::deserialize(row).map_err(|_| invalid())?;
            if !valid_logical_id(role.logical_id) || !seen.insert(role.logical_id) {
                return Err(invalid());
            }
            entry.add(role.logical_id.to_owned(), role.home, role.room);
        }
        result.insert(bot.clone(), entry);
    }
    Ok(result)
}

/// Before capture, check registered identities using only journal headers. A missing,
/// hidden or conflicting Home cannot be replaced by a room or the latest other chat.
pub fn preview(
    ctx: &IpcContext,
    state: &HostState,
    bots: &[BotRecord],
) -> io::Result<BTreeMap<String, ChatSummary>> {
    inspect(
        ctx,
        state,
        bots,
        |bot| {
            Ok(ChatSummary::new(if unresolved_home(bot) {
                HomeReason::Unverified
            } else {
                HomeReason::NotSet
            }))
        },
        |entry, _, _, home, verified| {
            match verified {
                Ok(row) => entry.add(row.logical_id, home, row.room),
                Err(error) if home => {
                    entry.home_reason = Some(HomeReason::Unverified);
                    entry.home_issue = Some(HistoryIssue::reason(&error));
                }
                Err(error) => return Err(error),
            }
            Ok(())
        },
    )
}
