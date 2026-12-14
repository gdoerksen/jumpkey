//! The result of one search: elements plus the backend handles behind
//! them.
//!
//! Before step 6 an [`ElementId`] was a key into a table the backend
//! kept for itself. The table was replaced on every fresh walk, and the
//! cache handed out elements whose IDs belonged to some table, so an ID
//! could name a different control by the time it was used (issue #22).
//!
//! A [`Snapshot`] carries its own handle table (`H`, chosen by the
//! backend), and each element's [`ElementId`] is its **slot** in that
//! table. The only way to get something [`ElementSource::perform`]
//! accepts is [`Snapshot::choose`], which consumes the snapshot. So the
//! element acted on always comes from the snapshot whose labels were
//! shown, and the compiler checks it.
//!
//! [`ElementSource::perform`]: super::source::ElementSource::perform

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::layout_order;
use crate::model::{Element, ElementId};

use super::source::{MenuKind, MenuSig};

/// Identifies one snapshot in logs and telemetry. Never used to look
/// anything up: the pairing of elements and handles is by ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SnapshotId(pub u64);

impl SnapshotId {
    /// An id no other snapshot in this process has had.
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// A backend's per-snapshot handle table: something an element's slot
/// indexes. [`Snapshot::new`] uses its size to reject ids that aren't
/// slots in it.
pub trait SlotTable {
    /// Number of slots.
    fn slots(&self) -> usize;
}

impl<T> SlotTable for [T] {
    fn slots(&self) -> usize {
        self.len()
    }
}

impl<T> SlotTable for Vec<T> {
    fn slots(&self) -> usize {
        self.len()
    }
}

impl<T: SlotTable + ?Sized> SlotTable for Arc<T> {
    fn slots(&self) -> usize {
        (**self).slots()
    }
}

/// Number a fresh search's results: each element's id becomes its slot,
/// and the handles come back in slot order, ready to wrap in the
/// backend's handle table. The usual way to build a snapshot, so a
/// backend never carries ids over from another table (for example when
/// it merges several windows' results).
pub fn number_slots<T>(pairs: impl IntoIterator<Item = (Element, T)>) -> (Vec<Element>, Vec<T>) {
    pairs
        .into_iter()
        .enumerate()
        .map(|(slot, (mut element, handle))| {
            element.id = id_for_slot(slot);
            (element, handle)
        })
        .unzip()
}

/// The elements one search found, in label order, with the handles
/// they refer to.
///
/// Each element's [`ElementId`] is its slot in `handle`; how a slot
/// maps to a native object is up to the backend. Reordering the
/// elements (see [`Self::sort_by_proximity`]) keeps every element's
/// slot, so labels can be assigned after sorting.
#[derive(Debug)]
pub struct Snapshot<H> {
    id: SnapshotId,
    elements: Vec<Element>,
    handle: H,
    from_cache: bool,
    menu: Option<MenuKind>,
}

impl<H: SlotTable> Snapshot<H> {
    /// A snapshot of `elements`, whose ids are slots in `handle`.
    /// `from_cache` records whether the search was served from the
    /// cache (telemetry).
    ///
    /// An element whose id isn't a slot in `handle` is a backend bug; it
    /// is dropped and logged, since a missing label is better than one
    /// that acts on the wrong control or panics.
    pub fn new(mut elements: Vec<Element>, handle: H, from_cache: bool) -> Self {
        let slots = handle.slots();
        let before = elements.len();
        elements.retain(|e| slot_of(e.id) < slots);
        if elements.len() != before {
            tracing::error!(
                dropped = before - elements.len(),
                slots,
                "snapshot elements with ids outside the handle table"
            );
        }
        Self {
            id: SnapshotId::next(),
            elements,
            handle,
            from_cache,
            menu: None,
        }
    }
}

impl<H> Snapshot<H> {
    /// This snapshot's id (logs and telemetry only).
    pub fn id(&self) -> SnapshotId {
        self.id
    }

    /// The elements, in the order labels are assigned.
    pub fn elements(&self) -> &[Element] {
        &self.elements
    }

    /// Number of elements.
    pub fn len(&self) -> usize {
        self.elements.len()
    }

    /// True when the search found nothing.
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    /// True when the search was served from the cache.
    pub fn from_cache(&self) -> bool {
        self.from_cache
    }

