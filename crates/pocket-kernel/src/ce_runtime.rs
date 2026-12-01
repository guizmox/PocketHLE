//! Process-local diagnostic metadata and parked device-suspend associations.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct State {
    pub debug_zones: BTreeMap<u32, DebugZones>,
    pub power_calls: BTreeMap<(usize, u32, u32), u64>,
    #[serde(skip)]
    pub suspend_observation: Option<(u64, usize)>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct DebugZones {
    pub address: u32,
    pub name: String,
    pub zones: [String; 16],
    pub mask: u32,
}
impl State {
    pub fn validate(
        &self,
        threads: impl Fn(usize) -> bool,
        modules: impl Fn(u32) -> bool,
    ) -> Result<(), String> {
        if self.debug_zones.len() > 256
            || self.power_calls.len() > 128
            || self.debug_zones.iter().any(|(m, d)| {
                !modules(*m)
                    || d.address == 0
                    || d.name.encode_utf16().count() > 32
                    || d.zones.iter().any(|z| z.encode_utf16().count() > 32)
            })
            || self
                .power_calls
                .iter()
                .any(|((t, thunk, sp), g)| !threads(*t) || *thunk == 0 || *sp == 0 || *g == 0)
        {
            return Err("invalid CE process service metadata".into());
        }
        Ok(())
    }
}
