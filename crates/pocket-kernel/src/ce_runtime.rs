//! Process-local diagnostic metadata and parked device-suspend associations.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub fn native_api_sets_requested() -> bool {
    std::env::var_os("POCKETHLE_NATIVE_CE_API").is_some()
        || std::env::var_os("POCKETHLE_NE2000_PROBE").is_some()
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct State {
    #[serde(skip)]
    pub ne2000_probe: Option<std::sync::Arc<std::sync::Mutex<ProbeInterrupt>>>,
    #[serde(skip)]
    pub probe_frames: Option<std::sync::Arc<dyn ProbeFramePump>>,
    #[serde(skip)]
    pub probe_caller_buffers: BTreeMap<u32, ProbeCallerBuffer>,
    #[serde(skip)]
    pub probe_caller_aliases: BTreeMap<(u32, u32, u32), u32>,
    #[serde(skip)]
    pub exception_filter: u32,
    #[serde(skip)]
    pub exception_handler: u32,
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
    pub(crate) fn checkpoint_supported(&self) -> bool {
        self.ne2000_probe.is_none()
            && self.probe_frames.is_none()
            && self.probe_caller_buffers.is_empty()
            && self.probe_caller_aliases.is_empty()
    }

    pub fn validate(
        &self,
        threads: impl Fn(usize) -> bool,
        modules: impl Fn(u32) -> bool,
    ) -> Result<(), String> {
        if !self.checkpoint_supported() {
            return Err("unsupported live WinCE native network resources".into());
        }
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

#[derive(Default)]
pub struct ProbeInterrupt {
    pub claimed: bool,
    pub reserved: bool,
    pub masked: bool,
    pub pending_ack: bool,
    pub asserted: bool,
    pub event: Option<u32>,
}

pub trait ProbeFramePump: Send + Sync {
    fn service_input(&self);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ProbeCallerBuffer {
    pub source: u32,
    pub size: u32,
    pub flags: u32,
    pub asynchronous: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_network_resources_cannot_enter_a_checkpoint() {
        let mut state = State::default();
        assert!(state.validate(|_| true, |_| true).is_ok());
        state.ne2000_probe = Some(Default::default());
        assert!(state.validate(|_| true, |_| true).is_err());
        state.ne2000_probe = None;
        state.probe_caller_aliases.insert((1, 2, 3), 4);
        assert!(state.validate(|_| true, |_| true).is_err());
    }
}
