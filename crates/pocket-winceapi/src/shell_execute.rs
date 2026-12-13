//! Windows CE ShellExecuteEx: launch guest executables through the existing
//! asynchronous CreateProcess runner, never through the host operating system.
use super::*;
const SIZE: usize = 60;
const NOCLOSEPROCESS: u32 = 0x40;
const NO_UI: u32 = 0x400;

fn namespace_path(file: &str) -> bool {
    file.starts_with("::{")
}

fn registry_text(kernel: &KernelState, key: &str) -> Option<String> {
    use pocket_kernel::registry::RegistryValue;
    match kernel
        .registry
        .value(key, "")
        .or_else(|| kernel.registry.value(key, "default"))
    {
        Some(RegistryValue::Sz(text)) if !text.is_empty() => Some(text),
        _ => None,
    }
}

fn command_parts(command: &str) -> Result<(String, String), u32> {
    let command = command.trim();
    let (file, rest) = if let Some(quoted) = command.strip_prefix('"') {
        let end = quoted.find('"').ok_or(13u32)?;
        (&quoted[..end], &quoted[end + 1..])
    } else {
        let end = command.find(char::is_whitespace).unwrap_or(command.len());
        (&command[..end], &command[end..])
    };
    if file.is_empty() {
        return Err(2);
    }
    Ok((file.to_owned(), rest.trim_start().to_owned()))
}

