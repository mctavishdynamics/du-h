//! A small store of things that are costly to make. Several callers that
//! want the same one at the same time wait for one of them, and at most
//! `room` stay.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

type Slot<V> = Arc<Mutex<Option<V>>>;

pub struct Flight<K, V> {
    room: usize,
    slots: Mutex<VecDeque<(K, Slot<V>)>>,
}

impl<K: PartialEq + Clone, V: Clone> Flight<K, V> {
    pub fn new(room: usize) -> Self {
        Self {
            room,
            slots: Mutex::default(),
        }
    }

    pub fn get<E>(&self, key: &K, make: impl FnOnce() -> Result<V, E>) -> Result<V, E> {
        let slot = {
            let mut slots = self.slots.lock().expect("slots");
            let known = slots.iter().position(|(k, _)| k == key);
            let one = match known.and_then(|i| slots.remove(i)) {
                Some(one) => one,
                None => {
                    if slots.len() >= self.room {
                        slots.pop_front();
                    }
                    (key.clone(), Slot::default())
                }
            };
            slots.push_back(one.clone());
            one.1
        };
        // A maker that panicked left nothing here; the next one tries.
        let mut held = slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = &*held {
            return Ok(v.clone());
        }
        let v = make()?;
        *held = Some(v.clone());
        Ok(v)
    }

    pub fn clear(&self) {
        self.slots.lock().expect("slots").clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn one_makes_it_for_all_and_the_oldest_goes() {
        let f = Flight::new(2);
        let made = AtomicUsize::new(0);
        let get = |k: u8| {
            f.get(&k, || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                made.fetch_add(1, Ordering::SeqCst);
                Ok::<_, ()>(k)
            })
            .unwrap()
        };
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| get(1));
            }
        });
        assert_eq!(made.load(Ordering::SeqCst), 1);
        for k in [2, 1, 3, 1] {
            get(k);
        }
        assert_eq!(made.load(Ordering::SeqCst), 3, "1 was used last and stays");
        get(2);
        assert_eq!(made.load(Ordering::SeqCst), 4);
        assert_eq!(f.get(&9, || Err::<u8, _>("no")), Err("no"));
        assert_eq!(
            f.get(&9, || Ok::<_, &str>(9)),
            Ok(9),
            "a failure is not kept"
        );
    }
}
