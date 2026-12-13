use std::collections::HashMap;

/// Owned by the expansion worker. A new external copy invalidates every cursor,
/// even when the new text is identical. Internal restores only update the revision.
#[derive(Default)]
pub struct PasteSequences<K> {
    revision: Option<u32>,
    actions: HashMap<String, (K, Sequence)>,
}

impl<K: PartialEq> PasteSequences<K> {
    pub fn observe(&mut self, revision: u32) {
        if self.revision != Some(revision) {
            self.actions.clear();
            self.revision = Some(revision);
        }
    }

    pub fn restored(&mut self, revision: u32) {
        self.revision = Some(revision);
    }

    pub fn prepare(
        &mut self,
        id: &str,
        pipeline: K,
        build: impl FnOnce() -> Result<String, String>,
    ) -> Result<&mut Sequence, String> {
        use std::collections::hash_map::Entry;
        let entry = match self.actions.entry(id.to_owned()) {
            Entry::Occupied(entry) if entry.get().0 == pipeline => entry.into_mut(),
            entry => entry
                .insert_entry((pipeline, Sequence::new(build()?)))
                .into_mut(),
        };
        Ok(&mut entry.1)
    }
}

pub struct Sequence {
    rows: Vec<String>,
    next: usize,
}

impl Sequence {
    fn new(text: String) -> Self {
        Self {
            rows: text
                .lines()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            next: 0,
        }
    }

    /// Commit only after the paste was dispatched. An exhausted sequence stays
    /// exhausted until the next copy or until cycling is enabled.
    pub fn paste(&mut self, cycle: bool, send: impl FnOnce(&str) -> bool) -> bool {
        let index = if cycle && self.next == self.rows.len() {
            0
        } else {
            self.next
        };
        let Some(row) = self.rows.get(index) else {
            return false;
        };
        if !send(row) {
            return false;
        }
        self.next = index + 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(sequence: &mut Sequence, cycle: bool) -> Option<String> {
        let mut value = None;
        sequence.paste(cycle, |row| {
            value = Some(row.to_owned());
            true
        });
        value
    }

    #[test]
    fn cycles_or_stops_without_sending_extra_keys() {
        let mut sequence = Sequence::new("SN001\r\nSN002\r\nSN003\r\n".into());
        for expected in ["SN001", "SN002", "SN003", "SN001", "SN002", "SN003"] {
            assert_eq!(take(&mut sequence, true).as_deref(), Some(expected));
        }
        assert!(!sequence.paste(false, |_| panic!("exhausted")));
        assert!(!sequence.paste(false, |_| panic!("still exhausted")));
        assert_eq!(take(&mut sequence, true).as_deref(), Some("SN001"));
    }

    #[test]
    fn recopy_resets_both_actions_but_internal_restores_keep_positions() {
        let mut state = PasteSequences::default();
        let build = || Ok("A\nB".to_string());
        state.observe(10);
        for id in ["one", "two"] {
            let seq = state.prepare(id, 1, build).unwrap();
            assert_eq!(take(seq, false).as_deref(), Some("A"));
        }
        state.restored(14);
        state.observe(14);
        let first = state
            .prepare("one", 1, || panic!("already cached"))
            .unwrap();
        assert_eq!(take(first, false).as_deref(), Some("B"));
        assert_eq!(take(first, false), None);
        state.observe(15);
        for id in ["one", "two"] {
            let seq = state.prepare(id, 1, build).unwrap();
            assert_eq!(take(seq, false).as_deref(), Some("A"));
        }
    }

    #[test]
    fn changed_pipeline_rebuilds_only_that_action() {
        let mut state = PasteSequences::default();
        state.observe(100);
        for id in ["one", "two"] {
            let seq = state.prepare(id, 1, || Ok("A\nB".into())).unwrap();
            assert_eq!(take(seq, false).as_deref(), Some("A"));
        }
        let seq = state.prepare("one", 2, || Ok("X\nY".into())).unwrap();
        assert_eq!(take(seq, false).as_deref(), Some("X"));
        let seq = state.prepare("two", 1, || unreachable!()).unwrap();
        assert_eq!(take(seq, false).as_deref(), Some("B"));
    }

    #[test]
    fn empty_lists_and_failures_do_not_advance() {
        let mut seq = Sequence::new(String::new());
        assert!(!seq.paste(true, |_| panic!("empty")));
        let mut seq = Sequence::new("only".into());
        assert!(!seq.paste(false, |_| false));
        assert_eq!(take(&mut seq, false).as_deref(), Some("only"));
        assert_eq!(take(&mut seq, false), None);
    }
}
