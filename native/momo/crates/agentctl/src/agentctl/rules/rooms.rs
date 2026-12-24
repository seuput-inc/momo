//! Who answers in a bot group's room: the `@name` parser, the reply modes and the hand-off budget
//! (control-tools.md › Bots, items and rooms › Groups and rooms). Pure and deterministic: no model decides who is
//! asked, and every chain of bots calling bots ends.

/// The address every member answers to, in the app's two languages.
pub const EVERYONE: [&str; 2] = ["all", "전체"];
/// How many times in a row one bot may call the next after an owner post (0: never): a new group's, and the owner's
/// highest choice. A group from before the setting stopped at the same depth.
pub const DEPTH_DEFAULT: u32 = 2;
pub const DEPTH_MAX: u32 = 5;
/// Members one turn may hand to: a new group's, and the owner's highest choice.
pub const HANDOFFS_DEFAULT: u32 = 3;
pub const HANDOFFS_MAX: u32 = 8;
/// Members the bots ask after one owner post, whatever the two settings multiply to.
pub const CHAIN_ASKS_MAX: usize = 32;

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

/// `text` in lower case with its code (fenced and inline) blanked: a quoted `@name` calls nobody.
fn spoken(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        out.push_str(&rest[..open]);
        let ticks = rest[open..].len() - rest[open..].trim_start_matches('`').len();
        let body = &rest[open + ticks..];
        // A run of the same length closes it; without one the ticks are plain text.
        let mut from = 0;
        let close = loop {
            let Some(at) = body[from..].find('`').map(|at| at + from) else {
                break None;
            };
            let run = body[at..].len() - body[at..].trim_start_matches('`').len();
            if run == ticks {
                break Some(at + run);
            }
            from = at + run;
        };
        out.push(' ');
        rest = &body[close.unwrap_or(0)..];
    }
    out.push_str(rest);
    out.to_lowercase()
}

/// Who a post calls by `@`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mentions {
    /// `@all` / `@전체`.
    pub everyone: bool,
    /// The named members' places in the list, in that list's order.
    pub members: Vec<usize>,
}

impl Mentions {
    pub fn any(&self) -> bool {
        self.everyone || !self.members.is_empty()
    }
}

/// The members of `names` that `text` calls. At each `@` the longest name wins (`@Ada Lovelace` is not Ada), a member
/// named like the everyone address is that member, and an `@` inside a word (an e-mail address) calls nobody.
pub fn mentions(text: &str, names: &[&str]) -> Mentions {
    let text = spoken(text);
    let lowered: Vec<String> = names
        .iter()
        .map(|name| name.trim().to_lowercase())
        .collect();
    let mut found = Mentions::default();
    let mut named = vec![false; names.len()];
    for (at, _) in text.match_indices('@') {
        if text[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
        {
            continue;
        }
        let rest = &text[at + 1..];
        let fits = |name: &str| !name.is_empty() && rest.strip_prefix(name).is_some_and(ends_name);
        let best = (0..lowered.len())
            .filter(|&index| fits(&lowered[index]))
            .max_by_key(|&index| (lowered[index].len(), std::cmp::Reverse(index)));
        match best {
            Some(index) => named[index] = true,
            None => found.everyone |= EVERYONE.iter().any(|name| fits(name)),
        }
    }
    found.members = (0..names.len()).filter(|&index| named[index]).collect();
    found
}

/// The members (by place) an owner's post asks: exactly those it mentions, everyone on `@all`; with no mention, who
/// the group's mode names (`all`, `mentions`: nobody, `bot:<id>`: that one).
pub fn repliers(mode: &str, ids: &[&str], called: &Mentions) -> Vec<usize> {
    if called.everyone {
        return (0..ids.len()).collect();
    }
    if !called.members.is_empty() {
        return called.members.clone();
    }
    match mode {
        "all" => (0..ids.len()).collect(),
        "mentions" => Vec::new(),
        other => (0..ids.len())
            .filter(|&index| other.strip_prefix("bot:") == Some(ids[index]))
            .collect(),
    }
}

/// What a bot's post may still hand off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Replies from the owner's post to this one (its first answer is 1; a bot's own unasked post 0).
    pub hops: u32,
    pub max_depth: u32,
    /// Members this turn handed to already, in any of its posts.
    pub handed: u32,
    pub max_handoffs: u32,
    /// Asks the bots made since the owner's post.
    pub chain: usize,
}

