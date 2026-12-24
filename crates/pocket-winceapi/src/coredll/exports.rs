//! Export registration for coredll.dll and the WinCE DLL aliases it provides.

use super::*;

pub fn register(d: &mut WinCeDispatcher) {
    bootstrap(d);
    process_and_modules(d);
    compiler_helpers(d);
    strings_and_formatting(d);
    file_io(d);
    arithmetic_heap_and_resources(d);
    windows_and_controls(d);
    messages_and_devices(d);
    graphics(d);
    desktop_and_menus(d);
    kernel_and_threads(d);
    time_and_timers(d);
    locale_and_shell(d);
}

fn bootstrap(d: &mut WinCeDispatcher) {
    nonlocal_return::register(d);
    send_timeout::register(d, "coredll.dll");
    doc_list::register(d);
    d.register_handler("coredll.dll", "EqualRect", equal_rect);
    images::register(d);
    file_mapping::register(d);
    window_graphics::register(d);
    d.register_handler("coredll.dll", "vfwprintf", crt_vfwprintf);
    d.register_handler("coredll.dll", "wprintf", crt_wprintf);
    d.register_handler("coredll.dll", "fputwc", crt_stdio::crt_fputwc);
    d.register_handler("coredll.dll", "putwc", crt_stdio::crt_fputwc);
    d.register_handler("coredll.dll", "putwchar", crt_stdio::crt_putwchar);
    d.register_handler("coredll.dll", "GetStdioPathW", get_stdio_path_w);
    console::register(d);
    control_panel::register(d);
    keyboard_hook::register(d);
    fibers::register(d);
    crate::wavein::register(d);
}

fn process_and_modules(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- Process / module / library ----
    d.register_handler(dll, "GetTickCount", get_tick_count);
    d.register_constant(dll, "GetIdleTime", u32::MAX, time_api::get_idle_time);
    d.register_handler(dll, "Sleep", sleep);
    d.register_handler(dll, "DuplicateHandle", duplicate_handle);
    d.register_handler(dll, "GetThreadContext", get_thread_context);
    d.register_handler(dll, "SuspendThread", suspend_thread);
    d.register_handler(dll, "ResumeThread", resume_thread);
    d.register_handler(dll, "ExitProcess", exit_process);
    d.register_handler(dll, "TerminateProcess", terminate_process);
    d.register_handler(dll, "GetLastError", get_last_error);
    d.register_handler(dll, "SetLastError", set_last_error);
    d.register_handler(dll, "GetCommandLineW", get_command_line_w);
    d.register_handler(dll, "GetModuleHandleW", get_module_handle_w);
    d.register_handler(dll, "GetModuleFileNameW", get_module_file_name_w);
    file_version::register(d, dll);
    d.register_handler(dll, "GetModuleInformation", get_module_information);
    d.register_handler(dll, "GetProcAddress", get_proc_address_a);
    d.register_handler(dll, "GetProcAddressA", get_proc_address_a);
    d.register_handler(dll, "LoadLibraryW", load_library_w);
    d.register_handler(dll, "LoadDriver", load_driver);
    d.register_handler(dll, "LoadLibraryExW", load_library_ex_w);
    d.register_handler(dll, "GetProcessVersion", image_loader::process_version);
    crate::dc_state::register(d);
    crate::imgdecmp::register(d);
    d.register_handler(dll, "DecompressImageIndirect", crate::imgdecmp::decompress);
    d.register_handler(
        "imgdecmp.dll",
        "DecompressImageIndirect",
        crate::imgdecmp::decompress,
    );
    d.register_handler("imgdecmp.dll", "ord:1", crate::imgdecmp::decompress);
    d.register_handler(dll, "#1", crate::imgdecmp::decompress);
    d.register_handler(dll, "_strupr", strupr);
    d.register_handler(dll, "FreeLibrary", free_library);
    d.register_handler(
        dll,
        "FreeLibraryAndExitThread",
        free_library_and_exit_thread,
    );
    d.register_handler(
        dll,
        "DisableThreadLibraryCalls",
        disable_thread_library_calls,
    );
}

fn compiler_helpers(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- CRT prologue helpers ----
    d.register_handler(dll, "__chkstk", chkstk);
    d.register_handler(dll, "_setjmp", setjmp);
    d.register_handler(dll, "longjmp", longjmp);
    d.register_handler(dll, "_except_handler3", except_handler3);

    // ---- ARMv4 soft-float helpers (no VFP). Names follow the EVC4
    // convention: `s` = single-precision, `d` = double-precision,
    // `i` = i32, `u` = u32, `i64` = i64, `u64` = u64.
    d.register_handler(dll, "__adds", soft_adds);
    d.register_handler(dll, "__subs", soft_subs);
    d.register_handler(dll, "__muls", soft_muls);
    d.register_handler(dll, "__divs", soft_divs);
    d.register_handler(dll, "__negs", soft_negs);
    d.register_handler(dll, "__cmps", soft_cmps);
    d.register_handler(dll, "__eqs", soft_eqs);
    d.register_handler(dll, "__nes", soft_nes);
    d.register_handler(dll, "__lts", soft_lts);
    d.register_handler(dll, "__les", soft_les);
    d.register_handler(dll, "__gts", soft_gts);
    d.register_handler(dll, "__ges", soft_ges);
    d.register_handler(dll, "__itos", soft_itos);
    d.register_handler(dll, "__utos", soft_utos);
    d.register_handler(dll, "__stoi", soft_stoi);
    d.register_handler(dll, "__stou", soft_stou);
    d.register_handler(dll, "__stoi64", soft_stoi64);
    d.register_handler(dll, "__stou64", soft_stou64);
    d.register_handler(dll, "__stod", soft_stod);
    d.register_handler(dll, "__addd", soft_addd);
    d.register_handler(dll, "__subd", soft_subd);
    d.register_handler(dll, "__muld", soft_muld);
    d.register_handler(dll, "__divd", soft_divd);
    d.register_handler(dll, "__negd", soft_negd);
    d.register_handler(dll, "__cmpd", soft_cmpd);
    d.register_handler(dll, "__eqd", soft_eqd);
    d.register_handler(dll, "__ned", soft_ned);
    d.register_handler(dll, "__ltd", soft_ltd);
    d.register_handler(dll, "__led", soft_led);
    d.register_handler(dll, "__gtd", soft_gtd);
    d.register_handler(dll, "__ged", soft_ged);
    d.register_handler(dll, "__itod", soft_itod);
    d.register_handler(dll, "__utod", soft_utod);
    d.register_handler(dll, "__dtoi", soft_dtoi);
    d.register_handler(dll, "__dtou", soft_dtou);
    d.register_handler(dll, "__dtos", soft_dtos);
    d.register_handler(dll, "__i64tod", soft_i64tod);
    d.register_handler(dll, "__u64tod", soft_u64tod);
    d.register_handler(dll, "__i64tos", soft_i64tos);
    d.register_handler(dll, "__u64tos", soft_u64tos);
    d.register_handler(dll, "__dtoi64", soft_dtoi64);
    d.register_handler(dll, "__dtou64", soft_dtou64);

    // MIPS soft-float spellings from the Microsoft CE import libraries.
    d.register_handler(dll, "__fpadd", soft_adds);
    d.register_handler(dll, "__dpadd", soft_addd);
    d.register_handler(dll, "__fpsub", soft_subs);
    d.register_handler(dll, "__dpsub", soft_subd);
    d.register_handler(dll, "__fpmul", soft_muls);
    d.register_handler(dll, "__dpmul", soft_muld);
    d.register_handler(dll, "__fpdiv", soft_divs);
    d.register_handler(dll, "__dpdiv", soft_divd);
    d.register_handler(dll, "__fptoli", soft_stoi);
    d.register_handler(dll, "__fptoul", soft_fptoul);
    d.register_handler(dll, "__litofp", soft_itos);
    d.register_handler(dll, "__ultofp", soft_utos);
    d.register_handler(dll, "__dptoli", soft_dtoi);
    d.register_handler(dll, "__dptoul", soft_dtou);
    d.register_handler(dll, "__litodp", soft_itod);
    d.register_handler(dll, "__ultodp", soft_utod);
    d.register_handler(dll, "__fptodp", soft_stod);
    d.register_handler(dll, "__dptofp", soft_dtos);
    d.register_handler(dll, "__ll_to_f", soft_i64tos);
    d.register_handler(dll, "__ll_to_d", soft_i64tod);
    d.register_handler(dll, "__ull_to_f", soft_u64tos);
    d.register_handler(dll, "__ull_to_d", soft_u64tod);
    // MIPS CE uses the dividend-first 64-bit helper and returns v0:v1.
    d.register_handler(dll, "__ull_div", rt_udiv64by64);
    d.register_handler(dll, "__ll_div", rt_sdiv64by64);
    d.register_handler(dll, "__ll_mul", mips_ll_mul);
    d.register_handler(dll, "__f_to_ll", soft_stoi64);
    d.register_handler(dll, "__d_to_ll", soft_dtoi64);
    d.register_handler(dll, "__f_to_ull", soft_stou64);
    d.register_handler(dll, "__d_to_ull", soft_dtou64);
}

