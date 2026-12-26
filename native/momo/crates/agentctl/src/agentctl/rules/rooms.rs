//! Who answers in a bot group's room: the `@name` parser, the reply modes and the loop guard
//! (control-tools.md › Bots, items and rooms › Groups and rooms). Pure and deterministic: no model decides who is
//! asked, and every chain of bots calling bots ends.

/// The address every member answers to, in the app's two languages.
pub const EVERYONE: [&str; 2] = ["all", "전체"];
/// Particles a Korean writer puts right after a name (`@에이다가`, `@Ada에게`), whole only.
const PARTICLES: &[&str] = &[
    "에게서",
    "한테서",
    "이랑은",
    "에게는",
    "한테는",
    "으로",
    "에게",
    "한테",
    "이랑",
    "까지",
    "부터",
    "처럼",
    "보다",
    "이나",
    "께서",
    "이야",
    "님이",
    "님은",
    "님께",
    "님",
    "씨",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "과",
    "와",
    "도",
    "만",
    "의",
    "랑",
    "야",
    "아",
    "께",
    "로",
];

/// Whether the name before `rest` ends there: no letter or digit follows, also not behind a `_` or a hyphen that joins
/// it (`@Ada_test` and `@Ada-2` are other names), or only a Korean particle does.
fn ends_name(rest: &str) -> bool {
    let word_ends = |text: &str| {
        let joined = text.trim_start_matches('_');
        let joined = joined.strip_prefix('-').unwrap_or(joined);
        joined
            .chars()
            .next()
            .is_none_or(|next| !next.is_alphanumeric())
    };
    word_ends(rest)
        || PARTICLES
            .iter()
            .any(|particle| rest.strip_prefix(particle).is_some_and(word_ends))
}

/// Fences and horizontal rules start with at least three marks, indented up to three spaces.
fn marker(line: &str) -> Option<(char, usize, &str)> {
    let plain = line.trim_start_matches(' ');
    let mark = plain.chars().next()?;
    if line.len() - plain.len() > 3 || !matches!(mark, '`' | '~' | '-' | '*' | '_') {
        return None;
    }
    let rest = plain.trim_start_matches(mark);
    let width = plain.len() - rest.len();
    (width >= 3).then_some((mark, width, rest.trim()))
}

/// Blank code byte for byte so mentions and dividers can both use the original offsets.
fn spoken(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut lines = text.split_inclusive('\n');
    let mut at = 0;
    while let Some(line) = lines.next() {
        let start = at;
        at += line.len();
        let Some((mark @ ('`' | '~'), width, info)) = marker(line) else {
            continue;
        };
        if mark == '`' && info.contains('`') {
            continue;
        }
        inline_prose(&text[out.len()..start], &mut out);
        for line in lines.by_ref() {
            at += line.len();
            if let Some((end, run, "")) = marker(line)
                && end == mark
                && run >= width
            {
                break;
            }
        }
        out.extend(std::iter::repeat_n(' ', at - start));
    }
    inline_prose(&text[out.len()..], &mut out);
    out
}

fn inline_prose(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        out.push_str(&rest[..open]);
        let ticks = rest[open..].len() - rest[open..].trim_start_matches('`').len();
        let body = &rest[open + ticks..];
        // A run of the same length closes it; without one the ticks are plain text.
        let mut from = 0;
        let close = loop {
            let Some(at) = body[from..].find('`').map(|at| at + from) else {
                break 0;
            };
            let run = body[at..].len() - body[at..].trim_start_matches('`').len();
            if run == ticks {
                break at + run;
            }
            from = at + run;
        };
        out.extend(std::iter::repeat_n(' ', ticks + close));
        rest = &body[close..];
    }
    out.push_str(rest);
}

/// A direct request and the owner's words on either side, as written in the reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Task<'a> {
    pub lead: &'a str,
    pub text: &'a str,
    tail: &'a str,
}

