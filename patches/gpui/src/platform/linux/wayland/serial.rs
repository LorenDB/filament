use collections::HashMap;

#[derive(Debug, Hash, PartialEq, Eq)]
pub(crate) enum SerialKind {
    DataDevice,
    InputMethod,
    MouseEnter,
    MousePress,
    KeyPress,
}

#[derive(Debug)]
struct SerialData {
    serial: u32,
    /// When it was recorded, counted in updates, so the latest of several
    /// kinds can be found even after serials wrap.
    order: u64,
}

#[derive(Debug)]
/// Helper for tracking of different serial kinds.
pub(crate) struct SerialTracker {
    serials: HashMap<SerialKind, SerialData>,
    updates: u64,
}

impl SerialTracker {
    pub fn new() -> Self {
        Self {
            serials: HashMap::default(),
            updates: 0,
        }
    }

    pub fn update(&mut self, kind: SerialKind, value: u32) {
        self.updates += 1;
        self.serials.insert(
            kind,
            SerialData {
                serial: value,
                order: self.updates,
            },
        );
    }

    /// Returns the latest tracked serial of the provided [`SerialKind`]
    ///
    /// Will return 0 if not tracked.
    pub fn get(&self, kind: SerialKind) -> u32 {
        self.serials
            .get(&kind)
            .map(|serial_data| serial_data.serial)
            .unwrap_or(0)
    }

    /// Returns the serial of whichever of `kinds` was recorded last.
    ///
    /// Will return 0 if none is tracked.
    pub fn latest(&self, kinds: &[SerialKind]) -> u32 {
        kinds
            .iter()
            .filter_map(|kind| self.serials.get(kind))
            .max_by_key(|serial_data| serial_data.order)
            .map(|serial_data| serial_data.serial)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_is_the_last_recorded_not_the_largest() {
        let mut tracker = SerialTracker::new();
        let input = [SerialKind::KeyPress, SerialKind::MousePress];
        assert_eq!(tracker.latest(&input), 0);
        tracker.update(SerialKind::KeyPress, 40);
        assert_eq!(tracker.latest(&input), 40);
        // A click after the serial counter wrapped still wins.
        tracker.update(SerialKind::MousePress, 3);
        assert_eq!(tracker.latest(&input), 3);
        tracker.update(SerialKind::MouseEnter, 9);
        assert_eq!(tracker.latest(&input), 3);
    }
}
