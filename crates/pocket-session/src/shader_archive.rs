//! Portable graphics packs and self-contained copies of installed presets.
use crate::{
    graphics_pack::{is_pack, valid_name},
    texture_pack,
};
use pocket_core::winceapi::gles::pack;
use pocket_library::shader_preset::{
    copy_name, Preset, Values, MAX_DESCRIPTOR, MAX_PASSES, MAX_SOURCE,
};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub fn write_new(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut output = std::fs::File::create_new(destination).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            "Shader already exists. Rename the file to keep both.".to_owned()
        } else {
            e.to_string()
        }
    })?;
    if let Err(e) = output.write_all(bytes) {
        drop(output);
        let _ = std::fs::remove_file(destination);
        return Err(e.to_string());
    }
    Ok(())
}

pub(crate) const ARCHIVE_LIMIT: u64 = 128 * 1024 * 1024;
pub(crate) type Archive = zip::ZipArchive<fs::File>;

pub(crate) fn entry(zip: &mut Archive, name: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
    let file = zip.by_name(name)?;
    anyhow::ensure!(
        file.is_file() && !file.is_symlink() && !file.encrypted() && file.size() <= limit,
        "Invalid or oversized entry {name}"
    );
    let size = file.size();
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 == size, "Invalid size for {name}");
    Ok(bytes)
}

pub(crate) fn pack_dir(root: &Path) -> anyhow::Result<PathBuf> {
    let dir = root.join("shaders");
    anyhow::ensure!(!dir.is_symlink(), "Invalid shader directory");
    Ok(dir)
}

pub(crate) fn check_archive_size(file: &fs::File) -> anyhow::Result<()> {
    anyhow::ensure!(
        file.metadata()?.len() <= ARCHIVE_LIMIT,
        "ZIP exceeds {} MiB. Reduce the pack or record a shorter capture.",
        ARCHIVE_LIMIT / (1024 * 1024)
    );
    Ok(())
}

// Read only known members by name. No archive path is used as an extraction path.
pub(crate) fn open_archive(path: &Path) -> anyhow::Result<Archive> {
    let file = fs::File::open(path)?;
    check_archive_size(&file)?;
    let mut zip = Archive::new(file)?;
    // A working ZIP can contain more images than a playable pack, plus its manifest and folder.
    anyhow::ensure!(
        (1..=pack::MAX_CAPTURE_MATERIALS + 2).contains(&zip.len()) && !zip.has_duplicate_names(),
        "Invalid pack contents"
    );
    zip.validate_header_consistency()?;
    anyhow::ensure!(!zip.has_overlapping_entries()?, "Overlapping ZIP entries");
    Ok(zip)
}

pub fn import_zip(root: &Path, path: &Path) -> anyhow::Result<String> {
    let mut zip = open_archive(path)?;
    anyhow::ensure!(
        zip.index_for_name(texture_pack::CAPTURE_MANIFEST).is_none(),
        "For a texture capture, use Material Inspector → Import edited ZIP on Desktop."
    );
    anyhow::ensure!(
        zip.len() <= pack::MAX_RULES + MAX_PASSES + 3,
        "Invalid pack contents"
    );
    if zip.index_for_name(MANIFEST).is_some() {
        return import_complete(root, &mut zip);
    }
    let name = zip
        .file_names_raw()
        .filter_map(|s| std::str::from_utf8(s).ok())
        .find(|s| valid_name(s) && (zip.len() == 1 || !s.to_ascii_lowercase().ends_with(".glsl")))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Select a PocketHLE-Reborn shader or graphics pack ZIP. Extract other archives first."
            )
        })?
        .to_owned();
    let dir = pack_dir(root)?;
    let dest = dir.join(&name);
    anyhow::ensure!(
        !dest.exists() && !texture_pack::directory(&dest).exists(),
        "A file with this name is already installed."
    );
    if is_pack(&name) {
        let bytes = entry(&mut zip, &name, pack::LIMIT as u64)?;
        let materials = pack::parse(&bytes).map_err(anyhow::Error::msg)?;
        texture_pack::import_images(&dir, &dest, &bytes, materials.rules(), &mut zip, 0)?;
    } else if !preset_name(&name) {
        let bytes = entry(&mut zip, &name, MAX_DESCRIPTOR as u64)?;
        validate_effect(&bytes).map_err(anyhow::Error::msg)?;
        fs::create_dir_all(&dir)?;
        write_new(&dest, &bytes).map_err(anyhow::Error::msg)?;
    } else {
        let (preset, sources) = read_zip_preset(&mut zip, &name)?;
        anyhow::ensure!(zip.len() == sources.len() + 1, "Unexpected preset entries");
        install_preset(root, &name, &preset, &sources).map_err(anyhow::Error::msg)?;
    }
    Ok(name)
}

