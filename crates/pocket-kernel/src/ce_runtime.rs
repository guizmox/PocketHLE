//! CE version policy, process-local diagnostics and parked device-suspend associations.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// The loader and ActiveSync also need these checks before a process exists.
pub fn legacy_rom(version: (u32, u32, u32)) -> bool {
    version.0 <= 3
}

pub fn ce6_or_later(version: (u32, u32, u32)) -> bool {
    version.0 >= 6
}

pub const LEGACY_PROGRAMS: &str = r"\Windows\Programs";

impl crate::KernelState {
    /// An imported image always owns its version. A Pocket PC preference
    /// does not switch the loader, registry or native CE services.
    pub fn reported_ce_version(&self) -> (u32, u32, u32) {
        self.ce_version
            .or(self.pocketpc_version)
            .unwrap_or(crate::DEFAULT_POCKET_PC_VERSION)
    }

    pub fn supports_context_menus(&self) -> bool {
        self.reported_ce_version() >= (4, 20, 0)
    }

    pub fn invalid_get_message_result(&self) -> u32 {
        if self.reported_ce_version().0 < 4 {
            u32::MAX
        } else {
            0
        }
    }

    // Image-only decisions must never fall back to a standalone application's identity.
    pub fn is_ce211_image(&self) -> bool {
        matches!(self.ce_version, Some((2, 11, _)))
    }

    pub fn is_ce2_or_3_image(&self) -> bool {
        matches!(self.ce_version, Some((2 | 3, _, _)))
    }

    /// Some images (including CE 4) keep Explorer directly under HKLM.
    pub fn shell_folder_override(&self, name: &str) -> Option<String> {
        let path = |key| match self.registry.value(key, name) {
            Some(crate::registry::RegistryValue::Sz(value)) if !value.is_empty() => Some(value),
            _ => None,
        };
        path(r"HKLM\System\Explorer\Shell Folders").or_else(|| {
            self.ce_version
                .and_then(|_| path(r"HKLM\Explorer\Shell Folders"))
        })
    }

    /// Keep a Start Menu tree if it is the only one on the legacy image.
    pub fn legacy_programs_path(&self) -> String {
        if let Some(path) = self.shell_folder_override("Programs") {
            return path;
        }
        let directory = |path| {
            self.vfs
                .attributes(path)
                .is_ok_and(|flags| flags & 0x10 != 0)
        };
        let start = r"\Windows\Start Menu\Programs";
        if !directory(LEGACY_PROGRAMS) && directory(start) {
            start.into()
        } else {
            LEGACY_PROGRAMS.into()
        }
    }

    pub fn uses_legacy_shell_trap(&self) -> bool {
        self.is_ce211_image() || matches!(self.ce_version, Some((3, _, _)))
    }

    pub fn is_ce4_image(&self) -> bool {
        matches!(self.ce_version, Some((4, _, _)))
    }

    pub fn supports_direct_caller_mapping(&self) -> bool {
        self.is_ce211_image() || matches!(self.ce_version, Some((3 | 4, _, _)))
    }

    pub fn is_ce6_image(&self) -> bool {
        matches!(self.ce_version, Some((6, _, _)))
    }

    pub fn is_ce6_or_later_image(&self) -> bool {
        self.ce_version.is_some_and(ce6_or_later)
    }
}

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
    fn reported_identity_never_enables_native_image_services() {
        let mut state = crate::test_support::fresh_kernel();
        for (version, error, menus) in [
            ((2, 11, 0), u32::MAX, false),
            ((3, 0, 0), u32::MAX, false),
            ((4, 0, 0), 0, false),
            ((4, 19, 999), 0, false),
            ((4, 20, 0), 0, true),
            ((4, 21, 0), 0, true),
            ((5, 0, 0), 0, true),
            ((5, 1, 0), 0, true),
            ((5, 2, 19208), 0, true),
            ((6, 0, 0), 0, true),
        ] {
            state.pocketpc_version = Some(version);
            assert_eq!(state.reported_ce_version(), version);
            assert_eq!(state.invalid_get_message_result(), error);
            assert_eq!(state.supports_context_menus(), menus);
            assert!(!state.is_ce211_image() && !state.is_ce2_or_3_image());
            assert!(!state.uses_legacy_shell_trap() && !state.supports_direct_caller_mapping());
            assert!(
                !state.is_ce4_image() && !state.is_ce6_image() && !state.is_ce6_or_later_image()
            );
        }
    }

    #[test]
    fn image_services_follow_the_device_even_with_a_pocket_pc_override() {
        use crate::ce_services::ApiSetAbi;
        let mut state = crate::test_support::fresh_kernel();
        state.pocketpc_version = Some((4, 20, 1081));
        for (version, bits) in [
            ((2, 11, 7), Some(32)),
            ((3, 0, 0), Some(32)),
            ((4, 0, 0), Some(32)),
            ((5, 0, 0), Some(32)),
            ((6, 0, 0), Some(64)),
            // Check exact vs range predicates without accepting extra image ABIs.
            ((2, 10, 0), None),
            ((7, 0, 0), None),
        ] {
            state.ce_version = Some(version);
            assert_eq!(state.reported_ce_version(), version);
            assert_eq!(
                ApiSetAbi::for_image_version(version).map(ApiSetAbi::signature_bits),
                bits
            );
            let major = version.0;
            assert_eq!(legacy_rom(version), major <= 3);
            assert_eq!(state.is_ce211_image(), major == 2 && bits.is_some());
            assert_eq!(state.is_ce2_or_3_image(), major <= 3);
            assert_eq!(state.uses_legacy_shell_trap(), bits.is_some() && major <= 3);
            assert_eq!(
                state.supports_direct_caller_mapping(),
                bits.is_some() && major <= 4
            );
            assert_eq!(state.is_ce4_image(), major == 4);
            assert_eq!(state.is_ce6_image(), bits == Some(64));
            assert_eq!(state.is_ce6_or_later_image(), major >= 6);
        }
    }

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
