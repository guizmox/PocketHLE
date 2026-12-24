//! WinCE CryptoAPI handlers.
use crate::{CallCtx, Handler, WinCeDispatcher};
use des::cipher::{Block, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use des::Des;
use pocket_kernel::{
    crypto::{CryptoHash, CryptoKey, CryptoPublicKey, Digest, Sha1},
    DispatchOutcome, KernelError,
};

const BAD_DATA: u32 = 0x8009_0005;
const BAD_FLAGS: u32 = 0x8009_0009;
const BAD_TYPE: u32 = 0x8009_000a;
const BAD_ALGID: u32 = 0x8009_0008;
const BAD_KEY: u32 = 0x8009_0003;
const BAD_HASH: u32 = 0x8009_0002;
const BAD_UID: u32 = 0x8009_0001;
const BAD_KEYSET: u32 = 0x8009_0016;
const MAX_BYTES: u32 = 8 * 1024 * 1024;
const OK: DispatchOutcome = DispatchOutcome::ReturnedR0(1);

pub fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("CryptAcquireContextW", acquire as Handler),
        ("CeGenRandom", ce_random),
        ("CryptGenRandom", crypt_random),
        ("CryptReleaseContext", release),
        ("CryptCreateHash", create_hash),
        ("CryptHashData", hash_data),
        ("CryptSetHashParam", set_hash_param),
        ("CryptImportKey", import_key),
        ("CryptVerifySignatureW", verify_signature),
        ("CryptDestroyHash", destroy_hash),
        ("CryptDeriveKey", derive_key),
        ("CryptSetKeyParam", set_key_param),
        ("CryptDestroyKey", destroy_key),
        ("CryptEncrypt", encrypt),
        ("CryptDecrypt", decrypt),
    ] {
        d.register_handler("coredll.dll", name, handler);
    }
}

fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    crate::coredll::set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