fn read_zip_preset(zip: &mut Archive, name: &str) -> anyhow::Result<(Preset, Vec<Vec<u8>>)> {
    let bytes = entry(zip, name, MAX_DESCRIPTOR as u64)?;
    let preset = Preset::parse(&bytes).map_err(anyhow::Error::msg)?;
    let mut sources = Vec::new();
    for (i, p) in preset.passes.iter().enumerate() {
        let member = format!("sources/{}", copy_name(name, i));
        anyhow::ensure!(
            p.source == member,
            "For other preset layouts, extract the archive and import the .glslp file."
        );
        sources.push(entry(zip, &member, MAX_SOURCE as u64)?);
    }
    Ok((preset.build(&sources).map_err(anyhow::Error::msg)?, sources))
}

fn preset_name(name: &str) -> bool {
    valid_name(name) && name.to_ascii_lowercase().ends_with(".glslp")
}

pub fn install_preset(
    root: &Path,
    name: &str,
    preset: &Preset,
    originals: &[Vec<u8>],
) -> Result<(), String> {
    if !preset_name(name) || originals.len() != preset.passes.len() {
        return Err("Invalid preset".into());
    }
    let dir = pack_dir(root).map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let destination = dir.join(name);
    if destination.exists() {
        return Err("Preset already exists. Choose another name.".into());
    }
    let descriptor = preset.descriptor(name)?;
    let sources = dir.join(".sources");
    if !sources.exists() {
        fs::create_dir(&sources).map_err(|e| e.to_string())?;
    }
    if sources.is_symlink() || !sources.is_dir() {
        return Err("Invalid source directory".into());
    }
    // Publish the descriptor last. Only roll back files created by this import.
    let mut created = Vec::new();
    let result = (|| {
        for (index, bytes) in originals.iter().enumerate() {
            let copy = sources.join(copy_name(name, index));
            write_new(&copy, bytes)?;
            created.push(copy);
        }
        write_new(&destination, descriptor.as_bytes())
    })();
    if let Err(e) = result {
        for file in created {
            let _ = fs::remove_file(file);
        }
        return Err(e);
    }

    Ok(())
}

pub fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    if path.parent().is_some_and(Path::is_symlink) || path.is_symlink() || !path.is_file() {
        return Err("Missing or linked shader file".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err(format!("Shader file exceeds {} KiB", limit / 1024));
    }
    Ok(bytes)
}

pub fn save_preset(
    root: &Path,
    source: &str,
    stem: &str,
    values: &Values,
) -> Result<String, String> {
    let name = format!("{}.glslp", stem.trim());
    let (preset, sources) = preset_copy(root, source, &name, values)?;
    install_preset(root, &name, &preset, &sources)?;
    Ok(name)
}

