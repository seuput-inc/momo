//! Smart pool distribution (#165): which model of a role pool a fresh worker takes (main's
//! `AccountsCoreBridge.workerSelection`, hub kind `distribution`, method `pick`). Main measures each healthy pool
//! model (its account group's best normalized headroom, heat, running load and free accounts) and asks; the rules are
//! here. Quota headroom normalized to 0..1 and capped at "roomy" (no reset-period divisor, so a 5h provider and a 7d one
//! compare on what they have left), minus the running load on the model's accounts, with the task's nature as a soft
//! preference; a tie goes round robin by slot.
//!
//! `pick {role?, nature?, slot, candidates: [{headroom?, hot, load, capacity, modelId?, effort?}]}` → the index of the
//! chosen candidate (null for none).

use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::hub::{Kind, Outcome, params};

/// Room at or above this is simply roomy: two models both past it share work by load and turn (#161: Gemini at 95% left
/// must not take every worker from Opus at 50%), and only a model running lower falls behind.
pub const ROOMY_HEADROOM: f64 = 0.5;
/// What a model's accounts have left when no reading exists yet: neither preferred nor avoided.
pub const UNKNOWN_HEADROOM: f64 = 0.5;
/// The score one running worker takes from its model's accounts (divided over the accounts that share it).
pub const LOAD_PENALTY: f64 = 0.15;
/// A model with a 5h, daily, weekly or monthly window at 85% or more (`rotation::hot_window`) stays behind any cooler
/// one with room.
pub const HOT_PENALTY: f64 = 0.4;
/// The task-nature preference: enough to break a near tie, never to beat real headroom or load.
pub const NATURE_BONUS: f64 = 0.1;
/// Below this headroom, or at this load per account, a preferred model gets no bonus.
pub const PREFERENCE_MIN_HEADROOM: f64 = 0.3;
pub const PREFERENCE_MAX_LOAD: f64 = 2.0;
/// Scores closer than this are a tie, broken by turn.
const SCORE_EPSILON: f64 = 1e-6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Nature {
    Complex,
    Light,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Strong,
    Standard,
    Light,
}

/// `pro` as a word's end (`pro\b`): the next character is not an ASCII word character.
fn pro_word(id: &str) -> bool {
    id.match_indices("pro").any(|(at, _)| {
        id.as_bytes()
            .get(at + 3)
            .is_none_or(|next| !(next.is_ascii_alphanumeric() || *next == b'_'))
    })
}

/// A model's weight class from its id and effort: a heuristic, no catalog.
pub fn model_tier(model_id: Option<&str>, effort: Option<&str>) -> Tier {
    let id = model_id.unwrap_or_default().to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| id.contains(word));
    if has(&["haiku", "flash", "nano", "lite", "small", "fast"])
        || id
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == "mini")
    {
        return Tier::Light;
    }
    if has(&["opus", "fable", "ultra", "-pro", "codex", "large"]) || pro_word(&id) {
        return Tier::Strong;
    }
    match effort.unwrap_or_default().to_lowercase().as_str() {
        "high" | "xhigh" | "max" => Tier::Strong,
        "low" | "minimal" | "none" => Tier::Light,
        _ => Tier::Standard,
    }
}

/// The nature a route asks for: its own, else the default preference for its role.
pub fn route_nature(role: Option<&str>, nature: Option<Nature>) -> Option<Nature> {
    nature.or(match role {
        Some("fastHelper") => Some(Nature::Light),
        Some("review" | "design") => Some(Nature::Complex),
        _ => None,
    })
}

/// The preference of `nature` for a model of `tier`, before the guard of [`candidate_score`].
pub fn nature_affinity(nature: Option<Nature>, tier: Tier) -> f64 {
    match (nature, tier) {
        (None, _) => 0.0,
        (Some(Nature::Complex), Tier::Strong) => 1.0,
        (Some(Nature::Complex), Tier::Light) => -1.0,
        (Some(Nature::Complex), Tier::Standard) => 0.0,
        (Some(Nature::Light), Tier::Light) => 1.0,
        (Some(Nature::Light), Tier::Strong) => -0.5,
        (Some(Nature::Light), Tier::Standard) => 0.5,
    }
}

