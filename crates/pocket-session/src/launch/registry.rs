use super::NativeLaunch;
use pocket_core::{
    cab::SetupRegistryValue,
    kernel::registry::{Registry, RegistryValue},
    Emulator,
};

impl NativeLaunch<'_> {
    pub fn apply_registry(&self, emu: &mut Emulator) {
        if let Some(process) = emu.process_mut() {
            apply_defaults(&mut process.state.registry, &self.game.registry);
        }
    }
}

/// Preserve user values across launches. InstallDir always follows the
/// current installation, even when the previous location was persisted.
fn apply_defaults(registry: &mut Registry, entries: &[SetupRegistryValue]) {
    for entry in entries {
        if !entry.name.eq_ignore_ascii_case("InstallDir")
            && registry.value(&entry.key, &entry.name).is_some()
        {
            continue;
        }
        let value = match (&entry.string, entry.dword) {
            (Some(text), _) => RegistryValue::Sz(text.clone()),
            (None, Some(number)) => RegistryValue::Dword(number),
            (None, None) => continue,
        };
        registry.set_value(&entry.key, &entry.name, value);
    }
    if let Some((key, dir)) = pocket_library::cab_defaults::missing_save_dir(entries) {
        registry.apply_cab_save_default(key, dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: &str = r"HKCU\Software\LauncherTest";

    #[test]
    fn reimport_updates_location_and_preserves_user_settings() {
        let mut registry = Registry::new();
        let mut entries = [
            SetupRegistryValue {
                key: KEY.into(),
                name: "InstallDir".into(),
                string: Some("old".into()),
                dword: None,
            },
            SetupRegistryValue {
                key: KEY.into(),
                name: "Speed".into(),
                dword: Some(3),
                string: None,
            },
        ];
        apply_defaults(&mut registry, &entries);
        assert_eq!(registry.value(KEY, "Speed"), Some(RegistryValue::Dword(3)));
        assert!(registry.set_value(KEY, "Speed", RegistryValue::Dword(9)));
        entries[0].name = "INSTALLDIR".into();
        entries[0].string = Some("new".into());
        apply_defaults(&mut registry, &entries);
        assert_eq!(
            registry.value(KEY, "InstallDir"),
            Some(RegistryValue::Sz("new".into()))
        );
        assert_eq!(registry.value(KEY, "Speed"), Some(RegistryValue::Dword(9)));
    }

    #[test]
    fn string_precedes_dword_and_empty_entries_are_ignored() {
        let mut registry = Registry::new();
        let entry = SetupRegistryValue {
            key: KEY.into(),
            name: "Mixed".into(),
            string: Some("text".into()),
            dword: Some(1),
        };
        let empty = SetupRegistryValue {
            key: KEY.into(),
            name: "Empty".into(),
            ..Default::default()
        };
        apply_defaults(&mut registry, &[entry, empty]);
        assert_eq!(
            registry.value(KEY, "Mixed"),
            Some(RegistryValue::Sz("text".into()))
        );
        assert_eq!(registry.value(KEY, "Empty"), None);
    }

    #[test]
    fn install_directory_supplies_only_a_missing_save_path() {
        let key = r"HKLM\Software\Apps\Probe";
        let entries = [SetupRegistryValue {
            key: key.into(),
            name: "InstallDir".into(),
            string: Some(r"\Apps\Probe".into()),
            dword: None,
        }];
        let mut fresh = Registry::new();
        apply_defaults(&mut fresh, &entries);
        assert_eq!(
            fresh.value(key, "SaveDir"),
            Some(RegistryValue::Sz(r"\Apps\Probe".into()))
        );
        let mut existing = Registry::new();
        let custom = RegistryValue::Sz(r"\Data\Saves".into());
        assert!(existing.set_value(key, "SaveDir", custom.clone()));
        apply_defaults(&mut existing, &entries);
        assert_eq!(existing.value(key, "SaveDir"), Some(custom));
    }
}
