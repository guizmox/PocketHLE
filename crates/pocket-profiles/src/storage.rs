//! Strict TOML and file operations shared by both launchers. All paths originate
//! from a fixed directory, its regular entries or a validated ID.
use super::{cpu, gpu, Catalog, Device, Id, UNICORN};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub const MAX_PROFILE_BYTES: usize = 16 * 1024;

macro_rules! defaults {
    ($dir:literal, $($id:literal),+) => {{
        const FILES: &[(Id, &str)] = &[
            $((Id::new($id), include_str!(concat!("../../../profiles/", $dir, "/", $id, ".toml")))),+
        ];
        FILES
    }}
}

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
        match self {
            Self::Cpu => defaults!(
                "cpu",
                "sa1110",
                "s3c2440",
                "gizmondo",
                "pxa255",
                "pxa270_520",
                "pxa270_624"
            ),
            Self::Gpu => defaults!("gpu", "intel2700g", "goforce5500", "goforce4500"),
            Self::Device => defaults!(
                "devices",
                "sa1110",
                "s3c2440",
                "pxa255",
                "pxa270_520",
                "pxa270_520_goforce5500",
                "pxa270_624",
                "pxa270_624_intel2700g",
                "gizmondo"
            ),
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

#[derive(Default)]
pub(super) struct Store {
    pub catalog: Catalog,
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
                    .is_some_and(|base| base.driver != model.driver)
                {
                    return Err("Use a new ID to change a built-in driver".into());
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
            let result = read_profile(&path)
                .and_then(|s| parse(&s))
                .and_then(|(id, fields)| {
                    if let Some(first) = self.files.get(&(kind, id)) {
                        return Err(format!("duplicate ID {id:?} in {}", first.display()));
                    }
                    self.catalog.insert(kind, id, fields)?;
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

pub(super) fn load(root: Option<&Path>) -> Store {
    let mut store = Store::default();
    for kind in Kind::ALL {
        // Install the fallback before attempting overrides. Only trusted, bundled
        // coefficients go through this path. Device references are resolved last.
        for &(id, data) in kind.defaults() {
            let (key, fields) = parse(data).expect("bundled TOML");
            assert_eq!(key, id);
            store
                .catalog
                .insert(kind, id, fields)
                .expect("bundled profile");
        }
        if let Some(root) = root {
            if let Err(e) = store.scan(&root.join("profiles"), kind) {
                store
                    .catalog
                    .diagnostics
                    .push(format!("profiles/{}: {e}", kind.dir()));
            }
        }
    }
    store.catalog.order_choices();
    store
}

pub fn profile_files(root: &Path) -> Result<Vec<ProfileFile>, String> {
    let store = load(Some(root));
    if store.files.is_empty() && !store.catalog.diagnostics.is_empty() {
        return Err(store.catalog.diagnostics.join("\n"));
    }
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
    let mut store = load(Some(root));
    if kind.original(id).is_some() || store.files.contains_key(&(kind, id)) {
        return Err(format!("Profile {id:?} already exists. Choose a new ID."));
    }
    store.catalog.insert(kind, id, fields)?;
    let path = root
        .join("profiles")
        .join(kind.dir())
        .join(format!("custom-{id:?}.toml"));
    directory(&root.join("profiles"))
        .and_then(|_| directory(&root.join("profiles").join(kind.dir())))
        .and_then(|_| publish(&path, bytes, false))
        .map_err(|e| e.to_string())
}

pub fn export_profile(root: &Path, kind: &str, id: &str) -> Result<Vec<u8>, String> {
    let store = load(Some(root));
    let kind = Kind::parse(kind)?;
    let id = id.parse()?;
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
    let store = load(Some(root));
    let path = store.file(kind, id)?;
    if let Some(data) = kind.original(id) {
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
    fn install_edit_rename_recover_and_reset_without_overwriting_user_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let first = load(Some(root));
        assert!(first.catalog.diagnostics.is_empty());
        assert_eq!(first.files.len(), 17);
        let path = root.join("profiles/cpu/pxa270_624.toml");
        let original = fs::read_to_string(&path).unwrap();
        let edited = original.replace("mhz = 624", "mhz = 416");
        let alias = path.with_file_name("edited.toml");
        fs::rename(&path, &alias).unwrap();
        fs::write(&alias, &edited).unwrap();
        let second = load(Some(root));
        assert!(!path.exists());
        assert_eq!(second.catalog.cpu("pxa270_624").unwrap().mhz, 416);
        assert!(import_profile(root, "cpu", original.as_bytes()).is_err());
        assert_eq!(fs::read_to_string(&alias).unwrap(), edited);
        assert!(prepare_removal(root, "cpu", "pxa270_624")
            .unwrap()
            .is_none());
        assert_eq!(fs::read_to_string(&alias).unwrap(), original);
        fs::rename(&alias, &path).unwrap();
        fs::write(&path, "bad toml").unwrap();
        let recovered = load(Some(root));
        assert!(!recovered.catalog.diagnostics.is_empty());
        assert_eq!(recovered.catalog.cpu("pxa270_624").unwrap().mhz, 624);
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

    #[cfg(unix)]
    #[test]
    fn symlinked_directory_is_never_seeded_or_imported_into() {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), temp.path().join("profiles")).unwrap();
        let store = load(Some(temp.path()));
        assert!(!store.catalog.diagnostics.is_empty());
        let data = "id='test'\nname='Test'\nplatform='pocketpc'\ncpu='sa1110'\n";
        assert!(import_profile(temp.path(), "devices", data.as_bytes()).is_err());
        assert_eq!(outside.path().read_dir().unwrap().count(), 0);
    }
}
