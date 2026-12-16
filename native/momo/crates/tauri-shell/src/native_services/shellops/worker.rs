//! A single shell thread keeps Explorer verbs in order. An unresponsive extension can hold up
//! other opens, so bound the queue and refuse excess work immediately on the submitting thread.

use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};

const CAPACITY: usize = 32;
type Job = Box<dyn FnOnce(Result<(), String>) + Send>;

pub(crate) struct Worker(SyncSender<Job>);

impl Worker {
    pub(crate) fn start() -> Result<Self, String> {
        let (send, pending) = sync_channel::<Job>(CAPACITY);
        std::thread::Builder::new()
            .name("shell-sta".into())
            .spawn(move || {
                #[cfg(windows)]
                shell_core::sys::comthread::init();
                for work in pending {
                    work(Ok(()));
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self(send))
    }

    pub(crate) fn dispatch(&self, work: impl FnOnce(Result<(), String>) + Send + 'static) {
        match self.0.try_send(Box::new(work)) {
            Ok(()) => {}
            Err(TrySendError::Full(rejected)) => rejected(Err("the shell is busy".into())),
            Err(TrySendError::Disconnected(rejected)) => {
                rejected(Err("the shell worker stopped".into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    #[cfg(windows)]
    #[test]
    fn windows_opens_run_in_a_dedicated_single_threaded_apartment() {
        let (send, result) = mpsc::channel();
        crate::native_services::shellops::dispatch(move |ready| {
            ready.unwrap();
            send.send((thread::current().id(), crate::sys::shellops::in_sta()))
                .unwrap();
        });
        let (id, sta) = result.recv().unwrap();
        assert_ne!(id, thread::current().id());
        assert!(sta);
    }

    #[test]
    fn a_busy_shell_never_holds_the_caller_or_runs_another_verb_in_parallel() {
        let queue = Worker::start().unwrap();
        let caller = thread::current().id();
        let (started, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        queue.dispatch(move |ready| {
            ready.unwrap();
            let id = thread::current().id();
            started.send(id).unwrap();
            if id != caller {
                let _ = blocked.recv();
            }
        });
        let worker = ready.recv().unwrap();
        assert_ne!(worker, caller);
        let (seen, results) = mpsc::channel();
        for index in 0..CAPACITY {
            let seen = seen.clone();
            queue.dispatch(move |ready| {
                ready.unwrap();
                seen.send((index, thread::current().id())).unwrap();
            });
        }
        let (rejected, immediate) = mpsc::channel();
        queue.dispatch(move |ready| rejected.send(ready).unwrap());
        assert_eq!(
            immediate.try_recv().unwrap(),
            Err("the shell is busy".into())
        );
        assert!(matches!(results.try_recv(), Err(mpsc::TryRecvError::Empty)));
        release.send(()).unwrap();
        for index in 0..CAPACITY {
            assert_eq!(results.recv().unwrap(), (index, worker));
        }
    }
}
