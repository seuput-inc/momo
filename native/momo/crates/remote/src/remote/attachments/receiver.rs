//! The receiving store behind a link. Checking and unpacking gigabytes outlives any request
//! deadline, so Finish runs on its own and every request meanwhile learns that it is still going.
//! The work belongs to this computer: a lost link or a sender that stopped asking ends nothing.
use super::{
    Command, Refusal, Reply, Request, Store,
    store::{extracted, key},
    transfer::Answer,
};
use momo_base::relock::Relock;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::Duration,
};
use tokio::sync::watch;

/// Well inside the shortest request deadline of a link.
const ANSWER_WITHIN: Duration = Duration::from_secs(8);

type Outcome = watch::Receiver<Option<Answer>>;
static FINISHING: LazyLock<Mutex<HashMap<PathBuf, Outcome>>> = LazyLock::new(Default::default);

struct Finishing(PathBuf);
impl Drop for Finishing {
    fn drop(&mut self) {
        FINISHING.relock().remove(&self.0);
    }
}

impl Store {
    /// Answer one request of the authenticated `sender` for `destination`. Both come from the
    /// link and the live session, never from the request.
    pub async fn answer(&self, sender: &str, destination: &str, request: Request) -> Answer {
        self.answer_within(sender, destination, request, ANSWER_WITHIN)
            .await
    }

    pub(super) async fn answer_within(
        &self,
        sender: &str,
        destination: &str,
        request: Request,
        limit: Duration,
    ) -> Answer {
        let slot = match key(sender, destination, &request.id).and_then(|key| {
            request.validate()?;
            Ok(self.slot(&key))
        }) {
            Ok(slot) => slot,
            Err(error) => return error.into(),
        };
        let outcome = {
            let mut running = FINISHING.relock();
            match running.get(&slot) {
                Some(outcome) => Some(outcome.clone()),
                None if matches!(request.command, Command::Finish) => {
                    let (done, outcome) = watch::channel(None);
                    running.insert(slot.clone(), outcome.clone());
                    let (store, sender, destination, request) = (
                        self.clone(),
                        sender.to_owned(),
                        destination.to_owned(),
                        request.clone(),
                    );
                    let guard = Finishing(slot.clone());
                    tokio::spawn(async move {
                        let answer = store.apply_one(&sender, &destination, request).await;
                        // A request that comes after this reads the receipt itself.
                        drop(guard);
                        let _ = done.send(Some(answer));
                    });
                    Some(outcome)
                }
                None => None,
            }
        };
        let Some(mut outcome) = outcome else {
            return self.apply_one(sender, destination, request).await;
        };
        match tokio::time::timeout(limit, outcome.wait_for(Option::is_some)).await {
            Ok(Ok(answer)) => answer.clone().unwrap_or_else(|| Refusal::Io.into()),
            Ok(Err(_)) => Refusal::Io.into(),
            Err(_) => Reply::Extracting {
                written: extracted(&slot),
            }
            .into(),
        }
    }

    async fn apply_one(&self, sender: &str, destination: &str, request: Request) -> Answer {
        let id = request.id.clone();
        let reply = match self.receive(sender, destination, request).await {
            Ok(reply) => reply,
            Err(error) => return error.into(),
        };
        if !matches!(reply, Reply::Complete { .. }) {
            return reply.into();
        }
        match self.delivered(sender, destination, &id).await {
            Ok(received) => match received.directory.into_os_string().into_string() {
                Ok(directory) => Answer {
                    reply,
                    directory: Some(directory),
                },
                Err(_) => Refusal::UnsupportedName.into(),
            },
            Err(error) => error.into(),
        }
    }
}

#[cfg(test)]
#[path = "receiver_tests.rs"]
mod tests;
