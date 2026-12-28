//! Backend-neutral persistence and verified cold-launch targets.
use super::{Host, ProcessSnapshots, Replies};
use crate::LaunchContext;
use pocket_core::SessionSnapshot;
use std::{
    path::PathBuf,
    sync::mpsc::{channel, Receiver},
    time::Instant,
};

/// Fully decoded archive shared by both frontends and both execution engines.
pub(super) enum Archive {
    Native(SessionSnapshot),
    Managed(pocket_netcf::snapshot::ManagedSnapshot),
}
impl Archive {
    fn engine(&self) -> crate::compatibility::Engine {
        match self {
            Self::Native(_) => crate::compatibility::Engine::Arm,
            Self::Managed(_) => crate::compatibility::Engine::CompactFramework,
        }
    }
    fn environment(&self) -> &std::collections::BTreeMap<String, String> {
        match self {
            Self::Native(s) => s.environment(),
            Self::Managed(s) => s.environment(),
        }
    }
    fn identities(&self) -> Vec<(&str, [u8; 32])> {
        match self {
            Self::Native(s) => s.executable_identities(),
            Self::Managed(s) => vec![(s.program_path(), s.executable())],
        }
    }
    fn read(mut input: impl std::io::Read) -> std::io::Result<Self> {
        use std::io::Read;
        let mut magic = [0; 8];
        input.read_exact(&mut magic)?;
        let stream = std::io::Cursor::new(magic).chain(input);
        match &magic {
            b"PHSECT01" => SessionSnapshot::read(stream).map(Self::Native),
            b"PHCFSE01" | b"PHCFSE02" => {
                pocket_netcf::snapshot::ManagedSnapshot::read(stream).map(Self::Managed)
            }
            _ => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Unsupported snapshot execution engine",
            )),
        }
    }
    fn write(&self, output: &mut dyn std::io::Write) -> std::io::Result<()> {
        match self {
            Self::Native(s) => s.write(output),
            Self::Managed(s) => s.write(output),
        }
    }
    pub fn install(self, process: &mut ProcessSnapshots) {
        match self {
            Self::Native(s) => process.restore = Some(s),
            Self::Managed(s) => process.managed_restore = Some(s),
        }
    }
}
/// No native handles enter this worker. Slot replacement and replies are shared.
pub(super) fn write_checkpoint(path: PathBuf, snapshot: Archive, replies: Replies) {
    replies.write(move || {
        let started = Instant::now();
        let result = pocket_library::snapshot_slot::save(&path, |output| snapshot.write(output))
            .map_err(|error| error.to_string());
        log::debug!(
            "Snapshot compression and write took {:?}",
            started.elapsed()
        );
        result
    });
}
/// The frontend only drains its inputs. All checkpoint request handling and
/// completion/error delivery stay in this shared coordinator.
pub fn queue_managed_captures(
    host: &mut impl Host,
    captures: &mut Vec<pocket_netcf::host::CaptureRequest>,
) {
    if host.snapshots().requests.is_empty() {
        return;
    }
    let replies = Replies::take(&mut host.snapshots().requests);
    match host.launch_context() {
        Some(context) => captures.push(managed_request(context, replies)),
        None => replies.finish(Err("Missing managed launch context".into())),
    }
}
/// Managed callbacks capture on their owning emulation thread, then use the
/// same background writer/atomic slot as native processes.
fn managed_request(context: LaunchContext, replies: Replies) -> pocket_netcf::host::CaptureRequest {
    let environment =
        crate::compatibility::environment(&context, crate::compatibility::Engine::CompactFramework);
    let path = pocket_library::snapshot_slot::path_for(&context.library, &context.game);
    pocket_netcf::host::CaptureRequest::new(environment, move |captured| match captured {
        Ok(snapshot) => write_checkpoint(path, Archive::Managed(snapshot), replies),
        Err(error) => replies.finish(Err(error)),
    })
}
fn load(context: &LaunchContext) -> Result<Option<(u64, Archive)>, String> {
    let path = pocket_library::snapshot_slot::path_for(&context.library, &context.game);
    pocket_library::snapshot_slot::open(&path)
        .and_then(|slot| {
            slot.map(|(time, payload)| Archive::read(payload).map(|saved| (time, saved)))
                .transpose()
        })
        .map_err(|e| e.to_string())
}
/// Retain exactly the archive validated before stopping the running game.
pub struct PreparedRestore {
    timestamp: u64,
    archive: Archive,
    executable: PathBuf,
    context: LaunchContext,
}
pub struct RestoreTarget {
    pub timestamp: u64,
    pub executable: PathBuf,
    pub context: LaunchContext,
}
impl PreparedRestore {
    pub fn install(self, process: &mut ProcessSnapshots) -> RestoreTarget {
        process.launch_config = Some(self.context.config.clone());
        self.archive.install(process);
        RestoreTarget {
            timestamp: self.timestamp,
            executable: self.executable,
            context: self.context,
        }
    }
}
impl std::fmt::Debug for PreparedRestore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedRestore")
            .field("timestamp", &self.timestamp)
            .field("executable", &self.executable)
            .finish_non_exhaustive()
    }
}
fn verify_program(
    context: &LaunchContext,
    (guest, expected): (&str, [u8; 32]),
    launch: Option<&std::path::Path>,
) -> Result<PathBuf, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let path = super::resolve_program(context, guest, launch)?;
    let mut file = std::fs::File::open(&path)
        .map_err(|e| format!("Cannot read saved executable {guest}: {e}"))?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    let actual: [u8; 32] = digest.finalize().into();
    if actual != expected {
        return Err(format!("Snapshot executable has changed: {guest}"));
    }
    Ok(path)
}