fn preset_copy(
    root: &Path,
    source: &str,
    name: &str,
    values: &Values,
) -> Result<(Preset, Vec<Vec<u8>>), String> {
    if !(preset_name(source) || crate::essentials::contains(source)) || !preset_name(name) {
        return Err("Use 1–64 ASCII letters, digits, spaces, _ or - without the extension.".into());
    }
    let (preset, sources) = read_installed(&root.join("shaders").join(source))?;
    let preset = preset.with_values(values);
    // Verify that the exact file we are about to publish will load on both platforms.
    let copy = Preset::parse(preset.descriptor(name)?.as_bytes())?.build(&sources)?;
    if copy.parameters != preset.parameters {
        return Err("Could not preserve preset controls".into());
    }
    Ok((preset, sources))
}

pub fn read_installed(path: &Path) -> Result<(Preset, Vec<Vec<u8>>), String> {
    if let Some(name) = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.starts_with('@'))
    {
        return crate::essentials::load(name);
    }
    let descriptor = read_bounded(path, MAX_DESCRIPTOR)?;
    let preset = Preset::parse(&descriptor)?;
    let sources = installed_sources(path, &preset)?;
    Ok((preset.build(&sources)?, sources))
}

fn installed_sources(path: &Path, preset: &Preset) -> Result<Vec<Vec<u8>>, String> {
    let source = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| preset_name(n))
        .ok_or("Invalid preset name")?;
    let dir = path.parent().ok_or("Missing preset directory")?;
    let folder = dir.join(".sources");
    let mut sources = Vec::new();
    for (i, pass) in preset.passes.iter().enumerate() {
        let file = copy_name(source, i);
        if pass.source != format!(".sources/{file}") {
            return Err("Invalid installed preset path".into());
        }
        sources.push(read_bounded(&folder.join(file), MAX_SOURCE)?);
    }
    Ok(sources)
}

pub fn export_item(root: &Path, name: &str, path: &Path) -> Result<(), String> {
    if !valid_name(name) {
        return Err("Invalid shader name".into());
    }
    let file = pack_dir(root).map_err(|e| e.to_string())?.join(name);
    if is_pack(name) {
        return texture_pack::export_zip(root, name, path).map_err(|e| e.to_string());
    }
    let bytes = read_bounded(&file, MAX_DESCRIPTOR)?;
    let sources = if preset_name(name) {
        installed_sources(&file, &Preset::parse(&bytes)?)?
    } else {
        validate_effect(&bytes)?;
        Vec::new()
    };
    write_new(
        path,
        &pocket_library::shader_preset::export_zip(name, &bytes, &sources)?,
    )
}

