//! Portable graphics packs and self-contained copies of installed presets.
use crate::{
    graphics_pack::{is_pack, valid_name},
    texture_pack,
};
use pocket_core::winceapi::gles::pack;
use pocket_library::shader_preset::{copy_name, Preset, Values, MAX_DESCRIPTOR, MAX_SOURCE};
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

pub(crate) const ARCHIVE_LIMIT: u64 = 96 * 1024 * 1024;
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

// Read only known members by name. No archive path is used as an extraction path.
pub fn import_zip(root: &Path, path: &Path) -> anyhow::Result<String> {
    let file = fs::File::open(path)?;
    anyhow::ensure!(
        file.metadata()?.len() <= ARCHIVE_LIMIT,
        "Pack ZIP exceeds 96 MiB"
    );
    let mut zip = Archive::new(file)?;
    anyhow::ensure!(
        (1..=pack::MAX_RULES + 1).contains(&zip.len()) && !zip.has_duplicate_names(),
        "Invalid pack contents"
    );
    zip.validate_header_consistency()?;
    anyhow::ensure!(!zip.has_overlapping_entries()?, "Overlapping ZIP entries");
    let name = zip
        .file_names_raw()
        .filter_map(|s| std::str::from_utf8(s).ok())
        .find(|s| valid_name(s) && (is_pack(s) || s.to_ascii_lowercase().ends_with(".glslp")))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Select a PocketHLE .phgfx or .glslp ZIP. Extract other archives first."
            )
        })?
        .to_owned();
    let dir = pack_dir(root)?;
    let dest = dir.join(&name);
    anyhow::ensure!(
        !dest.exists() && !texture_pack::directory(&dest).exists(),
        "A file with this name is already installed."
    );
    let bytes = entry(&mut zip, &name, pack::LIMIT as u64)?;

    if is_pack(&name) {
        texture_pack::import_images(&dir, &dest, &bytes, &mut zip)?;
    } else {
        let preset = Preset::parse(&bytes).map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            zip.len() == preset.passes.len() + 1,
            "Incomplete preset or unexpected ZIP entries"
        );
        let mut sources = Vec::new();
        for (i, p) in preset.passes.iter().enumerate() {
            let member = format!("sources/{}", copy_name(&name, i));
            anyhow::ensure!(
                p.source == member,
                "For other preset layouts, extract the archive and import the .glslp file."
            );
            sources.push(entry(&mut zip, &member, MAX_SOURCE as u64)?);
        }
        let preset = preset.build(&sources).map_err(anyhow::Error::msg)?;
        install_preset(root, &name, &preset, &sources).map_err(anyhow::Error::msg)?;
    }
    Ok(name)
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

fn read_private(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    if path.is_symlink() || !path.is_file() {
        return Err("Missing or linked shader file".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("Shader file too large".into());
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
    if !preset_name(source) || !preset_name(&name) {
        return Err("Use 1–64 ASCII letters, digits, spaces, _ or - without the extension.".into());
    }
    let dir = pack_dir(root).map_err(|e| e.to_string())?;
    let preset = Preset::parse(&read_private(&dir.join(source), MAX_DESCRIPTOR)?)?;
    let folder = dir.join(".sources");
    if folder.is_symlink() {
        return Err("Linked shader folder".into());
    }
    let mut sources = Vec::new();
    for (i, pass) in preset.passes.iter().enumerate() {
        let file = copy_name(source, i);
        if pass.source != format!(".sources/{file}") {
            return Err("Invalid installed preset path".into());
        }
        sources.push(read_private(&folder.join(file), MAX_SOURCE)?);
    }
    let preset = preset.build(&sources)?.with_values(values);
    // Verify that the exact file we are about to publish will load on both platforms.
    Preset::parse(preset.descriptor(&name)?.as_bytes())?.build(&sources)?;
    install_preset(root, &name, &preset, &sources)?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_library::shader_preset::export_zip;

    #[test]
    fn portable_copy_owns_each_pass_and_preserves_filters() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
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
        let values = Values::from([("GAIN".into(), 1.into())]);
        let save = |name| save_preset(root, "Old.glslp", name, &values);
        assert!(save("../escape").is_err());
        let name = save("New").unwrap();
        assert!(save("New").is_err());
        let bytes = fs::read(root.join("shaders").join(&name)).unwrap();
        let zip = root.join("copy.zip");
        fs::write(&zip, export_zip(&name, &bytes, &sources).unwrap()).unwrap();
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
}
