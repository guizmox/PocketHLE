//! CE text shortcuts created through the same VFS contracts as CreateFileW.
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};

pub fn register(d: &mut WinCeDispatcher) {
    d.register_handler("coredll.dll", "SHCreateShortcut", create);
    d.register_handler("coredll.dll", "SHGetShortcutTarget", get_target);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    #[test]
    fn shortcut_target_preserves_command_and_releases_vfs_reads_on_success_and_failure() {
        let (mut cpu, mut k, mut d) = setup();
        let dir = tempfile::tempdir().unwrap();
        k.vfs.mount("\\", dir.path());
        cpu.write_mem(
            0x1000,
            &"\\App.lnk\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let command = "\"\\My Documents\\Été 新.pwd\" -open";
        let bytes = format!("\u{feff}{}#{command}", command.encode_utf16().count()).into_bytes();
        std::fs::write(dir.path().join("App.lnk"), &bytes).unwrap();
        let needed = command.encode_utf16().count() as u32 + 1;
        for (capacity, result, error) in [(needed, 1, 0), (needed - 1, 0, 122)] {
            cpu.write_mem(0x1800, &[0xcc; 256]).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "SHGetShortcutTarget",
                    &[0x1000, 0x1800, capacity]
                ),
                DispatchOutcome::ReturnedR0(result)
            );
            if result == 1 {
                let expected: Vec<_> = command
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect();
                assert_eq!(
                    cpu.read_mem(0x1800, expected.len() as u32).unwrap(),
                    expected
                );
                assert_eq!(cpu.read_mem(0x1800 + needed * 2, 2).unwrap(), [0xcc; 2]);
            } else {
                assert_eq!(k.recorded_error(0), Some(error));
                assert_eq!(cpu.read_mem(0x1800, 256).unwrap(), [0xcc; 256]);
            }
            let exclusive = k.vfs.open_file("\\App.lnk", 1, 0, 3, false, 0).unwrap();
            assert!(k.vfs.close(exclusive.handle));
        }
        let exclusive = k.vfs.open_file("\\App.lnk", 1, 0, 3, false, 0).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SHGetShortcutTarget",
                &[0x1000, 0x1800, needed]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(k.recorded_error(0), Some(32));
        assert!(k.vfs.close(exclusive.handle));
        std::fs::write(dir.path().join("App.lnk"), b"not a shortcut").unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SHGetShortcutTarget",
                &[0x1000, 0x1800, needed]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(k.recorded_error(0), Some(13));
        std::fs::remove_file(dir.path().join("App.lnk")).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SHGetShortcutTarget",
                &[0x1000, 0x1800, needed]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(k.recorded_error(0), Some(2));
        cpu.map_region(0x6000, 0x1000, Prot::READ).unwrap();
        for (output, capacity) in [
            (0, needed),
            (0x6000, needed),
            (0x1800, 0),
            (0x1800, u32::MAX),
        ] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "SHGetShortcutTarget",
                    &[0x1000, output, capacity]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(k.recorded_error(0), Some(87));
        }
    }

    #[test]
    fn accented_command_uses_guest_ansi_and_unrepresentable_text_fails() {
        let encoded = encode_command("\\Jeux\\Été.exe").unwrap();
        assert_eq!(decode_command(&encoded).unwrap(), "\\Jeux\\Été.exe");
        let split = encoded.iter().position(|b| *b == b'#').unwrap();
        assert_eq!(
            std::str::from_utf8(&encoded[..split])
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            encoded.len() - split - 1
        );
        assert!(encoded.contains(&0xe9));
        assert!(!encoded.windows(2).any(|b| b == [0xc3, 0xa9]));
        assert_eq!(encode_command("\\新.exe"), Err(1113));
    }
    #[test]
    fn marked_utf8_shortcuts_count_utf16_units_and_reject_invalid_unicode() {
        let command = "\"\\My Documents\\Été 新.pwd\" -open";
        let bytes = format!("\u{feff}{}#{command}", command.encode_utf16().count()).into_bytes();
        assert_eq!(decode_command(&bytes).unwrap(), command);
        assert_eq!(decode_command(b"\xef\xbb\xbf1#\xc3\xa9").unwrap(), "é");
        assert_eq!(
            decode_command("\u{feff}2#😀ignored".as_bytes()).unwrap(),
            "😀"
        );
        assert_eq!(decode_command("\u{feff}1#😀".as_bytes()), Err(13));
        assert_eq!(decode_command(b"\xef\xbb\xbf2#\xff\xff"), Err(13));
        assert_eq!(decode_command(b"\xef\xbb\xbf2#okignored").unwrap(), "ok");
        assert_eq!(decode_command(b"4#ok\0x").unwrap(), "ok");
        assert_eq!(decode_command(b"4#ok").unwrap(), "ok");
        for bytes in [
            b"#x".as_slice(),
            b"+1#x",
            b"0#x",
            b"32769#x",
            b"9x#x",
            b"no header",
        ] {
            assert_eq!(decode_command(bytes), Err(13));
        }
    }
    #[test]
    fn ce_shortcut_creates_real_file_without_overwriting_or_creating_parents() {
        let (mut cpu, mut k, mut d) = setup();
        let dir = tempfile::tempdir().unwrap();
        k.vfs.mount("\\", dir.path());
        let put = |cpu: &mut pocket_cpu::stub::StubCpu, p, s: &str| {
            cpu.write_mem(
                p,
                &s.encode_utf16()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap()
        };
        put(&mut cpu, 0x1000, "\\App.lnk");
        put(&mut cpu, 0x1200, "\"\\Flash Disk\\Test.exe\" -run");
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SHCreateShortcut",
                &[0x1000, 0x1200]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        let bytes = std::fs::read(dir.path().join("App.lnk")).unwrap();
        assert!(String::from_utf8(bytes.clone())
            .unwrap()
            .ends_with("#\"\\Flash Disk\\Test.exe\" -run"));
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SHCreateShortcut",
                &[0x1000, 0x1200]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(std::fs::read(dir.path().join("App.lnk")).unwrap(), bytes);
        put(&mut cpu, 0x1000, "\\missing\\App.lnk");
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SHCreateShortcut",
                &[0x1000, 0x1200]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(!dir.path().join("missing").exists());
    }
}
pub(crate) fn text(ctx: &mut CallCtx<'_>, p: u32, limit: u32) -> Result<String, u32> {
    if p == 0 {
        return Err(87);
    }
    let mut units = Vec::new();
    for i in 0..limit {
        let a = p.checked_add(i * 2).ok_or(87u32)?;
        if ctx.cpu.check_guest_access(a, 2, Prot::READ).is_err() {
            return Err(87);
        }
        let b = ctx.cpu.read_mem(a, 2).map_err(|_| 87u32)?;
        let c = u16::from_le_bytes([b[0], b[1]]);
        if c == 0 {
            return String::from_utf16(&units).map_err(|_| 87);
        }
        units.push(c);
    }
    Err(87)
}
fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let path = ctx.arg_u32(0)?;
    let target = ctx.arg_u32(1)?;
    let result = (|| {
        let path = text(ctx, path, 260)?;
        let target = text(ctx, target, 256)?;
        if path.is_empty() || target.is_empty() {
            return Err(87);
        }
        // CE .lnk files contain a decimal command length, '#', and the command.
        // Preserve the caller's quotes and arguments; do not execute on the host.
        let bytes = encode_command(&target)?;
        let file = ctx.kernel.vfs.open_file(&path, 2, 0, 1, false, 0x80)?;
        let written = ctx.kernel.vfs.write(file.handle, &bytes);
        let error = ctx.kernel.vfs.write_failure_error(file.handle);
        ctx.kernel.vfs.close(file.handle);
        if written != Some(bytes.len()) {
            // Only this newly created file is eligible for cleanup.
            let _ = ctx.kernel.vfs.delete(&path);
            return Err(error);
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(e) => {
            crate::coredll::set_thread_error(ctx, e);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}

fn get_target(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let path = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let capacity = ctx.arg_u32(2)?;
    let result = (|| {
        if output == 0 || capacity == 0 || capacity > i32::MAX as u32 {
            return Err(87);
        }
        let bytes = capacity.checked_mul(2).ok_or(87u32)?;
        if ctx
            .cpu
            .check_guest_access(output, bytes, Prot::WRITE)
            .is_err()
        {
            return Err(87);
        }
        let path = text(ctx, path, 260)?;
        if path.is_empty() {
            return Err(87);
        }
        log::debug!("SHGetShortcutTarget({path:?}, capacity={capacity})");
        // PEGHELP enumerates Help/*.lnk to build its contents page. Preserve
        // the complete target, quotes and arguments using the same decoder as
        // ShellExecute; the bounded VFS read closes its handle on every exit.
        let bytes = ctx.kernel.vfs.read_file_bytes(&path, 32768)?;
        let target = decode_command(&bytes)?;
        let units: Vec<_> = target.encode_utf16().chain([0]).collect();
        if units.len() > capacity as usize {
            return Err(122);
        }
        let bytes: Vec<_> = units.into_iter().flat_map(u16::to_le_bytes).collect();
        ctx.cpu.write_mem(output, &bytes).map_err(|_| 87u32)?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(error) => {
            log::debug!("SHGetShortcutTarget failed: WinCE error {error}");
            crate::coredll::set_thread_error(ctx, error);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}

pub(crate) fn decode_command(bytes: &[u8]) -> Result<String, u32> {
    // Native CE6 CESHELL writes recent-document links with a UTF-8 BOM.
    // Unmarked links retain the legacy CP_ACP encoding used by our writer.
    let (bytes, utf8) = match bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        Some(body) => (body, true),
        None => (bytes, false),
    };
    let split = bytes.iter().position(|&b| b == b'#').ok_or(13u32)?;
    let header = &bytes[..split];
    if header.is_empty() || !header.iter().all(u8::is_ascii_digit) {
        return Err(13);
    }
    let size: usize = std::str::from_utf8(header)
        .map_err(|_| 13u32)?
        .parse()
        .map_err(|_| 13u32)?;
    if size == 0 || size > 32768 {
        return Err(13);
    }
    let body = &bytes[split + 1..];
    if utf8 {
        // CESHELL's UTF-8 header counts the original UTF-16 code units, not
        // encoded bytes (e.g. the native Été.pwd recent link is 23# / 25 bytes).
        let body = body.split(|b| *b == 0).next().unwrap_or_default();
        let text = std::str::from_utf8(body).map_err(|_| 13u32)?;
        let (mut units, mut end) = (0, 0);
        for character in text.chars() {
            if units == size {
                break;
            }
            units += character.len_utf16();
            if units > size {
                return Err(13);
            }
            end += character.len_utf8();
        }
        Ok(text[..end].to_owned())
    } else {
        // Some extracted ANSI ROM links count two trailing bytes absent from
        // the file. Bound by both the declared length and EOF, without writes.
        let body = &body[..size.min(body.len())];
        let body = body.split(|b| *b == 0).next().unwrap_or_default();
        Ok(crate::crt_ansi::decode(body))
    }
}

fn encode_command(command: &str) -> Result<Vec<u8>, u32> {
    // Legacy SHCreateShortcut uses the emulator's CP_ACP conversion (Latin-1)
    // without lossy '?' replacement. BOM-marked native links are read separately.
    let body: Vec<u8> = command
        .chars()
        .map(|c| u8::try_from(u32::from(c)).map_err(|_| 1113u32))
        .collect::<Result<_, _>>()?;
    let mut result = format!("{}#", body.len()).into_bytes();
    result.extend(body);
    Ok(result)
}