impl<'a> Task<'a> {
    fn new(text: &'a str, prose: &str, start: usize, last_call: usize, cards: &[usize]) -> Self {
        let mut task = Self {
            lead: text[..start].trim_end(),
            text: &text[start..],
            tail: "",
        };
        // A rule between two calls belongs to the brief. Only the first one after the last
        // real mention can return to the owner. Leave subsequent rules in the owner's text.
        let mut at = last_call;
        for line in text[last_call..].split_inclusive('\n') {
            let next = at + line.len();
            if matches!(marker(line), Some(('-' | '*' | '_', _, ""))) && &prose[at..next] == line {
                let tail = text[next..].trim();
                if !tail.is_empty() && !tail.starts_with('@') {
                    task.text = text[start..at].trim_end();
                    task.tail = tail;
                }
                return task;
            }
            at = next;
        }
        // A card between paragraphs can also separate the brief from the owner's answer.
        // Keep explicit dividers, code, and every call in a multi-member brief intact.
        if !cards.is_empty() {
            let mut units = text[..last_call].encode_utf16().count();
            for (index, ch) in text[last_call..].char_indices() {
                let at = last_call + index;
                if prose[at..].starts_with("\n\n") && cards.binary_search(&units).is_ok() {
                    let tail = text[at..].trim();
                    if !tail.is_empty() && !tail.starts_with('@') {
                        task.text = text[start..at].trim_end();
                        task.tail = tail;
                    }
                    break;
                }
                units += ch.len_utf16();
            }
        }
        task
    }

    pub fn owner_text(self) -> String {
        match (self.lead, self.tail) {
            ("", text) | (text, "") => text.to_owned(),
            (lead, tail) => format!("{lead}\n\n{tail}"),
        }
    }
}

/// Who a post calls by `@`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mentions<'a> {
    /// `@all` / `@전체`.
    pub everyone: bool,
    /// The named members' places in the list, in that list's order.
    pub members: Vec<usize>,
    /// Only the first call at a paragraph boundary can start a task.
    pub task: Option<Task<'a>>,
}

impl Mentions<'_> {
    pub fn any(&self) -> bool {
        self.everyone || !self.members.is_empty()
    }
}

/// The members of `names` that `text` calls. At each `@` the longest name wins (`@Ada Lovelace` is not Ada), a member
/// named like the everyone address is that member, and an `@` inside a word (an e-mail address) calls nobody.
pub fn mentions<'a>(text: &'a str, names: &[&str]) -> Mentions<'a> {
    mentions_with_cards(text, names, &[])
}

/// As for plain text, with the UTF-16 positions of inline cards in a completed answer.
pub fn mentions_with_cards<'a>(text: &'a str, names: &[&str], cards: &[usize]) -> Mentions<'a> {
    let plain = spoken(text);
    // Changing case can move an @ sign. Pair it with its place in the original text.
    let offsets = plain.match_indices('@').map(|(at, _)| at);
    let prose = plain.to_lowercase();
    let lowered: Vec<String> = names
        .iter()
        .map(|name| name.trim().to_lowercase())
        .collect();
    let mut found = Mentions::default();
    let mut named = vec![false; names.len()];
    let mut task_start = None;
    let mut last_call = None;
    for ((at, _), original) in prose.match_indices('@').zip(offsets) {
        if prose[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
        {
            continue;
        }
        let rest = &prose[at + 1..];
        let fits = |name: &str| !name.is_empty() && rest.strip_prefix(name).is_some_and(ends_name);
        let best = (0..lowered.len())
            .filter(|&index| fits(&lowered[index]))
            .max_by_key(|&index| (lowered[index].len(), std::cmp::Reverse(index)));
        let name = if let Some(index) = best {
            named[index] = true;
            &lowered[index][..]
        } else if let Some(name) = EVERYONE.into_iter().find(|name| fits(name)) {
            found.everyone = true;
            name
        } else {
            continue;
        };
        if last_call.replace(original).is_none() {
            // An inline mention, a Korean particle or a bare name is too ambiguous to split a post.
            let before = &text[..original];
            let after = &rest[name.len()..];
            let after = after.strip_prefix('님').unwrap_or(after);
            let task = after.strip_prefix([',', ':']).unwrap_or(after);
            let blank_line = before
                .strip_suffix('\n')
                .is_some_and(|s| s.trim_end_matches([' ', '\t', '\r']).ends_with('\n'));
            if (before.trim().is_empty() || blank_line)
                && task.starts_with(char::is_whitespace)
                && !task.trim().is_empty()
            {
                task_start = Some(original);
            }
        }
    }
    if let (Some(start), Some(last)) = (task_start, last_call) {
        found.task = Some(Task::new(text, &plain, start, last, cards));
    }
    found.members = (0..names.len()).filter(|&index| named[index]).collect();
    found
}

