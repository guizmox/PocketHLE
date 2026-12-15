//! Read-only application assets and shared binary cursors.
use super::Startup;
use crate::{
    metadata::binary::Member,
    vm::{Fault, Machine, Value},
};
use std::collections::{BTreeMap, BTreeSet};

const MAX_OPEN_STREAMS: usize = 256;
const MAX_STREAM_IDENTITIES: usize = 16_384;

#[derive(Default)]
pub(super) struct Files {
    streams: BTreeMap<usize, Stream>,
    // A closed identity can still be referenced by a reader. Keep only its
    // identity until the next collection, outside the open stream quota.
    closed: BTreeSet<usize>,
    readers: BTreeMap<usize, usize>,
}
struct Stream {
    source: Source,
    position: usize,
}
enum Source {
    File(Vec<u8>),
    Memory(Value),
}
impl Files {
    pub(super) fn active(&self) -> bool {
        !self.streams.is_empty() || !self.closed.is_empty()
    }
    pub(super) fn trace(&self, id: usize, roots: &mut Vec<Value>) {
        if let Some(stream) = self.readers.get(&id) {
            roots.push(Value::Reference(*stream))
        }
        if let Some(Stream {
            source: Source::Memory(array),
            ..
        }) = self.streams.get(&id)
        {
            roots.push(*array)
        }
    }
    pub(super) fn sweep(&mut self, live: &[bool]) {
        self.closed.retain(|&id| live[id]);
        self.streams.retain(|&id, _| live[id]);
        self.readers.retain(|&id, _| live[id]);
    }
    pub(super) fn close(&mut self, id: usize) -> bool {
        if self.streams.remove(&id).is_some() {
            self.closed.insert(id);
            true
        } else {
            self.closed.contains(&id)
        }
    }
    fn insert(&mut self, id: usize, source: Source) -> Result<(), Fault> {
        if self.closed.contains(&id) || self.streams.contains_key(&id) {
            return Err(Fault::StreamIo);
        }
        if self.streams.len() >= MAX_OPEN_STREAMS
            || self.streams.len() + self.closed.len() >= MAX_STREAM_IDENTITIES
        {
            return Err(Fault::Budget);
        }
        self.streams.insert(
            id,
            Stream {
                source,
                position: 0,
            },
        );
        Ok(())
    }
    fn read(
        &mut self,
        machine: &mut Machine,
        id: usize,
        op: Member,
        params: &[Value],
    ) -> Result<Value, Fault> {
        use Member::*;
        use Value::{Int, Long};
        let stream = self.streams.get_mut(&id).ok_or(Fault::StreamIo)?;
        let bytes = match &stream.source {
            Source::Memory(a) => machine.bytes(*a).ok_or(Fault::Reference)?,
            Source::File(data) => data.as_slice(),
        };
        let pos = stream.position;
        match (op, params) {
            (Length, []) => Ok(Long(bytes.len() as i64)),
            (Position, []) => Ok(Long(pos as i64)),
            (ReadInt | ReadFloat, []) => {
                let word = bytes
                    .get(pos..pos + 4)
                    .ok_or(Fault::StreamIo)?
                    .try_into()
                    .map_err(|_| Fault::StreamIo)?;
                stream.position += 4;
                Ok(if op == ReadInt {
                    Int(i32::from_le_bytes(word))
                } else {
                    Value::Float(u32::from_le_bytes(word))
                })
            }
            (Read, [array, Int(offset), Int(count)]) => {
                let span = crate::binary::range(
                    *offset,
                    *count,
                    machine.bytes(*array).ok_or(Fault::Reference)?.len(),
                )?;
                let n = span.len().min(bytes.len() - pos);
                machine.charge(n)?;
                match &stream.source {
                    Source::Memory(src) => machine.copy_bytes(*src, pos, *array, span.start, n)?,
                    Source::File(data) => machine.bytes_mut(*array).ok_or(Fault::Reference)?[span]
                        [..n]
                        .copy_from_slice(&data[pos..pos + n]),
                }
                stream.position += n;
                Ok(Int(n as i32))
            }
            _ => Err(Fault::InvalidSignature),
        }
    }
}

// Root-relative CE asset names stay within the application's read-only mount.
fn asset_path(program: &str, path: &str) -> Option<String> {
    let directory = program.rsplit_once(['\\', '/'])?.0.replace('/', "\\");
    let path = path.replace('/', "\\");
    if path.len() > 1024 || path.contains([':', '\0']) {
        return None;
    }
    let relative = path
        .get(..directory.len())
        .filter(|prefix| prefix.eq_ignore_ascii_case(&directory))
        .map(|_| &path[directory.len()..])
        .and_then(|p| p.strip_prefix('\\'))
        .or_else(|| path.strip_prefix('\\'))
        .unwrap_or(&path);
    if relative.split('\\').any(|s| matches!(s, "" | "." | "..")) {
        return None;
    }
    Some(format!("{directory}\\{relative}"))
}

