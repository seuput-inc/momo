//! Whether a finished worker's checkout may still give back its build output (`agentctl/service/work/retire.rs`
//! `reclaim_checkout`). The service judges it (the item, the session, the person), the pool moves the folders, and a
//! good while of reading lies between the two. So the pool asks the service's own judgement again right before it
//! moves anything and before it deletes: the ask names its question here, for as long as it runs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use crate::relock::Relock;

type Still = Arc<dyn Fn() -> bool + Send + Sync>;

static ASKS: LazyLock<Mutex<HashMap<u64, Still>>> = LazyLock::new(Default::default);

/// A running ask; its question ends with it.
pub struct Ask(u64);

impl Ask {
    /// `still`: whether the worker is still finished, at rest and left alone. It locks nothing the pool holds.
    pub fn begin(still: impl Fn() -> bool + Send + Sync + 'static) -> Ask {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        ASKS.relock().insert(id, Arc::new(still));
        Ask(id)
    }

    pub fn id(&self) -> u64 {
        self.0
    }
}

impl Drop for Ask {
    fn drop(&mut self) {
        ASKS.relock().remove(&self.0);
    }
}

/// The answer now; no for an ask that ended.
pub fn still(id: u64) -> bool {
    let still = ASKS.relock().get(&id).cloned();
    still.is_some_and(|still| still())
}
