//! Waiting without asking again and again. Whoever changes something rings, and whoever waits for
//! that looks once more.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Notify;
use tokio::time::{Instant, sleep_until, timeout_at};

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

    /// The last count at which `topic` rang, or 0 if it never has.
    pub fn topic(&self, topic: &Topic) -> u64 {
        self.0.lock().rung.get(topic).copied().unwrap_or(0)
    }

    /// Consistent counts `(all, each topic)` taken under one lock.
    pub fn topics<const N: usize>(&self, topics: [&Topic; N]) -> (u64, [u64; N]) {
        let state = self.0.lock();
        (state.count, topics.map(|topic| state.rung.get(topic).copied().unwrap_or(0)))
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
        _ = self.wait_one(topics, since, until).await;
    }

    async fn wait_one(&self, topics: &[Topic], since: u64, until: Instant) -> bool {
        let me = {
            let mut state = self.0.lock();
            if topics.iter().any(|topic| state.rung.get(topic).is_some_and(|at| *at > since)) {
                return true;
            }
            let me = Arc::new(Notify::new());
            for topic in topics {
                state.waiting.entry(topic.clone()).or_default().push(me.clone());
            }
            Waiting { bell: self, topics, me }
        };
        timeout_at(until, me.me.notified()).await.is_ok()
    }

    /// Waits until one of the topics rings on any bell (each counted from its own `since`), or the
    /// time is up. Uses a single `Notify` with no spawned tasks. Returns `true` if a bell rang.
    pub async fn wait_any(bells: &[(&Bell, u64)], topics: &[Topic], until: Instant) -> bool {
        match bells {
            [] => {
                sleep_until(until).await;
                false
            }
            [(bell, since)] => bell.wait_one(topics, *since, until).await,
            _ if topics.is_empty() => {
                sleep_until(until).await;
                false
            }
            _ => {
                let me = Arc::new(Notify::new());
                let mut guard = WaitingAny { bells: Vec::with_capacity(bells.len()), topics, me };
                for &(bell, since) in bells {
                    let mut state = bell.0.lock();
                    if topics.iter().any(|topic| state.rung.get(topic).is_some_and(|at| *at > since)) {
                        return true;
                    }
                    for topic in topics {
                        state.waiting.entry(topic.clone()).or_default().push(guard.me.clone());
                    }
                    drop(state);
                    guard.bells.push(bell);
                }
                timeout_at(until, guard.me.notified()).await.is_ok()
            }
        }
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

struct WaitingAny<'a> {
    bells: Vec<&'a Bell>,
    topics: &'a [Topic],
    me: Arc<Notify>,
}

impl Drop for WaitingAny<'_> {
    fn drop(&mut self) {
        for bell in &self.bells {
            let mut state = bell.0.lock();
            for topic in self.topics {
                if let Some(list) = state.waiting.get_mut(topic) {
                    list.retain(|other| !Arc::ptr_eq(other, &self.me));
                }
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

    #[test]
    fn per_topic_counters_advance_only_when_that_topic_rings() {
        let bell = Bell::default();
        assert_eq!(bell.topics([&Topic::Landing, &Topic::Tasks, &Topic::Chat]), (0, [0, 0, 0]));
        bell.ring([Topic::Chat]);
        assert_eq!(bell.topic(&Topic::Chat), 1);
        assert_eq!(bell.topic(&Topic::Landing), 0);
        assert_eq!(bell.topics([&Topic::Landing, &Topic::Tasks, &Topic::Chat]), (1, [0, 0, 1]));
        bell.ring([Topic::Landing, Topic::Tasks]);
        assert_eq!(bell.topics([&Topic::Landing, &Topic::Tasks, &Topic::Chat]), (2, [2, 2, 1]));
        // An untagged write bumps count without moving topic counters.
        bell.ring(std::iter::empty());
        assert_eq!(bell.topics([&Topic::Landing, &Topic::Tasks, &Topic::Chat]), (3, [2, 2, 1]));
    }

    #[tokio::test]
    async fn wait_any_wakes_on_any_bell_without_leaking_waiters() {
        let bells: Vec<Arc<Bell>> = (0..25).map(|_| Arc::new(Bell::default())).collect();
        let since: Vec<u64> = bells.iter().map(|b| b.now()).collect();
        let cloned = bells.clone();
        let waiting = tokio::spawn(async move {
            let pairs: Vec<(&Bell, u64)> = cloned.iter().map(|b| &**b).zip(since).collect();
            let started = Instant::now();
            let rang = Bell::wait_any(&pairs, &[Topic::Events, Topic::Landing], soon(600_000)).await;
            (rang, started.elapsed())
        });
        tokio::time::sleep(Duration::from_millis(5)).await;
        // Unsubscribed topic does not wake it.
        bells[3].ring([Topic::Chat]);
        bells[17].ring([Topic::Events]);
        let (rang, elapsed) = waiting.await.unwrap();
        assert!(rang && elapsed < Duration::from_secs(300));
        assert!(bells.iter().all(|b| b.0.lock().waiting.values().all(Vec::is_empty)));
    }

    #[tokio::test]
    async fn wait_any_cleans_up_on_early_hit_timeout_and_cancellation() {
        let bells: Vec<Bell> = (0..10).map(|_| Bell::default()).collect();
        let since: Vec<u64> = bells.iter().map(Bell::now).collect();
        // Bell #6 already rang before wait_any starts; bells #0..6 must be cleaned up on early return.
        bells[6].ring([Topic::Tasks]);
        let pairs: Vec<(&Bell, u64)> = bells.iter().zip(since).collect();
        assert!(Bell::wait_any(&pairs, &[Topic::Tasks], soon(600_000)).await);
        assert!(bells.iter().all(|b| b.0.lock().waiting.values().all(Vec::is_empty)));

        // Timeout returns false and leaves no waiters behind.
        let pairs: Vec<(&Bell, u64)> = bells.iter().map(|b| (b, b.now())).collect();
        assert!(!Bell::wait_any(&pairs, &[Topic::Tasks], soon(5)).await);
        assert!(bells.iter().all(|b| b.0.lock().waiting.values().all(Vec::is_empty)));

        // Dropping the future mid-wait cleans up every registered bell.
        let arcs: Vec<Arc<Bell>> = (0..8).map(|_| Arc::new(Bell::default())).collect();
        let cloned = arcs.clone();
        let handle = tokio::spawn(async move {
            let pairs: Vec<(&Bell, u64)> = cloned.iter().map(|b| (&**b, b.now())).collect();
            Bell::wait_any(&pairs, &[Topic::Events], soon(600_000)).await
        });
        tokio::time::sleep(Duration::from_millis(5)).await;
        handle.abort();
        _ = handle.await;
        assert!(arcs.iter().all(|b| b.0.lock().waiting.values().all(Vec::is_empty)));

        // Empty bell slice waits cleanly until deadline and returns false.
        assert!(!Bell::wait_any(&[], &[Topic::Events], soon(5)).await);
    }
}
