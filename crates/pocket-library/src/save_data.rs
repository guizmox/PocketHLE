//! Per-game save paths and the legacy `PHSAVE01` payload API.
//!
//! Launchers and the guest VFS use the save directory. The payload helpers
//! remain available for callers that already store a `save.dat` envelope.

use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

pub const SAVE_DIR_NAME: &str = "saves";
pub const SAVE_FILE_NAME: &str = "save.dat";
const MAGIC: &[u8; 8] = b"PHSAVE01";
const VERSION: u32 = 1;
const MAX_PAYLOAD: usize = 64 * 1024 * 1024;

pub fn save_dir_for(library_root: &Path, game_id: &str) -> PathBuf {
    library_root.join("games").join(game_id).join(SAVE_DIR_NAME)
}

pub fn save_path_for(library_root: &Path, game_id: &str) -> PathBuf {
    save_dir_for(library_root, game_id).join(SAVE_FILE_NAME)
}

/// Write a legacy payload in the original `PHSAVE01` format.
pub fn save_bytes(path: &Path, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_PAYLOAD {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "save payload is too large",
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "save path has no parent"))?;
    let directory = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(MAGIC)?;
    temporary.write_all(&VERSION.to_le_bytes())?;
    temporary.write_all(&(payload.len() as u64).to_le_bytes())?;
    temporary.write_all(payload)?;
    temporary.write_all(&crc32(payload).to_le_bytes())?;
    temporary.as_file().sync_all()?;
    temporary
        .into_temp_path()
        .persist(path)
        .map_err(|error| error.error)
}

/// Read a legacy payload after checking its declared size and checksum.
pub fn load_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut header = [0; 20];
    read_save_field(&mut file, &mut header, "invalid save header")?;
    if &header[..8] != MAGIC {
        return Err(invalid_data("invalid save header"));
    }
    let version = u32::from_le_bytes(header[8..12].try_into().unwrap());
    if version != VERSION {
        return Err(invalid_data("unsupported save version"));
    }
    let length = u64::from_le_bytes(header[12..20].try_into().unwrap());
    if length > MAX_PAYLOAD as u64 {
        return Err(invalid_data("invalid save length"));
    }

    let mut payload = Vec::new();
    (&mut file).take(length).read_to_end(&mut payload)?;
    if payload.len() as u64 != length {
        return Err(invalid_data("invalid save length"));
    }
    let mut checksum = [0; 4];
    read_save_field(&mut file, &mut checksum, "invalid save length")?;
    let mut trailing = [0; 1];
    match file.read_exact(&mut trailing) {
        Ok(()) => return Err(invalid_data("invalid save length")),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => {}
        Err(error) => return Err(error),
    }
    if crc32(&payload) != u32::from_le_bytes(checksum) {
        return Err(invalid_data("save checksum mismatch"));
    }
    Ok(Some(payload))
}

fn read_save_field(
    file: &mut fs::File,
    bytes: &mut [u8],
    truncated: &'static str,
) -> io::Result<()> {
    file.read_exact(bytes).map_err(|error| {
        if error.kind() == ErrorKind::UnexpectedEof {
            invalid_data(truncated)
        } else {
            error
        }
    })
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_save_is_a_clean_new_game() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_bytes(&dir.path().join("missing.dat")).unwrap(), None);
    }

    // CRC-32 of "123456789" is 0xcbf43926.
    const LEGACY: &[u8] =
        b"PHSAVE01\x01\0\0\0\x09\0\0\0\0\0\0\0\x31\x32\x33\x34\x35\x36\x37\x38\x39\x26\x39\xf4\xcb";

    #[test]
    fn legacy_envelope_is_still_read_and_written_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("save.dat");
        fs::write(&path, LEGACY).unwrap();
        let payload = load_bytes(&path).unwrap().unwrap();
        assert_eq!(payload, b"123456789");
        save_bytes(&path, &payload).unwrap();
        assert_eq!(fs::read(path).unwrap(), LEGACY);
    }

    #[test]
    fn replacing_a_payload_keeps_an_unrelated_tmp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("save.dat");
        let neighbour = dir.path().join("save.tmp");
        fs::write(&neighbour, b"other data").unwrap();
        save_bytes(&path, b"first").unwrap();
        save_bytes(&path, b"replacement").unwrap();
        assert_eq!(
            load_bytes(&path).unwrap().as_deref(),
            Some(&b"replacement"[..])
        );
        assert_eq!(fs::read(neighbour).unwrap(), b"other data");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn invalid_lengths_are_rejected_even_with_a_valid_payload_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("save.dat");
        for cut in [0, 7, 19, 20, LEGACY.len() - 1] {
            fs::write(&path, &LEGACY[..cut]).unwrap();
            assert_eq!(
                load_bytes(&path).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
        }

        let mut bytes = LEGACY.to_vec();
        bytes.push(0);
        fs::write(&path, &bytes).unwrap();
        assert_eq!(
            load_bytes(&path).unwrap_err().kind(),
            ErrorKind::InvalidData
        );

        bytes[12..20].copy_from_slice(&((1u64 << 32) + 9).to_le_bytes());
        fs::write(&path, &bytes[..LEGACY.len()]).unwrap();
        assert_eq!(
            load_bytes(&path).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn save_round_trip_and_corruption_are_detected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saves").join("save.dat");
        save_bytes(&path, b"level=4;score=9001").unwrap();
        assert_eq!(load_bytes(&path).unwrap().unwrap(), b"level=4;score=9001");
        let mut bytes = fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert_eq!(
            load_bytes(&path).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}
