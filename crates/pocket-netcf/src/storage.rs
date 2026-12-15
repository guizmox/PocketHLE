//! File and XML services for the subset of Compact Framework serializers used
//! by simple settings classes. Guest paths are confined to a game's save folder.

use crate::metadata::Assembly;
use crate::vm::ObjectGraph;
use crate::vm::{Fault, Machine, Value};
use pocket_kernel::vfs::{Access, Vfs};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const XML_LIMIT: u64 = 64 * 1024;

#[derive(Default, Clone)]
pub struct Storage {
    pub root: Option<PathBuf>,
    readers: BTreeMap<usize, String>,
    writers: BTreeMap<usize, PathBuf>,
    serializers: BTreeMap<usize, u32>,
}

fn filename(path: &str) -> Option<&str> {
    let name = path.rsplit(['\\', '/']).next()?;
    (!name.is_empty()
        && !name.starts_with('.')
        && name.len() <= 120
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b' ')))
    .then_some(name)
}

impl Storage {
    pub fn sweep(&mut self, live: &[bool]) {
        self.readers.retain(|&id, _| live[id]);
        self.writers.retain(|&id, _| live[id]);
        self.serializers.retain(|&id, _| live[id]);
    }

    pub fn open_reader(&mut self, id: usize, path: &str) -> Result<(), Fault> {
        let root = self.root.as_ref().ok_or(Fault::MissingFile)?;
        let name = filename(path).ok_or(Fault::ManagedException)?;
        if !pocket_cab::plain_path_below(root, &root.join(name), false) {
            return Err(Fault::MissingFile);
        }
        let mut vfs = Vfs::new();
        vfs.mount_read_only("\\", root);
        let guest = format!("\\{name}");
        let bytes = read_bounded(&mut vfs, &guest, XML_LIMIT).ok_or(Fault::MissingFile)?;
        let text = String::from_utf8(bytes).map_err(|_| Fault::ManagedException)?;
        self.readers.insert(id, text);
        Ok(())
    }

    pub fn open_writer(&mut self, id: usize, path: &str) -> Result<(), Fault> {
        let root = self.root.as_ref().ok_or(Fault::ManagedException)?;
        let path = root.join(filename(path).ok_or(Fault::ManagedException)?);
        std::fs::create_dir_all(root).map_err(|_| Fault::ManagedException)?;
        if path.exists() && !pocket_cab::plain_path_below(root, &path, false) {
            return Err(Fault::ManagedException);
        }
        self.writers.insert(id, path);
        Ok(())
    }

    pub fn close(&mut self, id: usize) {
        self.readers.remove(&id);
        self.writers.remove(&id);
    }

    pub fn serializer(&mut self, id: usize, ty: u32) {
        self.serializers.insert(id, ty);
    }

    pub fn serialize(
        &self,
        assembly: &Assembly<'_>,
        machine: &mut Machine,
        serializer: usize,
        writer: usize,
        object: Value,
    ) -> Result<(), Fault> {
        let ty = *self.serializers.get(&serializer).ok_or(Fault::Reference)?;
        let path = self.writers.get(&writer).ok_or(Fault::Reference)?;
        let (name, fields) = assembly
            .primitive_fields(ty)
            .ok_or(Fault::InvalidSignature)?;
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
        let name = xml_name(name)?;
        out.push_str(&format!("<{name}>\n"));
        for (token, name, kind) in fields {
            let name = xml_name(name)?;
            let value = machine
                .field(object, token)?
                .unwrap_or_else(|| assembly.field_default(token));
            let value = match (kind, value) {
                (2, Value::Int(value)) => (value != 0).to_string(),
                (8, Value::Int(value)) => value.to_string(),
                (12, Value::Float(value)) => f32::from_bits(value).to_string(),
                _ => return Err(Fault::InvalidSignature),
            };
            out.push_str(&format!("  <{name}>{value}</{name}>\n"));
        }
        out.push_str(&format!("</{name}>\n"));
        if out.len() as u64 > XML_LIMIT {
            return Err(Fault::ManagedException);
        }
        write_atomic(path, out.as_bytes()).map_err(|_| Fault::ManagedException)
    }

    pub fn deserialize_plan(
        &self,
        assembly: &Assembly<'_>,
        serializer: usize,
        reader: usize,
    ) -> Result<(u32, Vec<(u32, Value)>), Fault> {
        let ty = *self.serializers.get(&serializer).ok_or(Fault::Reference)?;
        let text = self.readers.get(&reader).ok_or(Fault::Reference)?;
        let (name, fields) = assembly
            .primitive_fields(ty)
            .ok_or(Fault::InvalidSignature)?;
        let values = parse_xml(text, name)?;
        let mut result = Vec::new();
        for (token, name, kind) in fields {
            if let Some(value) = values.get(name) {
                let value = match kind {
                    2 => match value.as_str() {
                        "true" | "1" => Value::Int(1),
                        "false" | "0" => Value::Int(0),
                        _ => return Err(Fault::ManagedException),
                    },
                    8 => Value::Int(value.parse().map_err(|_| Fault::ManagedException)?),
                    12 => Value::Float(
                        value
                            .parse::<f32>()
                            .map_err(|_| Fault::ManagedException)?
                            .to_bits(),
                    ),
                    _ => return Err(Fault::InvalidSignature),
                };
                result.push((token, value));
            }
        }
        Ok((
            assembly.constructor(ty).ok_or(Fault::InvalidSignature)?,
            result,
        ))
    }
}

