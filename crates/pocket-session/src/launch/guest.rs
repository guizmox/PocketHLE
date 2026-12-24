//! Map host installations into the guest before its first instruction.
use super::{Frontend, NativeLaunch};
use pocket_core::Emulator;
use pocket_library::{GameEntry, LaunchOrigin};
use std::path::{Path, PathBuf};

/// A child may have a guest module path even without a startup handshake.
/// Only the handshake selects child arguments. The guest path selects the PE.
pub struct GuestProgram<'a> {
    pub executable: PathBuf,
    pub frontend: Frontend,
    guest_path: Option<&'a str>,
    card: &'a Path,
}

impl<'a> GuestProgram<'a> {
    pub fn new(
        frontend: Frontend,
        game: &GameEntry,
        root: &Path,
        card: &'a Path,
        guest_path: Option<&'a str>,
    ) -> Self {
        let executable = if guest_path.is_some() {
            game.executable_path(root)
        } else {
            game.launch_path(root)
        };
        Self {
            executable,
            frontend,
            guest_path,
            card,
        }
    }

    fn child_directory(&self, game: &GameEntry) -> Option<&Path> {
        if self.frontend == Frontend::Desktop
            && self.guest_path.is_some()
            && !game.is_windows_ce()
            && !game.is_gizmondo_shell()
        {
            self.executable.parent()
        } else {
            None
        }
    }
}

fn set_guest_executable(emu: &mut Emulator, path: &str) {
    emu.set_module_path(path);
    if let Some((directory, _)) = path.rsplit_once('\\') {
        emu.set_default_dir(&format!("{directory}\\"));
    }
}

