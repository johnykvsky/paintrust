//! Undo and redo. A step holds only what differs from the picture as it is now, and
//! undoing or redoing swaps the two, so nothing is stored twice. Old steps are dropped
//! once the history passes its memory budget, so long sessions can't exhaust RAM.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::canvas::Rect;
use crate::color::Rgba;
use crate::document::{Document, Layer};
use crate::selection::Selection;

/// Default memory budget for undo steps.
pub const DEFAULT_BUDGET_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Clone)]
pub enum Change {
    /// Pixels stay as they are (only the selection changed).
    None,
    /// The other pixels for a rectangle of one layer.
    Pixels {
        layer: usize,
        rect: Rect,
        other: Vec<Rgba>,
    },
    /// The `count` layers starting at `at` stand where `other` was.
    Layers {
        at: usize,
        count: usize,
        other: Vec<Layer>,
        other_active: usize,
    },
    /// The other visibility and opacity of a layer.
    Look {
        layer: usize,
        visible: bool,
        opacity: f32,
    },
    /// The other name of a layer.
    Name { layer: usize, other: String },
    /// Two layers changed places.
    Swapped(usize, usize),
}

impl Change {
    fn bytes(&self) -> usize {
        match self {
            Change::Pixels { other, .. } => std::mem::size_of_val(other.as_slice()),
            Change::Layers { other, .. } => other
                .iter()
                .map(|l| std::mem::size_of_val(l.raster.pixels()))
                .sum(),
            Change::None | Change::Look { .. } | Change::Name { .. } | Change::Swapped(..) => 0,
        }
    }

    /// The area to redraw, or `None` for the whole picture.
    pub fn area(&self) -> Option<Rect> {
        match self {
            Change::None | Change::Name { .. } => Some(Rect::default()),
            Change::Pixels { rect, .. } => Some(*rect),
            Change::Layers { .. } | Change::Look { .. } | Change::Swapped(..) => None,
        }
    }

