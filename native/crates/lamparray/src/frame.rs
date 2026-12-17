//! Staged → committed → delivered, driven by `LampUpdateComplete`.
//!
//! The host may split one visual frame across several update reports. Applying
//! each report as it arrives produces tearing on the real board — half the keys
//! at the new colour, half still at the old one. So updates accumulate in a
//! staging buffer and only become the current frame when a report sets
//! `LampUpdateComplete`.
//!
//! Three buffers, deliberately distinct:
//!
//! * **staging** — what the host is currently writing, possibly incomplete;
//! * **committed** — the last frame the host declared finished;
//! * **delivered** — what was last handed to the bridge, so an identical frame
//!   is not forwarded twice.

use crate::protocol::{LampUpdate, UpdateKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// More reports are needed before this batch is a frame.
    Staged,
    /// The batch completed. `changed` is how many lamps differ from what was
    /// last delivered — zero means the frame was a no-op and should not be sent.
    Committed { changed: usize },
    /// A partial batch arrived while a previous one was still open. Legal — the
    /// host may refine a frame — but worth counting, because a host that never
    /// sets the complete flag only ever shows up here.
    StagedAfterIncomplete { batches: u64 },
}

/// Apply the overall intensity channel to a colour.
///
/// This device declares `IntensityLevelCount == 1` (HUTRR84 3.2.5: "an RGB lamp
/// that supports 16,777,216 unique colors"), so the only legal overall levels
/// are 0 (off) and 1 (unity gain). A host sending one of the single "on" level
/// values never dims the colour; values above the declared count are clamped
/// to unity rather than rejected.
pub fn effective_color(rgb: [u8; 3], intensity: u8) -> [u8; 3] {
    if intensity == 0 {
        [0, 0, 0]
    } else {
        rgb
    }
}

/// Holds the three buffers.
#[derive(Debug, Clone)]
pub struct FrameStore {
    staging: Vec<Option<[u8; 3]>>,
    committed: Vec<[u8; 3]>,
    delivered: Vec<[u8; 3]>,
    /// Batches that arrived while a previous batch was still open.
    incomplete_batches: u64,
    commits: u64,
}

impl FrameStore {
    pub fn new(lamp_count: usize) -> Self {
        Self {
            staging: vec![None; lamp_count],
            committed: vec![[0, 0, 0]; lamp_count],
            delivered: vec![[0, 0, 0]; lamp_count],
            incomplete_batches: 0,
            commits: 0,
        }
    }

    pub fn lamp_count(&self) -> usize {
        self.committed.len()
    }

    /// Apply one update report.
    pub fn apply(&mut self, update: &LampUpdate, _kind: UpdateKind) -> UpdateOutcome {
        for (lamp_id, rgb, intensity) in &update.lamps {
            if let Some(slot) = self.staging.get_mut(*lamp_id as usize) {
                *slot = Some(effective_color(*rgb, *intensity));
            }
        }

        if !update.complete {
            // A second partial update while one is still open is legal (the host
            // may refine a frame), but a host that never sets the flag shows up
            // only here, so it is worth counting.
            if self.staging.iter().any(|slot| slot.is_some()) {
                self.incomplete_batches += 1;
            }
            return UpdateOutcome::Staged;
        }

        let mut changed = 0usize;
        let mut staged = 0usize;
        for (index, slot) in self.staging.iter_mut().enumerate() {
            if let Some(rgb) = slot.take() {
                staged += 1;
                if self.delivered.get(index) != Some(&rgb) {
                    changed += 1;
                }
                if let Some(target) = self.committed.get_mut(index) {
                    *target = rgb;
                }
            }
        }

        self.commits += 1;
        if staged == 0 {
            // A complete report with nothing staged is a host asking us to
            // re-apply; treat it as a real frame but note it changes nothing.
            return UpdateOutcome::Committed { changed: 0 };
        }

        UpdateOutcome::Committed { changed }
    }

    /// The committed frame, if it differs from what was last delivered.
    ///
    /// Marks it delivered, so a static desktop does not re-send the same frame
    /// sixty times a second.
    pub fn take_delivered(&mut self) -> Option<&[[u8; 3]]> {
        if self.committed == self.delivered {
            return None;
        }
        self.delivered.clone_from(&self.committed);
        Some(&self.delivered)
    }

    pub fn committed(&self) -> &[[u8; 3]] {
        &self.committed
    }

    pub fn delivered(&self) -> &[[u8; 3]] {
        &self.delivered
    }

    pub fn commits(&self) -> u64 {
        self.commits
    }

    pub fn pending_batches(&self) -> u64 {
        self.incomplete_batches
    }

