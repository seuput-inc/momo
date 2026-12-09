//! The browser's actual partition cookie store (cleared with its partition) and the partitions' network policy.
//! Main installs the concrete app WebView / Preview BrowserContext adapter before admitting requests.

use std::sync::{Arc, OnceLock};

/// Called off the UI and host-reader threads. It waits for the actual browser store and never answers success before
/// the native/browser operation has completed.
pub trait CookieAuthority: Send + Sync {
    fn clear(&self, partition: &str) -> Result<(), String>;
}

static AUTHORITY: OnceLock<Arc<dyn CookieAuthority>> = OnceLock::new();

pub fn install_cookie_authority(authority: Arc<dyn CookieAuthority>) -> Result<(), String> {
    AUTHORITY
        .set(authority)
        .map_err(|_| "partition cookie authority is already installed".into())
}

/// What `net.resolveHost` asks of a partition: whether it may reach the network at all.
pub struct NetworkPolicy {
    pub deny_network: bool,
}

type PolicySource = dyn Fn(&str) -> Result<NetworkPolicy, String> + Send + Sync;
static POLICY_SOURCE: OnceLock<Box<PolicySource>> = OnceLock::new();

pub fn install_policy_source(
    source: impl Fn(&str) -> Result<NetworkPolicy, String> + Send + Sync + 'static,
) -> Result<(), String> {
    POLICY_SOURCE
        .set(Box::new(source))
        .map_err(|_| "session network policy is already installed".into())
}

pub(super) fn policy(partition: &str) -> Result<NetworkPolicy, String> {
    POLICY_SOURCE
        .get()
        .ok_or("session network policy is not initialized")?(canonical_partition(partition))
}

/// Empty and `app` identify the same persistent profile. `persist:*` is persistent;
/// every other name must route to an in-memory browser context, including private Preview.
pub fn canonical_partition(partition: &str) -> &str {
    if partition.is_empty() {
        "app"
    } else {
        partition
    }
}

fn authority() -> Result<&'static dyn CookieAuthority, String> {
    AUTHORITY
        .get()
        .map(Arc::as_ref)
        .ok_or_else(|| "partition cookie authority is not initialized".into())
}

/// Clears only this partition's cookies. Main also clears that browser context's other storage.
pub fn clear_cookies(partition: &str) -> Result<(), String> {
    authority()?.clear(canonical_partition(partition))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_alias_does_not_merge_private_or_persistent_partitions() {
        assert_eq!(canonical_partition(""), "app");
        assert_eq!(canonical_partition("app"), "app");
        assert_eq!(canonical_partition("preview-private"), "preview-private");
        assert_eq!(canonical_partition("persist:preview"), "persist:preview");
    }
}
