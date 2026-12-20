//! Image metadata is separate from DLL callback and mapped-memory ownership.
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct State {
    pub high_resolution_aware: bool,
    pub process_version: u32,
    pub versions: BTreeMap<u32, u32>,
    /// A fixed ROM address consumes a normal loader slot for its lifetime.
    pub slots: BTreeMap<u32, u32>,
    pub datafiles: BTreeSet<u32>,
    /// Mapped legacy ARM function tables, keyed by executable image base.
    #[serde(skip)]
    pub ce_function_tables: BTreeMap<u32, (u32, u32)>,
}
impl State {
    pub(crate) fn validate(&self, modules: &[crate::LoadedModule]) -> Result<(), String> {
        let exists = |base: &u32| modules.iter().any(|m| m.base == *base);
        let mut slots = BTreeSet::new();
        if self.versions.len() > 256
            || self.slots.len() > 256
            || self.datafiles.len() > 256
            || self.versions.keys().any(|base| !exists(base))
            || self.datafiles.iter().any(|base| !exists(base))
            || self.slots.iter().any(|(base, slot)| {
                !exists(base)
                    || *slot < crate::MODULE_REGION_BASE
                    || *slot >= crate::MODULE_REGION_END
                    || !(*slot - crate::MODULE_REGION_BASE)
                        .is_multiple_of(crate::MODULE_REGION_STRIDE)
                    || !slots.insert(*slot)
                    || (base != slot && modules.iter().any(|m| m.base == *slot))
            })
            || self.datafiles.iter().any(|base| {
                modules
                    .iter()
                    .any(|m| m.base == *base && (m.image_entry != 0 || !m.dependencies.is_empty()))
            })
        {
            return Err("invalid CE image metadata owner".into());
        }
        Ok(())
    }
}
