//! Waiting without asking again and again. Whoever changes something rings, and whoever waits for
//! that looks once more.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};

/// What somebody can wait for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Topic {
    /// An agent got a message.
    Inbox(String),
    /// A task can be taken.
    Tasks,
    /// A submission may be reviewed, or go on.
    Landing,
    /// Somebody has said something in the chat.
    Chat,
    /// A computer may have something else to check.
    Checks,
    /// Anything at all.
    Events,
}

#[derive(Clone, Default)]
pub struct Bell(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    /// How often it has rung.
    count: u64,
    /// The same, without [`Topic::Checks`].
    news: u64,
    /// The last time for each topic.
    rung: HashMap<Topic, u64>,
    waiting: HashMap<Topic, Vec<Arc<Notify>>>,
}

impl Bell {
    /// Take this before you look for something, so that nothing slips through between looking and
    /// waiting.
    pub fn now(&self) -> u64 {
        self.0.lock().count
    }

    /// Changes with whatever may change an answer. What computers have to try out is between them and the hub.
    pub fn news(&self) -> u64 {
        self.0.lock().news
    }

    pub fn ring(&self, topics: impl IntoIterator<Item = Topic>) {
        let topics: Vec<Topic> = topics.into_iter().collect();
        let mut state = self.0.lock();
        state.count += 1;
        state.news += (topics != [Topic::Checks]) as u64;
        let count = state.count;
        for topic in topics {
            for waiting in state.waiting.remove(&topic).into_iter().flatten() {
                waiting.notify_one();
            }
            state.rung.insert(topic, count);
        }
    }

    #[cfg(test)]
    pub fn waits(&self, topic: &Topic) -> bool {
        self.0.lock().waiting.get(topic).is_some_and(|waiting| !waiting.is_empty())
    }

    /// Waits until one of the topics rings, counted from `since`, or the time is up. Costs nothing
    /// meanwhile. May end early, so look and wait again.
    pub async fn wait(&self, topics: &[Topic], since: u64, until: Instant) {
        let me = {
            let mut state = self.0.lock();
            if topics.iter().any(|topic| state.rung.get(topic).is_some_and(|at| *at > since)) {
                return;
            }
            let me = Arc::new(Notify::new());
            for topic in topics {
                state.waiting.entry(topic.clone()).or_default().push(me.clone());
            }
            Waiting { bell: self, topics, me }
        };
        _ = timeout_at(until, me.me.notified()).await;
    }
}

/// Leaves the lists again, also when the one who waits has hung up.
struct Waiting<'a> {
    bell: &'a Bell,
    topics: &'a [Topic],
    me: Arc<Notify>,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut state = self.bell.0.lock();
        for topic in self.topics {
            if let Some(list) = state.waiting.get_mut(topic) {
                list.retain(|other| !Arc::ptr_eq(other, &self.me));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn soon(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    #[tokio::test]
    async fn whoever_waits_hears_the_bell() {
        let bell = Arc::new(Bell::default());
        let since = bell.now();
        let other = bell.clone();
        let waiting = tokio::spawn(async move {
            let started = Instant::now();
            other.wait(&[Topic::Tasks, Topic::Inbox("ann".into())], since, soon(600_000)).await;
            started.elapsed()
        });
        tokio::time::sleep(Duration::from_millis(5)).await;
        bell.ring([Topic::Inbox("ben".into())]);
        bell.ring([Topic::Inbox("ann".into())]);
        assert!(waiting.await.unwrap() < Duration::from_secs(300));
        assert!(bell.0.lock().waiting.values().all(Vec::is_empty));
    }

    #[tokio::test]
    async fn a_bell_that_rang_while_looking_is_heard() {
        let bell = Bell::default();
        let since = bell.now();
        bell.ring([Topic::Tasks]);
        let started = Instant::now();
        bell.wait(&[Topic::Tasks], since, soon(600_000)).await;
        assert!(started.elapsed() < Duration::from_secs(300));
        bell.wait(&[Topic::Tasks], bell.now(), soon(1)).await;
        assert!(bell.0.lock().waiting.values().all(Vec::is_empty));
    }
}
