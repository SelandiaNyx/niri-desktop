//! Stateful vector annotation document (`AnnotationDocument`) with full Undo/Redo history,
//! selection tracking, hit-testing, and sequential callout numbering.
//!
//! - **What this file owns**: Document mutation and history stack management.
//! - **Explicitly does NOT touch**: Cairo/Pango rendering (`render.rs`) or pixel redaction kernels
//!   (`redaction.rs`).

use super::model::{AnnotationItem, AnnotationShape, Point};

/// Stateful vector annotation document with full Undo/Redo history (`Ctrl+Z`/`Ctrl+Y`).
#[derive(Debug, Clone, Default)]
pub struct AnnotationDocument {
    items: Vec<AnnotationItem>,
    selected_index: Option<usize>,
    undo_stack: Vec<Vec<AnnotationItem>>,
    redo_stack: Vec<Vec<AnnotationItem>>,
    next_id: u64,
}

impl AnnotationDocument {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            selected_index: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id: 1,
        }
    }

    pub fn items(&self) -> &[AnnotationItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    pub fn select(&mut self, index: Option<usize>) {
        self.selected_index = index.filter(|&i| i < self.items.len());
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Snapshot current items onto the undo stack prior to an interactive move or edit.
    pub fn snapshot_for_undo(&mut self) {
        self.undo_stack.push(self.items.clone());
        self.redo_stack.clear();
    }

    /// Append a new annotation item, recording an undo checkpoint and clearing redo history.
    pub fn push(&mut self, shape: AnnotationShape) -> u64 {
        self.snapshot_for_undo();
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(AnnotationItem { id, shape });
        self.selected_index = Some(self.items.len() - 1);
        id
    }

    /// Translate the currently selected item without pushing an extra undo entry (call
    /// [`Self::snapshot_for_undo`] once on drag start).
    pub fn translate_selected(&mut self, dx: f64, dy: f64) -> bool {
        if let Some(idx) = self.selected_index
            && let Some(item) = self.items.get_mut(idx)
        {
            item.translate(dx, dy);
            return true;
        }
        false
    }

    /// Delete the currently selected annotation item (undoable).
    pub fn delete_selected(&mut self) -> bool {
        let Some(idx) = self.selected_index else {
            return false;
        };
        if idx >= self.items.len() {
            self.selected_index = None;
            return false;
        }
        self.snapshot_for_undo();
        self.items.remove(idx);
        self.selected_index = None;
        true
    }

    /// Remove all annotations (undoable).
    pub fn clear(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.snapshot_for_undo();
        self.items.clear();
        self.selected_index = None;
    }

    /// Undo the most recent document change (`Ctrl+Z`).
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(std::mem::replace(&mut self.items, prev));
        self.selected_index = None;
        true
    }

    /// Redo the most recently undone change (`Ctrl+Y` / `Ctrl+Shift+Z`).
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(std::mem::replace(&mut self.items, next));
        self.selected_index = None;
        true
    }

    /// Hit-test from topmost annotation downward, returning the matched item index.
    pub fn hit_test_topmost(&self, pt: Point, tolerance: f64) -> Option<usize> {
        for (idx, item) in self.items.iter().enumerate().rev() {
            if item.hit_test(pt, tolerance) {
                return Some(idx);
            }
        }
        None
    }

    /// Compute the next sequential numbered callout index (`1, 2, 3, ...`).
    pub fn next_callout_number(&self) -> u32 {
        self.items
            .iter()
            .filter_map(|item| match item.shape {
                AnnotationShape::Callout { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    /// Returns `true` if any item in the document is a pixel-level redaction.
    pub fn has_redactions(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item.shape, AnnotationShape::Redaction { .. }))
    }
}