/// The member (by place) that leads a group whose mode names one (`bot:<id>`): that one, or the first member while the
/// group lists it no more (its computer is unpaired, or deleted it).
pub fn leader(mode: &str, ids: &[&str]) -> Option<usize> {
    let named = mode.strip_prefix("bot:")?;
    let at = ids.iter().position(|id| *id == named);
    at.or((!ids.is_empty()).then_some(0))
}

/// The members (by place) an owner's post asks: exactly those it mentions, everyone on `@all`; with no mention, who
/// the group's mode names (`all`, `mentions`: nobody, `bot:<id>`: its `leader`).
pub fn repliers(mode: &str, ids: &[&str], called: &Mentions<'_>) -> Vec<usize> {
    if called.everyone {
        return (0..ids.len()).collect();
    }
    if !called.members.is_empty() {
        return called.members.clone();
    }
    match mode {
        "all" => (0..ids.len()).collect(),
        "mentions" => Vec::new(),
        other => leader(other, ids).into_iter().collect(),
    }
}

/// How far the bots have called each other since the post a chain began with. Its limits follow the group's size.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chain {
    /// Replies from the owner's post to this one (its first answer is 1; a bot's own unasked post 0).
    pub hops: u32,
    /// Members (by place) the author called in this chain already, in any of its turns.
    pub called: Vec<usize>,
    /// Asks the bots made in it, together.
    pub asks: usize,
}

impl Chain {
    /// Asks the members of a group of `count` may still make: none once the chain is as long as a leader handing to
    /// every other member in turn and hearing back from each, and four a member in all.
    fn left(&self, count: usize) -> usize {
        if self.hops as usize > 2 * count.saturating_sub(1) {
            return 0;
        }
        (4 * count).saturating_sub(self.asks)
    }
}

/// The members (by place) the bot at `author` hands to: everyone it names but itself. **One bot calls another once in a
/// chain**, so work goes on (leader → A → B → leader) and an answer comes back (A → B → A), but the same call never
/// comes around again.
pub fn handoffs(
    count: usize,
    author: Option<usize>,
    called: &Mentions<'_>,
    chain: &Chain,
) -> Vec<usize> {
    let named: Vec<usize> = if called.everyone {
        (0..count).collect()
    } else {
        called.members.clone()
    };
    named
        .into_iter()
        .filter(|index| Some(*index) != author && !chain.called.contains(index))
        .take(chain.left(count))
        .collect()
}

