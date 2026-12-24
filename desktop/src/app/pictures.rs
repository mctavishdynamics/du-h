//! The decrypted pictures that the window holds: few, and asked for a few
//! at a time. What left the view is not asked for, a picture that is not
//! ready is asked for again, and everything that goes is handed back, so
//! that its decoded form goes with it.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const RUNNING: usize = 4;
const SMALL: usize = 256;
const LARGE: usize = 8;
const FIRST_WAIT: Duration = Duration::from_secs(15);
const LAST_WAIT: Duration = Duration::from_secs(300);

/// One request for a picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: String,
    pub path: String,
    pub role: &'static str,
}

enum State<T> {
    Asking { wait: Duration },
    Ready(T),
    /// Not made yet, or not read: asked for again at `next`.
    Later { next: Instant, wait: Duration },
}

struct Item<T> {
    state: State<T>,
    large: bool,
    used: u64,
}

pub struct Pictures<T> {
    items: HashMap<String, Item<T>>,
    waiting: Vec<Job>,
    /// What the present frame shows.
    seen: HashSet<String>,
    running: usize,
    clock: u64,
    gone: Vec<T>,
}

pub fn name(key: &str, role: &str) -> String {
    format!("{key}/{role}")
}

impl<T: Clone> Pictures<T> {
    pub fn new() -> Self {
        Self { items: HashMap::new(), waiting: Vec::new(), seen: HashSet::new(), running: 0, clock: 0, gone: Vec::new() }
    }

    /// A new frame, in which nothing is seen yet.
    pub fn frame(&mut self) {
        self.seen.clear();
        self.clock += 1;
    }

    /// Something in view shows this picture.
    pub fn want(&mut self, job: Job, now: Instant) {
        let due = match self.items.get_mut(&job.id) {
            Some(i) => {
                i.used = self.clock;
                matches!(i.state, State::Later { next, .. } if next <= now)
            }
            None => true,
        };
        if self.seen.insert(job.id.clone()) && due && !self.waiting.iter().any(|w| w.id == job.id) {
            self.waiting.push(job);
        }
    }

    /// The next request to send, if fewer than four are under way: the one
    /// that came into view last. Those out of view are dropped.
    pub fn next(&mut self) -> Option<Job> {
        let seen = &self.seen;
        self.waiting.retain(|j| seen.contains(&j.id));
        if self.running >= RUNNING {
            return None;
        }
        let job = self.waiting.pop()?;
        let wait = match self.items.get(&job.id).map(|i| &i.state) {
            Some(State::Later { wait, .. }) => (*wait * 2).min(LAST_WAIT),
            _ => FIRST_WAIT,
        };
        self.running += 1;
        let item = Item { state: State::Asking { wait }, large: job.role != "thumbnail", used: self.clock };
        self.items.insert(job.id.clone(), item);
        Some(job)
    }

    /// The answer to a request; `None` when there is no picture yet.
    pub fn answer(&mut self, id: &str, picture: Option<T>, now: Instant) {
        self.running = self.running.saturating_sub(1);
        let Some(i) = self.items.get_mut(id) else { return };
        let State::Asking { wait } = i.state else { return };
        i.state = match picture {
            Some(p) => State::Ready(p),
            None => State::Later { next: now + wait, wait },
        };
        let large = i.large;
        self.evict(large);
    }

    fn evict(&mut self, large: bool) {
        let most = if large { LARGE } else { SMALL };
        let mut of: Vec<(u64, String)> = self
            .items
            .iter()
            .filter(|(_, i)| i.large == large && !matches!(i.state, State::Asking { .. }))
            .map(|(id, i)| (i.used, id.clone()))
            .collect();
        let extra = of.len().saturating_sub(most);
        of.sort_unstable();
        for (_, id) in of.into_iter().take(extra) {
            if let Some(Item { state: State::Ready(p), .. }) = self.items.remove(&id) {
                self.gone.push(p);
            }
        }
    }

    /// What was not ready may be now: a new revision, or the service is back.
    pub fn again(&mut self, now: Instant) {
        for i in self.items.values_mut() {
            if let State::Later { next, wait } = &mut i.state {
                (*next, *wait) = (now, FIRST_WAIT / 2);
            }
        }
    }

    /// Whether something in view is to be asked for again, which the next
    /// frame does.
    pub fn is_due(&self, now: Instant) -> bool {
        self.seen.iter().any(|id| matches!(self.items.get(id), Some(Item { state: State::Later { next, .. }, .. }) if *next <= now))
    }

