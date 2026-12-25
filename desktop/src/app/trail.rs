//! The places that the person came from, for Back and Forward.

use super::View;

const MOST: usize = 50;

/// One surface, and in the files the folder, the search and the row.
#[derive(Clone, Debug)]
pub struct Place {
    pub view: View,
    pub folder: String,
    pub query: String,
    pub row: Option<String>,
}

impl Place {
    fn same(&self, other: &Place) -> bool {
        (self.view, &self.folder, &self.query) == (other.view, &other.folder, &other.query)
    }
}

#[derive(Default)]
pub struct Trail {
    back: Vec<Place>,
    forward: Vec<Place>,
}

impl Trail {
    /// The person leaves `from` for `to`, which may be the same place.
    pub fn leave(&mut self, from: Place, to: &Place) {
        if from.same(to) {
            return;
        }
        self.back.push(from);
        if self.back.len() > MOST {
            self.back.remove(0);
        }
        self.forward.clear();
    }

    /// The place before `now`, or after it.
    pub fn step(&mut self, back: bool, now: Place) -> Option<Place> {
        let (from, to) = if back { (&mut self.back, &mut self.forward) } else { (&mut self.forward, &mut self.back) };
        let place = from.pop()?;
        to.push(now);
        Some(place)
    }

    /// The search that one came from.
    pub fn searched(&self) -> Option<&str> {
        self.back.last().filter(|p| p.view == View::Files && !p.query.is_empty()).map(|p| p.query.as_str())
    }

    pub fn leads(&self, back: bool) -> bool {
        !if back { &self.back } else { &self.forward }.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: &str) -> Place {
        Place { view: View::Files, folder: id.into(), query: String::new(), row: None }
    }

    #[test]
    fn back_and_forward_go_the_same_way() {
        let mut t = Trail::default();
        t.leave(folder("a"), &folder("a"));
        assert!(!t.leads(true));
        t.leave(folder("a"), &folder("b"));
        t.leave(folder("b"), &folder("c"));
        assert_eq!(t.step(true, folder("c")).unwrap().folder, "b");
        assert_eq!(t.step(true, folder("b")).unwrap().folder, "a");
        assert!(t.step(true, folder("a")).is_none());
        assert_eq!(t.step(false, folder("a")).unwrap().folder, "b");
        // Another way ends the old one.
        t.leave(folder("b"), &folder("d"));
        assert!(!t.leads(false));
        (0..99).for_each(|n| t.leave(folder(&n.to_string()), &folder("x")));
        assert_eq!(t.back.len(), MOST);
    }
}
