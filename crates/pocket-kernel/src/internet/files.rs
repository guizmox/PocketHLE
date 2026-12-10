//! Guest files backing WinINet responses. URLMon can hold a file after
//! closing its request by retaining an InternetLockRequestFile token.
use super::{Handle, Result, State};
use crate::vfs::Vfs;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Serialize, Deserialize)]
struct ResponseFile {
    path: String,
    suggested_name: Option<String>,
}

/// Content-Disposition is untrusted. Only offer a single guest filename.
fn attachment_name(value: &str) -> Option<String> {
    let (disposition, parameters) = value.split_once(';')?;
    if !disposition.trim().eq_ignore_ascii_case("attachment") {
        return None;
    }
    parameters
        .split(';')
        .filter_map(|parameter| parameter.split_once('='))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case("filename"))
        .map(|(_, name)| name.trim().trim_matches('"'))
        .filter(|name| valid_filename(name))
        .map(str::to_owned)
}

fn valid_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && name.encode_utf16().count() <= 255
        && !name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct ResponseFiles {
    paths: HashMap<u32, ResponseFile>,
    locks: HashMap<u32, u32>,
    // A file requested after consumption would be missing its prefix.
    consumed: HashSet<u32>,
}

impl State {
    pub fn response_file(&mut self, vfs: &mut Vfs, request: u32) -> Result<&str> {
        if self.request(request)?.transfer.is_none() {
            return Err(12019);
        }
        if !self.files.paths.contains_key(&request) {
            if self.files.consumed.contains(&request) {
                return Err(2);
            }
            match vfs.attributes(r"\Temp") {
                Err(2 | 3) => match vfs.create_directory(r"\Temp") {
                    Ok(()) | Err(183) => {}
                    Err(error) => return Err(error),
                },
                Err(error) => return Err(error),
                Ok(_) => {}
            }
            let suggested_name = self
                .request(request)?
                .transfer
                .as_mut()
                .unwrap()
                .head()?
                .and_then(|head| {
                    head.headers
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case("Content-Disposition"))
                        .and_then(|(_, value)| attachment_name(value))
                });
            let (path, _) = vfs.temporary_file(r"\Temp", "INE", 0)?;
            self.files.paths.insert(
                request,
                ResponseFile {
                    path,
                    suggested_name,
                },
            );
        }
        Ok(&self.files.paths[&request].path)
    }

    pub fn suggested_download_name(&self, name: &str) -> Option<&str> {
        self.files.paths.values().find_map(|file| {
            (file.path.eq_ignore_ascii_case(name)
                || file
                    .path
                    .rsplit('\\')
                    .next()
                    .is_some_and(|basename| basename.eq_ignore_ascii_case(name)))
            .then_some(file.suggested_name.as_deref())
            .flatten()
        })
    }

    pub fn record_response_bytes(
        &mut self,
        vfs: &mut Vfs,
        request: u32,
        bytes: &[u8],
    ) -> Result<()> {
        self.files.consumed.insert(request);
        if let Some(file) = self.files.paths.get(&request) {
            let file = vfs.open_file(&file.path, 2, 3, 3, true, 0)?.handle;
            let result = vfs.write_file_contents(file, bytes);
            vfs.close(file);
            result?;
        }
        Ok(())
    }

    pub fn lock_response_file(&mut self, request: u32) -> Result<u32> {
        if self.files.locks.len() >= 512 {
            return Err(8);
        }
        if !self.files.paths.contains_key(&request) || !self.handles.contains_key(&request) {
            return Err(2);
        }
        let token = self.next;
        self.next = self.next.checked_add(1).ok_or(8u32)?;
        self.files.locks.insert(token, request);
        Ok(token)
    }

    pub fn unlock_response_file(&mut self, vfs: &mut Vfs, token: u32) -> Result<()> {
        let request = self.files.locks.remove(&token).ok_or(6u32)?;
        self.reap_response_file(vfs, request);
        Ok(())
    }

    pub fn reset_response_file(&mut self, vfs: &Vfs, request: u32) -> Result<()> {
        if self.files.locks.values().any(|id| *id == request) {
            return Err(12019);
        }
        if let Some(file) = self.files.paths.get(&request) {
            match vfs.delete(&file.path) {
                Ok(()) | Err(2) => {}
                Err(error) => return Err(error),
            }
            self.files.paths.remove(&request);
        }
        self.files.consumed.remove(&request);
        Ok(())
    }

    pub fn close_with_files(&mut self, vfs: &mut Vfs, handle: u32) -> bool {
        let closed = self.close(handle);
        self.files
            .consumed
            .retain(|id| self.handles.contains_key(id));
        let paths: Vec<_> = self.files.paths.keys().copied().collect();
        for request in paths {
            self.reap_response_file(vfs, request);
        }
        closed
    }

    pub(crate) fn close_all_response_files(&mut self, vfs: &mut Vfs) {
        self.files.locks.clear();
        for file in self.files.paths.drain().map(|(_, file)| file) {
            let _ = vfs.delete(&file.path);
        }
        self.files.consumed.clear();
    }

    fn reap_response_file(&mut self, vfs: &mut Vfs, request: u32) {
        if self.handles.contains_key(&request) || self.files.locks.values().any(|id| *id == request)
        {
            return;
        }
        if let Some(file) = self.files.paths.get(&request) {
            if matches!(vfs.delete(&file.path), Ok(()) | Err(2)) {
                self.files.paths.remove(&request);
            }
        }
    }

    pub(crate) fn capture_response_files(&self) -> ResponseFiles {
        ResponseFiles {
            paths: self.files.paths.clone(),
            locks: self.files.locks.clone(),
            consumed: self.files.consumed.clone(),
        }
    }

    pub(crate) fn restore_response_files(
        &mut self,
        files: ResponseFiles,
    ) -> std::result::Result<(), String> {
        let is_request = |id| matches!(self.handles.get(id), Some(Handle::Request(_)));
        let mut paths = HashSet::new();
        if files.paths.len() > 512
            || files.locks.len() > 512
            || files.consumed.iter().any(|id| !is_request(id))
            || files.paths.iter().any(|(id, file)| {
                let name = file.path.strip_prefix(r"\Temp\INE");
                !(0xb7300000..self.next).contains(id)
                    || (self.handles.contains_key(id) && !is_request(id))
                    || !paths.insert(&file.path)
                    || file
                        .suggested_name
                        .as_deref()
                        .is_some_and(|name| !valid_filename(name))
                    || !name.is_some_and(|name| {
                        name.len() == 8
                            && name.ends_with(".TMP")
                            && name.as_bytes()[..4].iter().all(u8::is_ascii_hexdigit)
                    })
            })
            || files.locks.iter().any(|(&token, id)| {
                !files.paths.contains_key(id)
                    || !(0xb7300000..self.next).contains(&token)
                    || self.handles.contains_key(&token)
            })
        {
            return Err("invalid WinINet response-file checkpoint".into());
        }
        self.files = files;
        Ok(())
    }
}
