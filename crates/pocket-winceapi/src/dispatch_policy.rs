//! Handler precedence and failure policy. Scheduling and trace collection
//! remain in the dispatcher so early returns keep their guest-visible order.
use super::*;

pub(super) struct Route {
    pub handler: Option<Handler>,
    pub fallback: bool,
    pub native_middleware: bool,
}

impl WinCeDispatcher {
    pub(super) fn route(
        &mut self,
        thunk: &Thunk,
        kernel: &mut KernelState,
        programmable_handler: Option<Handler>,
    ) -> Route {
        let handler_opt = if programmable_handler.is_some() {
            programmable_handler
        } else if coredll::native_import_preferred(kernel, thunk) {
            Some(coredll::native_import as Handler)
        } else {
            self.resolve_handler(thunk).or_else(|| {
                let native_dsa = kernel.ce_version.is_some()
                    && thunk.dll.eq_ignore_ascii_case("commctrl.dll")
                    && commctrl::native_dsa(&self.profile_import_name(thunk))
                    && (kernel.module_by_name(&thunk.dll).is_some()
                        || kernel.find_module_file(&thunk.dll).is_some());
                if native_dsa {
                    Some(coredll::native_dsa_import as Handler)
                } else {
                    coredll::native_import_available(kernel, thunk)
                        .then_some(coredll::native_import as Handler)
                }
            })
        };
        let fallback = programmable_handler.is_none()
            && thunk
                .dll
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("fmodce"))
            && ignored_dll(&thunk.dll).is_some()
            && !self.by_name.contains_key(&(
                thunk.dll.to_ascii_lowercase(),
                self.profile_import_name(thunk),
            ));
        let native_middleware = fallback && coredll::native_import_available(kernel, thunk);
        let handler_opt = if native_middleware {
            Some(coredll::native_import as Handler)
        } else {
            handler_opt
        };
        Route {
            handler: handler_opt,
            fallback,
            native_middleware,
        }
    }
    pub(super) fn unimplemented_call(
        &mut self,
        thunk: &Thunk,
        kernel: &KernelState,
    ) -> Result<DispatchOutcome, KernelError> {
        log::warn!("unimplemented call -> {}", thunk.label());
        if let Some(sink) = self.dependency_notice.as_mut() {
            let label = thunk.label();
            if self
                .dependency_reported
                .insert(thunk.dll.to_ascii_lowercase())
            {
                let detail = if coredll::runtime_hle_dll(&thunk.dll) {
                    "This system API needs an implementation in PocketHLE-Reborn; do not install a system DLL.".to_owned()
                } else {
                    let folder = kernel
                        .module_search_dirs
                        .last()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    if thunk.dll.eq_ignore_ascii_case("mfcce300.dll")
                        && mfc::owns_runtime_state(kernel)
                    {
                        format!("This MFC API has no HLE implementation. A compatible WinCE runtime in {folder} can be selected at the next game launch. Active HLE and native MFC objects cannot be mixed.")
                    } else {
                        format!("No native DLL was found. You can place a compatible WinCE DLL in {folder}. Game-local DLLs take priority.")
                    }
                };
                sink(format!("Unavailable API: {label}\n{detail}\nThe game may not work correctly. This call has no implementation."));
            }
        }

        if thunk.dll.eq_ignore_ascii_case("mfcce300.dll") {
            Err(KernelError::Dispatch(format!(
                "Unsupported MFC API: {}",
                thunk.label()
            )))
        } else if self.halt_on_unimplemented {
            Ok(DispatchOutcome::Halt)
        } else {
            Ok(DispatchOutcome::Unimplemented)
        }
    }
}

pub(super) fn invoke(
    mut ctx: CallCtx<'_>,
    handler: Handler,
    programmable: bool,
) -> Result<DispatchOutcome, KernelError> {
    let thunk = ctx.thunk;
    if !programmable
        && gles::needs_thread_switch(ctx.kernel.current_thread)
        && ["libgles_cm.dll", "libgles_cl.dll", "libegl.dll"]
            .iter()
            .any(|dll| thunk.dll.eq_ignore_ascii_case(dll))
    {
        if thunk
            .friendly_name
            .as_deref()
            .is_some_and(|name| name.starts_with("gl"))
        {
            gles::enter_gl_thread(ctx.kernel.current_thread);
        } else {
            gles::enter_thread(ctx.kernel.current_thread);
        }
    }
    let timed_send_call = coredll::send_timeout::pending_call(&ctx);
    match handler(&mut ctx) {
        Ok(o) => Ok(o),
        Err(KernelError::RuntimeException {
            runtime,
            cause,
            os_error,
            path,
        }) => mfc::raise_runtime_exception(&mut ctx, runtime, cause, os_error, &path),
        // Page-in OOM is device resource exhaustion, not a bad caller
        // pointer. Preserve it for the shared session diagnostic; a zero
        // result would hide the failure and resume partially loaded data.
        Err(error @ KernelError::Cpu(pocket_cpu::CpuError::ImageOutOfMemory { .. }))
        | Err(error @ KernelError::SharedState(_)) => Err(error),
        // A missing callback service or corrupt ShowWindow continuation
        // cannot be reported as a previously hidden window. Keep ordinary
        // guest pointer faults on the existing API error path.
        Err(e @ (KernelError::Dispatch(_) | KernelError::Loader(_)))
            if std::ptr::fn_addr_eq(handler, coredll::show_window as Handler) =>
        {
            Err(e)
        }
        // C++ bridge failures cannot be converted to a valid-looking
        // null object or successful void method. Preserve the error for
        // the shared session diagnostic rather than resuming bad state.
        Err(e)
            if mfc::owns_thunk(thunk)
                || cpp_runtime::owns_handler(handler)
                || ce_exceptions::owns_cpp_handler(handler)
                || timed_send_call
                || coredll::send_timeout::owns_call(&ctx)
                || std::ptr::fn_addr_eq(handler, guest_callbacks::resume_wince as Handler)
                || thunk.dll.eq_ignore_ascii_case("ole32.dll")
                || thunk.dll.eq_ignore_ascii_case("oleaut32.dll")
                || matches!(
                    crate::import_name(thunk).as_ref(),
                    "LoadTypeLib"
                        | "LoadTypeLibEx"
                        | "LoadRegTypeLib"
                        | "RegisterTypeLib"
                        | "DispGetIDsOfNames"
                        | "SipEnumIM"
                        | "PowerOffSystem"
                        | "SetSystemPowerState"
                )
                || std::ptr::fn_addr_eq(handler, coredll::close_handle as Handler)
                || std::ptr::fn_addr_eq(handler, coredll::free_library as Handler)
                || std::ptr::fn_addr_eq(handler, native_com::unwind as Handler)
                || std::ptr::fn_addr_eq(handler, coredll::longjmp as Handler)
                || std::ptr::fn_addr_eq(handler, coredll::setjmp as Handler) =>
        {
            Err(e)
        }
        Err(e) => {
            // A handler that hit bad guest memory shouldn't
            // bring the whole emulator down — the game itself
            // is the one that passed garbage. Log loudly and
            // synthesise a 0 return so the trace still
            // captures every call after this one.
            log::warn!("handler {} failed: {}; returning 0", thunk.label(), e);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}
