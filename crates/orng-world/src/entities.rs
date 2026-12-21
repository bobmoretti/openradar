//! Dense, column-grouped storage for every live object.
//!
//! Rows are packed (`0..len`) and removed by swapping the last row into the hole, so passes walk
//! contiguous memory. Columns are grouped by which passes read them: [`Kinematics`] every frame,
//! [`Visual`] when classification changes, [`Flight`] / [`Meta`] / locks for detail views.
//! Stable references go through [`Handle`]s, which survive other rows moving and go stale when
//! their object is removed.

use std::collections::HashMap;

use orng_acmi::ObjectId;

use crate::{Kind, Sym};

/// Position and motion data for rendering, labels and picking.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Kinematics {
    /// Map-plane position, meters (U/V, or projected longitude/latitude).
    pub pos: [f32; 2],
    /// Meters.
    pub alt: f32,
    /// Degrees.
    pub heading: f32,
    /// Calibrated airspeed, m/s.
    pub cas: f32,
}

/// Visual classification, coalition and color.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Visual {
    pub kind: Kind,
    pub coalition: Sym,
    pub color: Sym,
}

/// Flight parameters for detail views.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Flight {
    pub aoa: f32,
    pub aos: f32,
    pub ias: f32,
    pub tas: f32,
    pub mach: f32,
    pub fuel_weight: f32,
    pub health: f32,
    pub roll: f32,
    pub pitch: f32,
    pub yaw: f32,
    /// Absolute degrees.
    pub lon: f64,
    pub lat: f64,
}

/// Interned object metadata.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Meta {
    pub name: Sym,
    pub pilot: Sym,
    pub callsign: Sym,
    pub group: Sym,
    pub type_tags: Sym,
    pub country: Sym,
}

/// Locked targets by slot (`LockedTarget`, `LockedTarget1..9`); `ObjectId(0)` is empty.
pub type LockTargets = [ObjectId; 10];

pub(crate) const HAS_UV: u8 = 1;
pub(crate) const HAS_HEADING: u8 = 2;

/// Stable object reference. Remains valid across row moves until the object is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle {
    slot: u32,
    generation: u32,
}

impl Handle {
    #[inline]
    pub(crate) fn slot_index(self) -> usize {
        self.slot as usize
    }

    #[inline]
    pub(crate) fn generation(self) -> u32 {
        self.generation
    }
}

#[derive(Debug, Clone, Copy)]
struct Slot {
    row: u32,
    generation: u32,
}

const FREE: u32 = u32::MAX;

/// Growable bit set indexed by row.
#[derive(Debug, Clone, Default)]
pub struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    pub fn insert(&mut self, i: usize) {
        let w = i / 64;
        if w >= self.words.len() {
            self.words.resize(w + 1, 0);
        }
        self.words[w] |= 1 << (i % 64);
    }

    pub fn contains(&self, i: usize) -> bool {
        self.words.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    pub fn clear(&mut self) {
        self.words.fill(0);
    }

    pub fn len(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|&w| w == 0)
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(wi, &w)| {
            let mut w = w;
            std::iter::from_fn(move || {
                if w == 0 {
                    return None;
                }
                let bit = w.trailing_zeros() as usize;
                w &= w - 1;
                Some(wi * 64 + bit)
            })
        })
    }

    /// Clears bits at `len` and above.
    fn truncate(&mut self, len: usize) {
        let w = len / 64;
        if w < self.words.len() {
            self.words[w] &= (1u64 << (len % 64)) - 1;
            self.words[w + 1..].fill(0);
        }
    }
}

/// Rows whose column groups changed since the consumer last called [`crate::World::clear_dirty`].
/// A row that received another object (swap-remove) or was just created is dirty in every group.
#[derive(Debug, Clone, Default)]
pub struct Dirty {
    pub kin: BitSet,
    pub visual: BitSet,
    pub locks: BitSet,
}

impl Dirty {
    fn all(&mut self, row: usize) {
        self.kin.insert(row);
        self.visual.insert(row);
        self.locks.insert(row);
    }

    pub fn clear(&mut self) {
        self.kin.clear();
        self.visual.clear();
        self.locks.clear();
    }
}

#[derive(Debug, Clone, Default)]
pub struct Entities {
    ids: Vec<ObjectId>,
    pub(crate) kin: Vec<Kinematics>,
    pub(crate) visual: Vec<Visual>,
    pub(crate) flight: Vec<Flight>,
    pub(crate) meta: Vec<Meta>,
    pub(crate) locks: Vec<LockTargets>,
    pub(crate) flags: Vec<u8>,
    row_slot: Vec<u32>,
    slots: Vec<Slot>,
    free_slots: Vec<u32>,
    by_id: HashMap<ObjectId, u32>,
    pub(crate) dirty: Dirty,
}

impl Entities {
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn ids(&self) -> &[ObjectId] {
        &self.ids
    }

    pub fn kinematics(&self) -> &[Kinematics] {
        &self.kin
    }

