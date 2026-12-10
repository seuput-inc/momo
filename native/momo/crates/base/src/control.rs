//! What `momo-core`'s `control` shares with this crate (`momo-core` re-exports it there).

pub mod js;

use crate::hub::{Kind, Outcome};

/// Main installs this immutable decision table before dispatch, including for web and paired callers.
pub const HOST_COMMANDS: Kind = Kind {
    name: "hostCommands",
    open: |_, _, _| Ok(()),
    close: |_| {},
    call: |_, method, _| {
        if method != "refusals" {
            return Outcome::fault(
                "unknown_method",
                format!("Unknown host commands method: {method}"),
            );
        }
        Outcome::ok(&[TURN_SCOPE, STANDING_SECTIONS].map(|kind| {
            let error = format!(
                "{kind} is sent only by Momo itself, never from a window, a page or a paired device."
            );
            (kind, error)
        }))
    },
};

pub const TURN_SCOPE: &str = "agent_turn_scope";
pub const STANDING_SECTIONS: &str = "standing_sections_set";

/// Whether `given` is the token, in time that does not depend on where they differ.
pub fn token_matches(given: Option<String>, expected: &str) -> bool {
    let Some(given) = given else {
        return false;
    };
    if given.len() != expected.len() {
        return false;
    }
    given
        .bytes()
        .zip(expected.bytes())
        .fold(0u8, |differing, (a, b)| differing | (a ^ b))
        == 0
}