fn existing_path(kernel: &KernelState, file: &str) -> Result<Option<String>, u32> {
    let bare = !file.contains(['\\', '/']);
    let mut candidates = vec![file.to_owned()];
    if bare {
        candidates.push(format!(r"\Windows\{file}"));
    }
    if bare && !file.contains('.') {
        candidates.push(format!("{file}.exe"));
        candidates.push(format!(r"\Windows\{file}.exe"));
    }
    for name in candidates {
        match kernel.vfs.attributes(&name) {
            Ok(_) => return Ok(Some(name)),
            Err(2 | 3) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn shortcut_parts(kernel: &mut KernelState, file: &str) -> Result<(String, String), u32> {
    let bytes = kernel.vfs.read_file_bytes(file, 32768)?;
    command_parts(&crate::ce_shortcut::decode_command(&bytes)?)
}

pub(crate) fn is_shortcut(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("lnk"))
}

/// Resolve the object named by a shortcut without invoking its open verb.
pub fn shortcut_icon_target(kernel: &mut KernelState, file: &str) -> Option<String> {
    let mut path = file.to_owned();
    let mut visited = std::collections::HashSet::new();
    for _ in 0..16 {
        if !visited.insert(path.replace('/', "\\").to_ascii_lowercase()) {
            return None;
        }
        let (target, _) = shortcut_parts(kernel, &path).ok()?;
        if namespace_path(&target) {
            return Some(target);
        }
        path = existing_path(kernel, &target).ok()??;
        if !is_shortcut(&path)
            || kernel
                .vfs
                .attributes(&path)
                .is_ok_and(|flags| flags & 0x10 != 0)
        {
            return Some(path);
        }
    }
    None
}

fn association_command(
    command: &str,
    file: &str,
    parameters: &str,
) -> Result<(String, bool, bool), u32> {
    if command.encode_utf16().count() > 32767 {
        return Err(87);
    }
    let mut expanded = String::new();
    let mut quoted = false;
    let mut file_placeholder = false;
    let mut args_placeholder = false;
    let mut chars = command.chars().peekable();
    while let Some(character) = chars.next() {
        if expanded.len() > 131072 {
            return Err(87);
        }
        if character == '%' {
            match chars.peek().copied() {
                Some('1' | 'L' | 'l') => {
                    chars.next();
                    file_placeholder = true;
                    if !quoted {
                        expanded.push('"');
                    }
                    expanded.push_str(file);
                    if !quoted {
                        expanded.push('"');
                    }
                    continue;
                }
                Some('*') => {
                    chars.next();
                    args_placeholder = true;
                    expanded.push_str(parameters);
                    continue;
                }
                _ => {}
            }
        }
        if character == '"' {
            quoted = !quoted;
        }
        expanded.push(character);
    }
    if expanded.encode_utf16().count() > 32767 {
        return Err(87);
    }
    Ok((expanded, file_placeholder, args_placeholder))
}

#[derive(Debug, PartialEq)]
enum Launch {
    Guest(String, String),
    Media(String),
    Document(String),
}

fn resolve_launch(
    kernel: &mut KernelState,
    file: &str,
    parameters: &str,
    verb: &str,
) -> Result<Launch, u32> {
    let mut file = file.trim().trim_matches('"').to_owned();
    let mut parameters = parameters.to_owned();
    let mut associated = false;
    let mut visited = std::collections::HashSet::new();
    for _ in 0..16 {
        if file.encode_utf16().count() > 32767 || parameters.encode_utf16().count() > 32767 {
            return Err(87);
        }
        // Legacy Explorer also sends bare, braced CLSIDs for its desktop
        // namespace objects. Preserve a matching file and pass shell names
        // to the same native SHEL service as explicit namespace paths.
        if matches!(kernel.ce_version, Some((2 | 3, _, _)))
            && file.len() == 38
            && file.starts_with('{')
            && crate::ole_guid::parse_guid(&file.encode_utf16().collect::<Vec<_>>()).is_some()
            && existing_path(kernel, &file)?.is_none()
        {
            file.insert_str(0, "::");
        }
        if namespace_path(&file) {
            if !verb.is_empty()
                && !verb.eq_ignore_ascii_case("open")
                && !verb.eq_ignore_ascii_case("explore")
            {
                return Err(1155);
            }
            return Ok(Launch::Guest(file, parameters));
        }
        file = existing_path(kernel, &file)?.ok_or(2u32)?;
        if !visited.insert(file.replace('/', "\\").to_ascii_lowercase()) {
            return Err(13);
        }
        if is_shortcut(&file) {
            let (target, mut embedded) = shortcut_parts(kernel, &file)?;
            if !parameters.is_empty() {
                if !embedded.is_empty() {
                    embedded.push(' ');
                }
                embedded.push_str(&parameters);
            }
            file = target;
            parameters = embedded;
            continue;
        }
        if file.to_ascii_lowercase().ends_with(".exe") {
            if !associated && !verb.is_empty() && !verb.eq_ignore_ascii_case("open") {
                return Err(1155);
            }
            return Ok(Launch::Guest(file, parameters));
        }
        let directory = kernel.vfs.attributes(&file).is_ok_and(|a| a & 0x10 != 0);
        let class = if directory {
            Some("Directory".to_owned())
        } else {
            file.rsplit(['\\', '/'])
                .next()
                .and_then(|name| name.rfind('.').map(|pos| &name[pos..]))
                .and_then(|extension| registry_text(kernel, &format!("HKCR\\{extension}")))
        };
        let operation = if verb.is_empty() {
            class
                .as_ref()
                .and_then(|class| registry_text(kernel, &format!(r"HKCR\{class}\shell")))
                .unwrap_or_else(|| "open".into())
        } else {
            verb.to_owned()
        };
        if directory
            && (operation.eq_ignore_ascii_case("open") || operation.eq_ignore_ascii_case("explore"))
        {
            return Ok(Launch::Guest(file, parameters));
        }
        let command = class.as_ref().and_then(|class| {
            registry_text(kernel, &format!(r"HKCR\{class}\shell\{operation}\command"))
        });
        if let Some(command) = command {
            // Expand once: inserted filenames/arguments can themselves contain
            // literal %1 or %L and must never be treated as new placeholders.
            let (command, file_placeholder, args_placeholder) =
                association_command(&command, &file, &parameters)?;
            let (target, mut args) = command_parts(&command)?;
            if !file_placeholder {
                if !args.is_empty() {
                    args.push(' ');
                }
                args.push_str(&format!("\"{file}\""));
            }
            if !args_placeholder && !parameters.is_empty() {
                args.push(' ');
                args.push_str(&parameters);
            }
            file = target;
            parameters = args;
            associated = true;
        } else {
            // Only supply a default viewer for a local, unassociated open.
            // Never replace a registered command, an explicit verb or a broken association.
            if directory || associated || class.is_some() || !operation.eq_ignore_ascii_case("open")
            {
                return Err(1155);
            }
            return match file
                .rsplit_once('.')
                .map(|(_, ext)| ext.to_ascii_lowercase())
                .as_deref()
            {
                Some("htm" | "html") => Ok(Launch::Document(file)),
                Some("wmv" | "asf" | "avi" | "mp4" | "mpg" | "mpeg") => Ok(Launch::Media(file)),
                _ => Err(1155),
            };
        }
    }
    Err(13)
}

use pocket_kernel::ce_services::SHEL_CREATE_EXPLORER_INSTANCE;

fn native_folder_method(ctx: &mut CallCtx<'_>) -> Result<Option<(u32, u32)>, KernelError> {
    let Some(id) = ctx
        .kernel
        .object_handles
        .query_api_set(*b"SHEL")
        .map_err(|_| KernelError::SharedState("CE shell provider metadata"))?
    else {
        return Ok(None);
    };
    let Some(provider) = ctx
        .kernel
        .object_handles
        .api_set_provider(id)
        .map_err(|_| KernelError::SharedState("CE shell provider metadata"))?
    else {
        return Ok(None);
    };
    if provider.owner != ctx.kernel.object_handles.process_id() {
        return Ok(None);
    }
    let flags = match (
        provider.signature_bits,
        provider.signatures.get(SHEL_CREATE_EXPLORER_INSTANCE),
    ) {
        // The legacy shell service takes only the path.
        (32, Some(&0x01)) => 0,
        (64, Some(&0x52)) => 4,
        _ => return Ok(None),
    };
    let Some(&method) = provider.methods.get(SHEL_CREATE_EXPLORER_INSTANCE) else {
        return Ok(None);
    };
    if method == 0 || !crate::guest_memory::access(ctx, method & !1, 2, Prot::EXEC)? {
        return Ok(None);
    }
    Ok(Some((method, flags)))
}
fn open_native_folder(
    ctx: &mut CallCtx<'_>,
    ptr: u32,
    path: &str,
    method: u32,
    flags: u32,
) -> Result<DispatchOutcome, KernelError> {
    use crate::guest_callbacks::{self, Frame, WINCE};
    let suffix = format!(":{:08x}", ctx.thunk.thunk_va);
    if ctx
        .kernel
        .dynamic_exports
        .values()
        .flat_map(|e| e.keys())
        .filter(|key| key.starts_with(WINCE.root) && key.ends_with(&suffix))
        .count()
        >= 64
    {
        return failed(ctx, ptr, 8);
    }
    let module = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, module)?;
    // The legacy SHEL provider parses desktop namespace IDs as bare CLSIDs.
    let path = if matches!(ctx.kernel.ce_version, Some((2 | 3, _, _))) && namespace_path(path) {
        &path[2..]
    } else {
        path
    };
    let bytes: Vec<_> = path
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let DispatchOutcome::ReturnedR0(buffer) = do_alloc(ctx, bytes.len() as u32)? else {
        return frame.finish(ctx, 0);
    };
    if buffer == 0 {
        frame.finish(ctx, 0)?;
        return failed(ctx, ptr, 8);
    }
    if let Err(error) = frame.own(ctx, buffer) {
        do_free(ctx, buffer);
        frame.finish(ctx, 0)?;
        return Err(error);
    }
    if let Err(error) = ctx.cpu.write_mem(buffer, &bytes) {
        frame.finish(ctx, 0)?;
        return Err(error.into());
    }
    frame.call(ctx, 1, method, [buffer, flags, 0, 0])
}
fn finish_native_folder(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    use crate::guest_callbacks::{self, Frame, WINCE};
    if !Frame::pending(ctx, WINCE)? {
        return Ok(None);
    }
    let module = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, module)?;
    if frame.phase(ctx)? != 1 {
        return Err(KernelError::Dispatch(
            "invalid shell folder continuation".into(),
        ));
    }
    let ptr = frame.arg(ctx, 0)?;
    let result = ctx.arg_u32(0)?;
    frame.finish(ctx, 0)?;
    if !crate::guest_memory::access(ctx, ptr, SIZE as u32, Prot::WRITE)? {
        set_thread_error(ctx, 87);
        return Ok(Some(DispatchOutcome::ReturnedR0(0)));
    }
    if result == 0 {
        let error = ctx
            .kernel
            .thread_last_errors
            .get(&ctx.kernel.current_thread)
            .copied()
            .filter(|e| *e != 0)
            .unwrap_or(2);
        return failed(ctx, ptr, error).map(Some);
    }
    ctx.cpu.write_mem(ptr + 32, &33u32.to_le_bytes())?;
    ctx.cpu.write_mem(ptr + 56, &0u32.to_le_bytes())?;
    Ok(Some(DispatchOutcome::ReturnedR0(1)))
}

