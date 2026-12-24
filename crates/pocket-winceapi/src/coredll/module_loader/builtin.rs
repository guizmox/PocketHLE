//! LoadLibrary eligibility is stricter than GetModuleHandle. A synthetic
//! export-backed DLL must have thunks before the guest can load it.
use super::{gles_module_handle, FAKE_MODULE_HANDLE, HSS_MODULE_HANDLE};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Builtin {
    Fixed(u32),
    Exported(u32),
    ProcessLauncher,
}
impl Builtin {
    pub(super) fn handle(self, launch_enabled: bool, exported: impl FnOnce(u32) -> bool) -> u32 {
        let id = match self {
            Self::Fixed(id) => return id,
            Self::ProcessLauncher if !launch_enabled => return 0,
            Self::ProcessLauncher => pocket_kernel::SDLAUNCH_MODULE_HANDLE,
            Self::Exported(id) => id,
        };
        if exported(id) {
            id
        } else {
            0
        }
    }
}
pub(super) fn resolve(
    basename: &str,
    request: &str,
    native_ws2: impl FnOnce() -> bool,
) -> Option<Builtin> {
    use Builtin::*;
    Some(match basename {
        "note_prj.dll" => Exported(pocket_kernel::NOTE_PRJ_MODULE_HANDLE),
        "sdlaunch.dll" => ProcessLauncher,
        "coredll.dll" => Fixed(FAKE_MODULE_HANDLE),
        _ if matches!(request, "toolhelp.dll" | "toolhelp") => {
            Fixed(pocket_kernel::TOOLHELP_MODULE_HANDLE)
        }
        "aygshell.dll" => Exported(pocket_kernel::AYGSHELL_MODULE_HANDLE),
        "gx.dll" => Exported(0x1000_0001),
        "ddraw.dll" => Exported(pocket_kernel::DDRAW_MODULE_HANDLE),
        "d3dm.dll" => Exported(pocket_kernel::D3DM_MODULE_HANDLE),
        "commctrl.dll" => Exported(0x1000_0002),
        "hss.dll" => Exported(HSS_MODULE_HANDLE),
        "wininet.dll" => Fixed(pocket_kernel::WININET_MODULE_HANDLE),
        "winsock.dll" => Fixed(pocket_kernel::WINSOCK_MODULE_HANDLE),
        "ws2.dll" if !native_ws2() => Fixed(pocket_kernel::WS2_MODULE_HANDLE),
        "ole32.dll" => Exported(pocket_kernel::OLE32_MODULE_HANDLE),
        "imgdecmp.dll" => Exported(FAKE_MODULE_HANDLE),
        _ => Exported(gles_module_handle(request)?),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unavailable_thunks_do_not_turn_into_native_fallback() {
        for name in [
            "gx.dll",
            "commctrl.dll",
            "ddraw.dll",
            "d3dm.dll",
            "ole32.dll",
            "aygshell.dll",
            "hss.dll",
            "imgdecmp.dll",
            "note_prj.dll",
            "libgles_cm.dll",
        ] {
            let policy = || resolve(name, name, || panic!()).unwrap();
            assert_eq!(policy().handle(true, |_| false), 0, "{name}");
            assert_ne!(policy().handle(true, |_| true), 0, "{name}");
        }
    }
    #[test]
    fn launcher_requires_both_permission_and_exports() {
        for enabled in [false, true] {
            for available in [false, true] {
                assert_eq!(
                    Builtin::ProcessLauncher.handle(enabled, |_| available) != 0,
                    enabled && available
                );
            }
        }
    }
    #[test]
    fn native_winsock_and_unknown_libraries_fall_through() {
        assert_eq!(resolve("ws2.dll", "ws2", || true), None);
        assert_eq!(
            resolve("ws2.dll", "ws2", || false),
            Some(Builtin::Fixed(pocket_kernel::WS2_MODULE_HANDLE))
        );
        assert_eq!(resolve("other.dll", "other", || panic!()), None);
    }
}