fn strings_and_formatting(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- Memory / string CRT ----
    d.register_handler(dll, "memset", memset);
    d.register_handler(dll, "memcpy", memcpy);
    d.register_handler(dll, "memmove", memcpy);
    d.register_handler(dll, "CeSafeCopyMemory", ce_safe_copy_memory);
    d.register_handler(dll, "memchr", memchr);
    d.register_handler(dll, "memcmp", memcmp);
    d.register_handler(dll, "_memicmp", memicmp);
    d.register_handler(dll, "strlen", strlen);
    d.register_handler(dll, "wcslen", wcslen);
    d.register_handler(dll, "_wcsrev", wcsrev);
    d.register_handler(dll, "strcpy", strcpy);
    d.register_handler(dll, "strncpy", strncpy);
    d.register_handler(dll, "strcat", strcat);
    d.register_handler(dll, "strncat", strncat);
    d.register_handler(dll, "strcmp", strcmp);
    d.register_handler(dll, "strncmp", strncmp);
    // Case-insensitive compares. Leaving these unimplemented used to
    // return `0` — i.e. "the strings are equal" — which silently sent
    // games down the wrong branch (Sonic Unleashed picked the wrong
    // asset descriptor and then dereferenced a null object).
    d.register_handler(dll, "_strlwr", strlwr);
    d.register_handler(dll, "towupper", towupper);
    d.register_handler(dll, "towlower", towlower);
    d.register_handler(dll, "_stricmp", stricmp);
    d.register_handler(dll, "_strcmpi", stricmp);
    d.register_handler(dll, "_strnicmp", strnicmp);
    d.register_handler(dll, "_strncmpi", strnicmp);
    d.register_handler(dll, "atoi", atoi_handler);
    d.register_handler(dll, "atol", atoi_handler);
    d.register_handler(dll, "_atoi64", atoi64_handler);
    d.register_handler(dll, "atof", atof_handler);
    d.register_handler(dll, "strtod", strtod_handler);
    d.register_handler(dll, "_itoa", itoa_handler);
    d.register_handler(dll, "_ltoa", itoa_handler);
    d.register_handler(dll, "_itow", itow_handler);
    d.register_handler(dll, "_ltow", itow_handler);
    d.register_handler(dll, "_ultow", crate::crt_integer::format::<true, false>);
    d.register_handler(dll, "_ultoa", crate::crt_integer::format::<false, false>);
    d.register_handler(dll, "_isctype", isctype);
    d.register_handler(dll, "strchr", strchr);
    d.register_handler(dll, "strrchr", strrchr);
    d.register_handler(dll, "strstr", strstr);
    d.register_handler(dll, "strspn", strspn);
    d.register_handler(dll, "strcspn", strcspn);
    d.register_handler(dll, "strpbrk", strpbrk);
    d.register_handler(dll, "strtok", strtok);
    d.register_handler(dll, "_strdup", strdup);
    d.register_handler(dll, "tolower", tolower);
    d.register_handler(dll, "toupper", toupper);
    d.register_handler(dll, "wcscpy", wcscpy);
    d.register_handler(dll, "wcsncpy", wcsncpy);
    d.register_handler(dll, "wcscat", wcscat);
    d.register_handler(dll, "wcsncat", wcsncat);
    d.register_handler(dll, "wcscmp", wcscmp);
    d.register_handler(dll, "wcsncmp", wcsncmp);
    d.register_handler(dll, "wcsnicmp", wcsnicmp);
    d.register_handler(dll, "_wcsnicmp", wcsnicmp);
    d.register_handler(dll, "_wcsicmp", wcsicmp);
    d.register_handler(dll, "_wcsdup", wcsdup);
    d.register_handler(dll, "wcschr", wcschr);
    d.register_handler(dll, "wcsrchr", wcsrchr);
    d.register_handler(dll, "wcspbrk", wcspbrk);
    d.register_handler(dll, "wcsspn", wcsspn);
    d.register_handler(dll, "wcscspn", wcscspn);
    d.register_handler(dll, "wcstok", wcstok);
    d.register_handler(dll, "wcsstr", wcsstr);
    d.register_handler(dll, "_wtol", wtol);
    d.register_handler(dll, "_wtoi", wtol);
    d.register_handler(dll, "wcstod", wcstod);
    d.register_handler(dll, "wcstod", wcstod);
    d.register_handler(dll, "CharUpperW", char_upper_w);
    d.register_handler(dll, "_wcsupr", wcsupr);
    d.register_handler(dll, "CharLowerW", char_lower_w);
    d.register_handler(dll, "CharLowerBuffW", char_lower_buff_w);
    d.register_handler(dll, "CharUpperA", char_upper_a);
    d.register_handler(dll, "CharLowerA", char_lower_a);
    d.register_handler(dll, "swprintf", swprintf);
    d.register_handler(dll, "wsprintfW", swprintf);
    d.register_handler(dll, "wvsprintfW", vswprintf);
    d.register_handler(dll, "sprintf", sprintf);
    d.register_handler(dll, "_gcvt", gcvt);
    d.register_handler(dll, "__strgtold12", extended_decimal::parse);
    d.register_handler(dll, "_ld12tod", extended_decimal::to_double);
    d.register_handler(dll, "printf", printf);
    d.register_handler(dll, "fprintf", crt_fprintf);
    d.register_handler(dll, "fwprintf", crt_fwprintf);
    d.register_handler(dll, "vfprintf", crt_vfprintf);
    d.register_handler(dll, "_getstdfilex", crt_stdio::get_std_file);
    d.register_handler(dll, "_wfreopen", crt_stdio::wfreopen);
    d.register_handler(dll, "freopen", crt_stdio::freopen);
    d.register_handler(dll, "wsprintfA", sprintf);
    // CRT variadic printers — unimplemented before this PR, which made
    // the game pass uninitialized stack memory to subsequent code paths
    // (Zuma in particular feeds the result into a vector size that
    // then asks for a 2 GiB allocation).
    d.register_handler(dll, "vsprintf", vsprintf);
    d.register_handler(dll, "_vsnprintf", vsnprintf);
    d.register_handler(dll, "vsnprintf", vsnprintf);
    d.register_handler(dll, "_snprintf", snprintf);
    d.register_handler(dll, "sscanf", sscanf);
    d.register_handler(dll, "fscanf", fscanf);
    d.register_handler(dll, "fwscanf", fwscanf);
    d.register_handler(dll, "swscanf", swscanf);
    d.register_handler(dll, "_snwprintf", snwprintf);
    d.register_handler(dll, "vswprintf", vswprintf);
    d.register_handler(dll, "_vsnwprintf", vsnwprintf);
    d.register_handler(dll, "wcstombs", wcstombs);
    d.register_handler(dll, "mbstowcs", mbstowcs);
    strsafe::register(d, dll);
    secure_crt::register(d, dll);
    ce_queries::register(d, dll);
    dialog_units::register(d, dll);
    shell_registration::register(d);
    format_message::register(d);
    window_aux::register(d, dll);
    caret::register(d);
    frame_drawing::register(d, dll);
    // strsafe.h — the bounded printers Microsoft told CE developers to
    // use instead of the CRT ones. Solitaire formats its Time and Score
    // readouts with `StringCbPrintfW`, so leaving it unimplemented wrote
    // nothing into the buffer and both fields came out blank.
    d.register_handler(dll, "StringCbPrintfW", string_cb_printf_w);
    d.register_handler(dll, "StringCchPrintfW", string_cch_printf_w);
    d.register_handler(dll, "_wcslwr", wcslwr);
    d.register_handler(dll, "StringCbVPrintfW", string_cb_vprintf_w);
    d.register_handler(dll, "StringCchVPrintfW", string_cch_vprintf_w);
    // `NKDbgPrintfW` is the kernel debug printer. It has no observable
    // effect for the guest, but it is variadic, so a stub that returns
    // without consuming its arguments is fine while an unimplemented
    // call is not — the warning alone hid the missing printer above.
    d.register_handler(dll, "NKDbgPrintfW", nk_dbg_printf_w);
}