impl Startup<'_> {
    pub(super) fn file_call(
        &mut self,
        machine: &mut Machine,
        op: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Member::*;
        use Value::{Int, Reference as Ref};
        match (op, args) {
            (Exists | Open, [name]) => {
                let path = self
                    .resolve_string(*name)
                    .and_then(|s| asset_path(&self.program_path, &s))
                    .filter(|p| self.assets.resolve_mounted_file(p).is_some());
                if op == Exists {
                    return Ok(Some(Int(path.is_some() as i32)));
                }
                let path = path.ok_or(Fault::MissingFile)?;
                let used: usize = self
                    .files
                    .streams
                    .values()
                    .map(|s| match &s.source {
                        Source::File(v) => v.len(),
                        _ => 0,
                    })
                    .sum();
                let limit = (32 * 1024 * 1024 - used).min(8 * 1024 * 1024);
                let bytes = crate::storage::read_bounded(&mut self.assets, &path, limit as u64)
                    .ok_or(Fault::StreamIo)?;
                machine.charge(bytes.len())?;
                let id = machine.service_identity()?;
                self.files.insert(id, Source::File(bytes))?;
                Ok(Some(Ref(id)))
            }
            (Memory, [Ref(id), array]) if machine.bytes(*array).is_some() => {
                self.files.insert(*id, Source::Memory(*array))?;
                Ok(None)
            }
            (Reader, [Ref(_), Ref(id)]) | (Length | Position | Read, [Ref(id), ..])
                if self.files.closed.contains(id) =>
            {
                Err(Fault::StreamIo)
            }
            (Reader, [Ref(id), Ref(stream)]) if self.files.streams.contains_key(stream) => {
                self.files.readers.insert(*id, *stream);
                Ok(None)
            }
            (ReadInt | ReadFloat, [Ref(reader)]) => {
                let stream = *self.files.readers.get(reader).ok_or(Fault::Reference)?;
                self.files.read(machine, stream, op, &[]).map(Some)
            }
            (Close, [Ref(id)]) if self.files.close(*id) => Ok(None),
            (Length | Position | Read, [Ref(id), params @ ..])
                if self.files.streams.contains_key(id) =>
            {
                self.files.read(machine, *id, op, params).map(Some)
            }
            _ => crate::binary::call(machine, &self.streams, op, args).map(Some),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn asset_names_stay_in_the_program_directory() {
        let exe = r"\Apps\Example\run.exe";
        for name in ["/data/file", "data/file", r"\Apps\Example\data\file"] {
            assert_eq!(
                asset_path(exe, name).as_deref(),
                Some(r"\Apps\Example\data\file")
            );
        }
        for name in [
            "../other",
            "/data/../file",
            "//share/path",
            "C:/file",
            "/",
            "bad\0path",
        ] {
            assert_eq!(asset_path(exe, name), None);
        }
    }
    #[test]
    fn memory_stream_shares_the_buffer_and_binary_cursor() {
        let mut m = Machine::new(100);
        let array = m.byte_array(&[1, 2, 3, 4, 5]).unwrap();
        let mut files = Files::default();
        let id = m.service_identity().unwrap();
        files.insert(id, Source::Memory(array)).unwrap();
        m.bytes_mut(array).unwrap()[0] = 8;
        assert_eq!(
            files.read(&mut m, id, Member::ReadInt, &[]),
            Ok(Value::Int(0x04030208))
        );
        assert_eq!(
            files.read(&mut m, id, Member::ReadFloat, &[]),
            Err(Fault::StreamIo)
        );
        assert_eq!(
            files.read(
                &mut m,
                id,
                Member::Read,
                &[array, Value::Int(0), Value::Int(3)]
            ),
            Ok(Value::Int(1))
        );
        assert_eq!(m.bytes(array).unwrap()[0], 5);
        assert!(files.close(id) && files.close(id));
        assert_eq!(
            files.read(&mut m, id, Member::Length, &[]),
            Err(Fault::StreamIo)
        );
    }
    #[test]
    fn absolute_asset_prefix_ignores_case() {
        assert_eq!(
            asset_path(r"\Apps\Example\run.exe", r"\apps\example\data\file").unwrap(),
            r"\Apps\Example\data\file"
        );
        assert_eq!(
            asset_path("/Apps/Example/run.exe", "/APPS/example2/data").unwrap(),
            r"\Apps\Example\APPS\example2\data"
        );
        assert!(asset_path("/Apps/Example/run.exe", "/APPS/example/../data").is_none());
    }
    #[test]
    fn closed_streams_do_not_consume_open_slots() {
        let mut f = Files::default();
        for id in 1..=257 {
            assert!(f.insert(id, Source::File(vec![])).is_ok(), "id {id}");
            assert!(f.close(id) && f.close(id));
        }
        assert!(f.active());
        f.sweep(&[false; 258]);
        assert!(!f.active());
        for id in 1..=MAX_OPEN_STREAMS {
            f.insert(id, Source::File(vec![])).unwrap();
        }
        assert_eq!(f.insert(257, Source::File(vec![])), Err(Fault::Budget));
        assert!(f.close(1));
        f.insert(257, Source::File(vec![])).unwrap();
        assert_eq!(
            f.read(&mut Machine::new(1), 1, Member::Length, &[]),
            Err(Fault::StreamIo)
        );
    }
}