impl Budget {
    /// Members it may still call.
    pub fn left(&self) -> usize {
        if self.max_depth == 0 || self.hops > self.max_depth {
            return 0;
        }
        (self.max_handoffs.saturating_sub(self.handed) as usize)
            .min(CHAIN_ASKS_MAX.saturating_sub(self.chain))
    }
}

/// The members (by place) the bot at `author` hands to, never itself, in member order while its budget lasts.
pub fn handoffs(
    count: usize,
    author: Option<usize>,
    called: &Mentions,
    budget: Budget,
) -> Vec<usize> {
    let named: Vec<usize> = if called.everyone {
        (0..count).collect()
    } else {
        called.members.clone()
    };
    named
        .into_iter()
        .filter(|&index| Some(index) != author)
        .take(budget.left())
        .collect()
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
        for text in ["`@Ada`", "```\n@Ada @all\n```", "``a ` @Ada``"] {
            assert!(!mentions(text, &["Ada"]).any(), "{text}");
        }
        assert_eq!(named("a ` stray tick @Ada", &["Ada"]), [0]);
        assert_eq!(named("`x` @Ada `y`", &["Ada"]), [0]);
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
        assert!(asked("bot:gone", "hi").is_empty());
    }

    #[test]
    fn a_hand_off_never_calls_its_author_and_stops_at_every_limit() {
        let names = ["Ada", "Bo", "Cy", "Di"];
        let budget = Budget {
            hops: 1,
            max_depth: 2,
            handed: 0,
            max_handoffs: 3,
            chain: 0,
        };
        let to = |text: &str, budget: Budget| handoffs(4, Some(0), &mentions(text, &names), budget);
        assert_eq!(to("@Ada @Bo", budget), [1]);
        assert_eq!(to("@all", budget), [1, 2, 3]);
        assert_eq!(
            to(
                "@all",
                Budget {
                    max_handoffs: 2,
                    ..budget
                }
            ),
            [1, 2]
        );
        assert_eq!(
            to(
                "@all",
                Budget {
                    handed: 2,
                    ..budget
                }
            ),
            [1]
        );
        assert!(to("@all", Budget { hops: 3, ..budget }).is_empty());
        assert_eq!(to("@Bo", Budget { hops: 2, ..budget }), [1]);
        assert!(
            to(
                "@all",
                Budget {
                    max_depth: 0,
                    hops: 0,
                    ..budget
                }
            )
            .is_empty()
        );
        assert_eq!(
            to(
                "@all",
                Budget {
                    chain: CHAIN_ASKS_MAX - 1,
                    ..budget
                }
            ),
            [1]
        );
        assert!(
            to(
                "@all",
                Budget {
                    chain: CHAIN_ASKS_MAX,
                    ..budget
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn bots_that_always_call_each_other_stop() {
        // Every member answers every ask with `@all`, at the owner's highest settings.
        let names: Vec<String> = (0..8).map(|n| format!("Bot{n}x")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let called = mentions("@all", &names);
        let (mut open, mut chain) = (vec![(0usize, 1u32)], 0);
        let mut turns = 0;
        while let Some((bot, hops)) = open.pop() {
            turns += 1;
            assert!(turns <= CHAIN_ASKS_MAX + 1, "the chain does not end");
            let budget = Budget {
                hops,
                max_depth: DEPTH_MAX,
                handed: 0,
                max_handoffs: HANDOFFS_MAX,
                chain,
            };
            for next in handoffs(names.len(), Some(bot), &called, budget) {
                chain += 1;
                open.push((next, hops + 1));
            }
        }
        assert_eq!(chain, CHAIN_ASKS_MAX);
    }
}