fn file_io(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- File I/O backed by the VFS ----
    d.register_handler(dll, "CreateFileW", create_file_w);
    d.register_handler(dll, "ReadFile", read_file);
    d.register_handler(dll, "WriteFile", write_file);
    d.register_handler(dll, "FlushFileBuffers", flush_file_buffers);
    d.register_handler(dll, "CloseHandle", close_handle);
    d.register_handler(dll, "GetFileSize", get_file_size);
    d.register_handler(dll, "GlobalMemoryStatus", global_memory_status);
    d.register_handler(dll, "GetSystemMemoryDivision", get_system_memory_division);
    d.register_handler(dll, "SetSystemMemoryDivision", set_system_memory_division);
    d.register_handler(dll, "GetStoreInformation", get_store_information);
    d.register_handler(dll, "GetDiskFreeSpaceExW", get_disk_free_space_ex_w);
    d.register_handler(dll, "CeGetVolumeInfo", ce_get_volume_info);
    d.register_handler(dll, "#323", get_store_information);
    d.register_handler(dll, "DeviceIoControl", device_io_control);
    d.register_handler(dll, "SetFilePointer", set_file_pointer);
    d.register_handler(dll, "FindFirstFileW", file_find::find_first_file_w);
    d.register_handler(dll, dialog_children::INIT, dialog_children::initialize);
    d.register_handler(
        "note_prj.dll",
        "FindFirstFlashCard",
        file_find::find_first_flash_card,
    );
    d.register_handler(
        "note_prj.dll",
        "FindNextFlashCard",
        file_find::find_next_file_w,
    );
    d.register_handler("note_prj.dll", "#7", file_find::find_first_flash_card);
    d.register_handler("note_prj.dll", "#8", file_find::find_next_file_w);
    d.register_handler("note_prj.dll", "ord:7", file_find::find_first_flash_card);
    d.register_handler("note_prj.dll", "ord:8", file_find::find_next_file_w);
    d.register_handler(dll, "FindNextFileW", file_find::find_next_file_w);
    d.register_handler(dll, "FindClose", file_find::find_close);
    d.register_handler(
        dll,
        "FindFirstChangeNotificationW",
        file_find::find_first_change_notification_w,
    );
    d.register_handler(
        dll,
        "FindNextChangeNotification",
        file_find::find_next_change_notification,
    );
    d.register_handler(
        dll,
        "FindCloseChangeNotification",
        file_find::find_close_change_notification,
    );
    d.register_handler(
        dll,
        "CeGetFileNotificationInfo",
        file_find::get_file_notification_info,
    );
    d.register_handler(dll, "DeleteFileW", delete_file_w);
    d.register_handler(dll, "GetFileAttributesW", get_file_attributes_w);
    d.register_handler(dll, "GetFileAttributesExW", get_file_attributes_ex_w);
    d.register_handler(dll, "SetFileAttributesW", set_file_attributes_w);
    d.register_handler(dll, "CreateDirectoryW", create_directory_w);
    d.register_handler(dll, "GetTempPathW", get_temp_path_w);
    d.register_handler(dll, "GetTempFileNameW", temporary_files::get);
    d.register_handler(dll, "RemoveDirectoryW", remove_directory_w);
    d.register_handler(dll, "CopyFileW", file_copy::copy_file_w);
    d.register_handler(dll, "CopyFileExW", file_copy::copy_file_ex_w);
    d.register_handler(dll, "MoveFileW", move_file_w);
    d.register_handler(dll, "DeleteAndRenameFile", delete_and_rename_file);
    d.register_handler(dll, "SetEndOfFile", set_end_of_file);
    d.register_constant(dll, "GetFileInformationByHandle", 0, zero_returning);
    d.register_handler(dll, "OpenProcess", open_process);
    d.register_handler(dll, "OpenThread", open_thread);
    d.register_handler(dll, "GetExitCodeProcess", get_exit_code_process);

    // ---- C-runtime style file I/O on top of the same VFS ----
    d.register_handler(dll, "fopen", crt_stdio::crt_fopen);
    d.register_handler(dll, "_wfopen", crt_stdio::crt_wfopen);
    d.register_handler(dll, "fclose", crt_stdio::crt_fclose);
    d.register_handler(dll, "fread", crt_stdio::crt_fread);
    d.register_handler(dll, "fwrite", crt_stdio::crt_fwrite);
    d.register_handler(dll, "fseek", crt_stdio::crt_fseek);
    d.register_handler(dll, "ftell", crt_stdio::crt_ftell);
    d.register_handler(dll, "fgetpos", crt_stdio::crt_fgetpos);
    d.register_handler(dll, "fsetpos", crt_stdio::crt_fsetpos);
    d.register_handler(dll, "clearerr", crt_stdio::crt_clearerr);
    d.register_handler(dll, "feof", crt_stdio::crt_feof);
    d.register_handler(dll, "ferror", crt_stdio::crt_ferror);
    d.register_handler(dll, "fflush", crt_stdio::crt_fflush);
    d.register_handler(dll, "setvbuf", crt_stdio::crt_setvbuf);
    d.register_handler(dll, "_fcloseall", crt_stdio::crt_fcloseall);
    // CeGCC's C runtime startup (`crt3.c`) calls `_fpreset` before it
    // reaches `main`; MSVC-built images never do.
    d.register_handler(dll, "_fpreset", crt_fpreset);
    d.register_handler(dll, "fgetc", crt_stdio::crt_fgetc);
    d.register_handler(dll, "ungetc", crt_stdio::crt_ungetc);
    d.register_handler(dll, "fputc", crt_stdio::crt_fputc);
    d.register_handler(dll, "fgets", crt_stdio::crt_fgets);
    d.register_handler(dll, "fputs", crt_stdio::crt_fputs);
    d.register_handler(dll, "puts", crt_stdio::crt_puts);
    d.register_handler(dll, "_fileno", crt_stdio::crt_fileno);
    d.register_handler(dll, "_setmode", crt_stdio::crt_setmode);
    d.register_handler(dll, "SendDlgItemMessageW", send_dlg_item_message_w);
    d.register_handler(dll, "fputws", crt_stdio::crt_fputws);
    d.register_handler(dll, "fgetws", crt_stdio::crt_fgetws);
    d.register_handler(dll, "rewind", crt_stdio::crt_rewind);
}