    /// The open menu these elements are the items of, if the search
    /// found one (roadmap step 7b).
    pub fn menu(&self) -> Option<MenuKind> {
        self.menu
    }

    /// Which open menu these elements are the items of, by their
    /// bounds (in any order): `None` when they aren't a menu's. See
    /// [`MenuSig`].
    pub fn menu_sig(&self) -> Option<MenuSig> {
        self.menu?;
        let mut edges: Vec<(i32, i32, i32, i32)> = self
            .elements
            .iter()
            .map(|e| (e.bounds.x, e.bounds.y, e.bounds.width, e.bounds.height))
            .collect();
        edges.sort_unstable();
        // FNV-1a: stable across runs and builds, unlike `DefaultHasher`.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for v in edges.iter().flat_map(|&(a, b, c, d)| [a, b, c, d]) {
            for byte in v.to_le_bytes() {
                h = (h ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        Some(MenuSig(h))
    }

    /// The same snapshot, marked as the items of an open menu.
    pub fn in_menu(mut self, kind: MenuKind) -> Self {
        self.menu = Some(kind);
        self
    }

    /// The backend's handle table.
    pub fn handle(&self) -> &H {
        &self.handle
    }

    /// Reorder so the elements nearest `anchor` come first (they get
    /// the shortest labels). Slots move with their elements.
    pub fn sort_by_proximity(&mut self, anchor: (i32, i32)) {
        layout_order::sort_by_proximity(&mut self.elements, anchor);
    }

    /// The same snapshot with its handle table wrapped or converted by
    /// `f` (for a shell that keeps several kinds of handle). Elements,
    /// slots and the id are unchanged.
    pub fn map_handle<H2>(self, f: impl FnOnce(H) -> H2) -> Snapshot<H2> {
        Snapshot {
            id: self.id,
            elements: self.elements,
            handle: f(self.handle),
            from_cache: self.from_cache,
            menu: self.menu,
        }
    }

    /// Give up the snapshot for the element at `index` (in label
    /// order). `None` when `index` is out of range.
    pub fn choose(mut self, index: usize) -> Option<Chosen<H>> {
        if index >= self.elements.len() {
            return None;
        }
        let element = self.elements.swap_remove(index);
        Some(Chosen {
            snapshot: self.id,
            element,
            handle: self.handle,
        })
    }
}

/// One element taken from a [`Snapshot`], with the handle table it
/// refers to. Only [`Snapshot::choose`] makes one.
#[derive(Debug)]
pub struct Chosen<H> {
    snapshot: SnapshotId,
    element: Element,
    handle: H,
}

impl<H> Chosen<H> {
    /// The snapshot it came from (logs and telemetry only).
    pub fn snapshot(&self) -> SnapshotId {
        self.snapshot
    }

    /// The element, as it was when the labels were drawn.
    pub fn element(&self) -> &Element {
        &self.element
    }

    /// The element's slot in [`Self::handle`].
    pub fn slot(&self) -> usize {
        slot_of(self.element.id)
    }

    /// The backend's handle table.
    pub fn handle(&self) -> &H {
        &self.handle
    }

    /// The same choice with its handle table unwrapped or converted by
    /// `f` (see [`Snapshot::map_handle`]).
    pub fn map_handle<H2>(self, f: impl FnOnce(H) -> H2) -> Chosen<H2> {
        Chosen {
            snapshot: self.snapshot,
            element: self.element,
            handle: f(self.handle),
        }
    }
}

/// The slot an [`ElementId`] stands for in its snapshot's handle table.
pub fn slot_of(id: ElementId) -> usize {
    id.0 as usize
}

/// The [`ElementId`] for slot `slot`.
pub fn id_for_slot(slot: usize) -> ElementId {
    ElementId(slot as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Bounds, Role};

    fn el(slot: usize, x: i32, y: i32) -> Element {
        Element {
            id: id_for_slot(slot),
            role: Role::Button,
            name: None,
            bounds: Bounds {
                x,
                y,
                width: 10,
                height: 10,
            },
        }
    }

    /// A handle table of names, so a test can see which native object a
    /// slot reaches.
    fn snapshot(elements: Vec<Element>) -> Snapshot<Vec<&'static str>> {
        let names = vec!["corner", "middle", "far"];
        Snapshot::new(elements, names, false)
    }

    #[test]
    fn a_menu_is_known_by_its_items_wherever_they_are_listed() {
        let three = || vec![el(0, 0, 0), el(1, 95, 95), el(2, 295, 295)];
        assert_eq!(snapshot(three()).menu_sig(), None, "not a menu");
        let a = snapshot(three()).in_menu(MenuKind::Popup);
        let mut b = snapshot(three()).in_menu(MenuKind::Popup);
        b.sort_by_proximity((300, 300));
        assert!(a.menu_sig().is_some());
        assert_eq!(a.menu_sig(), b.menu_sig(), "order doesn't matter");
        let other =
            snapshot(vec![el(0, 0, 0), el(1, 95, 95), el(2, 295, 296)]).in_menu(MenuKind::Popup);
        assert_ne!(a.menu_sig(), other.menu_sig(), "one item elsewhere");
        let fewer = snapshot(vec![el(0, 0, 0), el(1, 95, 95)]).in_menu(MenuKind::Popup);
        assert_ne!(a.menu_sig(), fewer.menu_sig());
    }

    #[test]
    fn choosing_after_a_sort_reaches_the_sorted_element() {
        // Slots in walk order: corner 0, middle 1, far 2.
        let mut s = snapshot(vec![el(0, 0, 0), el(1, 95, 95), el(2, 295, 295)]);
        s.sort_by_proximity((100, 100));
        // Label order is now middle, corner, far: index 0 gets "a".
        let chosen = s.choose(0).expect("in range");
        assert_eq!(chosen.handle()[chosen.slot()], "middle");
        assert_eq!(chosen.element().bounds.x, 95);
    }

    #[test]
    fn every_index_maps_to_its_own_element() {
        let sorted = || {
            let mut s = snapshot(vec![el(0, 0, 0), el(1, 95, 95), el(2, 295, 295)]);
            s.sort_by_proximity((300, 300));
            s
        };
        let order: Vec<_> = sorted().elements().iter().map(|e| e.bounds.x).collect();
        assert_eq!(order, vec![295, 95, 0]);
        for (i, x) in order.into_iter().enumerate() {
            let chosen = sorted().choose(i).expect("in range");
            assert_eq!(chosen.element().bounds.x, x);
            let expected = match x {
                0 => "corner",
                95 => "middle",
                _ => "far",
            };
            assert_eq!(chosen.handle()[chosen.slot()], expected);
        }
    }

    #[test]
    fn ids_outside_the_handle_table_are_dropped() {
        // Three handles; slot 7 points at nothing.
        let s = snapshot(vec![el(0, 0, 0), el(7, 50, 50), el(2, 95, 95)]);
        let slots: Vec<_> = s.elements().iter().map(|e| slot_of(e.id)).collect();
        assert_eq!(slots, vec![0, 2]);
    }

    #[test]
    fn number_slots_renumbers_in_order() {
        // Ids from two other tables (a merge of two windows' results).
        let pairs = vec![(el(5, 0, 0), "a"), (el(0, 10, 0), "b"), (el(5, 20, 0), "c")];
        let (elements, handles) = number_slots(pairs);
        let slots: Vec<_> = elements.iter().map(|e| slot_of(e.id)).collect();
        assert_eq!(slots, vec![0, 1, 2]);
        assert_eq!(handles, vec!["a", "b", "c"]);
        let s = Snapshot::new(elements, Arc::new(handles), false);
        let chosen = s.choose(1).unwrap();
        assert_eq!(chosen.handle()[chosen.slot()], "b");
    }

    #[test]
    fn choosing_out_of_range_is_none() {
        let s = snapshot(vec![el(0, 0, 0)]);
        assert!(s.choose(1).is_none());
    }

    #[test]
    fn chosen_remembers_its_snapshot() {
        let s = snapshot(vec![el(0, 0, 0)]);
        let id = s.id();
        assert_eq!(s.choose(0).unwrap().snapshot(), id);
    }

    #[test]
    fn snapshot_ids_are_unique() {
        let a = snapshot(vec![]);
        let b = snapshot(vec![]);
        assert_ne!(a.id(), b.id());
        assert!(a.is_empty());
    }
}
