//! Recently-used set of message views.
//!
//! Views of the displayed thread are *active* and never evicted; up to
//! `capacity` inactive views are kept (most recently displayed first) so going
//! back and forth between threads doesn't re-render.

use super::{BlitzHtmlView, QuoteMode};
use gpui::{Entity, Subscription};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HtmlViewKey {
    pub message_id: String,
    pub dark: bool,
    /// Dark adaptation requested (dark theme and the user didn't ask for the
    /// original colors).
    pub adapted: bool,
    pub remote: bool,
    /// Whether the email's quoted history is hidden.
    pub quotes: QuoteMode,
}

/// Generic core, kept free of GPUI types so it can be unit tested.
pub struct RecentSet<K, V> {
    capacity: usize,
    /// Least recently used first.
    entries: Vec<(K, V, bool)>,
}

impl<K: PartialEq + Clone, V> RecentSet<K, V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: Vec::new(),
        }
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.entries.iter().find(|(k, _, _)| k == key).map(|(_, v, _)| v)
    }

    pub fn contains(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    /// Insert as active and most recent.
    pub fn insert(&mut self, key: K, value: V) {
        self.entries.retain(|(k, _, _)| *k != key);
        self.entries.push((key, value, true));
    }

    /// Mark exactly `keys` active (and most recent). Returns the keys that
    /// just became inactive and the values evicted to respect the capacity.
    pub fn set_active(&mut self, keys: &[K]) -> (Vec<K>, Vec<V>) {
        let mut newly_inactive = Vec::new();
        for (k, _, active) in self.entries.iter_mut() {
            let now_active = keys.contains(k);
            if *active && !now_active {
                newly_inactive.push(k.clone());
            }
            *active = now_active;
        }
        // Move active entries to the most-recent end, preserving order.
        let (mut actives, inactives): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.entries).into_iter().partition(|(_, _, a)| *a);
        let mut inactives = inactives;
        let excess = inactives.len().saturating_sub(self.capacity);
        let evicted: Vec<V> = inactives.drain(..excess).map(|(_, v, _)| v).collect();
        self.entries = inactives;
        self.entries.append(&mut actives);
        newly_inactive.retain(|k| self.contains(k));
        (newly_inactive, evicted)
    }

    pub fn active_values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().filter(|(_, _, a)| *a).map(|(_, v, _)| v)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

pub struct CachedView {
    pub view: Entity<BlitzHtmlView>,
    _subscription: Subscription,
}

/// The app-side LRU of rendered message views.
pub struct HtmlViewCache {
    set: RecentSet<HtmlViewKey, CachedView>,
    last_active: Vec<HtmlViewKey>,
}

impl HtmlViewCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            set: RecentSet::new(capacity),
            last_active: Vec::new(),
        }
    }

    pub fn get(&self, key: &HtmlViewKey) -> Option<&Entity<BlitzHtmlView>> {
        self.set.get(key).map(|c| &c.view)
    }

    pub fn contains(&self, key: &HtmlViewKey) -> bool {
        self.set.contains(key)
    }

    pub fn insert(&mut self, key: HtmlViewKey, view: Entity<BlitzHtmlView>, subscription: Subscription) {
        self.set.insert(
            key,
            CachedView {
                view,
                _subscription: subscription,
            },
        );
        // Force the next `set_active` to re-evaluate.
        self.last_active.clear();
    }

    /// Mark the views of the displayed messages. Returns `(activated,
    /// deactivated)` views, both empty when nothing changed, so the caller can
    /// wake displayed views and park the others (drop off-screen tiles, clear
    /// selections). Evicted views are dropped here.
    pub fn set_active(
        &mut self,
        keys: Vec<HtmlViewKey>,
    ) -> (Vec<Entity<BlitzHtmlView>>, Vec<Entity<BlitzHtmlView>>) {
        if keys == self.last_active {
            return (Vec::new(), Vec::new());
        }
        let activated = keys
            .iter()
            .filter(|k| !self.last_active.contains(k))
            .filter_map(|k| self.get(k).cloned())
            .collect();
        let (deactivated, _evicted) = self.set.set_active(&keys);
        let deactivated = deactivated
            .iter()
            .filter_map(|k| self.get(k).cloned())
            .collect();
        self.last_active = keys;
        (activated, deactivated)
    }

    /// Views of the displayed messages.
    pub fn values(&self) -> impl Iterator<Item = &Entity<BlitzHtmlView>> {
        self.set.active_values().map(|c| &c.view)
    }

    /// Drop every cached view (they are rebuilt on demand).
    pub fn clear(&mut self) {
        self.set.clear();
        self.last_active.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_active_and_most_recent_inactive() {
        let mut set: RecentSet<u32, &str> = RecentSet::new(2);
        set.insert(1, "a");
        set.insert(2, "b");
        let (deact, evicted) = set.set_active(&[1, 2]);
        assert!(deact.is_empty() && evicted.is_empty());

        set.insert(3, "c");
        let (deact, evicted) = set.set_active(&[3]);
        assert_eq!(deact, vec![1, 2]);
        assert!(evicted.is_empty());
        assert_eq!(set.len(), 3);

        set.insert(4, "d");
        let (deact, evicted) = set.set_active(&[4]);
        assert_eq!(deact, vec![3]);
        // Capacity 2 inactive: "a" (least recent) goes.
        assert_eq!(evicted, vec!["a"]);
        assert!(set.contains(&2) && set.contains(&3) && set.contains(&4));

        // Going back to 2 reactivates it without eviction of the active one.
        let (deact, evicted) = set.set_active(&[2]);
        assert_eq!(deact, vec![4]);
        assert!(evicted.is_empty());
        assert_eq!(set.active_values().collect::<Vec<_>>(), vec![&"b"]);
    }

    #[test]
    fn active_views_are_never_evicted() {
        let mut set: RecentSet<u32, u32> = RecentSet::new(1);
        for i in 0..10 {
            set.insert(i, i);
        }
        let all: Vec<u32> = (0..10).collect();
        let (_, evicted) = set.set_active(&all);
        assert!(evicted.is_empty());
        assert_eq!(set.len(), 10);
        let (_, evicted) = set.set_active(&[9]);
        assert_eq!(evicted.len(), 8);
        assert_eq!(set.len(), 2);
        assert!(set.contains(&9) && set.contains(&8));
    }

    #[test]
    fn reinsert_replaces() {
        let mut set: RecentSet<u32, &str> = RecentSet::new(4);
        set.insert(1, "a");
        set.insert(1, "b");
        assert_eq!(set.len(), 1);
        assert_eq!(set.get(&1), Some(&"b"));
        set.clear();
        assert_eq!(set.len(), 0);
    }
}