fn arithmetic_heap_and_resources(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- ARM signed/unsigned division helpers (MS compiler).
    // Microsoft's `__rt_*div` family has `r0=divisor, r1=dividend`
    // (flipped from the AEABI helpers). Result is in r0, remainder
    // in r1. (See LLVM commit `rL283383` for the canonical
    // documentation of this quirk.)
    d.register_handler(dll, "__rt_sdiv", rt_sdiv);
    d.register_handler(dll, "__rt_udiv", rt_udiv);
    d.register_handler(dll, "__rt_sdiv64", rt_sdiv64);
    d.register_handler(dll, "__rt_udiv64", rt_udiv64);
    d.register_handler(dll, "__rt_srsh", rt_srsh);
    d.register_handler(dll, "__rt_sdiv10", rt_sdiv10);
    d.register_handler(dll, "__rt_udiv10", rt_udiv10);
    // Remainder counterparts. `timeGetTime`-style 64-bit millisecond
    // maths (Sonic Unleashed's SDL timer layer) divides and then takes
    // the remainder; returning 0 from the unimplemented stub made the
    // engine compute a zero frame delta forever.
    // The `…64by64` spellings the eVC/ARM CRT emits pass the operands
    // in natural AAPCS order (`r0:r1` = dividend, `r2:r3` = divisor),
    // unlike the 32-bit `__rt_sdiv` / `__rt_udiv` pair which really is
    // divisor-first. Observed in Sonic Unleashed, which computes
    // `FILETIME / 10000` as `__rt_udiv64by64(0x01dc7b59_072cbaf0,
    // 10000)`: reading it divisor-first made every clock read 0, so the
    // game froze on its splash screen with its timers never advancing.
    d.register_handler(dll, "__rt_urem64by64", rt_urem64by64);
    d.register_handler(dll, "__rt_srem64by64", rt_srem64by64);
    d.register_handler(dll, "__rt_urem64", rt_urem64);
    d.register_handler(dll, "__rt_srem64", rt_srem64);
    d.register_handler(dll, "__rt_urem", rt_urem);
    d.register_handler(dll, "__rt_srem", rt_srem);

    // ---- ANSI CRT helpers used by SDL-based ports ----
    d.register_handler(dll, "wcstol", long_handler::<true, false>);
    d.register_handler(dll, "wcstoul", long_handler::<true, true>);
    d.register_handler(dll, "_strrev", strrev_handler);
    d.register_handler(dll, "strtol", long_handler::<false, false>);
    d.register_handler(dll, "strtoul", long_handler::<false, true>);
    d.register_handler(dll, "isctype", isctype);
    d.register_handler(dll, "iswctype", iswctype);

    // ---- Heap ----
    d.register_handler(dll, "LocalAlloc", local_alloc);
    // CE's traced entry point keeps flags/size in R0/R1; R2/R3 carry
    // source line/file metadata. Hit and Myth's libsdprot.c uses this
    // entry point for a 16-byte LMEM_ZEROINIT allocation. The allocation
    // must use the same heap, zero-fill, RAM accounting and failure path.
    d.register_handler(dll, "LocalAllocTrace", local_alloc);
    d.register_handler(dll, "DSA_Create", dsa_create);
    d.register_handler(dll, "DSA_Destroy", dsa_destroy);
    d.register_handler(dll, "LocalFree", local_free);
    d.register_handler(dll, "LocalReAlloc", local_realloc);
    d.register_handler(dll, "LocalSize", local_size);
    d.register_handler(dll, "_msize", local_size);
    d.register_handler(dll, "HeapCreate", heap_create);
    d.register_handler(dll, "HeapDestroy", heap_destroy);
    d.register_handler(dll, "HeapValidate", heap_validate);
    d.register_handler(dll, "HeapAlloc", heap_alloc);
    d.register_handler(dll, "HeapFree", heap_free);
    d.register_handler(dll, "HeapReAlloc", heap_realloc);
    d.register_handler(dll, "HeapSize", heap_size);
    d.register_handler(dll, "GetProcessHeap", get_process_heap);
    d.register_handler(dll, "VirtualAlloc", virtual_alloc);
    d.register_handler(dll, "VirtualCopy", virtual_copy);
    d.register_handler(dll, "VirtualProtect", virtual_protect);
    d.register_handler(dll, "VirtualFree", virtual_free);
    d.register_handler(dll, "qsort", qsort);
    d.register_handler(dll, "malloc", malloc);
    d.register_handler(dll, "calloc", calloc);
    d.register_handler(dll, "free", free);
    d.register_handler(dll, "realloc", realloc);
    d.register_handler(dll, "_new", operator_new);
    d.register_handler(dll, "_delete", operator_delete);
    // MSVC-mangled C++ scalar new/delete:
    //   ??2@YAPAXI@Z  = void* operator new(unsigned int)
    //   ??3@YAXPAX@Z  = void  operator delete(void*)
    //   ??_U@YAPAXI@Z = void* operator new[](unsigned int)
    //   ??_V@YAXPAX@Z = void  operator delete[](void*)
    d.register_handler(dll, "??2@YAPAXI@Z", operator_new);
    d.register_handler(dll, "??3@YAXPAX@Z", operator_delete);
    d.register_handler(dll, "??_U@YAPAXI@Z", operator_new);
    d.register_handler(dll, "??_V@YAXPAX@Z", operator_delete);

    // ---- Resources ----
    d.register_handler(dll, "FindResourceW", find_resource_w);
    d.register_handler(dll, "ExtractResource", extract_resource);
    d.register_handler(dll, "LoadResource", load_resource);
    d.register_handler(dll, "LockResource", lock_resource);
    d.register_handler(dll, "SizeofResource", sizeof_resource);
    d.register_handler(dll, "LoadBitmapW", load_bitmap_w);
    d.register_handler(dll, "LoadImageW", images::load_image);
    d.register_handler(dll, "SHLoadDIBitmap", sh_load_dibitmap);
    d.register_handler(dll, "GetObjectW", get_object_w);
    d.register_handler(dll, "LoadStringW", load_string_w);
}

fn windows_and_controls(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- Window / message stubs ----
    d.register_handler(dll, "RegisterClassW", register_class_w);
    d.register_handler(dll, "UnregisterClassW", unregister_class_w);
    d.register_handler(dll, "CreateWindowExW", create_window_ex_w);
    d.register_handler(dll, "SetWindowLongW", set_window_long_w);
    d.register_handler(dll, "SetWindowLongA", set_window_long_w);
    d.register_handler(dll, "GetWindowLongW", get_window_long_w);
    d.register_handler(dll, "GetWindowLongA", get_window_long_w);
    d.register_handler(dll, "GetClassNameW", get_class_name_w);
    d.register_handler(dll, "GetDlgItem", get_dlg_item);
    d.register_handler(
        dll,
        "GetNextDlgTabItem",
        crate::dialog_keys::get_next_tab_item,
    );
    d.register_handler(dll, "MonitorFromWindow", monitor_from_window);
    d.register_handler(dll, "GetMonitorInfo", get_monitor_info);
    d.register_handler(dll, "GetMonitorInfoW", get_monitor_info);
    d.register_handler(dll, "GetDlgItemTextW", get_dlg_item_text_w);
    d.register_handler(dll, "CheckRadioButton", check_radio_button);
    d.register_handler(dll, "EnumWindows", enum_windows);
    d.register_handler(dll, "IsWindowVisible", is_window_visible);
    d.register_handler(dll, "IsWindowEnabled", is_window_enabled);
    d.register_handler(
        dll,
        "GetWindowThreadProcessId",
        get_window_thread_process_id,
    );
    d.register_handler(dll, "OutputDebugStringW", output_debug_string_w);
    d.register_handler(dll, "GetVersionExW", get_version_ex_w);
    d.register_handler(dll, "GetVersionEx", get_version_ex_w);
    d.register_handler(dll, "GetVersionExA", get_version_ex_w);
    d.register_handler(dll, "DestroyWindow", destroy_window);
    d.register_handler(dll, "FindWindowW", find_window_w);
    d.register_handler(dll, "GetVersion", get_version);
    d.register_handler(dll, "ShowWindow", show_window);
    d.register_handler(dll, "UpdateWindow", update_window);
    d.register_handler(dll, "MoveWindow", move_window);
    d.register_handler(dll, "SetForegroundWindow", set_foreground_window);
    // PPC2002 apps disable the IME on the very first line of WinMain.
    // There is no IME here, so "already disabled" is the honest answer.
    d.register_constant(dll, "ImmDisableIME", 1, one_returning);
    d.register_handler(dll, "BringWindowToTop", bring_window_to_top);
    d.register_handler(dll, "SetActiveWindow", set_active_window);
    d.register_handler(dll, "GetKeyState", get_key_state);
    d.register_handler(dll, "MapVirtualKeyW", virtual_key::map_virtual_key);
    d.register_handler(dll, "GetAsyncKeyState", get_async_key_state);
    d.register_handler(dll, "EnableHardwareKeyboard", enable_hardware_keyboard);
    d.register_handler(dll, "keybd_event", keybd_event);
    d.register_handler(dll, "GetFocus", get_focus);
    d.register_handler(dll, "GetCapture", get_capture);
    d.register_handler(dll, "SetCapture", set_capture);
    d.register_handler(dll, "ReleaseCapture", release_capture);
    d.register_handler(dll, "SetFocus", set_focus);
    d.register_handler(dll, "SetWindowPos", set_window_pos);
    d.register_handler(dll, "AdjustWindowRectEx", classic_gdi::adjust_window_rect);
    d.register_handler(dll, "MapWindowPoints", coordinates::map_window_points);
    d.register_constant(dll, "ClipCursor", 1, one_returning);
    d.register_handler(dll, "SetCursorPos", set_cursor_pos);
    d.register_constant(dll, "GetSystemPaletteEntries", 0, zero_returning);
    d.register_handler(dll, "RealizePalette", palette::realize);
    d.register_handler(dll, "CreatePalette", palette::create);
    d.register_handler(dll, "GetPaletteEntries", palette::get_entries);
    d.register_handler(dll, "SetPaletteEntries", palette::set_entries);
    d.register_handler(dll, "SelectPalette", palette::select);
    d.register_handler(dll, "GetNearestPaletteIndex", palette::nearest_index);
    d.register_handler(dll, "GetNearestColor", palette::nearest_color);
    d.register_handler(dll, "SetWindowTextW", set_window_text_w);
    d.register_handler(dll, "SetWindowTextA", set_window_text_a);
    d.register_handler(dll, "GetWindowTextW", get_window_text_w);
    d.register_handler(dll, "GetWindowTextWDirect", get_window_text_w);
    d.register_handler(dll, "GetWindowTextA", get_window_text_w);
    d.register_handler(dll, "GetWindowTextLengthW", get_window_text_length_w);
    d.register_handler(dll, "GetWindowTextLengthA", get_window_text_length_w);
    d.register_handler(dll, "DefWindowProcW", def_window_proc_w);
    d.register_handler(dll, "DefWindowProcA", def_window_proc_w);
    d.register_handler(dll, "DefDlgProcW", def_dlg_proc_w);
    d.register_handler(dll, "DefDlgProcA", def_dlg_proc_w);
    d.register_handler(dll, "DispatchMessageW", dispatch_message_w);
    d.register_handler(dll, "CallWindowProcW", call_window_proc_w);
    d.register_handler(dll, "GetMessageW", get_message_w);
    d.register_handler(dll, "GetMessagePos", get_message_pos);
    d.register_handler(dll, "PeekMessageW", peek_message_w);
    d.register_handler(dll, "TranslateMessage", translate_message);
    d.register_handler(dll, "PostQuitMessage", post_quit_message);
    d.register_handler(dll, "CreateProcessW", create_process_w);
    d.register_handler(dll, "CeRunAppAtTime", ce_run_app_at_time);
    d.register_handler(dll, "ShellExecuteEx", shell_execute::execute);
    d.register_handler(dll, "ShellExecuteExW", shell_execute::execute);
    d.register_handler("sdlaunch.dll", "SDCreateProcess", sd_create_process);
    d.register_handler(dll, "PostMessageW", post_message_w);
    d.register_handler(dll, "PostThreadMessageW", post_thread_message_w);
}