/// What main measured of one pool model.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    /// The best normalized room left among the model's available accounts (0..1), none when none is measured.
    #[serde(default)]
    pub headroom: Option<f64>,
    /// Whether every measured account of the model is hot (a 5h or long window ≥ 85%, `rotation::hot_window`).
    #[serde(default)]
    pub hot: bool,
    /// Workers running or just assigned on the model's accounts.
    #[serde(default)]
    pub load: f64,
    /// The model's accounts that can take a worker now (at least 1).
    #[serde(default)]
    pub capacity: f64,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

impl Candidate {
    /// A role model gets the best available headroom. Only measured routes vote
    /// on heat. Multiple sign-ins on a profile share its running worker count.
    pub(super) fn group<'a>(
        selection: &crate::accounts::AccountModelRef,
        routes: impl Iterator<Item = (&'a str, Option<(f64, bool)>)>,
        load: &std::collections::BTreeMap<String, usize>,
    ) -> Self {
        let mut accounts = std::collections::BTreeSet::new();
        let mut facts = Self {
            model_id: Some(selection.model_id.clone()),
            effort: selection.effort.clone(),
            ..Default::default()
        };
        for (id, reading) in routes {
            if accounts.insert(id) {
                facts.load += load.get(id).copied().unwrap_or_default() as f64;
                facts.capacity += 1.;
            }
            if let Some((room, hot)) = reading {
                facts.hot = (facts.headroom.is_none() || facts.hot) && hot;
                facts.headroom = Some(room.max(facts.headroom.unwrap_or_default()));
            }
        }
        facts
    }
}

/// Standalone image tools authorize each metered account separately.
pub fn candidate_for(
    selection: &crate::accounts::AccountModelRef,
    usage: &[super::UsageEntry],
    now: u64,
    load: f64,
) -> Candidate {
    use super::{UsageState, rotation::relevant_windows};
    let id = &selection.account_id;
    let model = crate::agent::concrete_model(&selection.model_id);
    let provider = selection.sub_provider.as_deref();
    let mut facts = Candidate {
        model_id: model.map(str::to_owned),
        effort: selection.effort.clone(),
        capacity: 1.0,
        load,
        ..Default::default()
    };
    for entry in usage
        .iter()
        .filter(|e| &e.account_id == id && provider.is_none_or(|p| e.provider == p))
    {
        if entry.state == UsageState::AuthExpired
            || entry.cooldown_until_ms.is_some_and(|end| end > now)
        {
            facts.hot = true;
            facts.headroom = Some(0.);
        } else if entry.state == UsageState::Ok {
            for window in relevant_windows(entry, model) {
                let Some(used) = window.used else { continue };
                let used = if window.resets_at_ms.is_some_and(|end| end <= now) {
                    0.
                } else {
                    used.clamp(0., 1.)
                };
                facts.hot |= super::rotation::hot_window(window.kind, used);
                facts.headroom = Some(facts.headroom.unwrap_or(1.).min(1. - used));
            }
        }
    }
    facts
}

pub fn candidate_score(facts: &Candidate, nature: Option<Nature>) -> f64 {
    let headroom = facts.headroom.unwrap_or(UNKNOWN_HEADROOM);
    let per_account = facts.load / facts.capacity.max(1.0);
    let mut score = headroom.min(ROOMY_HEADROOM)
        - LOAD_PENALTY * per_account
        - if facts.hot { HOT_PENALTY } else { 0.0 };
    let roomy =
        !facts.hot && headroom >= PREFERENCE_MIN_HEADROOM && per_account < PREFERENCE_MAX_LOAD;
    let affinity = nature_affinity(
        nature,
        model_tier(facts.model_id.as_deref(), facts.effort.as_deref()),
    );
    // A preferred model short on quota or busy gets no pull; a disfavored one is never pushed further down than that.
    if (affinity > 0.0 && roomy) || affinity < 0.0 {
        score += NATURE_BONUS * affinity;
    }
    score
}

