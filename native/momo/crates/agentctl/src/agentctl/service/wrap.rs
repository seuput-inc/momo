//! The pieces of `src/shared/agent-control.ts`, `agent-control-contracts.ts`, `subagent-title-contracts.ts` and
//! `src/shared/schedules.ts` the service's texts read: how an agent's message is wrapped and read back, the task title
//! of a session an agent opened, the markers a message carries, and a schedule's frequency in words. The core has no
//! regex engine, so each pattern is read by hand.

use std::fmt::Write;

use super::js::{self, len16, slice16, trim, trim_start};
use super::text::saved_id;
use super::types::{ControlTab, HostBotCall, ScheduleEvent, ScheduleFrequency};

pub const AGENT_MESSAGE_TAG: &str = "momo-agent-message";
/// A card Momo raises itself starts with this; a card with it is never answerable by an agent.
pub const AGENT_CARD_PREFIX: &str = "[Momo] ";
/// Schedules an agent creates start with this.
pub const AGENT_SCHEDULE_PREFIX: &str = "[agent] ";

fn attribute_of(value: &str) -> String {
    js::collapse_spaces(value)
        .trim_matches(js::is_space)
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unescape_attribute(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostRoute<T> {
    pub bot: T,
    pub dispatch: Option<T>,
}

impl ControlTab {
    pub(super) fn wrap_message(&self, body: &str, from: &str, dispatch: Option<&str>) -> String {
        let session = self.session_path.as_deref().and_then(saved_id);
        let route = match &self.host_bot_call {
            Some(HostBotCall::Message(bot)) => Some(HostRoute {
                bot: bot.as_str(),
                dispatch,
            }),
            _ => None,
        };
        envelope(body, from, session, route)
    }
}

/// The text a session receives: `body` from the session titled `from` (empty when it has no title yet), whose saved
/// id is `session` (absent while it has no saved file). A body cannot carry its own wrapper.
pub fn wrap_agent_message(body: &str, from: &str, session: Option<&str>) -> String {
    envelope(body, from, session, None)
}

fn envelope(
    body: &str,
    from: &str,
    session: Option<&str>,
    route: Option<HostRoute<&str>>,
) -> String {
    let safe = body
        .replace(
            &format!("<{AGENT_MESSAGE_TAG}"),
            &format!("<\u{200b}{AGENT_MESSAGE_TAG}"),
        )
        .replace(
            &format!("</{AGENT_MESSAGE_TAG}"),
            &format!("</\u{200b}{AGENT_MESSAGE_TAG}"),
        );
    let mut out = format!("<{AGENT_MESSAGE_TAG} from=\"{}\"", attribute_of(from));
    if let Some(session) = session.filter(|id| !id.is_empty()) {
        write!(out, " session=\"{}\"", attribute_of(session)).unwrap();
        if let Some(route) = route {
            write!(
                out,
                " origin=\"host-routed\" bot=\"{}\"",
                attribute_of(route.bot)
            )
            .unwrap();
            if let Some(dispatch) = route.dispatch {
                write!(out, " dispatch=\"{}\"", attribute_of(dispatch)).unwrap();
            }
        }
    }
    write!(out, ">\n{safe}\n</{AGENT_MESSAGE_TAG}>").unwrap();
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct WrappedMessage<T = String> {
    /// The sending session's title; "" when it had none.
    pub from: T,
    /// The sending session's saved id; absent in a message written before it was carried.
    pub session: Option<T>,
    pub route: Option<HostRoute<T>>,
    pub body: T,
}

fn attribute<'a>(text: &'a str, prefix: &str) -> Option<(&'a str, &'a str)> {
    text.strip_prefix(prefix)?.split_once('"')
}

fn opening(text: &str) -> Option<WrappedMessage<&str>> {
    let (from, rest) = attribute(text, "<momo-agent-message from=\"")?;
    let (session, rest) =
        attribute(rest, " session=\"").map_or((None, rest), |(id, rest)| (Some(id), rest));
    let (route, rest) = match attribute(rest, " origin=\"host-routed\" bot=\"") {
        Some((bot, rest)) if !bot.is_empty() && session.is_some_and(|id| !id.is_empty()) => {
            let (dispatch, rest) = match attribute(rest, " dispatch=\"") {
                Some(("", _)) => return None,
                Some((id, rest)) => (Some(id), rest),
                None => (None, rest),
            };
            (Some(HostRoute { bot, dispatch }), rest)
        }
        _ => (None, rest),
    };
    Some(WrappedMessage {
        from,
        session,
        route,
        body: rest.strip_prefix(">\n")?,
    })
}

/// The parts of a wrapped message, either form; None for anything else (a person's own prompt).
pub fn parse_agent_message(text: &str) -> Option<WrappedMessage> {
    let header = opening(text)?;
    let body = header
        .body
        .strip_suffix(&format!("\n</{AGENT_MESSAGE_TAG}>"))?;
    Some(WrappedMessage {
        from: unescape_attribute(header.from),
        session: header
            .session
            .filter(|id| !id.is_empty())
            .map(unescape_attribute),
        route: header.route.map(|route| HostRoute {
            bot: unescape_attribute(route.bot),
            dispatch: route.dispatch.map(unescape_attribute),
        }),
        body: body.to_owned(),
    })
}

const TITLE_MAX_CHARS: usize = 120;
const TASK_TITLE_MAX: usize = 120;

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// `assignmentTitle`: the assignment's own `Title:` line (`/^\s*Title:[ \t]*(\S[^\n]*?)[ \t]*(?:\n|$)/`).
pub fn assignment_title(text: &str) -> Option<String> {
    let rest = trim_start(text).strip_prefix("Title:")?;
    let rest = rest.trim_start_matches(is_blank);
    if rest.chars().next().is_none_or(js::is_space) {
        return None;
    }
    let line = rest.split('\n').next().unwrap_or("");
    let title = line.trim_end_matches(is_blank);
    (len16(title) <= TITLE_MAX_CHARS).then(|| title.to_owned())
}

/// `stripTitlePrefix`: `text` without a leading `Title:` label (any case).
pub fn strip_title_prefix(text: &str) -> &str {
    let rest = trim_start(text);
    match rest.get(..6) {
        Some(label) if label.eq_ignore_ascii_case("title:") => {
            rest[6..].trim_start_matches(is_blank)
        }
        _ => text,
    }
}

/// `assignmentHeadline`: what a task message is about: its `Title:` line, else its first non-empty line.
pub fn assignment_headline(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    if let Some(title) = assignment_title(text) {
        return Some(title);
    }
    text.split('\n')
        .map(|line| trim(strip_title_prefix(line)))
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

/// What a session another session's agent opened is about, from the message it was opened with; None for a person's
/// own prompt.
pub fn agent_task_title(prompt: &str) -> Option<String> {
    let text = trim(prompt);
    let rest = opening(text)?.body;
    let body = rest
        .strip_suffix(&format!("\n</{AGENT_MESSAGE_TAG}>"))
        .unwrap_or(rest);
    let line = assignment_headline(body)?;
    Some(if len16(&line) > TASK_TITLE_MAX {
        format!("{}…", slice16(&line, 0, TASK_TITLE_MAX - 1))
    } else {
        line
    })
}

/// The marker of a message with a dispatch id (`[momo dispatch <id>:`).
pub fn dispatch_mark(dispatch: &str) -> String {
    format!("[momo dispatch {dispatch}:")
}

/// The marker of a message sent with a request id.
pub fn request_mark(id: &str) -> String {
    format!("[momo request {id}]")
}

/// The request a wrapped message's body carries in its closing marks (`with_dispatch`): its dispatch (`d3`), else its
/// request id; None for a message sent with neither.
pub fn message_request(body: &str) -> Option<String> {
    let mut request = None;
    for line in body.lines().rev() {
        if let Some(rest) = line.strip_prefix("[momo dispatch ") {
            return rest
                .split_once(':')
                .map(|(dispatch, _)| dispatch.to_owned());
        }
        match line
            .strip_prefix("[momo request ")
            .and_then(|rest| rest.strip_suffix(']'))
        {
            Some(id) if request.is_none() => request = Some(id.to_owned()),
            _ => break,
        }
    }
    request
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// When a schedule starts, in English for agents and logs.
pub fn describe_frequency(frequency: &ScheduleFrequency) -> String {
    match frequency {
        ScheduleFrequency::Interval { minutes } => format!("every {} min", js::number(*minutes)),
        ScheduleFrequency::Daily { time, days } => {
            let names: Vec<String> = days
                .iter()
                .map(|day| {
                    WEEKDAYS
                        .get(usize::from(*day))
                        .map_or_else(|| day.to_string(), |name| (*name).to_owned())
                })
                .collect();
            format!(
                "{} at {time}",
                if names.is_empty() {
                    "daily".to_owned()
                } else {
                    names.join(", ")
                }
            )
        }
        ScheduleFrequency::Once { at } => format!("once at {at}"),
        ScheduleFrequency::Cron { expr } => format!("on cron \"{expr}\""),
        ScheduleFrequency::Event { event, by } => with_deadline(
            match &**event {
                ScheduleEvent::Webhook { signed_by, .. } => match signed_by {
                    Some(sender) => format!("on a webhook call signed by {sender}"),
                    None => "on a webhook call".to_owned(),
                },
                ScheduleEvent::Github {
                    repo,
                    run: Some(run),
                    conclusion,
                    ..
                } => format!(
                    "when GitHub Actions run {} in {repo} finishes{}",
                    run.get("id")
                        .map(serde_json::Value::to_string)
                        .unwrap_or_default(),
                    conclusion
                        .as_ref()
                        .map(|conclusion| format!(" with {conclusion}"))
                        .unwrap_or_default()
                ),
                ScheduleEvent::Github {
                    repo,
                    events,
                    from,
                    contains,
                    label,
                    ..
                } => {
                    let filters: Vec<String> = [
                        from.as_ref()
                            .filter(|from| !from.is_empty())
                            .map(|from| format!("from {}", from.join(", "))),
                        label.as_ref().map(|label| format!("labeled {label}")),
                        contains
                            .as_ref()
                            .map(|text| format!("containing \"{text}\"")),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    let filters = if filters.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", filters.join(", "))
                    };
                    format!("on GitHub {} in {repo}{filters}", events.join("/"))
                }
                ScheduleEvent::Files { path } => format!("when files change under {path}"),
                ScheduleEvent::Git { repo, branch } => {
                    format!("on new commits to {branch} in {repo}")
                }
                ScheduleEvent::Session { events, folder } => {
                    let kinds: Vec<&str> = events
                        .iter()
                        .map(|kind| match kind.as_str() {
                            "waiting" => "waits for the owner",
                            "done" => "finishes a turn",
                            _ => "fails a turn",
                        })
                        .collect();
                    let folder = folder
                        .as_ref()
                        .filter(|folder| !folder.is_empty())
                        .map_or_else(String::new, |folder| {
                            format!(" in a folder containing {folder}")
                        });
                    format!("when a session {}{folder}", kinds.join(" or "))
                }
                ScheduleEvent::Email {
                    account,
                    from,
                    subject,
                    to,
                } => {
                    let filters: Vec<String> = [
                        from.as_ref()
                            .filter(|text| !text.is_empty())
                            .map(|text| format!("from {text}")),
                        to.as_ref()
                            .filter(|text| !text.is_empty())
                            .map(|text| format!("to {text}")),
                        subject
                            .as_ref()
                            .filter(|text| !text.is_empty())
                            .map(|text| format!("with \"{text}\" in the subject")),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    let filters = if filters.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", filters.join(", "))
                    };
                    format!("on new mail in {account}{filters}")
                }
                ScheduleEvent::Calendar { lead_minutes, .. } => {
                    format!("{lead_minutes} min before each calendar event")
                }
                ScheduleEvent::Telegram { account, .. } => {
                    format!("on a Telegram message through {account}")
                }
                ScheduleEvent::Discord { channel, .. } => {
                    format!("on a Discord message in {channel}")
                }
                ScheduleEvent::Slack { account, .. } => {
                    format!("when someone asks in Slack through {account}")
                }
                ScheduleEvent::Linear { handle, .. } => {
                    format!("when someone asks bot:{handle} in Linear")
                }
                ScheduleEvent::Google { lead_minutes, .. } => {
                    format!("{lead_minutes} min before each Google Calendar event")
                }
            },
            by.as_deref(),
        ),
    }
}

/// A wait's start: its event, once, by its deadline at the latest.
fn with_deadline(event: String, by: Option<&str>) -> String {
    match by {
        Some(by) => format!("{event}, once, by {by} at the latest"),
        None => event,
    }
}
