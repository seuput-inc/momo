//! The versions a provider CLI prints and whether one is newer: `tools::spawn` (`momo-core`) reads the same.

use crate::fs::order::js_trim;
use crate::tailscale::compare_versions;

/// Every `/\d+\.\d+\.\d+/g` match of `text`, in order.
pub fn versions(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let digits = |from: usize| {
        let mut end = from;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        end
    };
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        // A match that fails from the start of a run of digits fails from inside it too: the run is read greedily.
        if !bytes[at].is_ascii_digit() || (at > 0 && bytes[at - 1].is_ascii_digit()) {
            at += 1;
            continue;
        }
        let mut end = digits(at);
        let mut parts = 1;
        while parts < 3 && bytes.get(end) == Some(&b'.') && digits(end + 1) > end + 1 {
            end = digits(end + 1);
            parts += 1;
        }
        if parts == 3 {
            found.push(&text[at..end]);
            at = end;
        } else {
            at += 1;
        }
    }
    found
}

/// The first `x.y.z` in a tool's output (`/(\d+\.\d+\.\d+)/`).
pub fn parse_omp_version(output: &str) -> Option<String> {
    versions(output)
        .first()
        .map(|version| (*version).to_owned())
}

/// `latest` is newer than `installed`. An unknown installed version (none) counts as older than anything; versions
/// that cannot be ordered count as newer when they differ.
pub fn is_newer(latest: &str, installed: Option<&str>) -> bool {
    let Some(installed) = installed else {
        return true;
    };
    match compare_versions(latest, installed) {
        Some(order) => order.is_gt(),
        None => js_trim(latest) != js_trim(installed),
    }
}