/// The index of the candidate a worker of `role` in `slot` takes: the best score, a tie to the next in turn from
/// `slot`. None for an empty pool.
pub fn pick(
    role: Option<&str>,
    nature: Option<Nature>,
    slot: u64,
    candidates: &[Candidate],
) -> Option<usize> {
    let len = candidates.len();
    if len == 0 {
        return None;
    }
    let wanted = route_nature(role, nature);
    let start = (slot % len as u64) as usize;
    let turn = |index: usize| (index + len - start) % len;
    let scores: Vec<f64> = candidates
        .iter()
        .map(|candidate| candidate_score(candidate, wanted))
        .collect();
    (0..len).reduce(|best, index| {
        let gap = scores[index] - scores[best];
        let better = if gap.abs() > SCORE_EPSILON {
            gap > 0.0
        } else {
            turn(index) < turn(best)
        };
        if better { index } else { best }
    })
}

// ---- the hub kind -------------------------------------------------------------------------------------------------

pub const KIND: Kind = Kind {
    name: "distribution",
    open: |_, _, _| Ok(()),
    call,
    close: |_| {},
};

#[derive(Deserialize)]
struct Pick {
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    nature: Option<Nature>,
    #[serde(default)]
    slot: u64,
    candidates: Vec<Candidate>,
}

