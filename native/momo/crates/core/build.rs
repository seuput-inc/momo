//! Hands the `momo-core` binary the release link arguments `scripts/build-native.ts` names (`release_link.rs`).

#[path = "release_link.rs"]
mod release_link;

fn main() {
    release_link::forward();
}
