//! Shared shader library rules for desktop and Android.
use pocket_core::winceapi::gles::pack;
use std::{io::Read, path::Path};

pub fn is_pack(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("phgfx"))
}

pub fn target(bytes: &[u8]) -> Result<String, String> {
    pack::parse(bytes).map(|p| p.game)
}

/// Validate an installed graphics pack against the selected game.
pub fn load(root: &Path, name: &str, id: &str) -> anyhow::Result<pack::Pack> {
    let dir = root.join("shaders");
    anyhow::ensure!(
        valid_name(name) && is_pack(name) && !dir.is_symlink(),
        "Invalid graphics pack path"
    );
    let file = dir.join(name);
    anyhow::ensure!(
        !file.is_symlink() && file.is_file(),
        "Graphics pack unavailable"
    );
    let mut bytes = Vec::new();
    std::fs::File::open(file)?
        .take(pack::LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    let pack = pack::parse(&bytes).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(pack.game == id, "Graphics pack targets another game");
    Ok(pack)
}

pub fn goforce_5500(root: &Path, game: &pocket_library::GameEntry) -> bool {
    game.effective_pocketpc_profile(root)
        .driver(game.settings.gpu_compatibility_profile)
        .is_some_and(|driver| driver.nvidia_combiners())
        && !pocket_library::is_gizmondo_game(game, root)
}

pub fn enter(root: &Path, game: &pocket_library::GameEntry) -> pack::Scope {
    crate::texture_pack::enter(root, game)
}

pub(crate) fn selected(root: &Path, game: &pocket_library::GameEntry) -> Option<pack::Pack> {
    let name = &game.settings.graphics_pack;
    if is_pack(name) && game.effective_pocketpc_profile(root).has_3d() {
        load(root, name, &game.id)
            .map_err(|e| log::warn!("Ignoring {name}: {e}"))
            .ok()
    } else {
        None
    }
}

pub fn valid_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    (ext.eq_ignore_ascii_case("glsl") || ext.eq_ignore_ascii_case("glslp") || is_pack(name))
        && (1..=64).contains(&stem.len())
        && !stem.starts_with(' ')
        && stem
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'_' | b'-'))
}
