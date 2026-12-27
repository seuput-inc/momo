//! An ENOSPC may precede the WAL entry itself. Retain the request until it is
//! superseded, revoked, or applied with the same expected revision.
use super::{Arc, Authority, Binding, Duration, Error, HomeRepo, Relock, Value};

impl HomeRepo {
    pub(super) fn retry_save(
        self: &Arc<Self>,
        binding: &Arc<Binding>,
        request: Value,
        access: Authority,
    ) -> tokio::task::JoinHandle<()> {
        let path = request["path"].as_str().unwrap_or_default().to_owned();
        let token = Arc::new(());
        binding.retries.relock().insert(path.clone(), token.clone());
        let hold = momo_base::disk::full::WATCH.hold(&binding.git.root.join(&path));
        let scope = self.scope.clone();
        let home = Arc::downgrade(self);
        let weak = Arc::downgrade(binding);
        tokio::spawn(async move {
            let _hold = hold;
            let mut delay = 5;
            loop {
                tokio::select! {
                    _=scope.on_cancel()=>return,
                    _=momo_base::clock::sleep(Duration::from_secs(delay))=>{}
                }
                let (Some(home), Some(binding)) = (home.upgrade(), weak.upgrade()) else {
                    return;
                };
                let job = {
                    let access = access.clone();
                    let path = path.clone();
                    let token = token.clone();
                    let request = request.clone();
                    move || {
                        let current = || {
                            binding
                                .retries
                                .relock()
                                .get(&path)
                                .is_some_and(|t| Arc::ptr_eq(t, &token))
                        };
                        let result = binding.save(&request, &|| current() && access());
                        if matches!(result, Err(Error::DiskFull)) {
                            return true;
                        }
                        let mut retries = binding.retries.relock();
                        if retries.get(&path).is_some_and(|t| Arc::ptr_eq(t, &token)) {
                            retries.remove(&path);
                        }
                        drop(retries);
                        if result.is_ok() {
                            home.notify(&binding);
                            home.wake.notify_one();
                        }
                        false
                    }
                };
                if !tokio::task::spawn_blocking(job).await.unwrap_or(false) {
                    return;
                }
                delay = (delay * 2).min(60);
            }
        })
    }
}
