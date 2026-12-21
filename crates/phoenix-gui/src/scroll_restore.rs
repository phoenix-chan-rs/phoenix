//! Browser-style scroll restore for tab history, and the shared "jump to top / bottom".
//!
//! `app_core::tabs::HistoryEntry` keeps one `f64` per history entry (`scroll_y`). The native
//! views scroll with GPUI's [`ListState`], whose position is a row index plus a pixel offset
//! inside that row, so the shell stores that pair packed into the `f64`
//! ([`encode_offset`] / [`decode_offset`]). A view whose rows are not loaded yet keeps the
//! position in a [`ScrollRestore`] and applies it once they are.

use gpui::{ListOffset, ListState, px};

/// Row index multiplier; offsets inside a row stay below it.
const ROW_SCALE: f64 = 1_000_000.0;

/// Packs a list position into a history entry's `scroll_y`.
pub fn encode_offset(offset: ListOffset) -> f64 {
    let inner = f64::from(offset.offset_in_item.as_f32()).clamp(0.0, ROW_SCALE - 1.0);
    offset.item_ix as f64 * ROW_SCALE + inner
}

/// Unpacks [`encode_offset`]; anything negative or not finite is the top.
pub fn decode_offset(scroll_y: f64) -> ListOffset {
    if !scroll_y.is_finite() || scroll_y <= 0.0 {
        return ListOffset::default();
    }
    let item_ix = (scroll_y / ROW_SCALE).floor();
    let inner = scroll_y - item_ix * ROW_SCALE;
    ListOffset {
        item_ix: item_ix as usize,
        offset_in_item: px(inner as f32),
    }
}

/// A position waiting for a view's rows (set by Back / Forward).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollRestore {
    pending: Option<ListOffset>,
}

impl ScrollRestore {
    pub fn set(&mut self, offset: ListOffset) {
        self.pending = Some(offset);
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Scrolls `list` to the waiting position once `ready` (the rows are in). Returns whether
    /// it scrolled.
    pub fn apply(&mut self, list: &ListState, ready: bool) -> bool {
        if !ready {
            return false;
        }
        let Some(offset) = self.pending.take() else {
            return false;
        };
        let count = list.item_count();
        if count == 0 {
            return false;
        }
        let item_ix = offset.item_ix.min(count - 1);
        list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: if item_ix == offset.item_ix {
                offset.offset_in_item
            } else {
                px(0.)
            },
        });
        true
    }
}

/// `▲` / `▼` and the "go to top / bottom" keys: scrolls a view's list to either end.
pub fn scroll_list_to_edge(list: &ListState, top: bool) {
    if top {
        list.scroll_to(ListOffset::default());
    } else {
        list.scroll_to_end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_round_trip_through_scroll_y() {
        for (ix, off) in [(0usize, 0.0f32), (1, 12.5), (37, 0.0), (4_000, 812.25)] {
            let enc = encode_offset(ListOffset {
                item_ix: ix,
                offset_in_item: px(off),
            });
            let dec = decode_offset(enc);
            assert_eq!(dec.item_ix, ix);
            assert!((dec.offset_in_item.as_f32() - off).abs() < 0.01);
        }
    }

    #[test]
    fn bad_scroll_values_mean_top() {
        for v in [0.0, -5.0, f64::NAN, f64::INFINITY] {
            let d = decode_offset(v);
            assert_eq!(d.item_ix, 0);
            assert_eq!(d.offset_in_item, px(0.));
        }
    }

    #[test]
    fn restore_waits_for_rows_and_clamps() {
        let list = ListState::new(1, gpui::ListAlignment::Top, px(0.));
        let mut r = ScrollRestore::default();
        r.set(ListOffset {
            item_ix: 10,
            offset_in_item: px(5.),
        });
        assert!(!r.apply(&list, false));
        assert!(r.is_pending());
        list.reset(4);
        assert!(r.apply(&list, true));
        assert!(!r.is_pending());
        let top = list.logical_scroll_top();
        assert_eq!(top.item_ix, 3);
        assert!(!r.apply(&list, true));
    }
}