/// Keep the descriptor available for rollback until all game associations are
/// cleared. A returned path identifies files retained for manual recovery.
pub fn remove(
    library: &mut pocket_library::Library,
    name: &str,
) -> Result<Option<PathBuf>, String> {
    let dir = pack_dir(library.root()).map_err(|e| e.to_string())?;
    let file = dir.join(name);
    if !valid_name(name) || file.is_symlink() || !file.is_file() {
        return Err("Shader file unavailable".into());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let recovery = dir.join(format!(".removed-{stamp}"));
    fs::create_dir(&recovery).map_err(|e| e.to_string())?;
    let staged = recovery.join(name);
    if let Err(e) = fs::rename(&file, &staged) {
        let _ = fs::remove_dir(&recovery);
        return Err(e.to_string());
    }
    if let Err(e) = library.clear_display_shader(name) {
        if file.exists() || file.is_symlink() || fs::rename(&staged, &file).is_err() {
            return Err(format!("{e}. Recover the shader from {}", staged.display()));
        }
        let _ = fs::remove_dir(&recovery);
        return Err(e.to_string());
    }

    // Only delete recognized sidecars. Keep unknown files out of the way
    // of a new import, including when a pack descriptor is no longer readable.
    if is_pack(name) {
        let images = texture_pack::directory(&file);
        if images.is_dir() && !images.is_symlink() {
            if let Ok(pack) = read_bounded(&staged, pack::LIMIT).and_then(|b| pack::parse(&b)) {
                texture_pack::remove(&file, pack.rules());
            }
            if images.exists() && fs::rename(&images, texture_pack::directory(&staged)).is_err() {
                log::warn!("Texture directory retained: {}", images.display());
                let _ = fs::remove_file(&staged);
                let _ = fs::remove_dir(&recovery);
                return Ok(Some(images));
            }
        }
    }
    let sources = dir.join(".sources");
    let mut retained = None;
    if preset_name(name) && !sources.is_symlink() {
        for i in 0..MAX_PASSES {
            let copy = sources.join(copy_name(name, i));
            if copy.is_file() && !copy.is_symlink() && fs::remove_file(&copy).is_err() {
                retained = Some(sources.clone());
            }
        }
    }
    if fs::remove_file(staged).is_err() || fs::remove_dir(&recovery).is_err() {
        retained = Some(recovery);
    }
    Ok(retained)
}

// A bounded input format, not a sandbox for untrusted GPU code.
pub fn validate_effect(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_DESCRIPTOR {
        return Err("Shader exceeds 16 KiB".into());
    }
    let source = std::str::from_utf8(bytes).map_err(|_| "Expected UTF-8 shader text")?;
    let code = source
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    let invalid = "PocketHLE-Reborn .glsl files need one pocketEffect function. For Libretro, select the .glslp preset.";
    let (header, body) = code.split_once('{').ok_or(invalid)?;
    let body = body.trim_end().strip_suffix('}').ok_or(invalid)?;
    if !code.is_ascii()
        || code.contains(['#', '\\', '\0', '[', ']'])
        || code.contains("/*")
        || body.contains(['{', '}'])
        || !header.contains("pocketEffect")
        || header.contains(';')
        || code
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|token| {
                matches!(
                    token,
                    "for" | "while" | "do" | "discard" | "uniform" | "gl_FragDepth" | "out_color"
                )
            })
    {
        return Err(invalid.into());
    }
    Ok(code)
}

const MANIFEST: &str = "pockethle.json";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    name: String,
    game: String,
}

// The archive alone links the two components. Play and removal use ordinary
// installed presets and material packs, with no new persistent state.
pub fn export_complete(
    root: &Path,
    game: &str,
    pack: &str,
    shader: &str,
    values: &Values,
    stem: &str,
    path: &Path,
) -> anyhow::Result<()> {
    let name = stem.trim();
    let preset_name = format!("{name}.glslp");
    let (preset, sources) =
        preset_copy(root, shader, &preset_name, values).map_err(anyhow::Error::msg)?;
    let manifest = serde_json::to_vec(&Manifest {
        version: 1,
        name: name.into(),
        game: game.into(),
    })?;
    anyhow::ensure!(manifest.len() <= MAX_DESCRIPTOR, "Game ID too long");
    texture_pack::export_with(root, pack, &format!("{name}.phgfx"), path, |zip, target| {
        anyhow::ensure!(target == game, "Graphics pack targets another game");
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(MANIFEST, options)?;
        zip.write_all(&manifest)?;
        preset
            .write_zip(zip, &preset_name, &sources)
            .map_err(anyhow::Error::msg)
    })
}