    /// Forget the delivered frame so the next commit is forwarded even if it
    /// matches. Used when the ATK device reconnects and has to be repainted.
    pub fn invalidate_delivered(&mut self) {
        self.delivered.iter_mut().for_each(|slot| *slot = [0, 0, 0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(lamps: Vec<(u16, [u8; 3], u8)>, complete: bool) -> LampUpdate {
        LampUpdate { lamps, complete }
    }

    #[test]
    fn a_partial_batch_is_not_a_frame() {
        let mut store = FrameStore::new(63);
        let outcome = store.apply(
            &update(vec![(0, [255, 0, 0], 255)], false),
            UpdateKind::Multi,
        );
        assert_eq!(outcome, UpdateOutcome::Staged);
        assert_eq!(store.committed()[0], [0, 0, 0], "nothing committed yet");
        assert!(store.take_delivered().is_none(), "nothing to deliver yet");
    }

    #[test]
    fn the_complete_flag_commits_the_whole_batch_atomically() {
        let mut store = FrameStore::new(63);
        store.apply(
            &update(vec![(0, [255, 0, 0], 255)], false),
            UpdateKind::Multi,
        );
        store.apply(
            &update(vec![(1, [0, 255, 0], 255)], false),
            UpdateKind::Multi,
        );
        let outcome = store.apply(
            &update(vec![(2, [0, 0, 255], 255)], true),
            UpdateKind::Multi,
        );
        assert_eq!(outcome, UpdateOutcome::Committed { changed: 3 });
        assert_eq!(store.committed()[0], [255, 0, 0]);
        assert_eq!(store.committed()[1], [0, 255, 0]);
        assert_eq!(store.committed()[2], [0, 0, 255]);
    }

    #[test]
    fn a_delivered_frame_is_not_delivered_twice() {
        let mut store = FrameStore::new(63);
        store.apply(
            &update(vec![(0, [10, 20, 30], 255)], true),
            UpdateKind::Multi,
        );
        let first = store.take_delivered().map(|frame| frame.to_vec());
        assert!(first.is_some());
        assert!(
            store.take_delivered().is_none(),
            "the same frame again is a no-op"
        );
    }

    #[test]
    fn an_identical_recommit_reports_zero_changes() {
        let mut store = FrameStore::new(63);
        store.apply(
            &update(vec![(0, [10, 20, 30], 255)], true),
            UpdateKind::Multi,
        );
        store.take_delivered();
        let outcome = store.apply(
            &update(vec![(0, [10, 20, 30], 255)], true),
            UpdateKind::Multi,
        );
        assert_eq!(outcome, UpdateOutcome::Committed { changed: 0 });
    }

    #[test]
    fn invalidating_delivered_repaints_the_same_frame() {
        let mut store = FrameStore::new(63);
        store.apply(&update(vec![(0, [1, 2, 3], 255)], true), UpdateKind::Multi);
        assert!(store.take_delivered().is_some());
        assert!(store.take_delivered().is_none());
        store.invalidate_delivered();
        assert!(store.take_delivered().is_some(), "a reconnect must repaint");
    }

    #[test]
    fn an_out_of_range_lamp_is_ignored_rather_than_panicking() {
        let mut store = FrameStore::new(63);
        // The protocol layer rejects these; the store still must not panic if a
        // caller builds an update by hand.
        let outcome = store.apply(
            &update(vec![(999, [1, 2, 3], 255)], true),
            UpdateKind::Multi,
        );
        assert_eq!(outcome, UpdateOutcome::Committed { changed: 0 });
    }

    #[test]
    fn a_zero_intensity_turns_the_lamp_off() {
        // HUTRR84 3.2.4: intensity 0 is the "off" state. With IntensityLevelCount
        // 1 the only other level is unity, so colour [] stays untouched.
        let mut store = FrameStore::new(8);
        store.apply(&update(vec![(0, [80, 0, 0], 0)], true), UpdateKind::Multi);
        assert_eq!(store.committed()[0], [0, 0, 0]);
    }

    #[test]
    fn a_nonzero_intensity_is_unity_for_an_rgb_only_lamp() {
        let mut store = FrameStore::new(8);
        store.apply(&update(vec![(0, [80, 0, 0], 1)], true), UpdateKind::Multi);
        assert_eq!(store.committed()[0], [80, 0, 0]);
        store.apply(&update(vec![(0, [24, 0, 49], 255)], true), UpdateKind::Multi);
        assert_eq!(store.committed()[0], [24, 0, 49]);
    }

    #[test]
    fn a_range_update_applies_the_intensity_to_the_whole_range() {
        use crate::protocol::decode_update;
        use crate::report_id;
        let mut report = vec![report_id::RANGE_UPDATE, 0x01, 0, 0, 0, 0, 80, 0, 0, 1];
        report[2..4].copy_from_slice(&0u16.to_le_bytes());
        report[4..6].copy_from_slice(&1u16.to_le_bytes());
        let (update, kind) = decode_update(&report, 63).unwrap();
        let mut store = FrameStore::new(63);
        store.apply(&update, kind);
        assert_eq!(store.committed()[0], [80, 0, 0]);
        assert_eq!(store.committed()[1], [80, 0, 0]);

        report[9] = 0;
        let (update, kind) = decode_update(&report, 63).unwrap();
        let mut store = FrameStore::new(63);
        store.apply(&update, kind);
        assert_eq!(store.committed()[0], [0, 0, 0]);
        assert_eq!(store.committed()[1], [0, 0, 0]);
    }

    #[test]
    fn a_mixed_batch_stays_atomic_across_reports() {
        let mut store = FrameStore::new(8);
        store.apply(&update(vec![(0, [255, 0, 0], 1)], false), UpdateKind::Multi);
        store.apply(&update(vec![(1, [0, 0, 255], 1)], false), UpdateKind::Range);
        assert_eq!(store.committed()[0], [0, 0, 0], "nothing committed yet");
        let outcome = store.apply(&update(vec![(2, [0, 128, 0], 1)], true), UpdateKind::Range);
        assert_eq!(outcome, UpdateOutcome::Committed { changed: 3 });
        assert_eq!(store.committed()[0], [255, 0, 0]);
        assert_eq!(store.committed()[1], [0, 0, 255]);
        assert_eq!(store.committed()[2], [0, 128, 0]);
    }

    #[test]
    fn commits_are_counted_for_the_statistics() {
        let mut store = FrameStore::new(8);
        for index in 0..3u8 {
            store.apply(
                &update(vec![(index as u16, [index, 0, 0], 255)], true),
                UpdateKind::Multi,
            );
        }
        assert_eq!(store.commits(), 3);
    }
}