pub fn prepare(context: &LaunchContext) -> Result<Option<PreparedRestore>, String> {
    let Some((timestamp, archive)) = load(context)? else {
        return Ok(None);
    };
    crate::compatibility::validate(
        archive.environment(),
        &crate::compatibility::environment(context, archive.engine()),
    )?;
    // The root identity always precedes any suspended children.
    let mut identities = archive.identities().into_iter();
    let root = identities.next().ok_or("Snapshot has no executable")?;
    let game = &context.game;
    let launch = if game.is_windows_ce() || pocket_library::is_gizmondo_game(game, &context.library)
    {
        None
    } else {
        Some(game.launch_path(&context.library))
    };
    let executable = verify_program(context, root, launch.as_deref())?;
    for child in identities {
        verify_program(context, child, None)?;
    }
    Ok(Some(PreparedRestore {
        timestamp,
        archive,
        executable,
        context: context.clone(),
    }))
}

/// Both GUIs validate off the UI/emulation threads. Dropping the receiver
/// cancels delivery; a completed archive owns bytes, never native resources.
pub type Preparation = Receiver<Result<Option<PreparedRestore>, String>>;
pub fn prepare_async(context: LaunchContext) -> Result<Preparation, String> {
    let (reply, receiver) = channel();
    std::thread::Builder::new()
        .name("pockethle-snapshot-verify".into())
        .spawn(move || {
            let _ = reply.send(prepare(&context));
        })
        .map_err(|e| format!("Cannot start snapshot verification: {e}"))?;
    Ok(receiver)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::fs;

    #[test]
    fn only_the_main_module_uses_the_verified_renderer_variant() {
        let tmp = tempfile::tempdir().unwrap();
        let game: pocket_library::GameEntry = serde_json::from_value(serde_json::json!({
            "id": "test", "display_name": "Test", "source_cab": "test.cab",
            "executable": "extracted/main.exe", "platform": "pocket_pc"
        }))
        .unwrap();
        let ctx = LaunchContext {
            library: tmp.path().into(),
            card: game.extracted_dir(tmp.path()),
            game,
            config: Default::default(),
        };
        fs::create_dir_all(&ctx.card).unwrap();
        let original = ctx.game.executable_path(&ctx.library);
        let variant = ctx.card.join("main_3d.exe");
        let outside = tmp.path().join("outside.exe");
        fs::write(&original, b"software").unwrap();
        fs::write(&variant, b"hardware").unwrap();
        fs::write(&outside, b"hardware").unwrap();
        let guest = ctx
            .game
            .guest_launch_paths(&ctx.library)
            .unwrap()
            .module_path;
        let identity = (guest.as_str(), Sha256::digest(b"hardware").into());
        assert_eq!(
            verify_program(&ctx, identity, Some(&variant)).unwrap(),
            variant.canonicalize().unwrap()
        );
        assert!(verify_program(&ctx, identity, Some(&outside)).is_err());
        assert!(verify_program(&ctx, identity, None).is_err());
        let child = (guest.as_str(), Sha256::digest(b"software").into());
        assert_eq!(
            verify_program(&ctx, child, None).unwrap(),
            original.canonicalize().unwrap()
        );
        fs::write(&variant, b"changed").unwrap();
        assert!(verify_program(&ctx, identity, Some(&variant)).is_err());
    }
}