fn messages_and_devices(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    d.register_handler(dll, "CreateMsgQueue", create_msg_queue);
    d.register_handler(dll, "ReadMsgQueue", read_msg_queue);
    d.register_handler(dll, "WriteMsgQueue", write_msg_queue);
    d.register_handler(dll, "GetMsgQueueInfo", get_msg_queue_info);
    d.register_handler(dll, "CloseMsgQueue", close_msg_queue);
    d.register_handler(dll, "OpenMsgQueue", open_msg_queue);
    d.register_handler(
        dll,
        "RequestPowerNotifications",
        request_power_notifications,
    );
    d.register_handler(
        dll,
        "RequestDeviceNotifications",
        request_device_notifications,
    );
    d.register_handler(dll, "StopDeviceNotifications", stop_device_notifications);
    d.register_handler(dll, "StopPowerNotifications", stop_power_notifications);
    d.register_handler(dll, "GetSystemPowerState", get_system_power_state);
    d.register_handler(dll, "SetSystemPowerState", set_system_power_state);
    d.register_handler(dll, "PowerPolicyNotify", power_policy_notify);
    d.register_handler(
        dll,
        "MsgWaitForMultipleObjectsEx",
        msg_wait_for_multiple_objects,
    );
    d.register_handler(
        dll,
        "MsgWaitForMultipleObjects",
        msg_wait_for_multiple_objects_legacy,
    );

    d.register_handler(dll, "MessageBeep", system_sound::message_beep);
    d.register_handler(dll, "PlaySoundW", play_sound_w);
    d.register_handler(dll, "PlaySoundA", play_sound_a);
    d.register_handler(dll, "sndPlaySoundW", snd_play_sound_w);
    d.register_handler(dll, "sndPlaySoundA", snd_play_sound_a);
    wave_out::register(d, dll);
    d.register_handler(dll, "setjmp", setjmp);
    d.register_handler(dll, "SendMessageW", send_message_w);
    d.register_handler(dll, "GetUpdateRect", get_update_rect);
    d.register_handler(dll, "InvalidateRect", invalidate_rect);
    d.register_handler(dll, "RedrawWindow", redraw_window);
    d.register_handler(dll, "InvalidateRgn", invalidate_rgn);
    d.register_handler(dll, "ValidateRect", validate_rect);
    d.register_handler(dll, "GetSystemMetrics", get_system_metrics);
    d.register_handler(dll, "GetClientRect", get_client_rect);
    d.register_handler(dll, "WindowFromPoint", window_from_point);
    d.register_handler(dll, "ChildWindowFromPoint", window_from_point);
    d.register_handler(dll, "GetWindowRect", get_window_rect);
    d.register_handler(dll, "GetCursorPos", get_cursor_pos);
    d.register_handler(dll, "mouse_event", mouse_event);
    d.register_handler(dll, "SetCursor", set_cursor);
    d.register_handler(dll, "GetCursor", get_cursor);
    d.register_handler(dll, "GetClassInfoW", get_class_info_w);
    d.register_handler(
        dll,
        "CreateDialogIndirectParamW",
        create_dialog_indirect_param_w,
    );
    // FALSE means "not a dialog message" so the caller falls through to
    // TranslateMessage / DispatchMessageW, which is where our synthetic
    // WM_PAINT and real taps get delivered. Claiming a message here would
    // swallow every one of them.
    d.register_handler(
        dll,
        "IsDialogMessageW",
        crate::dialog_keys::is_dialog_message,
    );
    d.register_handler(dll, "SetDlgItemTextW", set_dlg_item_text_w);
    d.register_handler(dll, "IsWindow", is_window);
    d.register_handler(dll, "CreateMutexW", create_mutex_w);
    d.register_handler(dll, "CreateSemaphoreW", create_semaphore_w);
    d.register_handler(dll, "OpenSemaphoreW", open_semaphore_w);
    d.register_handler(dll, "ReleaseSemaphore", release_semaphore);
    d.register_handler(dll, "TlsCall", tls_call);
    d.register_handler(dll, "CeSetThreadQuantum", ce_set_thread_quantum);
    d.register_handler(dll, "ClientToScreen", coordinates::client_to_screen);
    d.register_handler(dll, "ScreenToClient", coordinates::screen_to_client);
    d.register_handler(dll, "LoadIconW", load_icon_w);
    d.register_handler(dll, "LoadCursorW", images::load_cursor);
    crate::accelerators::register(d);
    crate::datetime::register(d);
    d.register_handler(dll, "GetNumberFormatW", crate::number_format::get);
    crate::serial::register(d);
    d.register_handler(dll, "DialogBoxIndirectParamW", dialog_box_indirect_param_w);
    d.register_handler(dll, "DialogBoxParamW", dialog_box_indirect_param_w);
    d.register_handler(dll, "EndDialog", end_dialog);
    d.register_handler(dll, "MessageBoxW", message_box_w);
    d.register_handler(dll, "SetTimer", set_timer);
    d.register_handler(dll, "KillTimer", kill_timer);
    d.register_handler(dll, "RegisterHotKey", register_hot_key);
    d.register_handler(dll, "UnregisterHotKey", unregister_hot_key);
    d.register_constant(dll, "UnregisterFunc1", 0, zero_returning);
}

