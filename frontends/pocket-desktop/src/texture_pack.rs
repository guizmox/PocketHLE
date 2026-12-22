//! Desktop-local PNGs. Only generated file names, never paths from the descriptor.
use crate::shader_library::write_new;
use image::{ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use pocket_core::winceapi::gles::pack::{self, MaterialKey, Rule};
use std::{
    collections::HashMap,
    fs,
    io::{BufReader, Cursor},
    path::{Path, PathBuf},
};

pub type Images = HashMap<MaterialKey, RgbaImage>;

pub fn directory(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".textures");
    name.into()
}

fn filename(i: usize, rule: &Rule) -> String {
    format!("{i:02}-{:08X}.png", rule.material.texture.crc32)
}

pub fn save(path: &Path, image: &RgbaImage) -> Result<(), String> {
    let mut buffer = Cursor::new(Vec::new());
    image
        .write_to(&mut buffer, ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    write_new(path, &buffer.into_inner())
}

pub fn replace(images: &mut Images, key: MaterialKey, path: &Path) -> Result<(), String> {
    if path.is_symlink() || !path.is_file() {
        return Err("Select a regular PNG file.".into());
    }
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > 24 * 1024 * 1024 {
        return Err("PNG exceeds 24 MiB.".into());
    }
    let mut reader = ImageReader::with_format(BufReader::new(file), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    let mut total = pack::image_bytes(key.texture, w, h)?;
    for (other, image) in images.iter().filter(|(k, _)| **k != key) {
        total += pack::image_bytes(other.texture, image.width(), image.height())?;
    }
    if total > pack::IMAGE_BUDGET {
        return Err("Pack exceeds 64 MiB with mipmaps.".into());
    }
    let image = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    images.insert(key, image.into_rgba8());
    Ok(())
}

pub fn read(file: &Path, rules: &[Rule]) -> Result<Images, String> {
    load(file, rules, |e| Err(e))
}

// Keep copies strict so saving a variant cannot silently lose an invalid image.
// At launch a bad PNG should only affect the corresponding material.
fn load(
    file: &Path,
    rules: &[Rule],
    invalid: impl Fn(String) -> Result<(), String>,
) -> Result<Images, String> {
    let dir = directory(file);
    let mut images = Images::new();
    if dir.is_symlink() {
        return Err("Invalid texture directory.".into());
    }
    if dir.is_dir() {
        for (i, r) in rules.iter().enumerate() {
            let path = dir.join(filename(i, r));
            if path.exists() {
                if let Err(e) = replace(&mut images, r.material, &path) {
                    invalid(format!("{}: {e}", path.display()))?;
                }
            }
        }
    }
    Ok(images)
}

pub fn create(file: &Path, bytes: &[u8], rules: &[Rule], images: &Images) -> Result<(), String> {
    let dir = directory(file);
    if file.exists() || dir.exists() || dir.is_symlink() {
        return Err("Pack already exists. Choose a new name.".into());
    }
    if images.is_empty() {
        return write_new(file, bytes);
    }
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let result = rules
        .iter()
        .enumerate()
        .try_for_each(|(i, r)| {
            if let Some(image) = images.get(&r.material) {
                save(&dir.join(filename(i, r)), image)?;
            }
            Ok(())
        })
        .and_then(|_| write_new(file, bytes));
    if result.is_err() {
        remove(file, rules);
    }
    result
}

pub fn remove(file: &Path, rules: &[Rule]) {
    let dir = directory(file);
    if dir.is_symlink() || !dir.is_dir() {
        return;
    }
    for (i, r) in rules.iter().enumerate() {
        let path = dir.join(filename(i, r));
        if path.is_file() && !path.is_symlink() {
            if let Err(e) = fs::remove_file(path) {
                log::warn!("Texture cleanup: {e}");
            }
        }
    }
    if let Err(e) = fs::remove_dir(dir) {
        log::warn!("Texture directory retained: {e}");
    }
}

pub fn enter(root: &Path, game: &pocket_library::GameEntry) -> pack::Scope {
    let Some(mut pack) = pocket_session::graphics_pack::selected(root, game) else {
        return pack::enter(None);
    };
    let file = root.join("shaders").join(&game.settings.graphics_pack);
    match load(&file, pack.rules(), |e| {
        log::warn!("Using original texture: {e}");
        Ok(())
    }) {
        Ok(mut images) => {
            for i in 0..pack.rules().len() {
                if let Some(image) = images.remove(&pack.rules()[i].material) {
                    if let Err(e) =
                        pack.replace_texture(i, image.width(), image.height(), image.into_raw())
                    {
                        log::warn!("Using original texture: {e}");
                    }
                }
            }
        }
        Err(e) => log::warn!("Using original textures: {e}"),
    }
    pack::enter(Some(pack))
}

#[cfg(test)]
mod tests {
    use super::*;
    const DUO: &[u8] = include_bytes!("../../../examples/shaders/ChicaneDuo.phgfx");

    #[test]
    fn png_roundtrip_preserves_alpha_and_only_owns_its_copies() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Test.phgfx");
        let src = dir.path().join("source.png");
        let pack = pack::parse(DUO).unwrap();
        let rules = pack.rules();
        let key = rules[0].material;
        let mut pixels = RgbaImage::from_pixel(512, 512, image::Rgba([15, 17, 19, 77]));
        pixels.put_pixel(0, 0, image::Rgba([4, 8, 2, 0]));
        save(&src, &pixels).unwrap();
        assert!(save(&src, &pixels).is_err());
        let mut draft = Images::new();
        replace(&mut draft, key, &src).unwrap();
        let invalid = dir.path().join("invalid.png");
        save(&invalid, &RgbaImage::new(768, 768)).unwrap();
        assert!(replace(&mut draft, key, &invalid).is_err());
        assert_eq!(draft[&key], pixels);
        create(&file, DUO, rules, &draft).unwrap();
        assert!(create(&file, DUO, rules, &draft).is_err());
        assert_eq!(read(&file, rules).unwrap(), draft);
        let other = directory(&file).join(filename(1, &rules[1]));
        fs::write(&other, b"broken").unwrap();
        assert!(read(&file, rules).is_err());
        assert_eq!(load(&file, rules, |_| Ok(())).unwrap(), draft);
        remove(&file, rules);
        assert!(src.is_file() && !directory(&file).exists());
    }

    #[test]
    fn dimensions_and_mip_budget_include_rectangular_tails() {
        let pack = pack::parse(DUO).unwrap();
        let key = pack.rules()[1].material.texture;
        assert_eq!(pack::image_bytes(key, 1024, 512).unwrap(), 2796204);
        for size in [(0, 0), (512, 512), (768, 384), (2048, 1024), (4096, 2048)] {
            assert!(pack::image_bytes(key, size.0, size.1).is_err());
        }
        let max = pack::TextureKey {
            width: 512,
            height: 512,
            ..key
        };
        assert!(pack::image_bytes(max, 2048, 2048).unwrap() * 4 > pack::IMAGE_BUDGET);
    }
}
