//! WinINet proxy exceptions and interactive security transitions.
use super::*;
use pocket_kernel::msgbox::{id, mb};
use pocket_kernel::registry::RegistryValue;

const INTERNET_SETTINGS: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";

pub(super) fn is_host_in_proxy_bypass_list(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let scheme = match ctx.arg_u32(0)? {
        0 => "",
        1 => "ftp",
        3 => "http",
        4 => "https",
        _ => return done(ctx, 0),
    };
    let pointer = ctx.arg_u32(1)?;
    let length = ctx.arg_u32(2)?;
    let host = match url::input(ctx, pointer, Some(length)) {
        Ok(bytes)
            if !bytes.is_empty()
                && !bytes
                    .iter()
                    .any(|byte| !byte.is_ascii_alphanumeric() && !b"-._:[]".contains(byte)) =>
        {
            String::from_utf8_lossy(&bytes).to_ascii_lowercase()
        }
        _ => return fail(ctx, 87),
    };
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return fail(ctx, 87);
    }
    let Some(RegistryValue::Sz(entries)) = ctx
        .kernel
        .registry
        .value(INTERNET_SETTINGS, "ProxyOverride")
    else {
        return done(ctx, 0);
    };
    let matched = entries.split(';').map(str::trim).any(|entry| {
        let entry = if let Some((protocol, pattern)) = entry.split_once("://") {
            if !protocol.eq_ignore_ascii_case(scheme) {
                return false;
            }
            pattern
        } else {
            entry
        };
        if entry.eq_ignore_ascii_case("<local>") {
            !host.contains(['.', ':'])
        } else {
            matches_host(&entry.to_ascii_lowercase(), host)
        }
    });
    done(ctx, u32::from(matched))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn proxy_bypass_uses_the_guest_list_and_counted_host() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        kernel.registry.set_volatile_value(
            INTERNET_SETTINGS,
            "ProxyOverride",
            RegistryValue::Sz("https://*.example.test; <local>".into()),
        );
        for (scheme, host, expected) in [
            (4, "WWW.Example.Test", 1),
            (3, "WWW.Example.Test", 0),
            (4, "intranet", 1),
            (4, "127.0.0.1", 0),
            (4, "bad.example.test.other", 0),
        ] {
            cpu.write_mem(0x1000, host.as_bytes()).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "wininet.dll",
                    "IsHostInProxyBypassList",
                    &[scheme, 0x1000, host.len() as u32]
                ),
                DispatchOutcome::ReturnedR0(expected)
            );
        }
    }

    #[test]
    fn zone_crossing_uses_the_routed_origin_and_returns_the_users_choice() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        kernel
            .internet
            .set_gtshell_endpoint("https://portal.example")
            .unwrap();
        let write_url = |cpu: &mut pocket_cpu::stub::StubCpu, address, text: &str| {
            let bytes: Vec<_> = text
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            cpu.write_mem(address, &bytes).unwrap();
        };
        write_url(&mut cpu, 0x1000, "http://mygiz.gizmondo.com/terminal.jsp");
        write_url(&mut cpu, 0x1100, "https://portal.example/page");
        let mut invoke = |cpu: &mut pocket_cpu::stub::StubCpu,
                          kernel: &mut pocket_kernel::KernelState| {
            call(
                cpu,
                kernel,
                &mut dispatcher,
                "wininet.dll",
                "InternetConfirmZoneCrossingW",
                &[0, 0x1000, 0x1100, 0],
            )
        };
        assert_eq!(
            invoke(&mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(kernel.modal.is_none());

        write_url(&mut cpu, 0x1100, "http://other.example/page");
        for accepted in [false, true] {
            assert!(matches!(
                invoke(&mut cpu, &mut kernel),
                DispatchOutcome::JumpTo(_)
            ));
            use pocket_kernel::InputEvent;
            if accepted {
                let button = &kernel.modal.as_ref().unwrap().buttons[0];
                let x = (button.x + button.w / 2) as u16;
                let y = (button.y + button.h / 2) as u16;
                kernel.pending_input.extend([
                    InputEvent::PointerDown { x, y },
                    InputEvent::PointerUp { x, y },
                ]);
            } else {
                kernel
                    .pending_input
                    .push_back(InputEvent::KeyDown { vk: 0x0d });
            }
            assert_eq!(
                invoke(&mut cpu, &mut kernel),
                DispatchOutcome::ReturnedR0(if accepted { 0 } else { 1223 })
            );
            assert!(kernel.modal.is_none());
        }
    }
}

fn matches_host(pattern: &str, host: &str) -> bool {
    let Some((prefix, rest)) = pattern.split_once('*') else {
        return pattern == host;
    };
    let (middle, suffix) = rest.rsplit_once('*').unwrap_or(("", rest));
    let Some(mut remaining) = host
        .strip_prefix(prefix)
        .and_then(|host| host.strip_suffix(suffix))
    else {
        return false;
    };
    for segment in middle.split('*').filter(|segment| !segment.is_empty()) {
        let Some((_, tail)) = remaining.split_once(segment) else {
            return false;
        };
        remaining = tail;
    }
    true
}

pub(super) fn confirm_zone_crossing(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const ERROR_CANCELLED: u32 = 1223;
    if ctx.kernel.modal.is_none() {
        let old_ptr = ctx.arg_u32(1)?;
        let new_ptr = ctx.arg_u32(2)?;
        let (Ok(old), Ok(new)) = (text(ctx, old_ptr, None), text(ctx, new_ptr, None)) else {
            return done(ctx, 87);
        };
        if new.is_empty() {
            return done(ctx, 87);
        }
        let (Ok(was_secure), Ok(secure)) = (
            ctx.kernel.internet.is_secure_http_url(&old),
            ctx.kernel.internet.is_secure_http_url(&new),
        ) else {
            // A navigation out of an initial page such as about:blank has
            // no previous HTTP security context to compare.
            return done(ctx, 0);
        };
        if secure == was_secure {
            return done(ctx, 0);
        }
        let message = if secure {
            "You are about to open a secure page. Do you want to continue?"
        } else {
            "You are about to leave a secure page. Do you want to continue?"
        };
        crate::coredll::start_message_box(
            ctx,
            message,
            "Security Alert",
            mb::YESNO | mb::ICONEXCLAMATION | mb::DEFBUTTON2,
        );
    }
    match crate::coredll::poll_message_box(ctx)? {
        DispatchOutcome::ReturnedR0(id::YES) => done(ctx, 0),
        DispatchOutcome::ReturnedR0(_) => done(ctx, ERROR_CANCELLED),
        pending => Ok(pending),
    }
}
