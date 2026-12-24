//! Shared configuration and completion of Compact Framework applications.
//! Receiver ownership and audio/frame delivery stay with the frontend.
use super::NativeLaunch;
use pocket_netcf::{host::Options, snapshot::ManagedSnapshot};

impl NativeLaunch<'_> {
    /// Consume a pending managed restore once, only on a checkpoint-capable host.
    pub fn managed_options_for_host<H: super::process::Host>(&self, _hook: &mut H) -> Options {
        #[cfg(feature = "snapshots")]
        let restore = _hook
            .checkpoints()
            .and_then(|state| state.managed_restore.take());
        #[cfg(not(feature = "snapshots"))]
        let restore = None;
        self.managed_options(restore)
    }

    pub fn managed_options(&self, restore: Option<ManagedSnapshot>) -> Options {
        let settings = &self.game.settings;
        Options {
            accelerometer_to_arrows: settings.accelerometer_arrows.enabled(),
            size: settings.screen.resolve_image(self.image),
            restore,
            save_root: Some(self.game.save_dir(self.root)),
            guest_path: self
                .game
                .guest_launch_paths(self.root)
                .map(|paths| paths.module_path),
            tilt: settings.effective_tilt_axes(self.config),
            gpu_renderer: self.config.gpu_renderer,
            gles_internal_resolution: self.config.gles_internal_resolution,
            frame_rate_limit: settings.effective_frame_rate_limit(self.config),
        }
    }
}

pub fn managed_outcome(
    result: Result<(), String>,
    runtime_error: &mut Option<String>,
) -> (String, u32) {
    *runtime_error = result.as_ref().err().cloned();
    match result {
        Ok(()) => ("Compact Framework session ended.".into(), 0),
        Err(error) => (error, 0xc0000135),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::tests::game;
    use pocket_library::{
        AccelerometerArrows, FrameRateLimit, GamePlatform, LauncherConfig, ScreenPref,
    };
    use std::path::Path;

    #[test]
    fn managed_launch_keeps_game_overrides_and_host_graphics_settings() {
        let mut game = game(GamePlatform::PocketPc);
        game.settings.screen = ScreenPref::VgaLandscape;
        game.settings.accelerometer_arrows = AccelerometerArrows::Medium;
        game.settings.frame_rate_limit = Some(FrameRateLimit::Unlimited);
        let config = LauncherConfig {
            gpu_renderer: true,
            gles_internal_resolution: 2,
            ..Default::default()
        };
        let root = Path::new("library");
        let options = NativeLaunch::new(&game, root, &config, None).managed_options(None);
        assert_eq!(options.size, (640, 480));
        assert!(options.accelerometer_to_arrows);
        assert!(options.gpu_renderer);
        assert_eq!(options.gles_internal_resolution, 2);
        assert_eq!(options.save_root, Some(game.save_dir(root)));
        assert_eq!(
            options.guest_path,
            game.guest_launch_paths(root).map(|p| p.module_path)
        );
        assert_eq!(options.frame_rate_limit, Some(0));
        assert!(options.restore.is_none());
    }

    #[test]
    fn managed_failure_keeps_the_cause_and_success_clears_it() {
        let mut error = None;
        assert_eq!(
            managed_outcome(Err("loader".into()), &mut error),
            ("loader".into(), 0xc0000135)
        );
        assert_eq!(error.as_deref(), Some("loader"));
        assert_eq!(
            managed_outcome(Ok(()), &mut error),
            ("Compact Framework session ended.".into(), 0)
        );
        assert!(error.is_none());
    }
}