    pub fn visual(&self) -> &[Visual] {
        &self.visual
    }

    pub fn flight(&self) -> &[Flight] {
        &self.flight
    }

    pub fn meta(&self) -> &[Meta] {
        &self.meta
    }

    pub fn locks(&self) -> &[LockTargets] {
        &self.locks
    }

    pub fn dirty(&self) -> &Dirty {
        &self.dirty
    }

    #[inline]
    pub(crate) fn flags(&self) -> &[u8] {
        &self.flags
    }

    #[inline]
    pub(crate) fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn row_of(&self, id: ObjectId) -> Option<usize> {
        self.by_id.get(&id).map(|&s| self.slots[s as usize].row as usize)
    }

    pub fn handle(&self, row: usize) -> Handle {
        let slot = self.row_slot[row];
        Handle {
            slot,
            generation: self.slots[slot as usize].generation,
        }
    }

    /// The handle's current row, or `None` if its object was removed.
    pub fn resolve(&self, handle: Handle) -> Option<usize> {
        let slot = self.slots.get(handle.slot as usize)?;
        (slot.generation == handle.generation && slot.row != FREE).then_some(slot.row as usize)
    }

    /// Row for `id`, creating an empty object if it's new. Returns `(row, created)`.
    pub(crate) fn get_or_insert(&mut self, id: ObjectId) -> (usize, bool) {
        if let Some(row) = self.row_of(id) {
            return (row, false);
        }
        let row = self.ids.len();
        let slot = match self.free_slots.pop() {
            Some(s) => {
                self.slots[s as usize].row = row as u32;
                s
            }
            None => {
                self.slots.push(Slot {
                    row: row as u32,
                    generation: 0,
                });
                (self.slots.len() - 1) as u32
            }
        };
        self.ids.push(id);
        self.kin.push(Kinematics::default());
        self.visual.push(Visual::default());
        self.flight.push(Flight::default());
        self.meta.push(Meta::default());
        self.locks.push(LockTargets::default());
        self.flags.push(0);
        self.row_slot.push(slot);
        self.by_id.insert(id, slot);
        self.dirty.all(row);
        (row, true)
    }

    /// Removes `id`, moving the last row into its place. Returns false if it wasn't present.
    pub(crate) fn remove(&mut self, id: ObjectId) -> bool {
        let Some(slot) = self.by_id.remove(&id) else {
            return false;
        };
        let row = self.slots[slot as usize].row as usize;
        let last = self.ids.len() - 1;
        self.ids.swap_remove(row);
        self.kin.swap_remove(row);
        self.visual.swap_remove(row);
        self.flight.swap_remove(row);
        self.meta.swap_remove(row);
        self.locks.swap_remove(row);
        self.flags.swap_remove(row);
        self.row_slot.swap_remove(row);
        if row != last {
            let moved = self.row_slot[row];
            self.slots[moved as usize].row = row as u32;
            self.dirty.all(row);
        }
        let freed = &mut self.slots[slot as usize];
        freed.row = FREE;
        freed.generation = freed.generation.wrapping_add(1);
        self.free_slots.push(slot);
        self.dirty.kin.truncate(last);
        self.dirty.visual.truncate(last);
        self.dirty.locks.truncate(last);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_remove_keeps_handles_valid() {
        let mut e = Entities::default();
        let ids = [ObjectId(1), ObjectId(2), ObjectId(3)];
        for id in ids {
            e.get_or_insert(id);
        }
        let h3 = e.handle(e.row_of(ObjectId(3)).unwrap());
        let h1 = e.handle(0);
        e.dirty.clear();

        assert!(e.remove(ObjectId(1)));
        assert_eq!(e.ids(), [ObjectId(3), ObjectId(2)]);
        assert_eq!(e.resolve(h3), Some(0));
        assert_eq!(e.resolve(h1), None);
        // Row 0 now holds a different object, so it's dirty everywhere; nothing beyond len is.
        assert!(e.dirty().kin.contains(0) && e.dirty().visual.contains(0));
        assert_eq!(e.dirty().kin.iter().collect::<Vec<_>>(), [0]);

        // A reused slot doesn't revive the old handle.
        let (row, created) = e.get_or_insert(ObjectId(4));
        assert!(created && row == 2);
        assert_eq!(e.resolve(h1), None);
        assert!(!e.remove(ObjectId(1)));
    }

    #[test]
    fn bitset() {
        let mut b = BitSet::default();
        for i in [3, 64, 130] {
            b.insert(i);
        }
        assert_eq!(b.iter().collect::<Vec<_>>(), [3, 64, 130]);
        assert_eq!(b.len(), 3);
        b.truncate(100);
        assert_eq!(b.iter().collect::<Vec<_>>(), [3, 64]);
        b.truncate(64);
        assert_eq!(b.iter().collect::<Vec<_>>(), [3]);
        b.clear();
        assert!(b.is_empty());
    }
}
