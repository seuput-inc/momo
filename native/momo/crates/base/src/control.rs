//! What `momo-core`'s `control` shares with this crate (`momo-core` re-exports it there).

pub mod js;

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
