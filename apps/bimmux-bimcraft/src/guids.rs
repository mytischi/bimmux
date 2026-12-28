//! Element GUIDs of a `.bimc` project being written. BIMCraft does not open a file with a repeated GUID.

use crate::bimcraft::deterministic_guid;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;

/// Element ids of the `--base` project by GUID, plus the GUIDs given out during this write.
#[derive(Default)]
pub struct GuidIndex {
    base: HashMap<String, String>,
    used: RefCell<HashSet<String>>,
}

impl GuidIndex {
    pub fn insert_base(&mut self, guid: String, id: String) {
        self.base.insert(guid, id);
    }

    pub fn is_used(&self, guid: &str) -> bool {
        self.used.borrow().contains(guid)
    }

    pub fn mark_used(&self, guid: &str) {
        self.used.borrow_mut().insert(guid.to_string());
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