// Use OS entropy, not the deterministic guest CRT rand() state. No host RNG
// handle or seed is retained in a checkpoint; bytes already written are RAM.
fn random_bytes(
    ctx: &mut CallCtx<'_>,
    len: u32,
    output: u32,
) -> Result<DispatchOutcome, KernelError> {
    if len > MAX_BYTES {
        return fail(ctx, 87);
    }
    if len == 0 {
        return Ok(OK);
    }
    if !crate::guest_memory::access(ctx, output, len, pocket_cpu::Prot::WRITE)? {
        return fail(ctx, 998);
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(len as usize).is_err() {
        return fail(ctx, 8);
    }
    bytes.resize(len as usize, 0);
    if getrandom::fill(&mut bytes).is_err() {
        return fail(ctx, 31);
    }
    ctx.cpu.write_mem(output, &bytes)?;
    Ok(OK)
}
fn ce_random(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let len = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    random_bytes(ctx, len, output)
}
fn crypt_random(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let provider = ctx.arg_u32(0)?;
    if !ctx.kernel.crypto.providers.contains(&provider) {
        return fail(ctx, BAD_UID);
    }
    let len = ctx.arg_u32(1)?;
    let output = ctx.arg_u32(2)?;
    random_bytes(ctx, len, output)
}

fn acquire(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(0)?;
    let container = ctx.arg_u32(1)?;
    let name = ctx.arg_u32(2)?;
    let kind = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    if out == 0 || container != 0 {
        return fail(ctx, 87);
    }
    if kind != 1 {
        return fail(ctx, 0x8009_0014);
    }
    if name != 0
        && !crate::ce_shortcut::text(ctx, name, 260).is_ok_and(|name| {
            name.eq_ignore_ascii_case("Microsoft Enhanced Cryptographic Provider v1.0")
        })
    {
        return fail(ctx, 0x8009_0013);
    }
    match flags {
        0 if !ctx.kernel.crypto.default_keyset => return fail(ctx, BAD_KEYSET),
        8 if ctx.kernel.crypto.default_keyset => return fail(ctx, 0x8009_000f),
        0 | 8 | 0xf000_0000 => {}
        _ => return fail(ctx, BAD_FLAGS),
    }
    let Some(handle) = ctx.kernel.crypto.allocate() else {
        return fail(ctx, 8);
    };
    if ctx.cpu.write_mem(out, &handle.to_le_bytes()).is_err() {
        return fail(ctx, 998);
    }
    ctx.kernel.crypto.providers.insert(handle);
    if flags == 8 {
        ctx.kernel.crypto.default_keyset = true;
    }
    Ok(OK)
}

fn release(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let provider = ctx.arg_u32(0)?;
    if ctx.arg_u32(1)? != 0 {
        return fail(ctx, BAD_FLAGS);
    }
    let state = &mut ctx.kernel.crypto;
    if !state.providers.remove(&provider) {
        return fail(ctx, BAD_UID);
    }
    state.hashes.retain(|_, hash| hash.provider != provider);
    state.keys.retain(|_, key| key.provider != provider);
    state.public_keys.retain(|_, key| key.provider != provider);
    Ok(OK)
}

fn create_hash(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let provider = ctx.arg_u32(0)?;
    if !ctx.kernel.crypto.providers.contains(&provider) {
        return fail(ctx, BAD_UID);
    }
    if ctx.arg_u32(1)? != 0x8004 {
        return fail(ctx, BAD_ALGID);
    }
    if ctx.arg_u32(2)? != 0 || ctx.arg_u32(3)? != 0 {
        return fail(ctx, BAD_FLAGS);
    }
    let out = ctx.arg_u32(4)?;
    let Some(handle) = ctx.kernel.crypto.allocate() else {
        return fail(ctx, 8);
    };
    if ctx.cpu.write_mem(out, &handle.to_le_bytes()).is_err() {
        return fail(ctx, 998);
    }
    ctx.kernel.crypto.hashes.insert(
        handle,
        CryptoHash {
            provider,
            digest: Sha1::new(),
            finished: false,
            value: None,
        },
    );
    Ok(OK)
}

fn hash_data(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let ptr = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    if ctx.arg_u32(3)? != 0 {
        return fail(ctx, BAD_FLAGS);
    }
    let Some(hash) = ctx.kernel.crypto.hashes.get_mut(&handle) else {
        return fail(ctx, BAD_HASH);
    };
    if hash.finished {
        return fail(ctx, 0x8009_000c);
    }
    if len > MAX_BYTES {
        return fail(ctx, 8);
    }
    if len != 0 {
        let Ok(bytes) = ctx.cpu.read_mem(ptr, len) else {
            return fail(ctx, 998);
        };
        hash.digest.update(&bytes);
    }
    Ok(OK)
}

fn set_hash_param(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let parameter = ctx.arg_u32(1)?;
    let data = ctx.arg_u32(2)?;
    if ctx.arg_u32(3)? != 0 {
        return fail(ctx, BAD_FLAGS);
    }
    if parameter != 2 {
        return fail(ctx, BAD_TYPE);
    }
    let Some(hash) = ctx.kernel.crypto.hashes.get_mut(&handle) else {
        return fail(ctx, BAD_HASH);
    };
    if hash.finished {
        return fail(ctx, 0x8009_000c);
    }
    let mut digest = [0; 20];
    if ctx.cpu.read_mem_into(data, &mut digest).is_err() {
        return fail(ctx, 998);
    }
    hash.value = Some(digest);
    hash.finished = true;
    Ok(OK)
}

fn rsa_public_key(modulus_le: &[u8], exponent: u32) -> Option<rsa::PublicKey> {
    let bytes = modulus_le.iter().rposition(|&byte| byte != 0)? + 1;
    let precision = u32::try_from(bytes.checked_mul(8)?).ok()?;
    let modulus = rsa::BoxedUint::from_le_slice(&modulus_le[..bytes], precision).ok()?;
    // Keep the 4096-bit ceiling and admit legacy WinCE keys below 1024 bits.
    rsa::PublicKey::new_with_size_limits(modulus, rsa::BoxedUint::from(exponent), 0..=4096).ok()
}

fn import_key(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let provider = ctx.arg_u32(0)?;
    let data = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    if !ctx.kernel.crypto.providers.contains(&provider) {
        return fail(ctx, BAD_UID);
    }
    if ctx.arg_u32(3)? != 0 {
        return fail(ctx, BAD_KEY);
    }
    // Public keys may be imported with CRYPT_EXPORTABLE.
    if ctx.arg_u32(4)? & !1 != 0 {
        return fail(ctx, BAD_FLAGS);
    }
    let out = ctx.arg_u32(5)?;
    if !(20..=532).contains(&len) {
        return fail(ctx, BAD_DATA);
    }
    let Ok(blob) = ctx.cpu.read_mem(data, len) else {
        return fail(ctx, 998);
    };
    let word = |offset| u32::from_le_bytes(blob[offset..offset + 4].try_into().unwrap());
    if blob[..4] != [6, 2, 0, 0]
        || !matches!(word(4), 0x2400 | 0xa400)
        || word(8) != u32::from_le_bytes(*b"RSA1")
    {
        return fail(ctx, BAD_DATA);
    }
    let bits = word(12);
    let exponent = word(16);
    let modulus = &blob[20..];
    if bits != (modulus.len() as u32) * 8
        || modulus.last().is_none_or(|last| last & 0x80 == 0)
        || rsa_public_key(modulus, exponent).is_none()
    {
        return fail(ctx, BAD_DATA);
    }
    let Some(handle) = ctx.kernel.crypto.allocate() else {
        return fail(ctx, 8);
    };
    if ctx.cpu.write_mem(out, &handle.to_le_bytes()).is_err() {
        return fail(ctx, 998);
    }
    ctx.kernel.crypto.public_keys.insert(
        handle,
        CryptoPublicKey {
            provider,
            modulus_le: modulus.to_vec(),
            exponent,
        },
    );
    Ok(OK)
}

fn verify_signature(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hash = ctx.arg_u32(0)?;
    let signature = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    let key = ctx.arg_u32(3)?;
    if ctx.arg_u32(4)? != 0 {
        return fail(ctx, 87);
    }
    if ctx.arg_u32(5)? != 0 {
        return fail(ctx, BAD_FLAGS);
    }
    let Some(hash) = ctx.kernel.crypto.hashes.get_mut(&hash) else {
        return fail(ctx, BAD_HASH);
    };
    let Some(key) = ctx
        .kernel
        .crypto
        .public_keys
        .get(&key)
        .filter(|key| key.provider == hash.provider)
    else {
        return fail(ctx, BAD_KEY);
    };
    if len as usize != key.modulus_le.len() {
        return fail(ctx, 0x8009_0006);
    }
    let Ok(mut signature) = ctx.cpu.read_mem(signature, len) else {
        return fail(ctx, 998);
    };
    signature.reverse();
    let digest = hash
        .value
        .unwrap_or_else(|| hash.digest.clone().finalize().into());
    hash.finished = true;
    let key = rsa_public_key(&key.modulus_le, key.exponent)
        .ok_or_else(|| KernelError::Dispatch("invalid stored RSA public key".into()))?;
    // DER DigestInfo prefix for SHA-1, followed by the existing 20-byte digest.
    let scheme = rsa::Pkcs1v15Sign {
        hash_len: Some(20),
        prefix: Box::from(*b"\x30\x21\x30\x09\x06\x05\x2b\x0e\x03\x02\x1a\x05\x00\x04\x14"),
    };
    if key.verify(scheme, &digest, &signature).is_err() {
        return fail(ctx, 0x8009_0006);
    }
    Ok(OK)
}

fn destroy_hash(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if ctx.kernel.crypto.hashes.remove(&handle).is_none() {
        return fail(ctx, BAD_HASH);
    }
    Ok(OK)
}

fn derive_key(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let provider = ctx.arg_u32(0)?;
    let hash = ctx.arg_u32(2)?;
    if !ctx.kernel.crypto.providers.contains(&provider) {
        return fail(ctx, BAD_UID);
    }
    if ctx.arg_u32(1)? != 0x6601 {
        return fail(ctx, BAD_ALGID);
    }
    if ctx.arg_u32(3)? & !0x10 != 0 {
        return fail(ctx, BAD_FLAGS);
    }
    let out = ctx.arg_u32(4)?;
    let Some(source) = ctx
        .kernel
        .crypto
        .hashes
        .get(&hash)
        .filter(|h| h.provider == provider)
    else {
        return fail(ctx, BAD_HASH);
    };
    if source.finished {
        return fail(ctx, 0x8009_000c);
    }
    let digest = source.digest.clone().finalize();
    let bytes = digest[..8].try_into().unwrap();
    let Some(handle) = ctx.kernel.crypto.allocate() else {
        return fail(ctx, 8);
    };
    if ctx.cpu.write_mem(out, &handle.to_le_bytes()).is_err() {
        return fail(ctx, 998);
    }
    ctx.kernel.crypto.hashes.get_mut(&hash).unwrap().finished = true;
    ctx.kernel.crypto.keys.insert(
        handle,
        CryptoKey {
            provider,
            bytes,
            ecb: false,
        },
    );
    Ok(OK)
}

fn set_key_param(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let param = ctx.arg_u32(1)?;
    let ptr = ctx.arg_u32(2)?;
    if ctx.arg_u32(3)? != 0 {
        return fail(ctx, BAD_FLAGS);
    }
    if param != 4 {
        return fail(ctx, BAD_TYPE);
    }
    if ctx.cpu.read_u32_le(ptr).ok() != Some(2) {
        return fail(ctx, BAD_DATA);
    }
    let Some(key) = ctx.kernel.crypto.keys.get_mut(&handle) else {
        return fail(ctx, BAD_KEY);
    };
    key.ecb = true;
    Ok(OK)
}

fn destroy_key(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if ctx.kernel.crypto.keys.remove(&handle).is_none()
        && ctx.kernel.crypto.public_keys.remove(&handle).is_none()
    {
        return fail(ctx, BAD_KEY);
    }
    Ok(OK)
}

fn encrypt(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transform(ctx, true)
}

fn decrypt(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transform(ctx, false)
}

/// DES-ECB used by WinCE, with optional PKCS#7 padding for the final block.
pub fn des_ecb(bytes: &mut Vec<u8>, key: [u8; 8], encrypt: bool, final_block: bool) -> bool {
    if encrypt && final_block {
        let padding = 8 - bytes.len() % 8;
        bytes.resize(bytes.len() + padding, padding as u8);
    } else if !bytes.len().is_multiple_of(8) {
        return false;
    }
    let cipher = Des::new(&key.into());
    for chunk in bytes.chunks_exact_mut(8) {
        let block: &mut Block<Des> = chunk.try_into().unwrap();
        if encrypt {
            cipher.encrypt_block(block);
        } else {
            cipher.decrypt_block(block);
        }
    }
    if !encrypt && final_block {
        let padding = bytes.last().copied().unwrap_or(0) as usize;
        if !(1..=8).contains(&padding)
            || !bytes
                .iter()
                .rev()
                .take(padding)
                .all(|&b| b as usize == padding)
        {
            return false;
        }
        bytes.truncate(bytes.len() - padding);
    }
    true
}

fn transform(ctx: &mut CallCtx<'_>, encrypt: bool) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let final_block = ctx.arg_u32(2)? != 0;
    let data = ctx.arg_u32(4)?;
    let len_ptr = ctx.arg_u32(5)?;
    if ctx.arg_u32(1)? != 0 || ctx.arg_u32(3)? != 0 {
        return fail(ctx, BAD_FLAGS);
    }
    let Some(key) = ctx.kernel.crypto.keys.get(&handle) else {
        return fail(ctx, BAD_KEY);
    };
    if !key.ecb {
        return fail(ctx, BAD_TYPE);
    }
    let key_bytes = key.bytes;
    let Ok(len) = ctx.cpu.read_u32_le(len_ptr) else {
        return fail(ctx, 998);
    };
    if len > MAX_BYTES || ((!encrypt || !final_block) && len % 8 != 0) {
        return fail(ctx, BAD_DATA);
    }
    let output_len = if encrypt && final_block {
        (len / 8 + 1) * 8
    } else {
        len
    };
    if encrypt && (data == 0 || output_len > ctx.arg_u32(6)?) {
        if ctx
            .cpu
            .write_mem(len_ptr, &output_len.to_le_bytes())
            .is_err()
        {
            return fail(ctx, 998);
        }
        return if data == 0 { Ok(OK) } else { fail(ctx, 234) };
    }
    let mut bytes = if len == 0 {
        Vec::new()
    } else {
        let Ok(bytes) = ctx.cpu.read_mem(data, len) else {
            return fail(ctx, 998);
        };
        bytes
    };
    if !des_ecb(&mut bytes, key_bytes, encrypt, final_block) {
        return fail(ctx, BAD_DATA);
    }
    if (!bytes.is_empty() && ctx.cpu.write_mem(data, &bytes).is_err())
        || ctx
            .cpu
            .write_mem(len_ptr, &(bytes.len() as u32).to_le_bytes())
            .is_err()
    {
        return fail(ctx, 998);
    }
    Ok(OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn ce_crypto_verifies_legacy_rsa_signatures_in_guest_byte_order() {
        // A 512-bit test-only public key and OpenSSL SHA-1 signature for "abc".
        const MODULUS: [u8; 64] = [
            0x19, 0xdc, 0xa2, 0xbe, 0x5a, 0xe6, 0xdc, 0xf5, 0xfe, 0x89, 0x8d, 0xa7, 0xdc, 0x01,
            0x8d, 0xa2, 0xe0, 0x6e, 0x00, 0x1a, 0x9a, 0x29, 0x59, 0xfe, 0x61, 0xd6, 0xda, 0x29,
            0xaf, 0x66, 0x46, 0xeb, 0x31, 0x8d, 0x59, 0x60, 0xc5, 0xe5, 0xe7, 0xa1, 0xe1, 0xc3,
            0x0b, 0x24, 0xf6, 0x51, 0x96, 0xec, 0xde, 0x95, 0x63, 0x57, 0x3b, 0x26, 0x66, 0x52,
            0xa4, 0x75, 0x41, 0x76, 0x4c, 0x3f, 0x87, 0xaf,
        ];
        let mut signature = [
            0x8f, 0x7d, 0x39, 0x81, 0x10, 0x8e, 0xde, 0x97, 0x65, 0x84, 0x91, 0x43, 0x50, 0xf2,
            0x4b, 0x17, 0x7e, 0x9c, 0xcb, 0x26, 0xd1, 0x17, 0x7b, 0x36, 0x44, 0xf3, 0x07, 0xc0,
            0x6d, 0xd5, 0xd8, 0x97, 0x9a, 0x3b, 0x84, 0x93, 0x81, 0x94, 0x6e, 0x0f, 0x6a, 0x4f,
            0x0a, 0xcd, 0x1e, 0xec, 0xe0, 0x16, 0x93, 0xf3, 0x05, 0xa8, 0x39, 0xa4, 0x47, 0x97,
            0x20, 0x27, 0xd5, 0x01, 0xbd, 0x79, 0xfb, 0x32,
        ];
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        macro_rules! invoke {
            ($name:literal, $($arg:expr),* $(,)?) => {
                call(&mut cpu, &mut kernel, &mut dispatcher, "coredll.dll", $name, &[$($arg),*])
            };
        }

        assert_eq!(invoke!("CryptAcquireContextW", 0x1000, 0, 0, 1, 8), OK);
        let provider = cpu.read_u32_le(0x1000).unwrap();
        let mut blob = vec![6, 2, 0, 0];
        blob.extend_from_slice(&0x2400u32.to_le_bytes());
        blob.extend_from_slice(b"RSA1");
        blob.extend_from_slice(&512u32.to_le_bytes());
        blob.extend_from_slice(&65537u32.to_le_bytes());
        blob.extend_from_slice(&MODULUS);
        cpu.write_mem(0x1100, &blob).unwrap();
        assert_eq!(
            invoke!(
                "CryptImportKey",
                provider,
                0x1100,
                blob.len() as u32,
                0,
                0,
                0x1004
            ),
            OK
        );
        let key = cpu.read_u32_le(0x1004).unwrap();
        assert_eq!(kernel.crypto.public_keys[&key].modulus_le, MODULUS);
        assert_eq!(
            invoke!("CryptCreateHash", provider, 0x8004, 0, 0, 0x1008),
            OK
        );
        let hash = cpu.read_u32_le(0x1008).unwrap();
        cpu.write_mem(0x1280, b"abc").unwrap();
        assert_eq!(invoke!("CryptHashData", hash, 0x1280, 3, 0), OK);
        cpu.write_mem(0x1200, &signature).unwrap();
        assert_eq!(
            invoke!("CryptVerifySignatureW", hash, 0x1200, 64, key, 0, 0),
            OK
        );

        signature[0] ^= 1;
        cpu.write_mem(0x1200, &signature).unwrap();
        assert_eq!(
            invoke!("CryptVerifySignatureW", hash, 0x1200, 64, key, 0, 0),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.recorded_error(0), Some(0x8009_0006));

        blob[16..20].copy_from_slice(&2u32.to_le_bytes());
        cpu.write_mem(0x1100, &blob).unwrap();
        assert_eq!(
            invoke!(
                "CryptImportKey",
                provider,
                0x1100,
                blob.len() as u32,
                0,
                0,
                0x1004
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.recorded_error(0), Some(BAD_DATA));
        assert_eq!(cpu.read_u32_le(0x1004).unwrap(), key);
        assert_eq!(kernel.crypto.public_keys.len(), 1);
    }

    #[test]
    fn ce_crypto_gtshell_sequence_matches_des_ecb_vector() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        macro_rules! invoke {
            ($name:literal, $($arg:expr),* $(,)?) => {
                call(&mut cpu, &mut kernel, &mut dispatcher, "coredll.dll", $name, &[$($arg),*])
            };
        }
        assert_eq!(
            invoke!("CryptAcquireContextW", 0x1000, 0, 0, 1, 0),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(invoke!("CryptAcquireContextW", 0x1000, 0, 0, 1, 8), OK);
        let provider = cpu.read_u32_le(0x1000).unwrap();
        assert_eq!(
            invoke!("CryptCreateHash", provider, 0x8004, 0, 0, 0x1004),
            OK
        );
        let hash = cpu.read_u32_le(0x1004).unwrap();
        cpu.write_mem(0x1100, b"abc").unwrap();
        assert_eq!(invoke!("CryptHashData", hash, 0x1100, 1, 0), OK);
        assert_eq!(invoke!("CryptHashData", hash, 0x1101, 2, 0), OK);
        assert_eq!(
            invoke!("CryptDeriveKey", provider, 0x6601, hash, 0x10, 0x1008),
            OK
        );
        let key = cpu.read_u32_le(0x1008).unwrap();
        assert_eq!(invoke!("CryptDestroyHash", hash), OK);
        cpu.write_mem(0x100c, &2u32.to_le_bytes()).unwrap();
        assert_eq!(invoke!("CryptSetKeyParam", key, 4, 0x100c, 0), OK);
        cpu.write_mem(0x1100, b"PocketHLE").unwrap();
        cpu.write_mem(0x1010, &9u32.to_le_bytes()).unwrap();
        assert_eq!(
            invoke!("CryptEncrypt", key, 0, 1, 0, 0x1100, 0x1010, 16),
            OK
        );
        assert_eq!(cpu.read_u32_le(0x1010).unwrap(), 16);
        assert_eq!(
            cpu.read_mem(0x1100, 16).unwrap(),
            [
                0x7a, 0xc7, 0x96, 0x18, 0xed, 0x0a, 0xfa, 0xe3, 0x81, 0x4c, 0xb3, 0x2b, 0xa3, 0xf4,
                0x97, 0x63
            ]
        );
        assert_eq!(invoke!("CryptDecrypt", key, 0, 1, 0, 0x1100, 0x1010), OK);
        assert_eq!(cpu.read_u32_le(0x1010).unwrap(), 9);
        assert_eq!(cpu.read_mem(0x1100, 9).unwrap(), b"PocketHLE");
        assert_eq!(invoke!("CryptDestroyKey", key), OK);
        assert_eq!(invoke!("CryptReleaseContext", provider, 0), OK);
        assert!(kernel.crypto.keys.is_empty() && kernel.crypto.providers.is_empty());
    }
}

#[cfg(test)]
mod entropy_tests {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    use pocket_kernel::DispatchOutcome;
    #[test]
    fn os_entropy_preserves_guards_and_invalid_outputs_do_not_mutate_memory() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.write_mem(0x1000, &[0x5a; 258]).unwrap();
        let before = k.heap.free_bytes();
        for name in ["CeGenRandom", "#1601"] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    name,
                    &[256, 0x1001]
                ),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_ne!(cpu.read_mem(0x1001, 256).unwrap(), vec![0x5a; 256]);
            assert_eq!(cpu.read_mem(0x1000, 1).unwrap(), [0x5a]);
            assert_eq!(cpu.read_mem(0x1101, 1).unwrap(), [0x5a]);
        }
        let bytes = cpu.read_mem(0x1000, 258).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "CeGenRandom",
                &[0, 0]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        for (len, p) in [(0xfffffff0, 0x1001), (32, 0xfffffff0), (32, 0)] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "CeGenRandom",
                    &[len, p]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_mem(0x1000, 258).unwrap(), bytes);
        }
        assert_eq!(k.heap.free_bytes(), before);
    }
}
