//! Installed material PNGs and portable archives. Only generated file names, never paths from the descriptor.
use crate::graphics_pack::{self, is_pack, valid_name};
use crate::shader_archive::{entry, pack_dir, write_new, Archive, ARCHIVE_LIMIT};
use image::{ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use pocket_core::winceapi::gles::pack::{self, MaterialKey, Rule};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::{
    collections::HashMap,
    fs,
    io::{BufReader, Cursor},
    path::{Path, PathBuf},
};

const PNG_LIMIT: u64 = 24 * 1024 * 1024;
pub(crate) const CAPTURE_MANIFEST: &str = "manifest.json";
const MANIFEST_LIMIT: u64 = 2 * 1024 * 1024;
const CAPTURE_VERSION: u8 = 2;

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
    write_new(path, &png(image)?)
}

fn png(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut buffer = Cursor::new(Vec::new());
    image
        .write_to(&mut buffer, ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(buffer.into_inner())
}

pub fn replace(images: &mut Images, key: MaterialKey, path: &Path) -> Result<(), String> {
    if path.is_symlink() || !path.is_file() {
        return Err("Select a regular PNG file.".into());
    }
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > PNG_LIMIT {
        return Err(format!("PNG exceeds {} MiB.", PNG_LIMIT / (1024 * 1024)));
    }
    decode(images, key, BufReader::new(file))
}

fn decode(
    images: &mut Images,
    key: MaterialKey,
    input: impl std::io::BufRead + std::io::Seek,
) -> Result<(), String> {
    let image = read_png(input, |w, h| check_budget(images, key, w, h))?;
    images.insert(key, image);
    Ok(())
}

fn read_png(
    input: impl std::io::BufRead + std::io::Seek,
    check: impl FnOnce(u32, u32) -> Result<(), String>,
) -> Result<RgbaImage, String> {
    let mut reader = ImageReader::with_format(input, ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(pack::MAX_IMAGE_SIDE);
    limits.max_image_height = Some(pack::MAX_IMAGE_SIDE);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    check(w, h)?;
    let image = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    Ok(image.into_rgba8())
}

pub fn check_budget(images: &Images, key: MaterialKey, w: u32, h: u32) -> Result<(), String> {
    let mut total = pack::image_bytes(key.texture, w, h)?;
    for (other, image) in images.iter().filter(|(k, _)| **k != key) {
        total += pack::image_bytes(other.texture, image.width(), image.height())?;
    }
    if total > pack::IMAGE_BUDGET {
        return Err(format!(
            "Pack exceeds {} MiB with mipmaps.",
            pack::IMAGE_BUDGET / (1024 * 1024)
        ));
    }
    Ok(())
}

pub fn read(file: &Path, rules: &[Rule]) -> Result<Images, String> {
    let images = load(file, rules, Err)?;
    check_images(rules, &images)?;
    Ok(images)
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

// A texture-only rule has no color fallback. Enforce this for authoring and
// sharing, while keeping the per-image fallback when launching a game.
fn check_images(rules: &[Rule], images: &Images) -> Result<(), String> {
    if rules
        .iter()
        .any(|r| r.material.texture_only && !images.contains_key(&r.material))
    {
        return Err(
            "Texture-only packs require a PNG per texture. Import the exported ZIP including its textures."
                .into(),
        );
    }
    Ok(())
}

pub fn validate_standalone(bytes: &[u8]) -> Result<(), String> {
    check_images(pack::parse(bytes)?.rules(), &Images::new())
}

/// GLES 2.0 edits exist only in the draft. The portable rule always points
/// to the finished pixels, so importing a copy cannot repeat a color edit.
pub fn portable(mut rule: Rule) -> Rule {
    if rule.material.texture_only {
        rule.color = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        rule.adjustments = None;
        rule.highlights = None;
        rule.highlight_tuning = None;
    }
    rule
}

pub fn create(file: &Path, bytes: &[u8], rules: &[Rule], images: &Images) -> Result<(), String> {
    check_images(rules, images)?;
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
                let path = dir.join(filename(i, r));
                if portable(*r) != *r {
                    // One working image at a time. Never modify the draft on failure.
                    let mut baked = image.clone();
                    r.bake_rgb(baked.as_mut());
                    save(&path, &baked)?;
                } else {
                    save(&path, image)?;
                }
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

pub(crate) fn enter(root: &Path, game: &pocket_library::GameEntry) -> pack::Scope {
    let goforce = graphics_pack::goforce_5500(root, game);
    let Some(mut pack) = graphics_pack::selected(root, game) else {
        return pack::enter(None, goforce);
    };
    if goforce && !pack.rules()[0].material.texture_only {
        log::warn!("Ignoring material pack on GoForce 5500");
        return pack::enter(None, true);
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
    pack::enter(Some(pack), goforce)
}

pub(crate) fn import_images(
    dir: &Path,
    dest: &Path,
    bytes: &[u8],
    rules: &[Rule],
    zip: &mut Archive,
    other_entries: usize,
) -> anyhow::Result<()> {
    let mut images = Images::new();
    let mut remaining = ARCHIVE_LIMIT;
    for (i, r) in rules.iter().enumerate() {
        let member = format!("textures/{}", filename(i, r));
        if zip.index_for_name(&member).is_none() {
            continue;
        }
        let data = entry(zip, &member, remaining.min(PNG_LIMIT))?;
        remaining -= data.len() as u64;
        decode(&mut images, r.material, Cursor::new(data)).map_err(anyhow::Error::msg)?;
    }
    anyhow::ensure!(
        images.len() + 1 + other_entries == zip.len(),
        "Unexpected files in graphics pack"
    );
    fs::create_dir_all(&dir)?;
    create(dest, bytes, rules, &images).map_err(anyhow::Error::msg)
}

pub fn export_zip(root: &Path, name: &str, path: &Path) -> anyhow::Result<()> {
    export_with(root, name, name, path, |_, _| Ok(()))
}

pub(crate) fn export_with(
    root: &Path,
    name: &str,
    member: &str,
    path: &Path,
    extra: impl FnOnce(&mut zip::ZipWriter<fs::File>, &str) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        valid_name(name) && is_pack(name),
        "Invalid graphics pack name"
    );
    let file = pack_dir(root)?.join(name);
    anyhow::ensure!(
        file.is_file() && !file.is_symlink(),
        "Unavailable graphics pack"
    );
    let mut bytes = Vec::new();
    fs::File::open(&file)?
        .take(pack::LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    let pack = pack::parse(&bytes).map_err(anyhow::Error::msg)?;
    let images = read(&file, pack.rules()).map_err(anyhow::Error::msg)?;
    write_archive(path, |zip| {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        extra(zip, &pack.game)?;
        zip.start_file(member, options)?;
        zip.write_all(&bytes)?;
        for (i, r) in pack.rules().iter().enumerate() {
            if let Some(image) = images.get(&r.material) {
                zip.start_file(format!("textures/{}", filename(i, r)), options)?;
                zip.write_all(&png(image).map_err(anyhow::Error::msg)?)?;
            }
        }
        Ok(())
    })
}

fn capture_name(key: pack::TextureKey) -> String {
    format!(
        "textures/{:08X}-{}x{}-{:X}.png",
        key.crc32, key.width, key.height, key.format
    )
}

fn fingerprint(image: &RgbaImage) -> String {
    Sha256::digest(image.as_raw())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CaptureManifest {
    version: u8,
    game: String,
    textures: Vec<CaptureFile>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CaptureFile {
    file: String,
    materials: Vec<MaterialKey>,
    #[serde(default)]
    rgba_sha256: String,
}

fn open_capture(path: &Path, game: &str) -> anyhow::Result<(Archive, CaptureManifest)> {
    let mut zip = crate::shader_archive::open_archive(path)?;
    let manifest: CaptureManifest =
        serde_json::from_slice(&entry(&mut zip, CAPTURE_MANIFEST, MANIFEST_LIMIT)?)?;
    anyhow::ensure!(manifest.game == game, "Capture belongs to another game.");
    anyhow::ensure!(
        manifest.version == CAPTURE_VERSION && !manifest.textures.is_empty(),
        "Export a fresh capture with image fingerprints."
    );
    let mut seen = std::collections::HashSet::new();
    let mut count = 0;
    for item in &manifest.textures {
        let first = item
            .materials
            .first()
            .ok_or_else(|| anyhow::anyhow!("Missing material"))?;
        count += item.materials.len();
        anyhow::ensure!(
            count <= pack::MAX_CAPTURE_MATERIALS
                && seen.insert(&item.file)
                && item.file == capture_name(first.texture)
                && zip.index_for_name(&item.file).is_some()
                && item.materials.iter().all(|k| k.texture == first.texture
                    && k.unit < 4
                    && (!k.texture_only || *k == MaterialKey::programmable(k.texture)))
                && item.rgba_sha256.len() == 64
                && item.rgba_sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "Missing or inconsistent texture {}",
            item.file
        );
    }
    let dir = usize::from(zip.index_for_name("textures/").is_some());
    anyhow::ensure!(
        zip.len() == seen.len() + 1 + dir,
        "Unexpected files in texture ZIP."
    );
    Ok((zip, manifest))
}

/// Keep manifest order. A draw can match several texture units and the first rule wins.
pub fn import_capture(path: &Path, game: &str) -> anyhow::Result<(Vec<MaterialKey>, Images)> {
    let (mut zip, manifest) = open_capture(path, game)?;
    let mut keys: Vec<MaterialKey> = Vec::new();
    let mut images = Images::new();
    let mut remaining = ARCHIVE_LIMIT;
    for item in manifest.textures {
        let key = item.materials[0].texture;
        let data = entry(&mut zip, &item.file, remaining.min(PNG_LIMIT))?;
        remaining -= data.len() as u64;
        let image = read_png(Cursor::new(data), |w, h| {
            pack::image_bytes(key, w, h).map(|_| ())
        })
        .map_err(|e| anyhow::anyhow!("{}: {e}", item.file))?;
        if image.dimensions() == (key.width, key.height)
            && item.rgba_sha256.eq_ignore_ascii_case(&fingerprint(&image))
        {
            continue;
        }
        anyhow::ensure!(
            keys.len() + item.materials.len() <= pack::MAX_RULES,
            "Edited textures exceed {} material rules. Restore some original PNGs.",
            pack::MAX_RULES
        );
        for material in item.materials {
            anyhow::ensure!(
                !images.contains_key(&material)
                    && keys
                        .first()
                        .is_none_or(|k| k.texture_only == material.texture_only),
                "Duplicate signature or mixed rule types."
            );
            check_budget(&images, material, image.width(), image.height())
                .map_err(|e| anyhow::anyhow!("{}: {e}", item.file))?;
            keys.push(material);
            images.insert(material, image.clone());
        }
    }
    anyhow::ensure!(!keys.is_empty(), "No modified textures found.");
    Ok((keys, images))
}

/// A working set, not an installed graphics pack. One PNG per source, even
/// when different draw signatures bind the same original.
pub fn export_capture(path: &Path, game: &str, data: &pack::Captured) -> anyhow::Result<()> {
    anyhow::ensure!(!data.originals.is_empty(), "No captured textures");
    write_archive(path, |zip| {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let mut entries = Vec::new();
        let mut keys: Vec<_> = data.originals.keys().copied().collect();
        keys.sort_by_key(|t| (t.crc32, t.width, t.height, t.format));
        for key in keys {
            let name = capture_name(key);
            let image = key
                .decode_upload(&data.originals[&key])
                .and_then(|pixels| RgbaImage::from_raw(key.width, key.height, pixels))
                .ok_or_else(|| anyhow::anyhow!("Cannot decode {name}"))?;
            zip.start_file(&name, options)?;
            zip.write_all(&png(&image).map_err(anyhow::Error::msg)?)?;
            entries.push(CaptureFile {
                file: name,
                materials: data
                    .materials
                    .iter()
                    .filter(|m| m.texture == key)
                    .copied()
                    .collect(),
                rgba_sha256: fingerprint(&image),
            });
        }
        // A full capture of Combine stages fits only with compact JSON.
        let manifest = serde_json::to_vec(&CaptureManifest {
            version: CAPTURE_VERSION,
            game: game.to_owned(),
            textures: entries,
        })?;
        anyhow::ensure!(
            manifest.len() as u64 <= MANIFEST_LIMIT,
            "Capture manifest too large"
        );
        zip.start_file(CAPTURE_MANIFEST, options)?;
        zip.write_all(&manifest)?;
        Ok(())
    })
}

fn write_archive(
    path: &Path,
    write: impl FnOnce(&mut zip::ZipWriter<fs::File>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let output = fs::File::create_new(path)?;
    let result = (|| -> anyhow::Result<()> {
        let mut zip = zip::ZipWriter::new(output);
        write(&mut zip)?;
        let mut file = zip.finish()?;
        file.flush()?;
        // Compressed guest textures may expand substantially when saved as PNG.
        crate::shader_archive::check_archive_size(&file)
    })();
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    const DUO: &[u8] = include_bytes!("../../../examples/shaders/ChicaneDuo.phgfx");

    #[test]
    fn full_capture_with_combine_stages_reopens_in_the_inspector() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("full.zip");
        let mut batch = pack::Captured::default();
        let mut material = pack::parse(DUO).unwrap().rules()[0].material;
        material.env = serde_json::from_value(serde_json::json!({"Combine": {
            "rgb": 8448, "alpha": 8448,
            "rgb_sources": [5890, 34168, 34166], "alpha_sources": [5890, 34168, 34166],
            "rgb_operands": [768, 768, 770], "alpha_operands": [770, 770, 770],
            "rgb_scale": 1, "alpha_scale": 1
        }}))
        .unwrap();
        for n in 0..pack::MAX_CAPTURE_MATERIALS {
            let rgba = (n as u32).to_le_bytes();
            material.texture = pack::TextureKey::from_bytes(1, 1, 0x1908, &rgba);
            batch.materials.push(material);
            batch.originals.insert(material.texture, rgba.into());
        }
        export_capture(&path, "demo", &batch).unwrap();
        let (_, manifest) = open_capture(&path, "demo").unwrap();
        assert_eq!(manifest.textures.len(), pack::MAX_CAPTURE_MATERIALS);
        assert!(crate::shader_archive::import_zip(home.path(), &path)
            .unwrap_err()
            .to_string()
            .contains("Material Inspector"));
    }

    #[test]
    fn one_changed_png_restores_every_matching_signature() {
        let home = tempfile::tempdir().unwrap();
        let mut batch = pack::Captured::default();
        let mut first = pack::parse(DUO).unwrap().rules()[0].material;
        for value in [1u8, 2] {
            let rgba = [value; 4];
            first.texture = pack::TextureKey::from_bytes(1, 1, 0x1908, &rgba);
            batch.materials.push(first);
            batch.originals.insert(first.texture, rgba.into());
        }
        let second = MaterialKey {
            blend: !first.blend,
            ..first
        };
        batch.materials.push(second);
        let source = home.path().join("source.zip");
        export_capture(&source, "demo", &batch).unwrap();
        let (mut original, mut manifest) = open_capture(&source, "demo").unwrap();
        let path = home.path().join("edited.zip");
        let replacement = RgbaImage::new(1, 1);
        write_archive(&path, |zip| {
            let options = zip::write::SimpleFileOptions::default();
            for item in &mut manifest.textures {
                zip.start_file(&item.file, options)?;
                if item.materials.contains(&first) {
                    zip.write_all(&png(&replacement).unwrap())?;
                } else {
                    item.rgba_sha256.make_ascii_uppercase();
                    zip.write_all(&entry(&mut original, &item.file, 4096)?)?;
                }
            }
            zip.start_file(CAPTURE_MANIFEST, options)?;
            serde_json::to_writer(zip, &manifest)?;
            Ok(())
        })
        .unwrap();
        let (keys, images) = import_capture(&path, "demo").unwrap();
        assert_eq!(keys, [first, second]);
        assert_eq!(images[&first], replacement);
        assert_eq!(images[&second], replacement);
    }

    #[test]
    fn oversized_export_removes_the_partial_zip() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("large.zip");
        let error = write_archive(&path, |_| {
            // Extend a sparse test file instead of encoding 128 MiB of PNGs.
            fs::OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_len(ARCHIVE_LIMIT + 1)?;
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("128 MiB"));
        assert!(!path.exists());
    }

    #[test]
    fn edited_capture_counts_only_changed_images_and_never_truncates() {
        let home = tempfile::tempdir().unwrap();
        let original = home.path().join("original.zip");
        let mut batch = pack::Captured::default();
        for n in 0..=pack::MAX_RULES {
            let rgba = [n as u8, (n >> 8) as u8, 3, 255];
            let key = pack::TextureKey::from_bytes(1, 1, 0x1908, &rgba);
            batch.materials.push(MaterialKey::programmable(key));
            batch.originals.insert(key, rgba.into());
        }
        export_capture(&original, "demo", &batch).unwrap();
        assert!(import_capture(&original, "other").is_err());
        assert!(import_capture(&original, "demo")
            .unwrap_err()
            .to_string()
            .contains("No modified"));
        let mut source = Archive::new(fs::File::open(original).unwrap()).unwrap();
        let manifest = entry(&mut source, CAPTURE_MANIFEST, 1024 * 1024).unwrap();
        let replacement = png(&RgbaImage::new(2, 2)).unwrap();
        for count in [1, pack::MAX_RULES, pack::MAX_RULES + 1] {
            let path = home.path().join(format!("{count}.zip"));
            write_archive(&path, |zip| {
                let options = zip::write::SimpleFileOptions::default();
                zip.start_file(CAPTURE_MANIFEST, options)?;
                zip.write_all(&manifest)?;
                for (i, key) in batch.materials.iter().enumerate() {
                    let name = capture_name(key.texture);
                    zip.start_file(&name, options)?;
                    if i < count {
                        zip.write_all(&replacement)?;
                    } else {
                        zip.write_all(&entry(&mut source, &name, 4096)?)?;
                    }
                }
                Ok(())
            })
            .unwrap();
            let result = import_capture(&path, "demo");
            if count > pack::MAX_RULES {
                assert!(result.unwrap_err().to_string().contains("material rules"));
            } else {
                let (keys, images) = result.unwrap();
                assert_eq!((keys.len(), images.len()), (count, count));
                for key in &batch.materials[..count] {
                    assert_eq!(images[key].dimensions(), (2, 2));
                }
            }
        }
    }

    #[test]
    fn work_archive_preserves_pixels_identity_and_existing_files() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("textures.zip");
        let bytes = [1u8, 2, 3, 4];
        let key = pack::TextureKey::from_bytes(1, 1, 0x1908, &bytes);
        let mut batch = pack::Captured::default();
        batch.originals.insert(key, bytes.into());
        batch.materials.push(MaterialKey::programmable(key));
        export_capture(&path, "demo", &batch).unwrap();
        assert!(export_capture(&path, "demo", &batch).is_err());
        let mut zip = Archive::new(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(zip.len(), 2);
        let manifest: serde_json::Value =
            serde_json::from_slice(&entry(&mut zip, CAPTURE_MANIFEST, 4096).unwrap()).unwrap();
        let item = &manifest["textures"][0];
        assert_eq!(
            item["materials"][0],
            serde_json::to_value(batch.materials[0]).unwrap()
        );
        let file = item["file"].as_str().unwrap();
        let pixels = image::load_from_memory(&entry(&mut zip, file, 4096).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(pixels.as_raw(), &bytes);
        drop(zip);
        fs::remove_file(&path).unwrap();
        batch.originals.insert(key, vec![0].into());
        assert!(export_capture(&path, "demo", &batch).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn programmable_packs_need_every_png_except_at_launch() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let mut rules = pack::parse(DUO).unwrap().rules().to_vec();
        for r in &mut rules {
            r.material = MaterialKey::programmable(r.material.texture);
            r.color = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
            r.mask = None;
        }
        let bytes =
            serde_json::to_vec(&serde_json::json!({"version":2,"game":"Test","materials":rules}))
                .unwrap();
        let name = "Test.phgfx";
        let dir = root.join("shaders");
        let file = dir.join(name);
        let zip = root.join("test.zip");
        assert!(validate_standalone(DUO).is_ok());
        assert!(validate_standalone(&bytes).unwrap_err().contains("ZIP"));
        let mut out = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(&bytes).unwrap();
        drop(out.finish().unwrap());
        assert!(crate::shader_archive::import_zip(root, &zip)
            .unwrap_err()
            .to_string()
            .contains("PNG"));
        assert!(!file.exists());
        fs::remove_file(&zip).unwrap();
        let mut images = Images::new();
        for r in &rules {
            assert!(create(&file, &bytes, &rules, &images).is_err());
            let k = r.material.texture;
            images.insert(r.material, RgbaImage::new(k.width, k.height));
        }
        create(&file, &bytes, &rules, &images).unwrap();
        fs::remove_file(directory(&file).join(filename(1, &rules[1]))).unwrap();
        assert!(export_zip(root, name, &zip).is_err());
        assert!(!zip.exists());
        assert_eq!(load(&file, &rules, |_| Ok(())).unwrap().len(), 1);
    }

    #[test]
    fn invalid_members_never_create_installed_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("bad.zip");
        for (member, data) in [
            ("../out", &b"x"[..]),
            ("second.phgfx", DUO),
            ("textures/00-B1EEB896.png", b"bad"),
            ("textures/99-FFFFFFFF.png", b"bad"),
        ] {
            let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            for (name, bytes) in [("Test.phgfx", DUO), (member, data)] {
                writer
                    .start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
            assert!(crate::shader_archive::import_zip(root.path(), &path).is_err());
            assert!(!root.path().join("shaders").exists());
            assert!(!root.path().join("out").exists());
        }
    }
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
        let bytes = pack::image_bytes(max, 2048, 2048).unwrap();
        assert!(bytes * 6 <= pack::IMAGE_BUDGET);
        assert!(bytes * 7 > pack::IMAGE_BUDGET);
    }
}