fn graphics(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- GDI (real, framebuffer-backed) ----
    d.register_handler(dll, "GetDoubleClickTime", control_panel::double_click_time);
    d.register_handler(dll, "MulDiv", mul_div);
    d.register_handler(dll, "GetDC", get_dc);
    d.register_handler(dll, "GetDCEx", get_dc_ex);
    // Same DC: this HLE has one screen surface and no non-client area to
    // distinguish. An EGL/GL renderer asks for the window DC to build
    // its surface, and a NULL here reads as "no display" and aborts
    // start-up.
    d.register_handler(dll, "GetWindowDC", classic_gdi::window_dc);
    d.register_handler(dll, "CreateDC", create_dc);
    d.register_handler(dll, "CreateDCW", create_dc);
    d.register_handler(dll, "ReleaseDC", release_dc);
    d.register_handler(dll, "BeginPaint", begin_paint);
    d.register_handler(dll, "EndPaint", end_paint);
    d.register_handler(dll, "CreateCompatibleDC", create_compatible_dc);
    d.register_handler(dll, "CreateCompatibleBitmap", create_compatible_bitmap);
    d.register_handler(dll, "CreateDIBSection", create_dib_section);
    d.register_handler(dll, "CreateBitmap", create_bitmap);
    d.register_handler(dll, "SetBitmapBits", set_bitmap_bits);
    d.register_handler(dll, "CreateSolidBrush", create_solid_brush);
    d.register_handler(dll, "CreateDIBPatternBrushPt", pattern_brush::create_dib);
    d.register_handler(dll, "CreatePatternBrush", pattern_brush::create);
    d.register_handler(dll, "SetBrushOrgEx", pattern_brush::set_origin);
    d.register_handler(dll, "CreatePen", create_pen);
    d.register_handler(dll, "CreatePenIndirect", create_pen_indirect);
    d.register_handler(dll, "GetClipBox", get_clip_box);
    d.register_handler(dll, "SelectClipRgn", select_clip_rgn);
    d.register_handler(dll, "SetViewportOrgEx", set_viewport_org_ex);
    d.register_handler(dll, "CreateFontIndirectW", create_font_indirect);
    d.register_handler(dll, "GetStockObject", get_stock_object);
    d.register_handler(dll, "SelectObject", select_object);
    d.register_handler(dll, "GetCurrentObject", get_current_object);
    d.register_handler(dll, "DeleteObject", delete_object);
    d.register_handler(dll, "DeleteDC", delete_dc);
    d.register_handler(dll, "BitBlt", bit_blt);
    d.register_handler(dll, "TransparentImage", transparent_image);
    d.register_handler(dll, "StretchBlt", stretch_blt);
    d.register_handler(dll, "PatBlt", pat_blt);
    d.register_handler(dll, "Rectangle", rectangle);
    d.register_handler(dll, "Ellipse", ellipse);
    d.register_handler(dll, "RoundRect", round_rect);
    d.register_handler(dll, "Polygon", polygon);
    d.register_handler(dll, "Polyline", polyline);
    d.register_handler(dll, "MoveToEx", move_to_ex);
    d.register_handler(dll, "LineTo", line_to);
    d.register_handler(dll, "FillRect", fill_rect);
    d.register_handler(dll, "FrameRect", fill_rect);
    d.register_handler(dll, "DrawTextW", draw_text_w);
    d.register_handler(dll, "GetTextExtentExPointW", get_text_extent_ex_point_w);
    d.register_handler(dll, "GetTextMetricsW", get_text_metrics_w);
    d.register_handler(dll, "SetBkMode", set_bk_mode);
    d.register_handler(dll, "GetBkMode", get_bk_mode);
    d.register_handler(dll, "SetBkColor", set_bk_color);
    d.register_handler(dll, "GetBkColor", get_bk_color);
    d.register_handler(dll, "SetTextColor", set_text_color);
    d.register_handler(dll, "GetTextColor", get_text_color);
    d.register_handler(dll, "SetTextAlign", set_text_align);
    d.register_handler(dll, "TextOutW", text_out_w);
    d.register_handler(dll, "ExtTextOutW", ext_text_out_w);
    d.register_handler(dll, "ExtEscape", ext_escape);
    d.register_handler(dll, "Escape", ext_escape);
    d.register_handler(dll, "GetDeviceCaps", get_device_caps);
    // ---- Display mode enumeration (SDL 1.2 needs a non-empty list) ----
    d.register_handler(dll, "EnumDisplayDevices", enum_display_devices);
    d.register_handler(dll, "EnumDisplayDevicesW", enum_display_devices);
    d.register_handler(dll, "EnumDisplaySettings", enum_display_settings);
    d.register_handler(dll, "EnumDisplaySettingsW", enum_display_settings);
    d.register_handler(dll, "EnumDisplaySettingsExW", enum_display_settings);
    // DISP_CHANGE_SUCCESSFUL — we only ever have one mode, so any
    // request for it succeeds.
    d.register_handler(dll, "ChangeDisplaySettings", change_display_settings_ex);
    d.register_handler(dll, "ChangeDisplaySettingsEx", change_display_settings_ex);
    d.register_handler(dll, "ChangeDisplaySettingsExW", change_display_settings_ex);
    d.register_handler(dll, "ChangeDisplaySettingsW", change_display_settings_ex);
    d.register_handler(dll, "SHGetFileInfo", images::shell_file_info);
    d.register_handler(dll, "SHGetSpecialFolderPath", sh_get_special_folder_path);
    d.register_handler(dll, "SHGetSpecialFolderPathW", sh_get_special_folder_path);
    d.register_handler(dll, "GetKeyboardLayoutList", get_keyboard_layout_list);
    d.register_handler(dll, "GetKeyboardLayout", keyboard_layout);
    d.register_handler(dll, "LoadKeyboardLayoutW", keyboard_layout);
    d.register_handler(dll, "ActivateKeyboardLayout", keyboard_layout);
    d.register_handler(dll, "GetKeyboardLayoutNameW", get_keyboard_layout_name_w);
    d.register_handler(dll, "GetUserDefaultUILanguage", en_us_lang_id);
    d.register_handler(dll, "GetUserDefaultLangID", en_us_lang_id);
    d.register_handler(dll, "ReleaseMutex", release_mutex);
    d.register_handler(dll, "OpenMutexW", open_mutex_w);
    // SDL 1.2's windib video driver builds its mode list from
    // `EnumDisplaySettings`; with no modes at all every fullscreen
    // `SDL_SetVideoMode` fails with "No video mode large enough".
    d.register_handler(dll, "GetSystemDefaultUILanguage", en_us_lang_id);
    d.register_handler(dll, "GetUserDefaultLCID", en_us_lang_id);
    d.register_handler(dll, "GetSystemDefaultLCID", en_us_lang_id);
    // Compatibility responses only. No pending GDI queue, and no
    // per-DC raster/stretch mode in the current snapshot format.
    d.register_handler(dll, "SetROP2", set_rop2);
    d.register_handler(dll, "SetStretchBltMode", set_stretch_blt_mode);
    d.register_constant(dll, "GdiSetBatchLimit", 1, one_returning);
    d.register_constant(dll, "GdiFlush", 1, one_returning);
    d.register_handler(dll, "SetDIBitsToDevice", set_di_bits_to_device);
    d.register_handler(dll, "StretchDIBits", stretch_di_bits);
    d.register_handler(dll, "SetDIBits", gdi_dib_transfer::set);
    d.register_handler(dll, "GetDIBits", gdi_dib_transfer::get);
    d.register_handler(dll, "GetPixel", get_pixel);
    d.register_handler(dll, "SetPixel", set_pixel);
    d.register_handler(dll, "SetSysColors", set_sys_colors);
    d.register_handler(dll, "GetSysColor", get_sys_color);
    d.register_handler(dll, "GetSysColorBrush", get_sys_color_brush);
}

fn desktop_and_menus(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- Window / desktop helpers ----
    d.register_handler(dll, "GetDesktopWindow", get_desktop_window);
    d.register_handler(dll, "GetForegroundWindow", get_foreground_window);
    d.register_handler(dll, "GetActiveWindow", get_active_window);
    d.register_handler(dll, "GetParent", get_parent);
    d.register_handler(dll, "SetParent", window_parent::set);
    d.register_handler(dll, "IsChild", is_child_window);
    d.register_handler(dll, "GetWindow", get_window);
    d.register_handler(dll, "GetDlgCtrlID", get_dlg_ctrl_id);

    // ---- Menu APIs (Pocket PC games rarely show a menu but check
    // / update menu state on most game-state transitions). All
    // calls are tracked through a tiny in-memory bookkeeping table
    // so `GetSubMenu` returns a stable handle and `CheckMenuItem`
    // remembers the bit so a follow-up `GetMenuState` agrees.
    d.register_handler(dll, "LoadMenuW", load_menu_w);
    d.register_handler(dll, "LoadMenuA", menu_api::load);
    d.register_handler(dll, "LoadMenuIndirectW", menu_api::indirect);
    d.register_handler(dll, "GetMenu", menu_api::get_menu);
    d.register_handler(dll, "SetMenu", menu_api::set_menu);
    d.register_handler(dll, "DestroyMenu", destroy_menu);
    d.register_handler(dll, "GetSubMenu", get_sub_menu);
    d.register_handler(dll, "CreateMenu", create_menu);
    d.register_handler(dll, "CreatePopupMenu", create_menu);
    d.register_handler(dll, "GetMenuItemCount", get_menu_item_count);
    d.register_handler(dll, "GetMenuItemID", get_menu_item_id);
    d.register_handler(dll, "GetMenuState", get_menu_state);
    d.register_handler(dll, "CheckMenuRadioItem", menu_api::radio);
    d.register_handler(dll, "CheckMenuItem", check_menu_item);
    d.register_handler(dll, "EnableMenuItem", enable_menu_item);
    d.register_handler(dll, "AppendMenuW", append_menu);
    d.register_handler(dll, "AppendMenuA", append_menu);
    d.register_handler(dll, "InsertMenuW", menu_api::insert);
    d.register_handler(dll, "InsertMenuA", menu_api::insert);
    d.register_handler(dll, "ModifyMenuW", modify_menu_w);
    d.register_handler(dll, "ModifyMenuA", modify_menu_w);
    d.register_handler(dll, "RemoveMenu", remove_menu_item);
    d.register_handler(dll, "DeleteMenu", remove_menu_item);
    d.register_handler(dll, "GetOpenFileNameW", file_dialog::open);
    d.register_handler(dll, "GetSaveFileNameW", file_dialog::save);
    d.register_handler(dll, "CommDlgExtendedError", file_dialog::error);
    d.register_handler(dll, "TrackPopupMenu", track_popup_menu);
    d.register_handler(dll, "TrackPopupMenuEx", track_popup_menu_ex);
    d.register_handler(dll, "SetMenuItemInfoW", menu_api::set_info);
    d.register_handler(dll, "GetMenuItemInfoW", menu_api::get_info);
    d.register_handler(dll, "DrawMenuBar", classic_gdi::draw_menu_bar);

    // ---- Random / time ----
    d.register_handler(dll, "rand", rand_handler);
    // `Random()` is the WinCE-specific export used by the EVC4
    // CRT (Lawn Bowl, Enigma, …). Behaviourally identical to `rand`.
    d.register_handler(dll, "Random", rand_handler);
    d.register_handler(dll, "srand", srand_handler);
    d.register_handler(dll, "time", time_api::time_handler);
    // Backed by the same `i64 / i64 -> (i64, i64)` divider as
    // `__rt_sdiv64` — the EVC4 CRT exports both names to mean the
    // same thing (`rt_sdiv64by64` is the explicitly-typed one
    // emitted for `int64_t / int64_t` while `rt_sdiv64` is the
    // generic export that always promotes the divisor).
    d.register_handler(dll, "__rt_sdiv64by64", rt_sdiv64by64);
    d.register_handler(dll, "__rt_udiv64by64", rt_udiv64by64);
    // Same argument order as the division helpers (r0:r1 divisor,
    // r2:r3 dividend); the remainder comes back in r0:r1. Leaving
    // these unimplemented returned 0 for every `%`, which is how
    // Sonic Unleashed ended up with a zero frame delta and stalled.
    // Same argument order (r0:r1 = divisor, r2:r3 = dividend), but the
    // result is the remainder. Games use these for wall-clock maths;
    // returning 0 froze Sonic Unleashed's frame timer.
}

