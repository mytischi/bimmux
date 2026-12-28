//! Element GUIDs and records of a `.bimc` project being written. BIMCraft does not open a file with a repeated GUID,
//! and every record of the `--base` project belongs to one IR element at most.

use crate::bimcraft::deterministic_guid;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;

/// Element ids of the `--base` project by GUID, plus the GUIDs and base records given out during this write.
#[derive(Default)]
pub struct GuidIndex {
    base: HashMap<String, String>,
    used: RefCell<HashSet<String>>,
    /// `sync_key` of the IR element each base record belongs to, by record id.
    owners: HashMap<String, String>,
    taken_ids: RefCell<HashSet<String>>,
}

impl GuidIndex {
    pub fn insert_base(&mut self, guid: String, id: String) {
        self.base.insert(guid, id);
    }

    /// Keeps a base record for the IR element with its `sync_key`: a copy of that element, which carries the same
    /// BIMCraft GUID, cannot take the record even when it comes first.
    pub fn reserve_id(&mut self, id: &str, sync_key: &str) {
        self.owners
            .entry(id.to_string())
            .or_insert_with(|| sync_key.to_string());
    }

    /// Whether the IR element with this `sync_key` may be written into the base record.
    pub fn is_id_free(&self, id: &str, sync_key: &str) -> bool {
        !self.taken_ids.borrow().contains(id) && self.owners.get(id).is_none_or(|owner| owner == sync_key)
    }

    pub fn take_id(&self, id: &str) {
        self.taken_ids.borrow_mut().insert(id.to_string());
    }

    /// Takes the GUID for a new element. False when an element already has it.
    pub fn claim(&self, guid: &str) -> bool {
        !self.base.contains_key(guid) && self.used.borrow_mut().insert(guid.to_string())
    }

    /// Takes a GUID derived from `seed`: the same one on every write unless another element already has it.
    pub fn claim_generated(&self, category: &str, seed: &str) -> String {
        std::iter::once(seed.to_string())
            .chain((2u32..).map(|n| format!("{seed}#{n}")))
            .map(|s| deterministic_guid(category, &s))
            .find(|g| self.claim(g))
            .expect("an unused GUID exists")
    }
}

impl Deref for GuidIndex {
    type Target = HashMap<String, String>;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