fn xml_name(name: &str) -> Result<&str, Fault> {
    let mut bytes = name.bytes();
    if bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        Ok(name)
    } else {
        Err(Fault::InvalidSignature)
    }
}

fn parse_xml(text: &str, expected: &str) -> Result<BTreeMap<String, String>, Fault> {
    use quick_xml::events::Event;
    let mut xml = quick_xml::Reader::from_str(text);
    xml.config_mut().trim_text(true);
    let mut values = BTreeMap::new();
    let mut depth = 0;
    let mut field = None;
    let mut closed = false;
    loop {
        match xml.read_event().map_err(|_| Fault::ManagedException)? {
            Event::Start(tag)
                if depth == 0 && !closed && tag.local_name().as_ref() == expected.as_bytes() =>
            {
                depth = 1
            }
            Event::Start(tag) if depth == 1 => {
                field = Some(
                    String::from_utf8(tag.local_name().as_ref().to_vec())
                        .map_err(|_| Fault::ManagedException)?,
                );
                depth = 2;
            }
            Event::Text(text) if depth == 2 => {
                let value = text.decode().map_err(|_| Fault::ManagedException)?;
                values.insert(
                    field.clone().ok_or(Fault::ManagedException)?,
                    value.into_owned(),
                );
            }
            Event::End(_) if depth == 2 => {
                depth = 1;
                field = None;
            }
            Event::End(_) if depth == 1 => {
                depth = 0;
                closed = true;
            }
            Event::Decl(_) | Event::Comment(_) => {}
            Event::Eof if closed && depth == 0 => return Ok(values),
            _ => return Err(Fault::ManagedException),
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let directory = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn read_bounded(vfs: &mut Vfs, path: &str, limit: u64) -> Option<Vec<u8>> {
    let handle = vfs.open(path, Access::Read, false)?;
    let result = (|| {
        let size = vfs.size(handle)?.min(limit.checked_add(1)?);
        if size > limit {
            return None;
        }
        let size = usize::try_from(size).ok()?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).ok()?;
        bytes.resize(size, 0);
        let mut offset = 0;
        while offset < bytes.len() {
            let n = vfs.read(handle, &mut bytes[offset..])?;
            if n == 0 {
                return None;
            }
            offset += n;
        }
        Some(bytes)
    })();
    vfs.close(handle);
    result
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct StorageSnapshot {
    readers: BTreeMap<usize, String>,
    writers: BTreeMap<usize, String>,
    serializers: BTreeMap<usize, u32>,
}
impl Storage {
    pub(crate) fn checkpoint(&self) -> Result<StorageSnapshot, String> {
        let writers = self
            .writers
            .iter()
            .map(|(&id, path)| {
                let root = self.root.as_ref().ok_or("Missing managed storage root")?;
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| "Managed writer escapes storage root")?;
                let name = relative
                    .to_str()
                    .filter(|s| filename(s) == Some(*s))
                    .ok_or("Invalid managed writer name")?;
                Ok((id, name.to_owned()))
            })
            .collect::<Result<_, String>>()?;
        Ok(StorageSnapshot {
            readers: self.readers.clone(),
            writers,
            serializers: self.serializers.clone(),
        })
    }
}
impl StorageSnapshot {
    pub(crate) fn restore(self, root: Option<PathBuf>) -> Result<Storage, String> {
        let writers = self
            .writers
            .into_iter()
            .map(|(id, name)| {
                if filename(&name) != Some(name.as_str()) {
                    return Err("Invalid saved managed writer name".into());
                }
                let root = root.as_ref().ok_or("Missing managed storage root")?;
                let path = root.join(name);
                if path.exists() && !pocket_cab::plain_path_below(root, &path, false) {
                    return Err("Saved managed writer escapes storage root".into());
                }
                Ok((id, path))
            })
            .collect::<Result<_, String>>()?;
        Ok(Storage {
            root,
            readers: self.readers,
            writers,
            serializers: self.serializers,
        })
    }
}
impl StorageSnapshot {
    pub(crate) fn validate_checkpoint(&self, machine: &impl ObjectGraph) -> bool {
        self.writers
            .values()
            .all(|name| filename(name) == Some(name.as_str()))
            && self
                .readers
                .keys()
                .chain(self.writers.keys())
                .chain(self.serializers.keys())
                .all(|&id| machine.live_object(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_xml_keeps_the_primitive_fields() {
        let fields = parse_xml(
            "<?xml version=\"1.0\"?><p:Settings xmlns:p=\"urn:test\">\r\n\
             <p:Count> 42 </p:Count><p:Enabled>true</p:Enabled>\r\n</p:Settings>",
            "Settings",
        )
        .unwrap();
        assert_eq!(fields.get("Count").map(String::as_str), Some("42"));
        assert_eq!(fields.get("Enabled").map(String::as_str), Some("true"));
        assert!(parse_xml("<Other><Count>42</Count></Other>", "Settings").is_err());
    }
}