fn call(_: u64, method: &str, raw: &RawValue) -> Outcome {
    match method {
        "pick" => Outcome::Now(params::<Pick>(raw).map(|asked| {
            pick(
                asked.role.as_deref(),
                asked.nature,
                asked.slot,
                &asked.candidates,
            )
            .map_or(Value::Null, Value::from)
        })),
        _ => Outcome::fault("no_method", format!("distribution has no {method}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, headroom: Option<f64>, load: f64) -> Candidate {
        Candidate {
            headroom,
            load,
            capacity: 1.0,
            model_id: Some(id.into()),
            ..Candidate::default()
        }
    }

    #[test]
    fn worker_pool_uses_best_headroom_and_all_measured_heat_and_counts_load_once() {
        let model =
            serde_json::from_value(serde_json::json!({"accountId":"first","modelId":"model"}))
                .unwrap();
        let load = std::collections::BTreeMap::from([("first".to_owned(), 2), ("other".into(), 3)]);
        let group = |hot| {
            Candidate::group(
                &model,
                [
                    ("first", Some((0.1, true))),
                    ("other", None),
                    ("first", Some((0.14, hot))),
                ]
                .into_iter(),
                &load,
            )
        };
        let selected = group(false);
        assert_eq!(selected.headroom, Some(0.14));
        assert_eq!(selected.capacity, 2.);
        assert_eq!(selected.load, 5.);
        assert!(!selected.hot);
        assert!(group(true).hot);
    }

    #[test]
    fn tiers_read_the_model_id_then_the_effort() {
        for id in [
            "claude-haiku-4-5",
            "gemini-2.5-flash",
            "gpt-5-mini",
            "gpt-5-nano",
            "flash-lite",
            "small",
            "fast-x",
            "codex-mini",
        ] {
            assert_eq!(model_tier(Some(id), Some("max")), Tier::Light, "{id}");
        }
        for id in [
            "claude-opus-4-5",
            "claude-fable-5-2",
            "ultra-1",
            "gpt-5-pro",
            "pro-preview",
            "gpt-5-codex",
            "mistral-large",
            "PRO",
        ] {
            assert_eq!(model_tier(Some(id), Some("low")), Tier::Strong, "{id}");
        }
        // `pro` must end a word: neither `prompt` nor `pro_x` (`_` is a word character).
        assert_eq!(model_tier(Some("prompt-model"), None), Tier::Standard);
        assert_eq!(model_tier(Some("pro_x"), None), Tier::Standard);
        assert_eq!(model_tier(Some("pro2"), None), Tier::Standard);
        for effort in ["high", "XHigh", "max"] {
            assert_eq!(
                model_tier(Some("claude-sonnet-4-5"), Some(effort)),
                Tier::Strong
            );
        }
        for effort in ["low", "minimal", "none"] {
            assert_eq!(model_tier(Some("gpt-5"), Some(effort)), Tier::Light);
        }
        assert_eq!(
            model_tier(Some("claude-sonnet-4-5"), Some("medium")),
            Tier::Standard
        );
        assert_eq!(model_tier(None, None), Tier::Standard);
        assert_eq!(model_tier(Some("gemini-ultra"), None), Tier::Strong);
    }

    #[test]
    fn the_fast_helper_defaults_to_light_work() {
        assert_eq!(route_nature(Some("fastHelper"), None), Some(Nature::Light));
        assert_eq!(
            route_nature(Some("fastHelper"), Some(Nature::Complex)),
            Some(Nature::Complex)
        );
        assert_eq!(route_nature(Some("worker"), None), None);
        assert_eq!(route_nature(None, None), None);
    }

    #[test]
    fn affinity_pulls_toward_the_tier_the_nature_suits() {
        use Nature::*;
        use Tier::*;
        let cases = [
            (None, Strong, 0.0),
            (Some(Complex), Strong, 1.0),
            (Some(Complex), Standard, 0.0),
            (Some(Complex), Tier::Light, -1.0),
            (Some(Nature::Light), Tier::Light, 1.0),
            (Some(Nature::Light), Standard, 0.5),
            (Some(Nature::Light), Strong, -0.5),
        ];
        for (nature, tier, want) in cases {
            assert_eq!(nature_affinity(nature, tier), want, "{nature:?} {tier:?}");
        }
    }

    #[test]
    fn headroom_is_capped_at_roomy_and_load_and_heat_cost() {
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} != {b}");
        // #161: 95% left and 50% left both read as roomy.
        close(
            candidate_score(&model("gemini", Some(0.95), 0.0), None),
            0.5,
        );
        close(candidate_score(&model("opus", Some(0.5), 0.0), None), 0.5);
        close(candidate_score(&model("x", Some(0.2), 0.0), None), 0.2);
        // No reading: neither preferred nor avoided.
        close(candidate_score(&model("x", None, 0.0), None), 0.5);
        // Load is divided over the free accounts; capacity never reads below one.
        let mut shared = model("x", Some(0.9), 2.0);
        shared.capacity = 2.0;
        close(candidate_score(&shared, None), 0.5 - 0.15);
        shared.capacity = 0.0;
        close(candidate_score(&shared, None), 0.5 - 0.3);
        let mut hot = model("x", Some(0.9), 0.0);
        hot.hot = true;
        close(candidate_score(&hot, None), 0.5 - 0.4);
    }

    #[test]
    fn a_preferred_model_gets_its_pull_only_with_room_and_little_load() {
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} != {b}");
        let complex = Some(Nature::Complex);
        close(
            candidate_score(&model("opus", Some(0.9), 0.0), complex),
            0.6,
        );
        // Under 30% headroom: no pull.
        close(
            candidate_score(&model("opus", Some(0.29), 0.0), complex),
            0.29,
        );
        // At exactly 30%: pull.
        close(
            candidate_score(&model("opus", Some(0.3), 0.0), complex),
            0.4,
        );
        // Two workers per account: no pull.
        close(
            candidate_score(&model("opus", Some(0.9), 2.0), complex),
            0.5 - 0.3,
        );
        // Hot: no pull.
        let mut hot = model("opus", Some(0.9), 0.0);
        hot.hot = true;
        close(candidate_score(&hot, complex), 0.1);
        // A disfavored model is pushed down whatever its room.
        close(
            candidate_score(&model("haiku", Some(0.1), 5.0), complex),
            0.1 - 0.75 - 0.1,
        );
        close(
            candidate_score(&model("opus", Some(0.9), 0.0), Some(Nature::Light)),
            0.45,
        );
        // An unknown reading counts as half: enough room for the pull.
        close(candidate_score(&model("opus", None, 0.0), complex), 0.6);
    }

    #[test]
    fn the_best_score_wins_and_a_tie_goes_round_robin_by_slot() {
        assert_eq!(pick(Some("worker"), None, 0, &[]), None);
        let tied = [
            model("a", Some(0.9), 0.0),
            model("b", Some(0.6), 0.0),
            model("c", None, 0.0),
        ];
        let picks: Vec<_> = (0..6)
            .map(|slot| pick(Some("worker"), None, slot, &tied))
            .collect();
        assert_eq!(picks, [0, 1, 2, 0, 1, 2].map(Some));
        // Load breaks the tie: the free model takes the worker whatever the slot.
        let busy = [model("a", Some(0.9), 1.0), model("b", Some(0.6), 0.0)];
        for slot in 0..4 {
            assert_eq!(pick(Some("worker"), None, slot, &busy), Some(1));
        }
        // A low model falls behind a roomy one.
        let low = [model("a", Some(0.1), 0.0), model("b", Some(0.6), 0.0)];
        assert_eq!(pick(Some("worker"), None, 0, &low), Some(1));
        // Within the epsilon is still a tie, by turn.
        let near = [
            model("a", Some(0.2), 0.0),
            model("b", Some(0.2 + 1e-9), 0.0),
        ];
        assert_eq!(pick(Some("worker"), None, 0, &near), Some(0));
        assert_eq!(pick(Some("worker"), None, 1, &near), Some(1));
    }

    #[test]
    fn routing_distinguishes_gemini_pro_from_a_mini_model() {
        assert_eq!(model_tier(Some("google/gemini-pro"), None), Tier::Strong);
        assert_eq!(model_tier(Some("gemini-mini"), None), Tier::Light);
        assert_eq!(model_tier(Some("gemini-flash"), None), Tier::Light);
    }

    #[test]
    fn routing_keeps_design_and_review_on_strong_candidates_when_roomy() {
        let pool = [
            model("small", Some(0.8), 0.0),
            model("large", Some(0.8), 0.0),
        ];
        for role in ["review", "design"] {
            assert_eq!(pick(Some(role), None, 0, &pool), Some(1));
        }
        assert_eq!(pick(Some("worker"), None, 0, &pool), Some(0));
        assert_eq!(pick(Some("fastHelper"), None, 1, &pool), Some(0));
    }

    #[test]
    fn the_nature_breaks_a_near_tie_and_the_fast_helper_leans_light() {
        let pool = [
            model("claude-opus-4-5", Some(0.9), 0.0),
            model("claude-haiku-4-5", Some(0.9), 0.0),
        ];
        for slot in 0..2 {
            assert_eq!(
                pick(Some("worker"), Some(Nature::Complex), slot, &pool),
                Some(0)
            );
            assert_eq!(
                pick(Some("worker"), Some(Nature::Light), slot, &pool),
                Some(1)
            );
            assert_eq!(pick(Some("fastHelper"), None, slot, &pool), Some(1));
        }
        // A model at two workers per account loses its pull, and the load decides.
        let busy = [
            model("claude-opus-4-5", Some(0.9), 2.0),
            model("claude-haiku-4-5", Some(0.9), 0.0),
        ];
        assert_eq!(
            pick(Some("worker"), Some(Nature::Complex), 0, &busy),
            Some(1)
        );
    }

    #[test]
    fn the_hub_kind_answers_pick_with_an_index() {
        let raw = RawValue::from_string(
            r#"{"role":"worker","nature":"complex","slot":1,"candidates":[
                {"headroom":0.9,"hot":false,"load":0,"capacity":1,"modelId":"claude-haiku-4-5"},
                {"headroom":null,"hot":false,"load":0,"capacity":1,"modelId":"claude-opus-4-5","effort":"high"}]}"#
                .into(),
        )
        .unwrap();
        match call(0, "pick", &raw) {
            Outcome::Now(Ok(value)) => assert_eq!(value, Value::from(1)),
            _ => panic!("pick answers now"),
        }
        let empty = RawValue::from_string(r#"{"candidates":[]}"#.into()).unwrap();
        match call(0, "pick", &empty) {
            Outcome::Now(Ok(value)) => assert_eq!(value, Value::Null),
            _ => panic!("pick answers now"),
        }
        assert!(matches!(
            call(0, "score", &empty),
            Outcome::Now(Err(fault)) if fault.code == "no_method"
        ));
    }
}