    /// Swaps the stored side with the picture's: undoes, or redoes, the change.
    fn swap(&mut self, doc: &mut Document) {
        match self {
            Change::None => {}
            Change::Pixels { layer, rect, other } => {
                if let Some(l) = doc.layer_mut(*layer) {
                    l.raster.swap_rect(*rect, other);
                }
            }
            Change::Layers {
                at,
                count,
                other,
                other_active,
            } => {
                let (active, back) = (doc.active_index(), other.len());
                // The layers fitted when they were taken out, so this can't fail;
                // if it did, the picture would stay as it is.
                if let Ok(now) = doc.splice_layers(*at, *count, std::mem::take(other)) {
                    doc.set_active(*other_active);
                    (*count, *other, *other_active) = (back, now, active);
                }
            }
            Change::Look {
                layer,
                visible,
                opacity,
            } => {
                if let Some(l) = doc.layer_mut(*layer) {
                    std::mem::swap(&mut l.visible, visible);
                    std::mem::swap(&mut l.opacity, opacity);
                }
            }
            Change::Name { layer, other } => {
                if let Some(l) = doc.layer_mut(*layer) {
                    std::mem::swap(&mut l.name, other);
                }
            }
            Change::Swapped(a, b) => doc.swap_layers(*a, *b),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Step {
    pub label: &'static str,
    pub change: Change,
    /// What was selected before and after, so undo brings selections back too.
    pub selected_before: Option<Arc<Selection>>,
    pub selected_after: Option<Arc<Selection>>,
    /// Names the picture after this step; see [`History::picture`].
    picture: u64,
}

impl Step {
    pub fn new(
        label: &'static str,
        change: Change,
        selected_before: Option<Arc<Selection>>,
        selected_after: Option<Arc<Selection>>,
    ) -> Self {
        Self {
            label,
            change,
            selected_before,
            selected_after,
            picture: 0, // set when it's pushed
        }
    }

    fn bytes(&self) -> usize {
        // `selected_before` is shared with the previous step.
        self.change.bytes() + self.selected_after.as_ref().map_or(0, |s| s.bytes())
    }
}

#[derive(Debug)]
pub struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    bytes: usize,
    budget: usize,
    /// How many old steps were dropped to stay within the budget.
    dropped: usize,
    /// The picture before the oldest step.
    oldest: u64,
    pictures: u64,
}

impl Default for History {
    fn default() -> Self {
        Self::with_budget(DEFAULT_BUDGET_BYTES)
    }
}

impl History {
    pub fn with_budget(budget: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            bytes: 0,
            budget,
            dropped: 0,
            oldest: 0,
            pictures: 0,
        }
    }

    /// A number for the picture as it is now. Undo and redo lead back to the same
    /// number, any new change to a new one; selecting doesn't count as a change.
    pub fn picture(&self) -> u64 {
        self.undo.back().map_or(self.oldest, |s| s.picture)
    }

    /// Lets the newest step end with `selected`, if it's one called `label` that only
    /// changed the selection. Many small moves then stay one step.
    pub fn extend_selection_step(
        &mut self,
        label: &str,
        selected: Option<&Arc<Selection>>,
    ) -> bool {
        let last = self.undo.back_mut().filter(|s| {
            self.redo.is_empty() && s.label == label && matches!(s.change, Change::None)
        });
        let Some(last) = last else { return false };
        let before = last.bytes();
        last.selected_after = selected.cloned();
        self.bytes = (self.bytes + last.bytes()).saturating_sub(before);
        true
    }

    pub fn push(&mut self, mut step: Step) {
        step.picture = if matches!(step.change, Change::None) {
            self.picture()
        } else {
            self.pictures += 1;
            self.pictures
        };
        self.redo.clear();
        self.bytes += step.bytes();
        self.undo.push_back(step);
        // Keep at least the newest step even if it alone is over budget.
        while self.bytes > self.budget && self.undo.len() > 1 {
            if let Some(old) = self.undo.pop_front() {
                self.bytes = self.bytes.saturating_sub(old.bytes());
                self.dropped += 1;
                self.oldest = old.picture;
            }
        }
    }

    pub fn undo(&mut self, doc: &mut Document) -> Option<&Step> {
        let mut step = self.undo.pop_back()?;
        self.bytes = self.bytes.saturating_sub(step.bytes());
        step.change.swap(doc);
        self.redo.push(step);
        self.redo.last()
    }

    pub fn redo(&mut self, doc: &mut Document) -> Option<&Step> {
        let mut step = self.redo.pop()?;
        step.change.swap(doc);
        self.bytes += step.bytes();
        self.undo.push_back(step);
        self.undo.back()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The name of a step, counted from the oldest; those from `len` on are undone.
    pub fn label(&self, index: usize) -> Option<&'static str> {
        let step = match index.checked_sub(self.undo.len()) {
            None => self.undo.get(index),
            Some(undone) => self.redo.iter().rev().nth(undone),
        };
        step.map(|s| s.label)
    }

    /// How many steps there are, undone ones included.
    pub fn total(&self) -> usize {
        self.undo.len() + self.redo.len()
    }

    /// How many old steps were dropped to stay within the memory budget.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Steps that are done (not undone).
    pub fn len(&self) -> usize {
        self.undo.len()
    }

    pub fn is_empty(&self) -> bool {
        self.undo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(label: &'static str, change: Change) -> Step {
        Step::new(label, change, None, None)
    }

    fn label(step: Option<&Step>) -> Option<&'static str> {
        step.map(|s| s.label)
    }

    fn paint(doc: &mut Document, hist: &mut History, x: u32, c: Rgba) {
        let rect = Rect::new(x, 0, 1, 1);
        let before = doc.active().unwrap().raster.read_rect(rect);
        doc.active_mut().unwrap().raster.set(x, 0, c);
        hist.push(step(
            "Paint",
            Change::Pixels {
                layer: 0,
                rect,
                other: before,
            },
        ));
    }

    #[test]
    fn undo_redo_is_byte_exact() {
        let mut doc = Document::new(3, 1, Rgba::WHITE).unwrap();
        let original = doc.clone();
        let mut hist = History::default();
        paint(&mut doc, &mut hist, 0, Rgba::BLACK);
        paint(&mut doc, &mut hist, 1, Rgba::BLACK);
        let edited = doc.clone();
        assert_eq!(label(hist.undo(&mut doc)), Some("Paint"));
        assert_eq!(label(hist.undo(&mut doc)), Some("Paint"));
        assert_eq!(doc, original);
        assert_eq!(label(hist.undo(&mut doc)), None);
        hist.redo(&mut doc);
        hist.redo(&mut doc);
        assert_eq!(doc, edited);
        assert!(hist.redo(&mut doc).is_none());
    }

    #[test]
    fn new_change_clears_redo() {
        let mut doc = Document::new(3, 1, Rgba::WHITE).unwrap();
        let mut hist = History::default();
        paint(&mut doc, &mut hist, 0, Rgba::BLACK);
        hist.undo(&mut doc);
        assert!(hist.can_redo());
        paint(&mut doc, &mut hist, 1, Rgba::BLACK);
        assert!(!hist.can_redo());
    }

    #[test]
    fn budget_drops_oldest_steps() {
        let mut doc = Document::new(3, 1, Rgba::WHITE).unwrap();
        // Each step stores one pixel of 4 bytes.
        let mut hist = History::with_budget(10);
        for x in 0..3 {
            paint(&mut doc, &mut hist, x, Rgba::BLACK);
        }
        assert_eq!((hist.len(), hist.dropped()), (2, 1));
    }

    #[test]
    fn labels_cover_done_and_undone_steps_in_order() {
        let mut doc = Document::new(1, 1, Rgba::WHITE).unwrap();
        let mut hist = History::default();
        for label in ["A", "B", "C", "D"] {
            hist.push(step(label, Change::None));
        }
        for done in (0..=4).rev() {
            assert_eq!((hist.len(), hist.total()), (done, 4));
            let labels: Vec<_> = (0..5).map_while(|i| hist.label(i)).collect();
            assert_eq!(labels, ["A", "B", "C", "D"]);
            hist.undo(&mut doc);
        }
    }

    #[test]
    fn layer_snapshots_undo() {
        let mut doc = Document::new(2, 2, Rgba::WHITE).unwrap();
        let mut hist = History::default();
        doc.add_layer().unwrap();
        hist.push(step(
            "New layer",
            Change::Layers {
                at: 1,
                count: 1,
                other: Vec::new(),
                other_active: 0,
            },
        ));
        hist.undo(&mut doc);
        assert_eq!(doc.layers().len(), 1);
        hist.redo(&mut doc);
        assert_eq!(doc.layers().len(), 2);
        assert_eq!(doc.active_index(), 1);
    }
}