fn import_complete(root: &Path, zip: &mut Archive) -> anyhow::Result<String> {
    let info: Manifest = serde_json::from_slice(&entry(zip, MANIFEST, MAX_DESCRIPTOR as u64)?)?;
    let name = info.name;
    let shader = format!("{name}.glslp");
    let pack = format!("{name}.phgfx");
    anyhow::ensure!(
        info.version == 1 && preset_name(&shader),
        "Invalid complete pack name or version"
    );
    let dir = pack_dir(root)?;
    let dest = dir.join(&pack);
    anyhow::ensure!(
        !dir.join(&shader).exists() && !dest.exists() && !texture_pack::directory(&dest).exists(),
        "A component of this pack is already installed. No files replaced."
    );
    let (preset, sources) = read_zip_preset(zip, &shader)?;
    let bytes = entry(zip, &pack, pack::LIMIT as u64)?;
    let materials = pack::parse(&bytes).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        materials.game == info.game,
        "Game ID mismatch between manifest and graphics pack"
    );
    texture_pack::import_images(
        &dir,
        &dest,
        &bytes,
        materials.rules(),
        zip,
        sources.len() + 2,
    )?;
    // install_preset rolls back its own copies. Remove only the pack just created.
    if let Err(e) = install_preset(root, &shader, &preset, &sources) {
        fs::remove_file(&dest)?;
        texture_pack::remove(&dest, materials.rules());
        anyhow::bail!(e);
    }
    Ok(format!("{name}.zip"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_library::shader_preset::export_zip;

    fn install_example(root: &Path) -> (Preset, Vec<Vec<u8>>) {
        let data = b"shaders=2\nshader0=a.glsl\nshader1=b.glsl\nfilter_linear0=false\nGAIN=0.4";
        let code =
            b"VERTEX FRAGMENT COMPAT_ATTRIBUTE vec4 VertexCoord; COMPAT_ATTRIBUTE vec4 TexCoord;";
        let sources = vec![
            code.to_vec(),
            [
                b"#pragma parameter GAIN \"Gain\" 0.5 0 1 0.1\n".as_slice(),
                code,
            ]
            .concat(),
        ];
        let original = Preset::parse(data).unwrap().build(&sources).unwrap();
        install_preset(root, "Old.glslp", &original, &sources).unwrap();
        (original, sources)
    }

    #[test]
    fn removal_rolls_back_on_catalogue_error_and_recovers_unknown_sidecars() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let mut library = pocket_library::Library::open(root).unwrap();
        let dir = root.join("shaders");
        let name = "Test.phgfx";
        let file = dir.join(name);
        let images = texture_pack::directory(&file);
        fs::create_dir_all(&images).unwrap();
        fs::write(&file, b"broken").unwrap();
        fs::write(images.join("keep.png"), b"original").unwrap();
        let catalogue = root.join("library.json");
        let backup = fs::read(&catalogue).unwrap();
        fs::write(&catalogue, b"unreadable").unwrap();
        assert!(remove(&mut library, name).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"broken");
        assert!(images.is_dir());
        fs::write(&catalogue, backup).unwrap();
        let recovered = remove(&mut library, name).unwrap().unwrap();
        assert_eq!(
            fs::read(texture_pack::directory(&recovered.join(name)).join("keep.png")).unwrap(),
            b"original"
        );
        assert!(!file.exists() && !images.exists());
        let bytes = include_bytes!("../../../examples/shaders/ChicaneDuo.phgfx");
        texture_pack::create(
            &file,
            bytes,
            pack::parse(bytes).unwrap().rules(),
            &Default::default(),
        )
        .unwrap();
        assert!(remove(&mut library, name).unwrap().is_none());
    }

    #[test]
    fn standalone_round_trip_validates_before_install_and_never_overwrites() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let name = "Test.glsl";
        let shader = b"vec4 pocketEffect(vec4 c) { return c; }";
        let file = root.join("shaders").join(name);
        let zip = root.join("shader.zip");
        fs::create_dir(root.join("shaders")).unwrap();
        fs::write(&file, shader).unwrap();
        export_item(root, name, &zip).unwrap();
        assert!(export_item(root, name, &zip).is_err());
        assert!(import_zip(root, &zip).is_err());
        remove(&mut pocket_library::Library::open(root).unwrap(), name).unwrap();
        assert_eq!(import_zip(root, &zip).unwrap(), name);
        assert_eq!(fs::read(&file).unwrap(), shader);
        remove(&mut pocket_library::Library::open(root).unwrap(), name).unwrap();
        fs::write(&zip, export_zip(name, b"void main() {}", &[]).unwrap()).unwrap();
        assert!(import_zip(root, &zip).is_err());
        assert!(!file.exists());
    }

    #[test]
    fn portable_copy_owns_each_pass_and_preserves_filters() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let (original, sources) = install_example(root);
        let values = Values::from([("GAIN".into(), 1.into())]);
        let save = |name| save_preset(root, "Old.glslp", name, &values);
        assert!(save("../escape").is_err());
        let name = save("New").unwrap();
        assert!(save("New").is_err());
        let zip = root.join("copy.zip");
        export_item(root, &name, &zip).unwrap();
        let other = tempfile::tempdir().unwrap();
        assert_eq!(import_zip(other.path(), &zip).unwrap(), name);
        let dir = other.path().join("shaders");
        let copy = Preset::parse(&fs::read(dir.join(name)).unwrap()).unwrap();
        assert!(!copy.passes[0].linear);
        for (i, pass) in copy.passes.iter().enumerate() {
            assert_eq!(fs::read(dir.join(&pass.source)).unwrap(), sources[i]);
        }
        assert_eq!(copy.build(&sources).unwrap().parameters[0].default, 1.0);
        assert_eq!(original.parameters[0].default, 0.4);
    }

    #[test]
    fn complete_pack_rolls_back_collisions_and_keeps_settings_and_pixels() {
        let root = tempfile::tempdir().unwrap();
        install_example(root.path());
        let bytes = include_bytes!("../../../examples/shaders/ChicaneNeon.phgfx");
        let pack = pack::parse(bytes).unwrap();
        let rules = pack.rules();
        let pixels = image::RgbaImage::from_pixel(256, 128, image::Rgba([1, 2, 3, 95]));
        let images = texture_pack::Images::from([(rules[1].material, pixels)]);
        texture_pack::create(
            &root.path().join("shaders/Car.phgfx"),
            bytes,
            rules,
            &images,
        )
        .unwrap();
        let path = root.path().join("export.zip");
        let values = Values::from([("GAIN".into(), 1.into())]);
        let export = |game, name| {
            export_complete(
                root.path(),
                game,
                "Car.phgfx",
                "Old.glslp",
                &values,
                name,
                &path,
            )
        };
        assert!(export("wrong", "Tour").is_err());
        assert!(export(&pack.game, "../escape").is_err());
        assert!(!path.exists());
        export(&pack.game, "Tour").unwrap();
        assert!(export(&pack.game, "Tour").is_err());

        let dest = tempfile::tempdir().unwrap();
        let dir = dest.path().join("shaders");
        let pack_file = dir.join("Tour.phgfx");
        let preset_file = dir.join("Tour.glslp");
        let sources = dir.join(".sources");
        fs::create_dir_all(&sources).unwrap();
        let orphan = sources.join(copy_name("Tour.glslp", 1));
        fs::write(&orphan, b"keep").unwrap();
        assert!(import_zip(dest.path(), &path).is_err());
        assert_eq!(fs::read(&orphan).unwrap(), b"keep");
        assert!(!sources.join(copy_name("Tour.glslp", 0)).exists());
        assert!(!pack_file.exists() && !texture_pack::directory(&pack_file).exists());
        assert!(!preset_file.exists());
        fs::remove_file(orphan).unwrap();
        assert_eq!(import_zip(dest.path(), &path).unwrap(), "Tour.zip");
        assert!(import_zip(dest.path(), &path).is_err());
        assert_eq!(fs::read(&pack_file).unwrap(), bytes);
        assert_eq!(texture_pack::read(&pack_file, rules).unwrap(), images);
        assert!(crate::graphics_pack::load(dest.path(), "Tour.phgfx", "other").is_err());
        let (preset, _) =
            preset_copy(dest.path(), "Tour.glslp", "Copy.glslp", &Values::new()).unwrap();
        assert_eq!(preset.parameters[0].default, 1.);
        assert_eq!(preset.passes.len(), 2);
    }
}
