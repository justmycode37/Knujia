//! Answers that stay true, as they are about contents, kept as long as there is room for them.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The newest answers, `most` of them and in no more than `room` bytes. The oldest goes first.
pub struct Kept<K, T> {
    most: usize,
    room: usize,
    all: Mutex<All<K, T>>,
}

struct All<K, T> {
    by_key: HashMap<K, (T, usize)>,
    oldest: VecDeque<K>,
    size: usize,
}

impl<K: Copy + Eq + Hash, T: Clone> Kept<K, T> {
    pub fn new(most: usize, room: usize) -> Kept<K, T> {
        Kept { most, room, all: Mutex::new(All { by_key: HashMap::new(), oldest: VecDeque::new(), size: 0 }) }
    }

    fn all(&self) -> MutexGuard<'_, All<K, T>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, key: &K) -> Option<T> {
        self.all().by_key.get(key).map(|(answer, _)| answer.clone())
    }

    /// What would take more than half of the room isn't kept, or two of them would throw out everything else
    /// in turn.
    pub fn put(&self, key: K, answer: T, size: usize) {
        // Freeing a large one takes a while, so that waits until nobody else has to.
        let mut gone = vec![];
        let mut all = self.all();
        if size > self.room / 2 || all.by_key.contains_key(&key) {
            return;
        }
        while all.by_key.len() >= self.most || all.size + size > self.room {
            let Some((answer, size)) = all.oldest.pop_front().and_then(|old| all.by_key.remove(&old)) else { break };
            all.size -= size;
            gone.push(answer);
        }
        all.size += size;
        all.oldest.push_back(key);
        all.by_key.insert(key, (answer, size));
        drop(all);
    }

    pub fn clear(&self) {
        let mut all = self.all();
        let gone = (std::mem::take(&mut all.by_key), std::mem::take(&mut all.oldest));
        all.size = 0;
        drop(all);
        drop(gone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_goes_first_and_nothing_takes_more_than_its_room() {
        let kept = Kept::new(4, 100);
        kept.put(0, "half", 50);
        kept.put(1, "too large", 51);
        assert_eq!((kept.get(&0), kept.get(&1)), (Some("half"), None));
        (2..5).for_each(|key| kept.put(key, "small", 10));
        kept.put(5, "one too many", 10);
        assert_eq!((kept.get(&0), kept.get(&2), kept.all().size), (None, Some("small"), 40));
        kept.put(6, "large", 45);
        kept.put(7, "large", 45);
        assert!(kept.get(&4).is_none() && kept.get(&5).is_some() && kept.get(&7).is_some() && kept.all().size == 100);
        // The same again changes nothing.
        kept.put(7, "other", 1);
        assert_eq!((kept.get(&7), kept.all().size), (Some("large"), 100));
        kept.clear();
        assert!(kept.get(&7).is_none() && kept.all().size == 0);
        kept.put(7, "new", 1);
        assert_eq!(kept.get(&7), Some("new"));
    }
}
