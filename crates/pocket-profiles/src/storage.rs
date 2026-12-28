//! Strict TOML and file operations shared by both launchers. All paths originate
//! from a fixed directory, its regular entries or a validated ID.
use super::{cpu, gpu, Catalog, Device, Id, UNICORN};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const MAX_PROFILE_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Cpu,
    Gpu,
    Device,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Cpu, Self::Gpu, Self::Device];

    fn dir(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Device => "devices",
        }
    }
    fn parse(name: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|k| k.dir() == name)
            .ok_or("Unknown profile type".into())
    }
    fn defaults(self) -> &'static [(Id, &'static str)] {
        use crate::builtins;
        match self {
            Self::Cpu => builtins::CPUS,
            Self::Gpu => builtins::GPUS,
            Self::Device => builtins::DEVICES,
        }
    }
    fn original(self, id: Id) -> Option<&'static str> {
        self.defaults()
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, data)| *data)
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct ProfileFile {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub warning: String,
}

struct Store {
    catalog: Catalog,
    files: BTreeMap<(Kind, Id), PathBuf>,
}

fn parse(data: &str) -> Result<(Id, toml::Table), String> {
    if data.len() > MAX_PROFILE_BYTES {
        return Err("Profile exceeds 16 KiB".into());
    }
    let mut fields = data.parse::<toml::Table>().map_err(|e| e.to_string())?;
    let id: Id = fields
        .remove("id")
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or("Missing string id")?
        .parse()?;
    if id == UNICORN {
        return Err("The unicorn ID is reserved".into());
    }
    Ok((id, fields))
}

impl Catalog {
    fn insert(&mut self, kind: Kind, id: Id, fields: toml::Table) -> Result<(), String> {
        let fields = toml::Value::Table(fields);
        let invalid = |e: toml::de::Error| e.to_string();
        match kind {
            Kind::Cpu => {
                let model: cpu::Model = fields.try_into().map_err(invalid)?;
                model.validate()?;
                self.cpus.insert(id, model);
            }
            Kind::Gpu => {
                let model: gpu::Model = fields.try_into().map_err(invalid)?;
                model.validate()?;
                if self
                    .gpus
                    .get(&id)
                    .is_some_and(|base| base.compatibility != model.compatibility)
                {
                    return Err("Use a new ID to change built-in GPU compatibility".into());
                }
                self.gpus.insert(id, model);
            }
            Kind::Device => {
                let device: Device = fields.try_into().map_err(invalid)?;
                self.validate_device(id, &device)?;
                self.devices.insert(id, device);
            }
        }
        Ok(())
    }
}

pub fn read_profile(path: &Path) -> Result<String, String> {
    if !path.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Choose a regular TOML file".into());
    }
    let mut data = String::new();
    fs::File::open(path)
        .and_then(|f| {
            f.take(MAX_PROFILE_BYTES as u64 + 1)
                .read_to_string(&mut data)
        })
        .map_err(|e| e.to_string())?;
    if data.len() > MAX_PROFILE_BYTES {
        return Err("Profile exceeds 16 KiB".into());
    }
    Ok(data)
}

fn publish(path: &Path, data: &[u8], replace: bool) -> io::Result<()> {
    let mut staged =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    staged.write_all(data)?;
    staged.as_file().sync_all()?;
    if replace {
        staged.into_temp_path().persist(path).map_err(|e| e.error)?;
        Ok(())
    } else {
        pocket_host_fs::persist_new(staged, path)
    }
}

fn directory(path: &Path) -> io::Result<()> {
    if let Err(e) = fs::create_dir(path) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e);
        }
    }
    if !path.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(())
}

impl Store {
    fn new() -> Self {
        let defaults = bundled();
        Self {
            catalog: Catalog {
                cpus: defaults.cpus.clone(),
                gpus: defaults.gpus.clone(),
                devices: defaults.devices.clone(),
                ..Catalog::default()
            },
            files: BTreeMap::new(),
        }
    }

    /// Components are self-contained. Device operations need up-to-date
    /// references, including components imported since the last launch.
    fn open(root: &Path, kind: Kind) -> Result<Self, String> {
        let mut store = Self::new();
        let kinds = match kind {
            Kind::Device => &Kind::ALL[..],
            _ => std::slice::from_ref(&kind),
        };
        for &kind in kinds {
            store
                .scan(&root.join("profiles"), kind)
                .map_err(|e| format!("profiles/{}: {e}", kind.dir()))?;
        }
        Ok(store)
    }