/// The member (by place) that hears a post of the one at `author` that calls nobody, or nobody it may still call: the
/// group's `leader`. Nobody for the leader's own, which is for the owner, nor in a group without one. A report is no
/// call, so one the leader heard before in the chain holds none back: a member makes one per question it was asked,
/// and `Chain::left` bounds it with the calls.
pub fn reports_to(mode: &str, ids: &[&str], author: Option<usize>, chain: &Chain) -> Option<usize> {
    let lead = leader(mode, ids)?;
    (author? != lead && chain.left(ids.len()) > 0).then_some(lead)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(text: &str, names: &[&str]) -> Vec<usize> {
        mentions(text, names).members
    }

    #[test]
    fn an_at_name_calls_a_bot_only_as_a_whole_name() {
        assert_eq!(named("ask @Ada please", &["ada"]), [0]);
        assert_eq!(named("@ada.", &["Ada"]), [0]);
        assert!(!mentions("@adam and Ada", &["Ada"]).any());
        assert_eq!(named("hi @Ada Lovelace!", &["Ada", "Ada Lovelace"]), [1]);
        assert_eq!(named("@Ada, then @Bo and @ada", &["Bo", "Ada"]), [0, 1]);
        assert!(!mentions("mail me@ada.dev", &["Ada"]).any());
    }

    #[test]
    fn a_name_joined_to_more_by_an_underscore_or_a_hyphen_is_another_name() {
        let names = ["Ada", "Ada-2"];
        for other in [
            "@Ada_test",
            "@Ada__x",
            "@Ada-test",
            "@Ada-테스트",
            "@ada_2 hi",
        ] {
            assert!(named(other, &names).is_empty(), "{other}");
        }
        assert_eq!(named("@Ada-2 hi", &names), [1]);
        for ada in [
            "@Ada - hi",
            "@Ada-",
            "@Ada -hi",
            "_@Ada_ hi",
            "@Ada--hi",
            "@Ada, hi",
            "@Ada.",
        ] {
            assert_eq!(named(ada, &names), [0], "{ada}");
        }
    }

    #[test]
    fn a_korean_particle_after_the_name_still_calls_it() {
        for text in [
            "@에이다가 봐줘",
            "@에이다에게 물어봐",
            "@에이다님, 부탁",
            "@에이다는?",
        ] {
            assert_eq!(named(text, &["에이다"]), [0], "{text}");
        }
        assert_eq!(named("@Ada가 먼저", &["Ada"]), [0]);
        assert!(!mentions("@에이다스 신발", &["에이다"]).any());
        assert!(mentions("@전체에게 알림", &["에이다"]).everyone);
    }

    #[test]
    fn quoted_code_calls_nobody() {
        for text in [
            "`@Ada`",
            "```\n@Ada @all\n```",
            "``a ` @Ada``",
            "~~~md\n@Ada @all",
            "  ````md\n```\n@Ada @all\n````",
        ] {
            assert!(!mentions(text, &["Ada"]).any(), "{text}");
        }
        assert_eq!(named("a ` stray tick @Ada", &["Ada"]), [0]);
        assert_eq!(named("`x` @Ada `y`", &["Ada"]), [0]);
    }

    #[test]
    fn a_fenced_example_neither_calls_a_member_nor_ends_the_task() {
        for fence in ["```", "~~~"] {
            let example = format!("{fence}md\n\n@Bo example\n---\nexample only\n{fence}");
            let lead = format!("İstanbul.\n\n{example}");
            let task = format!("@Ada check this:\n\n{example}\n\nReport back.");
            let tail = format!("Which one?\n\n{example}");
            let text = format!("{lead}\n\n{task}\n\n---\n\n{tail}");
            let found = mentions(&text, &["Ada", "Bo"]);
            assert_eq!(found.members, [0], "{text}");
            let parts = found.task.unwrap();
            assert_eq!(parts.lead, lead);
            assert_eq!(parts.text, task);
            assert_eq!(parts.tail, tail);
        }
    }

    #[test]
    fn a_divider_between_calls_stays_with_both_tasks() {
        let tasks = "@Ada check.\n\n---\n\n@Bo verify.";
        let names = ["Ada", "Bo"];
        assert_eq!(mentions(tasks, &names).task.unwrap().text, tasks);
        for divider in ["---", "***", "___"] {
            let text = format!(
                "Progress.\n\n{tasks}\r\n\r\n  {divider}  \r\n\r\nPick one.\n\n---\n\nMore."
            );
            let found = mentions(&text, &names);
            assert_eq!(found.members, [0, 1]);
            let task = found.task.unwrap();
            assert_eq!(task.text, tasks);
            assert_eq!(task.owner_text(), "Progress.\n\nPick one.\n\n---\n\nMore.");
        }
    }

    #[test]
    fn a_task_alone_keeps_its_paragraphs_without_an_empty_owner_answer() {
        let task =
            "@Bo review both.\n\n1. Read this.\n2. Read that.\n\n- Send details.\n- Report back.";
        for padding in ["", "  ", " \r\n\r\n", "\n\n  "] {
            let text = format!("{padding}{task}");
            let parts = mentions(&text, &["Bo"]).task.unwrap();
            assert_eq!(parts.text, task);
            assert!(parts.owner_text().is_empty());
        }
    }

    #[test]
    fn only_a_first_call_addressed_at_a_paragraph_boundary_starts_a_task() {
        let names = ["Ada", "Ada Lovelace", "Bo", "에이다"];
        let task = |text: &str| mentions(text, &names).task.map(|task| task.text.to_owned());
        for call in [
            "@aDA Lovelace, check",
            "@Bo: check",
            "@에이다 확인해 줘",
            "@에이다님, 확인해 주세요",
            "@전체 확인",
            "@all go",
        ] {
            assert_eq!(task(call).as_deref(), Some(call));
            let text = format!("İstanbul. `@Bo` mail@ada.dev\n```\n\n@Bo code\n```\r\n\r\n{call}");
            assert_eq!(task(&text).as_deref(), Some(call));
        }
        for text in [
            "Ada has the file.",
            "Done. @Bo check",
            "Done.\n@Bo check",
            "Done.\n\n@Ada",
            "Done.\n\n@에이다가 확인했습니다.",
            "Done.\n\n@에이다님이 확인했습니다.",
            "Done.\n\n@Bo_test check",
            "Done.\n\n@Unknown ask @Bo",
            "Done.\n\n> @Bo quoted",
            "Done.\n```\n\n@Bo code\n```",
            "Talk to @Ada.\n\n@Bo check",
        ] {
            assert_eq!(task(text), None, "{text}");
        }
    }

    #[test]
    fn everyone_is_an_address_unless_a_member_has_that_name() {
        for text in ["@all go", "@전체 시작", "@ALL"] {
            assert!(mentions(text, &["Ada"]).everyone, "{text}");
        }
        assert!(!mentions("@allen", &["Ada"]).any());
        let taken = mentions("@all", &["Ada", "All"]);
        assert!(!taken.everyone);
        assert_eq!(taken.members, [1]);
    }

    #[test]
    fn mentions_decide_who_answers_and_the_mode_only_without_one() {
        let names = ["Ada", "Bo", "Cy"];
        let ids = ["b1", "b2", "b3"];
        let asked = |mode: &str, text: &str| repliers(mode, &ids, &mentions(text, &names));
        for mode in ["all", "mentions", "bot:b1"] {
            assert_eq!(asked(mode, "@bo @Cy hi"), [1, 2], "{mode}");
            assert_eq!(asked(mode, "@all hi"), [0, 1, 2], "{mode}");
        }
        assert_eq!(asked("all", "hi"), [0, 1, 2]);
        assert_eq!(asked("bot:b2", "hi"), [1]);
        assert!(asked("mentions", "hi").is_empty());
        // A leader the group lists no more (its computer is unpaired): the first member answers for it.
        assert_eq!(asked("bot:gone", "hi"), [0]);
        assert!(repliers("bot:gone", &[], &Mentions::default()).is_empty());
    }

    /// Runs a group of `count` from member 0's first answer: `says` names whom a bot calls on its nth turn. The calls.
    fn run(count: usize, says: impl Fn(usize, usize) -> Vec<usize>) -> Vec<(usize, usize)> {
        let mut calls: Vec<(usize, usize)> = Vec::new();
        let mut turns = vec![0; count];
        let mut open = std::collections::VecDeque::from([(0, 1)]);
        while let Some((bot, hops)) = open.pop_front() {
            turns[bot] += 1;
            let mine = calls.iter().filter(|(from, _)| *from == bot);
            let chain = Chain {
                hops,
                called: mine.map(|(_, to)| *to).collect(),
                asks: calls.len(),
            };
            let named = Mentions {
                members: says(bot, turns[bot]),
                ..Mentions::default()
            };
            for next in handoffs(count, Some(bot), &named, &chain) {
                calls.push((bot, next));
                open.push_back((next, hops + 1));
            }
        }
        calls
    }

    #[test]
    fn one_answer_calls_every_member_it_names_but_its_author() {
        let names = ["Ada", "Bo", "Cy", "Di", "Ed", "Flo"];
        let to = |text: &str| {
            let first = Chain {
                hops: 1,
                ..Chain::default()
            };
            handoffs(6, Some(0), &mentions(text, &names), &first)
        };
        assert_eq!(to("@Ada @Bo"), [1]);
        assert_eq!(to("@Bo @Cy @Di @Ed"), [1, 2, 3, 4]);
        assert_eq!(to("@all"), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn work_goes_through_the_group_and_back_to_its_leader() {
        // Leader → A → B → leader.
        assert_eq!(
            run(3, |bot, turn| match (bot, turn) {
                (0, 1) => vec![1],
                (1, _) => vec![2],
                (2, _) => vec![0],
                _ => vec![],
            }),
            [(0, 1), (1, 2), (2, 0)]
        );
        // The leader hands to each in turn and hears back from every one.
        for count in 2..=32 {
            let calls = run(count, |bot, turn| match bot {
                0 if turn < count => vec![turn],
                0 => vec![],
                _ => vec![0],
            });
            assert_eq!(calls.len(), 2 * (count - 1), "{count} members");
        }
    }

    #[test]
    fn two_bots_that_keep_calling_each_other_stop_after_one_answer() {
        for count in [2, 5, 32] {
            let calls = run(count, |bot, _| vec![1 - bot]);
            assert_eq!(calls, [(0, 1), (1, 0)], "{count} members");
        }
    }

    #[test]
    fn a_member_reports_to_the_leader_and_the_leader_to_nobody() {
        let ids = ["b1", "b2", "b3"];
        let to = |mode: &str, author, hops, asks| {
            let chain = Chain {
                hops,
                called: vec![0],
                asks,
            };
            reports_to(mode, &ids, author, &chain)
        };
        assert_eq!(to("bot:b1", Some(1), 2, 1), Some(0));
        assert_eq!(to("bot:b1", Some(0), 2, 1), None);
        assert_eq!(to("bot:b1", None, 2, 1), None);
        // The leader the group lists no more: the first member stands in, and hears itself as little.
        assert_eq!(to("bot:gone", Some(2), 0, 0), Some(0));
        assert_eq!(to("bot:gone", Some(0), 0, 0), None);
        for mode in ["all", "mentions"] {
            assert_eq!(to(mode, Some(1), 0, 0), None, "{mode}");
        }
        // The chain's own ends hold.
        assert_eq!(to("bot:b1", Some(1), 5, 1), None);
        assert_eq!(to("bot:b1", Some(1), 2, 12), None);
    }

    #[test]
    fn every_chain_ends_by_the_groups_size() {
        for count in 1..=32 {
            // Every member answers every ask by calling everyone, or the next one round the ring.
            let all = run(count, |_, _| (0..count).collect());
            assert!(all.len() <= 4 * count, "{count}: {}", all.len());
            assert!(all.len() >= count - 1);
            let ring = run(count, |bot, _| vec![(bot + 1) % count]);
            assert_eq!(ring.len(), if count == 1 { 0 } else { count }, "{count}");
        }
        // The length holds by itself, also when the room no longer keeps the chain's first posts.
        let everyone = mentions("@all", &[]);
        let at = |hops| Chain {
            hops,
            ..Chain::default()
        };
        assert_eq!(handoffs(3, Some(0), &everyone, &at(4)), [1, 2]);
        assert!(handoffs(3, Some(0), &everyone, &at(5)).is_empty());
    }
}