fn failed(ctx: &mut CallCtx<'_>, ptr: u32, error: u32) -> Result<DispatchOutcome, KernelError> {
    let shell_error: u32 = match error {
        2 | 3 | 5 | 8 => error,
        193 => 11,
        1155 => 31,
        _ => 5,
    };
    ctx.cpu.write_mem(ptr + 32, &shell_error.to_le_bytes())?;
    ctx.cpu.write_mem(ptr + 56, &0u32.to_le_bytes())?;
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn open_media(ctx: &mut CallCtx<'_>, ptr: u32, path: &str) -> Result<DispatchOutcome, KernelError> {
    if let Err(error) = crate::directshow::play_system_media(ctx, path) {
        return failed(ctx, ptr, error);
    }
    // ShellExecute success is greater than 32. In-process viewers have no child handle.
    ctx.cpu.write_mem(ptr + 32, &33u32.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn execute(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.local_document.is_some() {
        return local_reader::pump(ctx);
    }
    if let Some(result) = finish_native_folder(ctx)? {
        return Ok(result);
    }
    let ptr = ctx.arg_u32(0)?;
    if !crate::guest_memory::access(ctx, ptr, SIZE as u32, Prot::READ | Prot::WRITE)? {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let info = ctx.cpu.read_mem(ptr, SIZE as u32)?;
    let word = |off: usize| u32::from_le_bytes(info[off..off + 4].try_into().unwrap());
    if ptr == 0
        || word(0) != SIZE as u32
        || ctx
            .cpu
            .check_guest_access(ptr, SIZE as u32, Prot::WRITE)
            .is_err()
    {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // CE has no process current directory; lpDirectory has no effect.
    let mask = word(4);
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    if let Some(result) = ctx.kernel.process_launch_results.remove(&key) {
        let handle = match result {
            Ok(h) => h,
            Err(e) => return failed(ctx, ptr, e),
        };
        let table = ctx.kernel.object_handles.child(handle).unwrap();
        ctx.kernel
            .object_handles
            .bind(handle, HandleObject::ChildProcess(handle));
        ctx.kernel
            .object_handles
            .bind(handle + 1, HandleObject::ChildThread(handle));
        ctx.kernel.child_processes.insert(
            handle,
            pocket_kernel::ChildProcess {
                thread_handle: handle + 1,
                exit_code: None,
                process_handle_closed: false,
                thread_handle_closed: false,
            },
        );
        // CE returns a process handle only when explicitly requested. Closing
        // our temporary handles must not terminate the launched application.
        ctx.cpu.write_mem(ptr + 32, &handle.to_le_bytes())?;
        ctx.cpu.write_mem(
            ptr + 56,
            &(if mask & NOCLOSEPROCESS != 0 {
                handle
            } else {
                0
            })
            .to_le_bytes(),
        )?;
        close_owned_handle(ctx.kernel, handle + 1);
        if mask & NOCLOSEPROCESS == 0 {
            close_owned_handle(ctx.kernel, handle);
        }
        table.allow_start();
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    ctx.cpu.write_mem(ptr + 56, &0u32.to_le_bytes())?;
    if mask & !(NOCLOSEPROCESS | NO_UI) != 0 {
        log::debug!("ShellExecuteEx: unsupported mask {mask:#x}");
        return failed(ctx, ptr, ERROR_NOT_SUPPORTED);
    }
    let mut string = |off| -> Result<String, KernelError> {
        let p = word(off);
        if p == 0 {
            return Ok(String::new());
        }
        Ok(String::from_utf16_lossy(&read_wstr(ctx, p, 32768)?))
    };
    let (verb, file, parameters) = match (string(12), string(16), string(20)) {
        (Ok(v), Ok(f), Ok(p)) => (v, f, p),
        _ => return failed(ctx, ptr, ERROR_INVALID_PARAMETER),
    };
    if file.is_empty() {
        return failed(ctx, ptr, 2);
    }
    // The ROM player is exposed as a system command. An explicit path to a
    // different executable still uses the ordinary guest process launcher.
    if (file.eq_ignore_ascii_case("ceplayer")
        || file.eq_ignore_ascii_case("ceplayer.exe")
        || file.eq_ignore_ascii_case(r"\Windows\ceplayer.exe"))
        && match existing_path(ctx.kernel, r"\Windows\ceplayer.exe") {
            Ok(path) => path.is_none(),
            Err(error) => return failed(ctx, ptr, error),
        }
    {
        if !verb.is_empty() && !verb.eq_ignore_ascii_case("open") {
            return failed(ctx, ptr, 1155);
        }
        let path = parameters.trim();
        let path = path
            .strip_prefix('"')
            .and_then(|path| path.strip_suffix('"'))
            .unwrap_or(path);
        if path.is_empty() {
            return failed(ctx, ptr, ERROR_INVALID_PARAMETER);
        }
        return open_media(ctx, ptr, path);
    }
    let (mut file, mut parameters) = match resolve_launch(ctx.kernel, &file, &parameters, &verb) {
        Ok(Launch::Guest(file, args)) => (file, args),
        Ok(Launch::Media(path)) => return open_media(ctx, ptr, &path),
        Ok(Launch::Document(path)) => {
            if let Err(error) = local_reader::open(ctx, key, path) {
                return failed(ctx, ptr, error);
            }
            ctx.cpu.write_mem(ptr + 32, &33u32.to_le_bytes())?;
            return local_reader::pump(ctx);
        }
        Err(e) => {
            log::debug!("ShellExecuteEx: could not resolve {file:?}, verb={verb:?}: {e}");
            return failed(ctx, ptr, e);
        }
    };
    if namespace_path(&file)
        || ctx
            .kernel
            .vfs
            .attributes(&file)
            .is_ok_and(|a| a & 0x10 != 0)
    {
        if let Some((method, flags)) = native_folder_method(ctx)? {
            return open_native_folder(ctx, ptr, &file, method, flags);
        }
        if namespace_path(&file) {
            log::debug!("ShellExecuteEx: no native shell provider to open {file:?}");
            return failed(ctx, ptr, ERROR_NOT_SUPPORTED);
        }
        parameters = format!("\"{file}\" {parameters}").trim_end().to_owned();
        file = match existing_path(ctx.kernel, r"\Windows\explorer.exe") {
            Ok(Some(file)) => file,
            Ok(None) => return failed(ctx, ptr, 2),
            Err(error) => return failed(ctx, ptr, error),
        };
    }
    if !ctx.kernel.process_launch_enabled
        || ctx.kernel.dll_notification_frame.is_some()
        || !ctx.kernel.module_attach_frames.is_empty()
    {
        return failed(ctx, ptr, ERROR_NOT_SUPPORTED);
    }
    log::info!("ShellExecuteEx: launch {file:?}, parameters={parameters:?}");
    let outcome = queue_child_launch(ctx, file, parameters, 0, key)?;
    if outcome == DispatchOutcome::ReturnedR0(0) {
        let error = ctx
            .kernel
            .thread_last_errors
            .get(&ctx.kernel.current_thread)
            .copied()
            .unwrap_or(5);
        failed(ctx, ptr, error)
    } else {
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::{stub::StubCpu, Cpu};

    #[test]
    fn native_folder_uses_the_registered_shell_signature_and_executable_mapping() {
        use pocket_kernel::ce_services::ApiSetAbi;

        for (abi, signature, prot, expected) in [
            (ApiSetAbi::Ce5, 0x01, Prot::EXEC, Some((0x2000, 0))),
            (ApiSetAbi::Ce6, 0x52, Prot::EXEC, Some((0x2000, 4))),
            (ApiSetAbi::Ce5, 0x52, Prot::EXEC, None),
            (ApiSetAbi::Ce6, 0x01, Prot::EXEC, None),
            (ApiSetAbi::Ce5, 0x01, Prot::READ, None),
        ] {
            let mut cpu = StubCpu::new();
            cpu.map_region(0x2000, 0x1000, prot).unwrap();
            let mut kernel = super::super::tests::fresh_kernel();
            let thunk = super::super::tests::dummy_thunk();
            let slot = SHEL_CREATE_EXPLORER_INSTANCE;
            let mut methods = vec![0; slot + 1];
            let mut signatures = vec![0; slot + 1];
            methods[slot] = 0x2000;
            signatures[slot] = signature;
            let handles = &mut kernel.object_handles;
            handles.services.configure_api_set_abi(abi).unwrap();
            let set = handles
                .create_api_set(*b"SHEL", methods, signatures, abi.signature_bits())
                .unwrap();
            handles.register_api_set(set, 21).unwrap();
            assert_eq!(
                native_folder_method(&mut CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut kernel,
                    thunk: &thunk,
                })
                .unwrap(),
                expected,
            );
        }
    }

    #[test]
    fn shell_launch_acknowledgement_preserves_requested_handle_and_closes_temporary_handles() {
        for keep in [false, true] {
            let mut cpu = StubCpu::new();
            cpu.map_region(0x1000, 0x5000, Prot::READ | Prot::WRITE)
                .unwrap();
            cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
            cpu.write_reg(ArmReg::Sp, 0x5000).unwrap();
            cpu.write_mem(0x2000, &60u32.to_le_bytes()).unwrap();
            cpu.write_mem(
                0x2004,
                &(if keep { NOCLOSEPROCESS } else { 0 }).to_le_bytes(),
            )
            .unwrap();
            let mut kernel = super::super::tests::fresh_kernel();
            let thunk = super::super::tests::dummy_thunk();
            let (handle, table) = kernel.object_handles.new_child().unwrap();
            table.hold_start();
            kernel
                .process_launch_results
                .insert((0, thunk.thunk_va, 0x5000), Ok(handle));
            assert_eq!(
                execute(&mut CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut kernel,
                    thunk: &thunk
                })
                .unwrap(),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(cpu.read_mem(0x2020, 4).unwrap(), handle.to_le_bytes());
            assert_eq!(
                cpu.read_mem(0x2038, 4).unwrap(),
                (if keep { handle } else { 0 }).to_le_bytes()
            );
            let child = &kernel.child_processes[&handle];
            assert!(child.thread_handle_closed);
            assert_eq!(child.process_handle_closed, !keep);
            assert_eq!(table.exit_code(table.process_id(), None), None);
        }
    }

    #[test]
    fn ce_directory_is_ignored_and_missing_executable_reports_file_not_found() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x5000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x5000).unwrap();
        cpu.write_mem(0x2000, &60u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x2010, &0x3000u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x2018, &0xffffffffu32.to_le_bytes()).unwrap();
        write_wide_str(&mut cpu, 0x3000, 100, "\\Missing\\tool.exe").unwrap();
        let mut kernel = super::super::tests::fresh_kernel();
        kernel.process_launch_enabled = true;
        let thunk = super::super::tests::dummy_thunk();
        assert_eq!(
            execute(&mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk
            })
            .unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.thread_last_errors.get(&0), Some(&2));
        assert!(kernel.pending_process_launch.is_none());
    }

    #[test]
    fn failed_shell_launch_reports_error_and_never_returns_a_fake_process() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x5000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::R0, 0x2000).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x5000).unwrap();
        cpu.write_mem(0x2000, &60u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x2038, &0xdeadbeefu32.to_le_bytes()).unwrap();
        let mut kernel = super::super::tests::fresh_kernel();
        let thunk = super::super::tests::dummy_thunk();
        kernel
            .process_launch_results
            .insert((0, thunk.thunk_va, 0x5000), Err(2));
        assert_eq!(
            execute(&mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk
            })
            .unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x2020, 4).unwrap(), 2u32.to_le_bytes());
        assert_eq!(cpu.read_mem(0x2038, 4).unwrap(), 0u32.to_le_bytes());
        assert_eq!(kernel.thread_last_errors.get(&0), Some(&2));
        assert!(kernel.pending_process_launch.is_none());
    }
}
#[cfg(test)]
mod resolution_tests {
    use super::*;
    use pocket_kernel::registry::RegistryValue;
    #[test]
    fn local_viewers_only_handle_unassociated_open_requests() {
        let root = tempfile::tempdir().unwrap();
        let mut kernel = super::super::tests::fresh_kernel();
        kernel.vfs.mount_read_only(r"\Data", root.path());
        for name in ["help.HTM", "movie.wmv", "viewer.exe"] {
            std::fs::write(root.path().join(name), b"data").unwrap();
        }
        let doc = r"\Data\help.HTM";
        let movie = r"\Data\movie.wmv";
        assert_eq!(
            resolve_launch(&mut kernel, doc, "", ""),
            Ok(Launch::Document(doc.into()))
        );
        assert_eq!(
            resolve_launch(&mut kernel, movie, "", "open"),
            Ok(Launch::Media(movie.into()))
        );
        assert_eq!(resolve_launch(&mut kernel, movie, "", "edit"), Err(1155));
        assert_eq!(
            resolve_launch(&mut kernel, r"\Data\absent.htm", "", ""),
            Err(2)
        );
        kernel.registry.set_value(
            r"HKCR\.htm",
            "default",
            RegistryValue::Sz("LocalHelp".into()),
        );
        kernel.registry.set_value(
            r"HKCR\LocalHelp\shell\open\command",
            "default",
            RegistryValue::Sz(r#"\Data\viewer.exe "%1""#.into()),
        );
        assert_eq!(
            resolve_launch(&mut kernel, doc, "", ""),
            Ok(Launch::Guest(
                r"\Data\viewer.exe".into(),
                format!("\"{doc}\"")
            ))
        );
    }

    #[test]
    fn shortcuts_associations_and_private_overrides_preserve_arguments() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("viewer.exe"), b"guest").unwrap();
        std::fs::write(root.path().join("file%1.dat"), b"payload").unwrap();
        let command = r#""\Data\file%1.dat" -inside"#;
        std::fs::write(
            root.path().join("open.lnk"),
            format!("{}#{command}", command.len()),
        )
        .unwrap();
        let mut kernel = super::super::tests::fresh_kernel();
        kernel.vfs.mount_save_dir(r"\Data\", root.path());
        kernel.registry.set_value(
            r"HKCR\.dat",
            "default",
            RegistryValue::Sz("Document".into()),
        );
        kernel.registry.set_value(
            r"HKCR\Document\shell\open\command",
            "default",
            RegistryValue::Sz(r#""\Data\viewer.exe" "%1" %*"#.into()),
        );
        let Launch::Guest(file, args) =
            resolve_launch(&mut kernel, r"\Data\open.lnk", "-outside", "").unwrap()
        else {
            panic!("expected guest application")
        };
        assert_eq!(file, r"\Data\viewer.exe");
        assert_eq!(args, r#""\Data\file%1.dat" -inside -outside"#);
        assert_eq!(
            shortcut_icon_target(&mut kernel, r"\Data\open.lnk").as_deref(),
            Some(r"\Data\file%1.dat")
        );
        assert_eq!(
            std::fs::read(root.path().join("file%1.dat")).unwrap(),
            b"payload"
        );
        let (expanded, _, _) =
            association_command(r#"viewer.exe %1 %*"#, r"\Data\%L.dat", "literal%1").unwrap();
        assert_eq!(expanded, r#"viewer.exe "\Data\%L.dat" literal%1"#);
    }
    #[test]
    fn recursive_shortcuts_and_overlong_commands_fail_without_launching() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("loop.lnk"), b"14#\\Data\\loop.lnk").unwrap();
        let mut kernel = super::super::tests::fresh_kernel();
        kernel.vfs.mount_save_dir(r"\Data\", root.path());
        assert_eq!(
            resolve_launch(&mut kernel, r"\Data\loop.lnk", "", ""),
            Err(13)
        );
        assert!(shortcut_icon_target(&mut kernel, r"\Data\loop.lnk").is_none());
        assert_eq!(association_command("%1", &"a".repeat(32768), ""), Err(87));
        assert!(kernel.pending_process_launch.is_none());
    }
    #[test]
    fn native_recent_document_link_uses_the_same_vfs_and_association_resolution() {
        let root = tempfile::tempdir().unwrap();
        let command = "\"\\Data\\Été.pwd\"";
        let link = format!("\u{feff}{}#{command}", command.encode_utf16().count()).into_bytes();
        std::fs::write(root.path().join("viewer.exe"), b"guest").unwrap();
        std::fs::write(root.path().join("Été.pwd"), b"document").unwrap();
        std::fs::write(root.path().join("Recent.lnk"), &link).unwrap();
        let mut kernel = super::super::tests::fresh_kernel();
        kernel.vfs.mount_save_dir(r"\Data\", root.path());
        kernel.registry.set_value(
            r"HKCR\.pwd",
            "default",
            RegistryValue::Sz("Document".into()),
        );
        kernel.registry.set_value(
            r"HKCR\Document\shell\open\command",
            "default",
            RegistryValue::Sz(r#""\Data\viewer.exe" "%1""#.into()),
        );
        assert_eq!(
            resolve_launch(&mut kernel, r"\Data\Recent.lnk", "", "").unwrap(),
            Launch::Guest(r"\Data\viewer.exe".into(), command.into())
        );
        assert_eq!(std::fs::read(root.path().join("Recent.lnk")).unwrap(), link);
        assert!(kernel.vfs.open_handles().is_empty());
    }
}