    pub fn get(&self, id: &str) -> Option<&T> {
        match &self.items.get(id)?.state {
            State::Ready(p) => Some(p),
            _ => None,
        }
    }

    /// Pictures that nothing holds any more, to be taken out of every cache.
    pub fn take_gone(&mut self) -> Vec<T> {
        std::mem::take(&mut self.gone)
    }

    /// The pictures that are held now.
    pub fn held(&self) -> impl Iterator<Item = &T> {
        self.items.values().filter_map(|i| match &i.state {
            State::Ready(p) => Some(p),
            _ => None,
        })
    }

    /// Lets go of the pictures that are held. Requests under way go on.
    pub fn clear(&mut self) {
        let (ready, rest) = self.items.drain().partition::<HashMap<_, _>, _>(|(_, i)| matches!(i.state, State::Ready(_)));
        self.items = rest;
        self.gone.extend(ready.into_values().filter_map(|i| match i.state {
            State::Ready(p) => Some(p),
            _ => None,
        }));
    }

    /// Everything goes. Answers under way are not waited for.
    pub fn forget(&mut self) {
        for (_, i) in self.items.drain() {
            if let State::Ready(p) = i.state {
                self.gone.push(p);
            }
        }
        self.waiting.clear();
        self.seen.clear();
        self.running = 0;
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(n: usize) -> Job {
        Job { id: n.to_string(), path: format!("/{n}"), role: "thumbnail" }
    }

    #[test]
    fn a_long_scroll_keeps_few_pictures_and_hands_back_the_rest() {
        let (mut p, now) = (Pictures::new(), Instant::now());
        for n in 0..1000 {
            p.frame();
            p.want(job(n), now);
            p.want(Job { id: format!("{n}/large"), path: String::new(), role: "preview" }, now);
            while let Some(j) = p.next() {
                p.answer(&j.id, Some(n), now);
            }
            assert!(p.len() <= SMALL + LARGE);
        }
        assert_eq!(p.len(), 264);
        assert_eq!(p.take_gone().len(), 2000 - 264);
        // What was seen last is still there.
        assert_eq!(p.get("999"), Some(&999));
        assert_eq!(p.get("0"), None);
        p.forget();
        assert_eq!((p.len(), p.take_gone().len()), (0, 264));
    }

    #[test]
    fn what_was_not_ready_wakes_the_window_while_it_is_in_view() {
        let (mut p, now) = (Pictures::<()>::new(), Instant::now());
        p.frame();
        p.want(job(1), now);
        p.next();
        p.answer("1", None, now);
        assert!(!p.is_due(now + FIRST_WAIT / 2) && p.is_due(now + FIRST_WAIT));
        p.frame();
        assert!(!p.is_due(now + FIRST_WAIT));
    }

    #[test]
    fn four_run_at_once_and_what_left_the_view_is_never_asked_for() {
        let (mut p, now) = (Pictures::<()>::new(), Instant::now());
        p.frame();
        (0..20).for_each(|n| p.want(job(n), now));
        let first: Vec<_> = std::iter::from_fn(|| p.next()).map(|j| j.id).collect();
        assert_eq!(first, ["19", "18", "17", "16"]);
        p.frame();
        (500..502).for_each(|n| p.want(job(n), now));
        assert!(p.next().is_none());
        p.answer("19", None, now);
        p.answer("18", None, now);
        p.answer("17", None, now);
        let then: Vec<_> = std::iter::from_fn(|| p.next()).map(|j| j.id).collect();
        assert_eq!(then, ["501", "500"]);
    }

    #[test]
    fn a_picture_that_is_not_ready_is_asked_for_again_and_less_often() {
        let (mut p, start) = (Pictures::new(), Instant::now());
        let asks = |p: &mut Pictures<u8>, after: u64| {
            p.frame();
            p.want(job(1), start + Duration::from_secs(after));
            p.next().is_some()
        };
        assert!(asks(&mut p, 0));
        assert!(!asks(&mut p, 1));
        p.answer("1", None, start);
        assert!(!asks(&mut p, 14));
        assert!(asks(&mut p, 15));
        p.answer("1", None, start + Duration::from_secs(15));
        assert!(!asks(&mut p, 44));
        // A new revision or a new connection asks at once.
        p.again(start + Duration::from_secs(44));
        assert!(asks(&mut p, 44));
        p.answer("1", Some(7), start + Duration::from_secs(45));
        assert_eq!(p.get("1"), Some(&7));
        assert!(!asks(&mut p, 9999));
    }
}
