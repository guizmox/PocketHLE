//! Keep process exit status separate from the parent's CreateProcess reply.
//! Existing frontends expose different codes. Changing these is a guest ABI decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Frontend {
    Desktop,
    Android,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Cpu,
    CeImage,
    Image,
    Handles,
    CommandLine,
    Memory,
    Storage,
    Profile,
    Gps,
    Registry,
    Identity,
    Colors,
    PocketPcIdentity,
}

#[derive(Debug, PartialEq, Eq)]
struct Codes {
    pub status: u32,
    /// None preserves the startup guard's previous error.
    pub parent: Option<u32>,
}

impl Failure {
    fn codes(self, frontend: Frontend) -> Codes {
        use Failure::*;
        use Frontend::*;
        let (status, parent) = match (self, frontend) {
            (Cpu | CeImage | Image, _) => (0xc0000135, None),
            (Handles | CommandLine, _) | (Memory, Desktop) => (0xc0000017, Some(8)),
            (Memory, Android) => (0xc0000135, Some(8)),
            (Storage | Profile, _) | (Registry, Desktop) => (29, Some(29)),
            (Gps | Colors, Desktop) => (87, Some(87)),
            (Identity, Desktop) => (29, None),
            (Gps | Identity, Android) => (0xc000000d, None),
            (Registry | Colors, Android) => (0xc0000135, None),
            (PocketPcIdentity, _) => (87, None),
        };
        Codes { status, parent }
    }
}

#[derive(Debug)]
pub struct LaunchError {
    pub failure: Failure,
    pub message: String,
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LaunchError {}

impl LaunchError {
    pub(super) fn new(failure: Failure, message: impl Into<String>) -> Self {
        Self {
            failure,
            message: message.into(),
        }
    }

    /// Keep standalone diagnostics distinct from errors appended to the launch summary.
    pub fn report(
        self,
        frontend: Frontend,
        mut lines: Vec<String>,
        parent: Option<&mut u32>,
    ) -> (String, u32) {
        let codes = self.failure.codes(frontend);
        if let (Some(slot), Some(error)) = (parent, codes.parent) {
            *slot = error;
        }
        if matches!(self.failure, Failure::Storage | Failure::CeImage)
            || (self.failure == Failure::CommandLine && frontend == Frontend::Android)
        {
            return (self.message, codes.status);
        }
        lines.push(self.message);
        (lines.join("\n"), codes.status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Failure::*;
    use Frontend::*;

    #[test]
    fn memory_preserves_distinct_exit_status_and_common_parent_reply() {
        for (host, status) in [(Desktop, 0xc0000017), (Android, 0xc0000135)] {
            let mut parent = 193;
            let result =
                LaunchError::new(Memory, "RAM").report(host, vec!["app".into()], Some(&mut parent));
            assert_eq!(result, ("app\nRAM".into(), status));
            assert_eq!(parent, 8);
            assert_eq!(
                Handles.codes(host),
                Codes {
                    status: 0xc0000017,
                    parent: Some(8)
                }
            );
        }
    }

    #[test]
    fn device_failures_only_replace_an_explicit_parent_error() {
        for (kind, desktop, android, expected) in [
            (Gps, 87, 0xc000000d, 87),
            (Colors, 87, 0xc0000135, 87),
            (Registry, 29, 0xc0000135, 29),
            (Identity, 29, 0xc000000d, 193),
            (PocketPcIdentity, 87, 87, 193),
            (Image, 0xc0000135, 0xc0000135, 193),
            (CeImage, 0xc0000135, 0xc0000135, 193),
            (Cpu, 0xc0000135, 0xc0000135, 193),
        ] {
            for (host, status, reply) in [(Desktop, desktop, expected), (Android, android, 193)] {
                let mut parent = 193;
                let result =
                    LaunchError::new(kind, "failure").report(host, vec![], Some(&mut parent));
                assert_eq!((result.1, parent), (status, reply), "{host:?} {kind:?}");
            }
        }
    }

    #[test]
    fn storage_and_profile_keep_their_diagnostic_context() {
        for host in [Desktop, Android] {
            for (kind, expected) in [(Storage, "failed"), (Profile, "app\nfailed")] {
                let error = LaunchError::new(kind, "failed");
                assert_eq!(
                    error.report(host, vec!["app".into()], None),
                    (expected.into(), 29)
                );
                assert_eq!(kind.codes(host).parent, Some(29));
            }
        }
    }
}