fn kernel_and_threads(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- Misc kernel/IPC stubs ----
    d.register_handler(dll, "KernelIoControl", kernel_io_control);
    if std::env::var_os("POCKETHLE_NE2000_PROBE").is_some() {
        ne2000_probe::register(d);
    }
    // `SystemIdleTimerReset` tells the power manager the user is still
    // there so the backlight and suspend timers restart. There is no
    // idle timer to reset here, and the documented return is the number
    // of milliseconds until the next timeout, which nothing checks.
    //
    // It has to be a constant rather than an unimplemented stub because
    // games call it from the render loop to keep the screen alive: Toy
    // Golf issues it once per frame, 79 240 times in a 60-frame run,
    // and every one of those was a host round-trip plus a logged
    // "unimplemented call" warning.
    d.register_constant(dll, "SystemIdleTimerReset", 0, zero_returning);
    // CE associates the owning thread's default input context at creation.
    // Keep a detached window distinct from one still using that default;
    // applications save the old HIMC and restore it after their game UI.
    d.register_handler(dll, "ImmAssociateContext", imm_associate_context);
    d.register_handler(dll, "ImmCreateContext", imm_create_context);
    d.register_handler(dll, "ImmDestroyContext", imm_destroy_context);
    d.register_handler(dll, "ImmGetContext", imm_get_context);
    // The built-in input context has no IME-specific escape provider.
    d.register_constant(dll, "ImmEscapeW", 0, zero_returning);
    d.register_handler(dll, "ImmGetOpenStatus", imm_get_open_status);
    d.register_handler(dll, "ImmGetCompositionStringW", imm_get_composition_string);
    d.register_handler(dll, "ImmSetCompositionStringW", imm_set_composition_string);
    d.register_handler(dll, "ImmSetOpenStatus", imm_set_open_status);
    d.register_handler(dll, "ImmReleaseContext", imm_release_context);
    d.register_constant(dll, "ImmSetCompositionWindow", 1, one_returning);
    d.register_handler(dll, "SystemParametersInfoW", system_parameters_info_w);
    d.register_handler(dll, "SetPowerRequirement", set_power_requirement);
    d.register_handler(dll, "ReleasePowerRequirement", release_power_requirement);
    d.register_handler(dll, "GetSystemPowerStatusEx", get_system_power_status_ex);
    d.register_handler(dll, "GetSystemPowerStatusEx2", get_system_power_status_ex2);
    d.register_handler(dll, "CreateEventW", create_event_w);
    d.register_handler(dll, "CreateEventA", create_event_w);
    d.register_handler(dll, "OpenEventW", open_event_w);
    d.register_handler(dll, "OpenEventA", open_event_w);
    d.register_handler(dll, "SetEvent", set_event);
    d.register_handler(dll, "PulseEvent", set_event);
    d.register_handler(dll, "ResetEvent", reset_event);
    d.register_handler(dll, "EventModify", event_modify);
    d.register_handler(dll, "WaitForSingleObject", wait_for_single_object);
    d.register_handler(
        dll,
        "InitializeCriticalSection",
        initialize_critical_section,
    );
    d.register_handler(dll, "DeleteCriticalSection", delete_critical_section);
    d.register_handler(dll, "EnterCriticalSection", enter_critical_section);
    d.register_handler(dll, "TryEnterCriticalSection", try_enter_critical_section);
    d.register_handler(dll, "LeaveCriticalSection", leave_critical_section);
    d.register_handler(dll, "GetCurrentThreadId", get_current_thread_id);
    d.register_handler(dll, "GetExitCodeThread", get_exit_code_thread);
    d.register_handler(dll, "ExitThread", exit_thread);
    d.register_handler(dll, "GetCurrentProcessId", get_current_process_id);
    d.register_handler(dll, "GetCurrentProcess", get_current_process);
    d.register_handler(dll, "GetCallerProcess", get_current_process);
    d.register_handler(dll, "GetProcessIndexFromID", get_process_index_from_id);
    d.register_handler(dll, "GetProcessIDFromIndex", get_process_id_from_index);
    d.register_handler(dll, "MapPtrToProcess", map_ptr_to_process);
    if pocket_kernel::ce_runtime::native_api_sets_requested() {
        d.register_handler(dll, "MapCallerPtr", map_caller_ptr);
    }
    d.register_handler(dll, "CeGetCallerTrust", ce_get_caller_trust);
    d.register_handler(dll, "CeGetCurrentTrust", ce_get_caller_trust);
    // Guest threads stay in their owning emulated process, including calls
    // serviced by HLE. Reuse its real pseudo-handle and handle resolver.
    d.register_handler(dll, "GetOwnerProcess", get_current_process);
    d.register_handler(dll, "GetCurrentThread", get_current_thread);
    d.register_handler(dll, "CreateThread", create_thread);
    d.register_handler(dll, "WaitForMultipleObjects", wait_for_multiple_objects);
    d.register_handler(dll, "CeSetThreadPriority", ce_set_thread_priority);
    d.register_handler(dll, "CeGetThreadPriority", ce_get_thread_priority);
    d.register_handler(dll, "SetThreadPriority", set_thread_priority);
    d.register_handler(dll, "GetThreadPriority", get_thread_priority);
    d.register_handler(dll, "TerminateThread", terminate_thread);

    // ---- Thread-local storage ----
    d.register_handler(dll, "TlsAlloc", tls_alloc);
    d.register_handler(dll, "TlsFree", tls_free);
    d.register_handler(dll, "TlsGetValue", tls_get_value);
    d.register_handler(dll, "TlsSetValue", tls_set_value);

    // ---- Interlocked ops (single-threaded HLE: just do the op) ----
    d.register_handler(dll, "InterlockedIncrement", interlocked_increment);
    d.register_handler(dll, "InterlockedDecrement", interlocked_decrement);
    d.register_handler(dll, "InterlockedExchange", interlocked_exchange);
    d.register_handler(dll, "InterlockedExchangeAdd", interlocked_exchange_add);
    d.register_handler(dll, "InterlockedTestExchange", interlocked_compare_exchange);
    d.register_handler(dll, "GetSystemInfo", get_system_info);
    d.register_handler(
        dll,
        "IsProcessorFeaturePresent",
        is_processor_feature_present,
    );
    d.register_handler(dll, "CacheRangeFlush", system_info::cache_range_flush);
    d.register_handler(dll, "FlushInstructionCache", flush_instruction_cache);
    d.register_handler(dll, "SetKMode", set_kmode);
    d.register_handler(dll, "GetCurrentPermissions", get_current_permissions);
    d.register_handler(dll, "SetProcPermissions", set_proc_permissions);
    d.register_handler(
        dll,
        "InterlockedCompareExchange",
        interlocked_compare_exchange,
    );
}