    fn scan(&mut self, root: &Path, kind: Kind) -> io::Result<()> {
        directory(root)?;
        let dir = root.join(kind.dir());
        directory(&dir)?;
        let mut paths = Vec::new();
        for entry in dir.read_dir()? {
            let entry = entry?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
                && entry.file_type()?.is_file()
            {
                paths.push(path);
            }
        }
        // A stray copy must never take precedence over a canonical default.
        paths.sort_by_key(|path| {
            let stem = path.file_stem().and_then(|s| s.to_str());
            (
                !kind
                    .defaults()
                    .iter()
                    .any(|(id, _)| Some(id.as_str()) == stem),
                path.clone(),
            )
        });
        for path in paths {
            let result = read_profile(&path).and_then(|data| {
                // Unmodified defaults are already parsed and validated.
                let (id, fields) = match kind.defaults().iter().find(|(_, text)| *text == data) {
                    Some(&(id, _)) => (id, None),
                    None => {
                        let (id, fields) = parse(&data)?;
                        (id, Some(fields))
                    }
                };
                if let Some(first) = self.files.get(&(kind, id)) {
                    return Err(format!("duplicate ID {id:?} in {}", first.display()));
                }
                if let Some(fields) = fields {
                    self.catalog.insert(kind, id, fields)?;
                }
                self.files.insert((kind, id), path.clone());
                Ok(())
            });
            if let Err(e) = result {
                self.catalog
                    .diagnostics
                    .push(format!("{}: {e}", path.display()));
            }
        }
        for &(id, data) in kind.defaults() {
            if self.files.contains_key(&(kind, id)) {
                continue;
            }
            let path = dir.join(format!("{id:?}.toml"));
            // Keep a malformed default recoverable with Reset. Never replace
            // a valid document that happens to have a different file name.
            if path.symlink_metadata().is_ok_and(|m| m.is_file())
                && !self.files.values().any(|p| p == &path)
            {
                self.files.insert((kind, id), path);
                continue;
            }
            match publish(&path, data.as_bytes(), false) {
                Ok(()) => {
                    self.files.insert((kind, id), path);
                }
                Err(e) => self
                    .catalog
                    .diagnostics
                    .push(format!("{}: {e}. Using embedded {id:?}.", path.display())),
            }
        }
        Ok(())
    }

    fn file(&self, kind: Kind, id: Id) -> Result<&Path, String> {
        self.files
            .get(&(kind, id))
            .map(PathBuf::as_path)
            .ok_or_else(|| format!("Profile {id:?} not found"))
    }
}

pub(super) fn bundled() -> &'static Catalog {
    static DEFAULTS: OnceLock<Catalog> = OnceLock::new();
    DEFAULTS.get_or_init(|| {
        let mut catalog = Catalog::default();
        for kind in Kind::ALL {
            for &(id, data) in kind.defaults() {
                let (key, fields) = parse(data).expect("bundled TOML");
                assert_eq!(key, id);
                catalog.insert(kind, id, fields).expect("bundled profile");
            }
        }
        catalog.order_choices();
        catalog
    })
}

/// Startup can use embedded defaults if a directory is unreadable. File
/// management instead reports I/O errors before making a change.
pub(super) fn load(root: &Path) -> Catalog {
    let mut store = Store::new();
    for kind in Kind::ALL {
        if let Err(e) = store.scan(&root.join("profiles"), kind) {
            store
                .catalog
                .diagnostics
                .push(format!("profiles/{}: {e}", kind.dir()));
        }
    }
    store.catalog.order_choices();
    store.catalog
}

pub fn profile_files(root: &Path) -> Result<Vec<ProfileFile>, String> {
    let store = Store::open(root, Kind::Device)?;
    Ok(store
        .files
        .keys()
        .map(|&(kind, id)| {
            let name = match kind {
                Kind::Device => store.catalog.devices[&id].name.clone(),
                Kind::Cpu => format!("{id:?} ({} MHz)", store.catalog.cpus[&id].mhz),
                Kind::Gpu => id.as_str().into(),
            };
            ProfileFile {
                warning: String::new(),
                kind: kind.dir().into(),
                id: id.as_str().into(),
                name,
                builtin: kind.original(id).is_some(),
            }
        })
        .collect())
}

pub fn import_profile(root: &Path, kind: &str, bytes: &[u8]) -> Result<(), String> {
    let kind = Kind::parse(kind)?;
    let (id, fields) = parse(std::str::from_utf8(bytes).map_err(|e| e.to_string())?)?;
    let mut store = Store::open(root, kind)?;
    if kind.original(id).is_some() || store.files.contains_key(&(kind, id)) {
        return Err(format!("Profile {id:?} already exists. Choose a new ID."));
    }
    store.catalog.insert(kind, id, fields)?;
    let path = root
        .join("profiles")
        .join(kind.dir())
        .join(format!("custom-{id:?}.toml"));
    publish(&path, bytes, false).map_err(|e| e.to_string())
}

