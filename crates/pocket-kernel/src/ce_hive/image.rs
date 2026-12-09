//! Registry initialization shared by image import and direct image launch.
use super::{flat, Hive};
use crate::registry::Registry;
use anyhow::{ensure, Context, Result};
use std::{fs, io::Read, path::Path};

pub fn load(entries: &[fs::DirEntry]) -> Result<Vec<Hive>> {
    let mut files: Vec<_> = entries.iter().collect();
    // Apply boot, default and user hives in that order.
    files.sort_by_key(|entry| entry.file_name().to_ascii_lowercase());
    let mut hives = Vec::new();
    let mut flat_registry = None;
    for entry in files {
        let name = entry.file_name().to_ascii_lowercase();
        let name = name.to_str().unwrap_or_default();
        if !matches!(name, "boot.hv" | "default.hv" | "user.hv" | "default.fdf") {
            continue;
        }
        let kind = entry.file_type()?;
        let path = entry.path();
        ensure!(
            !kind.is_symlink(),
            "CE registry file cannot be a link: {}",
            path.display()
        );
        if !kind.is_file() {
            continue;
        }
        if name == "default.fdf" {
            flat_registry = Some(path);
        } else {
            hives.push(
                super::parse(&read_registry_file(&path)?)
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("Invalid CE registry hive: {}", path.display()))?,
            );
        }
    }
    if let Some(path) = flat_registry.filter(|_| hives.is_empty()) {
        let bytes = read_registry_file(&path)?;
        if bytes.starts_with(&flat::SIGNATURE) {
            hives.push(
                flat::parse(&bytes)
                    .map_err(anyhow::Error::msg)
                    .with_context(|| format!("Invalid CE flat registry: {}", path.display()))?,
            );
        } else {
            log::warn!("Unsupported CE flat registry format: {}", path.display());
        }
    }
    Ok(hives)
}

fn read_registry_file(path: &Path) -> Result<Vec<u8>> {
    const LIMIT: u64 = 64 * 1024 * 1024;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= LIMIT,
        "CE registry file exceeds 64 MiB: {}",
        path.display()
    );
    Ok(bytes)
}

pub fn seed(registry: &mut Registry, hives: &[Hive]) -> Result<()> {
    let baseline = registry.isolated_copy();
    let mut staged = baseline.isolated_copy();
    for hive in hives {
        for key in &hive.keys {
            ensure!(staged.create_key(key), "Registry allocation failed");
        }
        for (key, name, value) in &hive.values {
            ensure!(
                staged.set_value(key, name, value.clone()),
                "Registry allocation failed"
            );
        }
    }
    ensure!(
        registry.commit_isolated(&baseline, &staged),
        "Registry publication failed"
    );
    Ok(())
}