fn time_and_timers(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- Misc time / random ----
    d.register_handler(dll, "GetSystemTime", time_api::get_system_time);
    d.register_handler(dll, "GetLocalTime", time_api::get_system_time);
    d.register_handler(
        dll,
        "GetSystemTimeAsFileTime",
        time_api::get_system_time_as_file_time,
    );
    d.register_handler(dll, "GetCurrentFT", time_api::get_system_time_as_file_time);
    d.register_handler(
        dll,
        "SystemTimeToFileTime",
        time_api::system_time_to_file_time,
    );
    d.register_handler(
        dll,
        "FileTimeToSystemTime",
        time_api::file_time_to_system_time,
    );
    d.register_handler(dll, "CeGetRandomSeed", ce_get_random_seed);
    d.register_handler(
        dll,
        "QueryPerformanceCounter",
        time_api::query_performance_counter,
    );
    d.register_handler(
        dll,
        "QueryPerformanceFrequency",
        time_api::query_performance_frequency,
    );
    // WinCE doesn't ship `winmm.dll` but exports `timeGetTime` from
    // `coredll.dll` itself. Pocket PC games that link against
    // `MMTimer.dll` expect `timeGetTime` to behave like
    // `GetTickCount`.
    d.register_handler(dll, "_clearfp", clear_fp);
    d.register_handler(dll, "_statusfp", status_fp);
    d.register_handler(dll, "_controlfp", control_fp);
    for timer_dll in [dll, "MMTimer.dll", "winmm.dll"] {
        d.register_handler(timer_dll, "timeBeginPeriod", time_begin_period);
        d.register_handler(timer_dll, "timeEndPeriod", time_end_period);
        d.register_handler(timer_dll, "timeGetDevCaps", time_get_dev_caps);
    }
    d.register_handler(dll, "timeGetTime", time_api::time_get_time);
    // WinMineCE imports `timeGetTime` from a third-party redist
    // (`MMTimer.dll`) instead. Same semantics — a millisecond clock.
    for timer_dll in ["mmtimer.dll", "winmm.dll", "coredll.dll"] {
        d.register_handler(timer_dll, "timeSetEvent", time_set_event);
        d.register_handler(timer_dll, "timeKillEvent", time_kill_event);
    }
    d.register_handler("MMTimer.dll", "timeGetTime", time_api::time_get_time);
    d.register_handler("winmm.dll", "timeGetTime", time_api::time_get_time);

    registry_api::register(d, dll);

    crt_math::register(d, dll);
}

fn locale_and_shell(d: &mut WinCeDispatcher) {
    let dll = "coredll.dll";
    // ---- lstr* string helpers ----
    d.register_handler(dll, "lstrlenW", lstrlen_w);
    d.register_handler(dll, "lstrlenA", lstrlen_a);
    d.register_handler(dll, "lstrcpyW", lstrcpy_w);
    d.register_handler(dll, "lstrcpyA", lstrcpy_a);
    d.register_handler(dll, "lstrcatW", lstrcat_w);
    d.register_handler(dll, "lstrcatA", lstrcat_a);
    d.register_handler(dll, "lstrcmpW", lstrcmp_w);
    d.register_handler(dll, "lstrcmpA", lstrcmp_a);
    nls::register_collation(d, dll);
    d.register_handler(dll, "lstrcmpiW", lstrcmpi_w);
    d.register_handler(dll, "lstrcmpiA", lstrcmpi_a);

    // ---- RECT helpers ----
    d.register_handler(dll, "SetRect", set_rect);
    d.register_handler(dll, "SetRectEmpty", set_rect_empty);
    d.register_handler(dll, "CopyRect", copy_rect);
    d.register_handler(dll, "IntersectRect", intersect_rect);
    d.register_handler(dll, "UnionRect", union_rect);
    d.register_handler(dll, "InflateRect", inflate_rect);
    d.register_handler(dll, "OffsetRect", offset_rect);
    d.register_handler(dll, "PtInRect", pt_in_rect);
    d.register_handler(dll, "IsRectEmpty", is_rect_empty);

    // ---- Locale ----
    nls::register_locale(d, dll);
    d.register_handler(dll, "ShowCursor", show_cursor);
    d.register_handler(dll, "CreateCursor", create_cursor);
    d.register_handler(dll, "DestroyCursor", destroy_cursor);

    // ---- Codepage / dynamic loader ----
    nls::register_conversion(d, dll);
    d.register_handler(dll, "GetProcAddressW", get_proc_address_w);
    d.register_handler(dll, "RegisterWindowMessageW", register_window_message_w);
    d.register_handler(dll, "VirtualQuery", virtual_query);

    // ---- Misc Pocket-PC quirks games still try to call ----
    // `SipGetInfo(SIPINFO*)` reports the soft-input-panel state. We
    // claim "no SIP visible, full-screen rect" by zero-filling the
    // SIPINFO and returning TRUE. Games (Bejeweled, Zuma) treat the
    // function as advisory and fall back to a hard-coded screen
    // size when it fails, but spelling that out here keeps the
    // trace clean.
    d.register_handler(dll, "SipGetInfo", sip_get_info);
    // ce_sip owns SipSetCurrentIM and SipStatus.
    d.register_handler(dll, "SipShowIM", sip_show_im);
    d.register_handler(dll, "SipSetInfo", crate::shell_keyboard::sip_set_info);
    d.register_handler(dll, "AllKeys", all_keys);

    // Coredll exports four ordinals every modern Pocket PC binary
    // (Zuma, Bejeweled, Asphalt, Peggle, …) imports. Pocket PC 2003
    // SDK shipped no `coredll.def` for them, but the WM5 SDK's
    // `Armv4i\coredll.lib` does — and it agrees with the public
    // MSVC mangled / undecorated names below:
    //
    //   #1576  ??_L@YAXPAXIHP6AX0@Z1@Z   `vector constructor iterator'
    //   #1578  ??_M@YAXPAXIHP6AX0@Z@Z    `vector destructor iterator'
    //   #1875  __security_gen_cookie     /GS stack-cookie generator
    //   #1876  __report_gsfailure        /GS stack-cookie failure
    //
    // The ordinal map (`data/coredll-ordinals.json`) routes the
    // imports through the same friendly name registration the
    // dispatcher uses for everything else, so once the JSON has
    // them, registering by name here is enough.
    d.register_handler(dll, "??_L@YAXPAXIHP6AX0@Z1@Z", vector_ctor_iterator);
    d.register_handler(dll, "??_M@YAXPAXIHP6AX0@Z@Z", vector_dtor_iterator);
    d.register_handler(dll, "IsBadReadPtr", is_bad_read_ptr);
    d.register_handler(dll, "IsBadWritePtr", is_bad_write_ptr);
    d.register_handler(dll, "__security_gen_cookie", security_gen_cookie);
    d.register_handler(dll, "__security_gen_cookie2", security_gen_cookie);
    d.register_handler(dll, "__report_gsfailure", report_gsfailure);
    // The HLE runtime does not dispatch guest C++ exception unwinding.
    d.register_constant(dll, "uncaught_exception", 0, zero_returning);
    d.register_constant(dll, "CacheSync", 1, one_returning);
    d.register_constant(dll, "ord:1825", 0, zero_returning);
    d.register_handler(
        dll,
        "?set_new_handler@@YAP6AXXZP6AXXZ@Z",
        cpp_set_new_handler,
    );
    d.register_handler(
        dll,
        "?_set_new_handler@@YAP6AHI@ZP6AHI@Z@Z",
        crt_set_new_handler,
    );
    d.register_handler(
        dll,
        "?_query_new_handler@@YAP6AHI@ZXZ",
        crt_query_new_handler,
    );
    d.register_handler(dll, "_set_new_handler", crt_set_new_handler);
    d.register_handler(dll, "_set_new_mode", crt_set_new_mode);
    d.register_handler(dll, "?_set_new_mode@@YAHH@Z", crt_set_new_mode);
    d.register_handler(dll, "_query_new_handler", crt_query_new_handler);

    // ---- Clipboard global-memory ownership ----
    d.register_handler(dll, "OpenClipboard", clipboard::open_clipboard);
    d.register_handler(dll, "CloseClipboard", clipboard::close_clipboard);
    d.register_handler(dll, "EmptyClipboard", clipboard::empty_clipboard);
    d.register_handler(
        dll,
        "IsClipboardFormatAvailable",
        clipboard::is_clipboard_format_available,
    );
    d.register_handler(dll, "GetClipboardData", clipboard::get_clipboard_data);
    d.register_handler(dll, "SetClipboardData", clipboard::set_clipboard_data);
    d.register_handler(
        dll,
        "GetClipboardDataAlloc",
        clipboard::get_clipboard_data_alloc,
    );
    d.register_handler(dll, "EnumClipboardFormats", clipboard::enumerate);
    d.register_handler(dll, "CountClipboardFormats", clipboard::count);
    d.register_handler(dll, "GetClipboardOwner", clipboard::owner);
    d.register_handler(dll, "RegisterClipboardFormatW", clipboard::register_format);
}