pub fn export_profile(root: &Path, kind: &str, id: &str) -> Result<Vec<u8>, String> {
    let kind = Kind::parse(kind)?;
    let id = id.parse()?;
    let store = Store::open(root, kind)?;
    let data = read_profile(store.file(kind, id)?)?;
    let (actual, fields) = parse(&data)?;
    if actual != id {
        return Err("Profile ID changed. Reopen the list.".into());
    }
    let mut catalog = store.catalog;
    catalog.insert(kind, id, fields)?;
    Ok(data.into_bytes())
}

pub fn export_profile_to(root: &Path, kind: &str, id: &str, path: &Path) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or("Missing destination folder")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(
        root.join("profiles")
            .canonicalize()
            .map_err(|e| e.to_string())?,
    ) {
        return Err("Choose a destination outside the active profiles folder".into());
    }
    publish(path, &export_profile(root, kind, id)?, false).map_err(|e| e.to_string())
}

/// Restore a built-in or return the validated custom path to the catalog transaction.
pub fn prepare_removal(root: &Path, kind: &str, id: &str) -> Result<Option<PathBuf>, String> {
    let kind = Kind::parse(kind)?;
    let id = id.parse()?;
    let original = kind.original(id);
    // Deleting a component requires checking every on-disk device reference.
    let store = Store::open(
        root,
        if original.is_some() {
            kind
        } else {
            Kind::Device
        },
    )?;
    let path = store.file(kind, id)?;
    if let Some(data) = original {
        return publish(path, data.as_bytes(), true)
            .map(|_| None)
            .map_err(|e| e.to_string());
    }
    if let Some(device) = store.catalog.devices.values().find(|d| match kind {
        Kind::Cpu => d.cpu == id,
        Kind::Gpu => d.gpu == Some(id),
        Kind::Device => false,
    }) {
        return Err(format!("Profile {id:?} is in use by {}", device.name));
    }
    Ok(Some(path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_cpu_identities_match_the_original_oem_responses() {
        for (id, name, revision, vendor) in [
            ("sa1110", "SA-1110", 4, "Intel Corporation"),
            ("s3c2440", "S3C2440", 4, "Samsung Electronics"),
            ("gizmondo", "S3C2440", 4, "Samsung Electronics"),
            ("pxa255", "PXA255", 5, "Intel Corporation"),
            ("pxa270_520", "PXA270", 5, "Intel Corporation"),
            ("pxa270_624", "PXA270", 5, "Intel Corporation"),
        ] {
            let identity = &bundled().cpu(id).unwrap().identity;
            assert_eq!(
                (
                    identity.name.as_str(),
                    identity.revision,
                    identity.vendor.as_str()
                ),
                (name, revision, vendor)
            );
            assert_eq!(identity.core, "ARM");
            assert_eq!(identity.processor_type, 2577);
        }
    }

    #[test]
    fn imports_require_explicit_identities_and_known_behavior() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cpu = export_profile(root, "cpu", "sa1110").unwrap();
        let cpu = String::from_utf8(cpu)
            .unwrap()
            .replace("id = \"sa1110\"", "id = \"lab\"");
        let (before, table) = cpu.split_once("[identity]").unwrap();
        let (_, cache) = table.split_once("[cache]").unwrap();
        for bad in [
            format!("{before}processor = 'sa1110'\n[cache]{cache}"),
            cpu.replace("revision = 4", "revision = 65536"),
            cpu.replace("revision = 4", "revision = -1"),
            cpu.replace("revision = 4", "unknown = 4"),
            cpu.replace("revision = 4", "revision = 4\nflags = 42"),
        ] {
            assert!(import_profile(root, "cpu", bad.as_bytes()).is_err());
        }
        let gpu = "id='lab'\ncompatibility='generic'\ntriangles_per_second=20\npixels_per_second=30\n[identity]\nname='GPU'\nvendor='Lab'";
        for bad in [
            gpu.replace("compatibility='generic'", "driver='intel2700g'"),
            gpu.replace("generic", "unknown"),
            gpu.replace("[identity]", "pipeline='unknown'\n[identity]"),
            gpu.replace("vendor='Lab'", "vendor_id=-1\nvendor='Lab'"),
            gpu.replace("vendor='Lab'", ""),
        ] {
            assert!(import_profile(root, "gpu", bad.as_bytes()).is_err());
        }
        let gpu = gpu.replace(
            "[identity]",
            "pipeline='serial'\n[identity]\nvendor_id=123\ndevice_id=456",
        );
        import_profile(root, "gpu", gpu.as_bytes()).unwrap();
        let catalog = load(root);
        let model = catalog.gpu("lab").unwrap();
        assert_eq!(model.compatibility, gpu::Compatibility::Generic);
        assert_eq!(model.pipeline, gpu::Pipeline::Serial);
        assert_eq!(
            (model.identity.vendor_id, model.identity.device_id),
            (123, 456)
        );
    }

    #[test]
    fn install_edit_rename_recover_and_reset_without_overwriting_user_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let first = Store::open(root, Kind::Device).unwrap();
        assert!(first.catalog.diagnostics.is_empty());
        assert_eq!(first.files.len(), 17);
        let path = root.join("profiles/cpu/pxa270_624.toml");
        let original = fs::read_to_string(&path).unwrap();
        let edited = original.replace("mhz = 624", "mhz = 416");
        let alias = path.with_file_name("edited.toml");
        fs::rename(&path, &alias).unwrap();
        fs::write(&alias, &edited).unwrap();
        let second = load(root);
        assert!(!path.exists());
        assert_eq!(second.cpu("pxa270_624").unwrap().mhz, 416);
        assert!(import_profile(root, "cpu", original.as_bytes()).is_err());
        assert_eq!(fs::read_to_string(&alias).unwrap(), edited);
        assert!(prepare_removal(root, "cpu", "pxa270_624")
            .unwrap()
            .is_none());
        assert_eq!(fs::read_to_string(&alias).unwrap(), original);
        fs::rename(&alias, &path).unwrap();
        fs::write(&path, "bad toml").unwrap();
        let recovered = load(root);
        assert!(!recovered.diagnostics.is_empty());
        assert_eq!(recovered.cpu("pxa270_624").unwrap().mhz, 624);
        assert_eq!(fs::read_to_string(&path).unwrap(), "bad toml");
        assert!(prepare_removal(root, "cpu", "pxa270_624")
            .unwrap()
            .is_none());
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn document_types_and_links_are_checked_before_publication() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let count = profile_files(root).unwrap().len();
        let device = "id='test'\nname='Test'\nplatform='pocketpc'\ncpu='sa1110'\n";
        for bad in [
            device.replace("'test'", "'unicorn'"),
            device.replace("'test'", "'../test'"),
            device.replace("sa1110", "missing"),
            device.replace("pocketpc", "gizmondo"),
            format!("{device}gpu='goforce4500'"),
            format!("{device}gpu='unknown'"),
            format!("{device}rogue=true"),
            "x".repeat(MAX_PROFILE_BYTES + 1),
        ] {
            assert!(import_profile(root, "devices", bad.as_bytes()).is_err());
        }
        assert!(import_profile(root, "gpu", device.as_bytes()).is_err());
        assert!(import_profile(root, "../gpu", device.as_bytes()).is_err());
        assert!(import_profile(root, "cpu", &[0xff]).is_err());
        assert_eq!(profile_files(root).unwrap().len(), count);
        let dest = root.join("export.toml");
        export_profile_to(root, "gpu", "intel2700g", &dest).unwrap();
        assert!(export_profile_to(root, "gpu", "goforce4500", &dest).is_err());
        assert_eq!(
            fs::read(dest).unwrap(),
            export_profile(root, "gpu", "intel2700g").unwrap()
        );
    }

    #[test]
    fn component_operations_do_not_scan_unrelated_directories() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = export_profile(root, "cpu", "sa1110").unwrap();
        let data = String::from_utf8(source)
            .unwrap()
            .replace("id = \"sa1110\"", "id = \"test_cpu\"");
        import_profile(root, "cpu", data.as_bytes()).unwrap();
        assert_eq!(
            export_profile(root, "cpu", "test_cpu").unwrap(),
            data.as_bytes()
        );
        assert!(!root.join("profiles/gpu").exists());
        assert!(!root.join("profiles/devices").exists());

        // Losing access to device definitions must not bypass dependency checks.
        fs::write(root.join("profiles/devices"), b"blocked").unwrap();
        assert!(prepare_removal(root, "cpu", "test_cpu").is_err());
        assert!(root.join("profiles/cpu/custom-test_cpu.toml").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directory_is_never_seeded_or_imported_into() {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), temp.path().join("profiles")).unwrap();
        assert!(!load(temp.path()).diagnostics.is_empty());
        let data = "id='test'\nname='Test'\nplatform='pocketpc'\ncpu='sa1110'\n";
        assert!(import_profile(temp.path(), "devices", data.as_bytes()).is_err());
        assert_eq!(outside.path().read_dir().unwrap().count(), 0);
    }
}