impl NativeLaunch<'_> {
    pub(super) fn mount_guest(
        &self,
        emu: &mut Emulator,
        program: &GuestProgram<'_>,
        origin: LaunchOrigin,
        lines: &mut Vec<String>,
    ) {
        let game = self.game;
        // CE images and GTShell already own their filesystem layout.
        if !game.is_windows_ce() && !game.is_gizmondo_shell() {
            let extracted = game.extracted_dir(self.root);
            for prefix in [
                r"\Application\",
                r"\Program Files\",
                r"\Program Files\Game\",
            ] {
                emu.mount_read_only_dir(prefix, &extracted);
            }
            if program.frontend == Frontend::Desktop {
                emu.mount_read_only_dir(r"\expresso\", &extracted);
            }
            if self.gizmondo {
                self.mount_card(emu, program.card, &extracted, lines);
            }
            for (prefix, directory) in game.install_mounts(self.root) {
                emu.mount_read_only_dir(&prefix, directory);
            }
            self.mount_installation(emu, origin, program.frontend, lines);
            self.mount_user_data(emu);
            // CAB shared payload installation needs the complete mounted VFS.
            if !self.gizmondo && self.is_cab() {
                if let Some(dir) = game.install_dir.as_deref() {
                    match emu.complete_cab_registry_setup(&extracted, dir) {
                        Ok(0) => {}
                        Ok(count) => lines.push(format!("CAB registry setup completed: {count}")),
                        Err(error) => {
                            log::warn!("CAB registry setup failed: {error:#}");
                            lines.push(format!("CAB registry setup failed: {error:#}"));
                        }
                    }
                }
            }
        }

        // Nested card programs locate assets relative to GetModuleFileNameW.
        if self.gizmondo && !game.is_gizmondo_shell() {
            if let Some(path) = game.gizmondo_guest_exe_path(self.root) {
                set_guest_executable(emu, &path);
                log::info!("Gizmondo module path: {path}");
                lines.push(format!("Module path: {path}"));
            }
        }
        // Interactive sessions run until a user stop or guest exit.
        emu.set_synthetic_message_budget(0);
        if let Some(path) = program.guest_path {
            set_guest_executable(emu, path);
        }
        if let Some(parent) = program.child_directory(game) {
            emu.mount_read_only_dir(r"\Application\", parent);
            emu.mount_read_only_dir(r"\Program Files\Game\", parent);
        }
    }

    pub(super) fn is_cab(&self) -> bool {
        self.game.source_cab.to_ascii_lowercase().ends_with(".cab")
    }

    fn mount_card(
        &self,
        emu: &mut Emulator,
        card: &Path,
        extracted: &Path,
        lines: &mut Vec<String>,
    ) {
        let flash = self.game.gizmondo_flash_dir(self.root);
        emu.mount_save_dir(r"\Flash Disk\", &flash);
        lines.push(format!(
            "Mounted Gizmondo Flash Disk at {}",
            flash.display()
        ));
        emu.mount_read_only_dir(r"\SD Card\", card);
        emu.mount_read_only_dir(r"\Storage Card\", card);
        if self.game.settings.storage_card_dir.is_none() {
            emu.mount_read_only_dir(r"\SD Card\Game\", extracted);
            emu.mount_read_only_dir(r"\Storage Card\Game\", extracted);
        }
        log::info!("Gizmondo SD Card directory: {}", card.display());
        lines.push(format!(
            "Mounted Gizmondo SD-card layout at {}",
            card.display()
        ));
    }

    fn mount_installation(
        &self,
        emu: &mut Emulator,
        origin: LaunchOrigin,
        frontend: Frontend,
        lines: &mut Vec<String>,
    ) {
        let Some(defaults) = self.game.launch_defaults(self.root, origin) else {
            return;
        };
        let paths = defaults.paths;
        emu.mount_read_only_dir(
            &paths.install_prefix,
            self.game
                .install_mount_dir(self.root, &paths.install_prefix),
        );
        emu.set_module_path(&paths.module_path);
        emu.set_default_dir(&paths.working_dir);
        if let Some(args) = defaults.arguments {
            if let Err(error) = emu.set_startup_command_line(&args) {
                lines.push(format!("Portable arguments unavailable: {error:#}"));
            }
        }
        let module = format!("Module path: {}", paths.module_path);
        let save = self.game.save_dir(self.root);
        emu.mount_save_dir(&paths.save_prefix, &save);
        if let Some(alias) = &paths.save_alias {
            emu.mount_save_dir(alias, &save);
            let alias = format!("CAB writable alias: {alias}");
            match frontend {
                Frontend::Desktop => lines.extend([module, alias]),
                Frontend::Android => lines.extend([alias, module]),
            }
        } else {
            lines.push(module);
        }
        if let Some(process) = emu.process_mut() {
            process.state.cedb.path = Some(save.join("cedb-contacts.json"));
        }
        lines.push(format!(
            "Save data: {} -> {:?}",
            save.display(),
            paths.save_prefix
        ));
    }

    fn mount_user_data(&self, emu: &mut Emulator) {
        if self.gizmondo {
            for (prefix, directory) in self.game.gizmondo_card_save_mounts(self.root) {
                emu.mount_save_dir(&prefix, directory);
            }
        } else {
            for (prefix, directory) in self.game.application_data_mounts(self.root) {
                emu.mount_isolated_save_dir(&prefix, directory);
            }
        }
        if self.game.my_documents_uses_separate_directory(self.root) {
            emu.mount_isolated_save_dir(
                r"\My Documents",
                self.game.save_dir(self.root).join("my-documents"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::tests::game;
    use pocket_library::GamePlatform;

    #[test]
    fn only_desktop_children_override_application_mounts_outside_system_images() {
        let root = Path::new("library");
        let card = Path::new("card");
        for (platform, remount) in [
            (GamePlatform::PocketPc, true),
            (GamePlatform::Gizmondo, true),
            (GamePlatform::WindowsCe, false),
            (GamePlatform::GizmondoShell, false),
        ] {
            let game = game(platform);
            for frontend in [Frontend::Android, Frontend::Desktop] {
                let main = GuestProgram::new(frontend, &game, root, card, None);
                assert_eq!(main.child_directory(&game), None);
                let child =
                    GuestProgram::new(frontend, &game, root, card, Some(r"\app\worker.exe"));
                let executable = game.executable_path(root);
                assert_eq!(child.executable, executable);
                let expected = if remount && frontend == Frontend::Desktop {
                    executable.parent()
                } else {
                    None
                };
                assert_eq!(child.child_directory(&game), expected);
            }
        }
    }
}
