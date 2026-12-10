//! Update the registration state in the original GTShell preferences.
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use pocket_core::{
    kernel::{
        crypto::{Digest, Sha1},
        vfs::Vfs,
    },
    winceapi::des_ecb,
};

const PREFERENCES: &str = r"\Flash Disk2\user.opt";
const MAX_PREFERENCES_BYTES: usize = 1024 * 1024;
const DWORD_COUNT: usize = 220;
const STRING_COUNT: usize = 111;
const REGISTRATION_SLOT: usize = 197;
const REGISTERED: u32 = 3;

pub(super) fn mark_registered(vfs: &mut Vfs) -> Result<()> {
    let source = match vfs.read_file_bytes(PREFERENCES, MAX_PREFERENCES_BYTES) {
        Ok(source) => source,
        Err(2 | 3) => return Ok(()), // GTShell creates its defaults on first use.
        Err(code) => bail!("Opening GTShell preferences (WinCE error {code})"),
    };
    if let Some(updated) = update_registration(source)? {
        vfs.write_file_atomic(PREFERENCES, &updated, false)
            .map_err(|code| anyhow::anyhow!("Saving GTShell preferences (WinCE error {code})"))?;
    }
    Ok(())
}

fn update_registration(mut encrypted: Vec<u8>) -> Result<Option<Vec<u8>>> {
    // When the original platform key is unavailable, the firmware derives the
    // DES key from this fallback string via SHA-1.
    let digest = Sha1::digest(b"EXAMPLE PRIVATE KEY");
    let key = digest[..8].try_into().unwrap();
    ensure!(
        des_ecb(&mut encrypted, key, false, true),
        "Unsupported GTShell preferences encryption"
    );
    let mut decoded = STANDARD
        .decode(encrypted)
        .context("Invalid GTShell preferences encoding")?;
    let payload = decoded
        .get(4..)
        .context("Missing GTShell preferences checksum")?;
    let strings = payload
        .get(DWORD_COUNT * 4..)
        .context("Incomplete GTShell preferences")?;
    ensure!(
        strings.len() % 2 == 0
            && strings
                .chunks_exact(2)
                .filter(|word| *word == [0, 0])
                .count()
                == STRING_COUNT
            && strings.ends_with(&[0, 0]),
        "Unrecognized GTShell preferences layout"
    );
    ensure!(
        decoded[..4] == checksum(payload).to_le_bytes(),
        "Invalid GTShell preferences checksum"
    );
    let offset = 4 + REGISTRATION_SLOT * 4;
    let registered = REGISTERED.to_le_bytes();
    if decoded[offset..offset + 4] == registered {
        return Ok(None);
    }
    decoded[offset..offset + 4].copy_from_slice(&registered);
    let crc = checksum(&decoded[4..]);
    decoded[..4].copy_from_slice(&crc.to_le_bytes());
    let mut updated = STANDARD.encode(decoded).into_bytes();
    ensure!(
        des_ecb(&mut updated, key, true, true),
        "Could not encode GTShell preferences"
    );
    Ok(Some(updated))
}

fn checksum(payload: &[u8]) -> u32 {
    let mut crc = 0xffffu16;
    for &byte in payload {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            let polynomial = if crc & 0x8000 == 0 { 0 } else { 0x1021 };
            crc = (crc << 1) ^ polynomial;
        }
    }
    u32::from(crc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_preserves_the_other_preferences() {
        let digest = Sha1::digest(b"EXAMPLE PRIVATE KEY");
        let key = digest[..8].try_into().unwrap();
        let mut original = vec![0; 4 + DWORD_COUNT * 4 + STRING_COUNT * 2];
        original[8..12].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        let crc = checksum(&original[4..]);
        original[..4].copy_from_slice(&crc.to_le_bytes());

        let mut encrypted = STANDARD.encode(&original).into_bytes();
        assert!(des_ecb(&mut encrypted, key, true, true));
        let updated = update_registration(encrypted).unwrap().unwrap();
        assert!(update_registration(updated.clone()).unwrap().is_none());

        let mut plaintext = updated;
        assert!(des_ecb(&mut plaintext, key, false, true));
        let actual = STANDARD.decode(plaintext).unwrap();
        let offset = 4 + REGISTRATION_SLOT * 4;
        original[offset..offset + 4].copy_from_slice(&REGISTERED.to_le_bytes());
        let crc = checksum(&original[4..]);
        original[..4].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(actual, original);
        assert!(update_registration(vec![0; 9]).is_err());
    }
}
