//! WinCE menu handles and popup dispatch wrappers.

use super::*;

// ---------- Time helpers -------------------------------------------

// ---------- Menu APIs ----------------------------------------------

/// `HMENU LoadMenuW(HINSTANCE, LPCWSTR lpMenuName)` — return a fresh
/// menu handle. We don't actually parse the menu resource (the games
/// just probe items via `GetSubMenu`/`CheckMenuItem`), but we do
/// register the handle in `KernelState::menus` so later state queries
/// work.
pub(super) fn load_menu_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::load(ctx)
}

pub(super) fn create_menu(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::create(ctx)
}

pub(super) fn destroy_menu(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::destroy(ctx)
}

/// `HMENU GetSubMenu(HMENU, int nPos)` — return a stable child
/// handle. Cached so successive calls with the same `(menu, pos)`
/// give the same value.
pub(super) fn get_sub_menu(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::submenu(ctx)
}

pub(super) fn get_menu_item_count(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::count(ctx)
}

pub(super) fn get_menu_item_id(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::id(ctx)
}

/// `BOOL CheckMenuItem(HMENU, UINT uIDCheckItem, UINT uCheck)` —
/// returns the previous flags value, or `0xFFFFFFFF` if `uIDCheckItem`
/// is unknown. We implement the toggle by remembering the latest
/// MF_CHECKED bit per (menu, id).
pub(super) fn check_menu_item(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::check(ctx)
}

pub(super) fn enable_menu_item(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::enable(ctx)
}

pub(super) fn get_menu_state(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::state(ctx)
}

pub(super) fn append_menu(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::append(ctx)
}

pub(super) fn remove_menu_item(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::remove(ctx)
}

pub(super) fn track_popup_menu(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    track_popup_menu_impl(ctx, false)
}

pub(super) fn track_popup_menu_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    track_popup_menu_impl(ctx, true)
}

fn track_popup_menu_impl(ctx: &mut CallCtx<'_>, ex: bool) -> Result<DispatchOutcome, KernelError> {
    popup_menu::track(ctx, ex)
}

pub(super) fn modify_menu_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    menu_api::modify(ctx)
}
