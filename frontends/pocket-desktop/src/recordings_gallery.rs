//! Asynchronous capture catalogue and integrated image/video viewer.
#[path = "capture_viewer.rs"]
mod capture_viewer;
use eframe::egui::{self, ColorImage, TextureHandle, Vec2};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant, UNIX_EPOCH},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    path: PathBuf,
    modified: u128,
    size: u64,
}
struct Asset {
    key: Key,
    video: bool,
    image: Option<ColorImage>,
    error: Option<String>,
}
struct Entry {
    asset: Asset,
    texture: Option<TextureHandle>,
}
#[derive(Default)]
pub struct Gallery {
    share: crate::native_share::NativeShare,
    entries: Vec<Entry>,
    pending: Option<mpsc::Receiver<Result<Vec<Asset>, String>>>,
    player: Option<capture_viewer::Viewer>,
    refreshed: Option<Instant>,
    selected: usize,
    refresh_selected: bool,
    columns: usize,
    scroll: bool,
    error: Option<String>,
    delete: Option<PathBuf>,
    delete_confirm: bool,
}
fn poll_worker<T>(worker: &Option<mpsc::Receiver<Result<T, String>>>) -> Option<Result<T, String>> {
    match worker.as_ref()?.try_recv() {
        Ok(result) => Some(result),
        Err(mpsc::TryRecvError::Empty) => None,
        Err(mpsc::TryRecvError::Disconnected) => {
            Some(Err("Media worker stopped unexpectedly".into()))
        }
    }
}
fn media_kind(path: &Path) -> Option<bool> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" => Some(false),
        "avi" | "mp4" => Some(true),
        _ => None,
    }
}
fn scan(root: &Path, known: &HashSet<Key>) -> Result<Vec<Asset>, String> {
    let mut entries = Vec::new();
    for dir in ["screenshots", "recordings"] {
        let paths = match std::fs::read_dir(root.join(dir)) {
            Ok(paths) => paths,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        };
        for path in paths {
            let path = path.map_err(|e| e.to_string())?.path();
            let Some(video) = media_kind(&path) else {
                continue;
            };
            let Ok(meta) = path.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            entries.push(Asset {
                key: Key {
                    path,
                    modified,
                    size: meta.len(),
                },
                video,
                image: None,
                error: None,
            });
        }
    }
    entries.sort_by(|a, b| {
        b.key
            .modified
            .cmp(&a.key.modified)
            .then_with(|| a.key.path.cmp(&b.key.path))
    });
    for entry in &mut entries {
        if known.contains(&entry.key) {
            continue;
        }
        let image = if entry.video {
            pocket_core::winceapi::recording_encoder::video_thumbnail(&entry.key.path, 320, 180)
                .map(|rgb| ColorImage::from_rgb([320, 180], &rgb))
                .map_err(|e| e.to_string())
        } else {
            image::ImageReader::open(&entry.key.path)
                .map_err(|e| e.to_string())
                .and_then(|reader| {
                    reader.decode().map_err(|e| e.to_string()).map(|im| {
                        let im = im.thumbnail(320, 180).into_rgba8();
                        ColorImage::from_rgba_unmultiplied(
                            [im.width() as usize, im.height() as usize],
                            im.as_raw(),
                        )
                    })
                })
        };
        match image {
            Ok(image) => entry.image = Some(image),
            Err(error) => entry.error = Some(error),
        }
    }
    Ok(entries)
}
impl Gallery {
    fn refresh(&mut self, root: &Path, ctx: &egui::Context, force: bool) {
        if self.pending.is_some() {
            return;
        }
        let known = if force {
            HashSet::new()
        } else {
            self.entries.iter().map(|e| e.asset.key.clone()).collect()
        };
        let root = root.to_owned();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.refreshed = Some(Instant::now());
        std::thread::spawn(move || {
            let _ = tx.send(scan(&root, &known));
            ctx.request_repaint();
        });
    }
    pub fn controller_hint(&mut self) -> &'static str {
        if self.player.is_some() {
            "←→: seek   {South}: toggle fullscreen   {North}: back"
        } else if self.delete.is_some() {
            "↑↓: choose   {South}: confirm   {North}: cancel"
        } else if self.refresh_selected || self.entries.is_empty() {
            "{South}: refresh   ↓: captures   Shoulders: tabs   Left/right trigger: toolbar"
        } else if self.share.available() {
            "D-pad / left stick: navigate   {South}: open   {North}: back   {East}: share   {West}: delete   Shoulders: tabs   Left/right trigger: toolbar"
        } else {
            "D-pad / left stick: navigate   {South}: open   {North}: back   {West}: delete   Shoulders: tabs   Left/right trigger: toolbar"
        }
    }

    pub fn modal_open(&self) -> bool {
        self.delete.is_some() || self.player.is_some()
    }

    pub fn close_player(&mut self) {
        self.player = None;
    }
    fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        let video = media_kind(&path).unwrap_or(false);
        self.player = Some(capture_viewer::Viewer::open(path, video, ctx));
    }
    fn delete_capture(&mut self) {
        let Some(path) = self.delete.take() else {
            return;
        };
        match std::fs::remove_file(&path) {
            Ok(()) => {
                self.entries.retain(|e| e.asset.key.path != path);
                self.selected = self.selected.min(self.entries.len().saturating_sub(1));
                self.pending = None;
                self.refreshed = None;
                self.error = None;
            }
            Err(error) => self.error = Some(format!("Could not delete capture: {error}")),
        }
    }
    fn show_delete_confirmation(&mut self, ctx: &egui::Context) {
        let Some(path) = self.delete.clone() else {
            return;
        };
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;
        egui::Window::new("Delete capture?")
            .id(egui::Id::new("delete_capture_confirmation"))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                ui.label("Permanently delete this file?");
                ui.label(crate::controller_labels::text(
                    ctx,
                    "Up / down: choose · {South}: confirm · {North}: cancel",
                ));
                ui.horizontal(|ui| {
                    cancel = ui
                        .selectable_label(!self.delete_confirm, "Cancel")
                        .clicked();
                    confirm = ui.selectable_label(self.delete_confirm, "Delete").clicked();
                });
            });
        if confirm {
            self.delete_capture();
        } else if cancel || !open {
            self.delete = None;
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui, root: &Path, mut actions: Vec<String>) {
        if let Some(player) = self.player.as_mut() {
            if !player.show(ui.ctx(), &actions) {
                self.close_player();
            }
            return;
        }
        if self.delete.is_some() {
            for action in std::mem::take(&mut actions) {
                match action.as_str() {
                    "North" => self.delete = None,
                    "DPadUp" | "LeftStickUp" => self.delete_confirm = false,
                    "DPadDown" | "LeftStickDown" => self.delete_confirm = true,
                    "South" => {
                        if self.delete_confirm {
                            self.delete_capture();
                        } else {
                            self.delete = None;
                        }
                    }
                    _ => {}
                }
            }
        }
        self.show_delete_confirmation(ui.ctx());
        if self.delete.is_some() {
            ui.set_enabled(false);
        }
        if let Some(result) = poll_worker(&self.pending) {
            self.pending = None;
            match result {
                Ok(assets) => {
                    let selected = self
                        .entries
                        .get(self.selected)
                        .map(|e| e.asset.key.path.clone());
                    let mut old = std::mem::take(&mut self.entries);
                    self.entries = assets
                        .into_iter()
                        .map(|mut asset| {
                            let previous = old.iter_mut().find(|e| e.asset.key == asset.key);
                            let texture = if let Some(image) = asset.image.take() {
                                Some(ui.ctx().load_texture(
                                    asset.key.path.to_string_lossy(),
                                    image,
                                    egui::TextureOptions::LINEAR,
                                ))
                            } else {
                                previous.and_then(|p| {
                                    asset.error = p.asset.error.clone();
                                    p.texture.take()
                                })
                            };
                            Entry { asset, texture }
                        })
                        .collect();
                    self.selected = selected
                        .and_then(|path| self.entries.iter().position(|e| e.asset.key.path == path))
                        .unwrap_or(self.selected)
                        .min(self.entries.len().saturating_sub(1));
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
        if ui.input(|i| i.pointer.any_pressed()) {
            self.refresh_selected = false;
        }
        let mut force = false;
        actions.retain(|control| {
            match control.as_str() {
                "DPadUp" | "LeftStickUp" if self.selected < self.columns => {
                    self.refresh_selected = true
                }
                "DPadDown" | "LeftStickDown" if self.refresh_selected => {
                    self.refresh_selected = false
                }
                "South" if self.refresh_selected || self.entries.is_empty() => force = true,
                _ => return !self.refresh_selected,
            }
            false
        });
        ui.horizontal(|ui| {
            ui.heading("Recordings");
            ui.label(format!("{} captures", self.entries.len()));
            force |= ui
                .add(
                    egui::Button::new("Refresh")
                        .selected(self.refresh_selected || self.entries.is_empty()),
                )
                .clicked();
            if self.pending.is_some() {
                ui.spinner();
            }
        });
        if force
            || self
                .refreshed
                .is_none_or(|t| t.elapsed() > Duration::from_secs(3))
        {
            self.refresh(root, ui.ctx(), force);
        }
        if let Some(error) = &self.error {
            ui.colored_label(egui::Color32::LIGHT_RED, error);
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        if self.entries.is_empty() {
            ui.add_space(30.);
            ui.label("Your in-game screenshots and videos will appear here.");
            return;
        }
        let mut open = None;
        let mut share = None;
        let mut delete = None;
        let native_sharing = self.share.available();
        for action in actions {
            if action == "South" {
                open = self
                    .entries
                    .get(self.selected)
                    .map(|e| e.asset.key.path.clone());
            } else if action == "West" {
                delete = self
                    .entries
                    .get(self.selected)
                    .map(|e| e.asset.key.path.clone());
            } else if action == "East" && native_sharing {
                share = self
                    .entries
                    .get(self.selected)
                    .map(|e| e.asset.key.path.clone());
            } else if let Some(next) = crate::deck_navigation::next_index(
                self.selected,
                self.entries.len(),
                self.columns,
                &action,
            ) {
                self.scroll |= next != self.selected;
                self.selected = next;
            }
        }
        let size = Vec2::new(220., 176.);
        let gap = 12.;
        self.columns = ((ui.available_width() + gap) / (size.x + gap))
            .floor()
            .max(1.) as usize;
        egui::ScrollArea::vertical()
            .id_source("recordings_scroll")
            .show(ui, |ui| {
                egui::Grid::new("recordings_grid")
                    .num_columns(self.columns)
                    .spacing(Vec2::splat(gap))
                    .show(ui, |ui| {
                        for (index, entry) in self.entries.iter().enumerate() {
                            let (rect, response) =
                                ui.allocate_exact_size(size, egui::Sense::click());
                            if index == self.selected && self.scroll {
                                ui.scroll_to_rect(rect, Some(egui::Align::Center));
                                self.scroll = false;
                            }
                            ui.painter().rect(
                                rect,
                                8.,
                                egui::Color32::from_rgb(28, 29, 32),
                                egui::Stroke::new(
                                    if index == self.selected && !self.refresh_selected {
                                        2.
                                    } else {
                                        1.
                                    },
                                    if index == self.selected && !self.refresh_selected {
                                        egui::Color32::LIGHT_BLUE
                                    } else {
                                        egui::Color32::GRAY
                                    },
                                ),
                            );
                            let view = egui::Rect::from_min_size(
                                rect.min + Vec2::splat(6.),
                                Vec2::new(size.x - 12., 120.),
                            );
                            if let Some(texture) = &entry.texture {
                                let d = texture.size_vec2();
                                let scale = (view.width() / d.x).min(view.height() / d.y);
                                ui.painter().image(
                                    texture.id(),
                                    egui::Rect::from_center_size(view.center(), d * scale),
                                    egui::Rect::from_min_max(
                                        egui::Pos2::ZERO,
                                        egui::Pos2::new(1., 1.),
                                    ),
                                    egui::Color32::WHITE,
                                );
                            } else {
                                ui.painter().text(
                                    view.center(),
                                    egui::Align2::CENTER_CENTER,
                                    if entry.asset.video { "VIDEO" } else { "IMAGE" },
                                    egui::FontId::proportional(20.),
                                    egui::Color32::GRAY,
                                );
                            }
                            let label = entry
                                .asset
                                .key
                                .path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy();
                            let mut child = ui.child_ui(
                                egui::Rect::from_min_max(
                                    egui::pos2(rect.left() + 8., rect.top() + 132.),
                                    rect.max - Vec2::splat(6.),
                                ),
                                egui::Layout::top_down(egui::Align::Min),
                            );
                            child.add(egui::Label::new(label.as_ref()).truncate(true));
                            child.horizontal(|ui| {
                                ui.small(if entry.asset.video {
                                    "▶ VIDEO"
                                } else {
                                    "SCREENSHOT"
                                });
                                if native_sharing && ui.small_button("Share").clicked() {
                                    share = Some(entry.asset.key.path.clone());
                                }
                                if ui.small_button("Delete").clicked() {
                                    delete = Some(entry.asset.key.path.clone());
                                }
                            });
                            let response = response.on_hover_text(
                                entry.asset.error.clone().unwrap_or_else(|| {
                                    crate::controller_labels::text(
                                        ui.ctx(),
                                        "Double-click or press {South} to open",
                                    )
                                }),
                            );
                            if response.clicked() {
                                self.selected = index;
                            }
                            if response.double_clicked() {
                                self.selected = index;
                                open = Some(entry.asset.key.path.clone());
                            }
                            if (index + 1) % self.columns == 0 {
                                ui.end_row();
                            }
                        }
                    });
            });
        if let Some(path) = delete {
            self.delete = Some(path);
            self.delete_confirm = false;
            ui.ctx().request_repaint();
        } else if let Some(path) = share {
            if let Err(error) = self.share.share(&path) {
                self.error = Some(error);
            }
        } else if let Some(path) = open {
            self.open(path, ui.ctx());
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controller_delete_requires_confirmation_and_back_cancels() {
        let root = std::env::temp_dir().join(format!(
            "pockethle-controller-delete-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let capture = root.join("capture.mp4");
        std::fs::write(&capture, b"capture").unwrap();
        let mut gallery = Gallery {
            entries: vec![Entry {
                asset: Asset {
                    key: Key {
                        path: capture.clone(),
                        modified: 0,
                        size: 7,
                    },
                    video: true,
                    image: None,
                    error: None,
                },
                texture: None,
            }],
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let draw = |gallery: &mut Gallery, actions: &[&str]| {
            gallery.refreshed = Some(Instant::now());
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    gallery.show(ui, &root, actions.iter().map(|s| (*s).into()).collect());
                });
            });
        };
        draw(&mut gallery, &["RightThumb"]);
        assert!(gallery.delete.is_none(), "old R3 shortcut must be removed");
        draw(&mut gallery, &["West"]);
        assert_eq!(gallery.delete.as_ref(), Some(&capture));
        assert!(capture.exists());
        assert!(!gallery.delete_confirm, "Cancel is selected by default");
        draw(&mut gallery, &["North"]);
        assert!(gallery.delete.is_none());
        assert!(capture.exists());
        draw(&mut gallery, &["West"]);
        draw(&mut gallery, &["South"]);
        assert!(gallery.delete.is_none());
        assert!(capture.exists(), "default confirmation must cancel");
        gallery.open(capture.clone(), &ctx);
        draw(&mut gallery, &["North"]);
        assert!(gallery.player.is_none());
        assert!(
            gallery.delete.is_none(),
            "Back in the viewer must only close it"
        );
        assert!(capture.exists());
        draw(&mut gallery, &["West"]);
        draw(&mut gallery, &["DPadDown", "DPadDown", "South"]);
        assert!(!capture.exists());
        assert!(gallery.entries.is_empty());
        assert!(gallery.delete.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn supported_media_only() {
        assert_eq!(media_kind(Path::new("game.PNG")), Some(false));
        assert_eq!(media_kind(Path::new("game.MP4")), Some(true));
        assert_eq!(media_kind(Path::new("game.avi")), Some(true));
        assert_eq!(media_kind(Path::new("game.exe")), None);
        assert_eq!(media_kind(Path::new("game.tmp")), None);
    }
    #[test]
    fn catalogue_reads_both_folders_and_reuses_unchanged_thumbnails() {
        let root = std::env::temp_dir().join(format!(
            "pockethle-gallery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("screenshots")).unwrap();
        std::fs::create_dir_all(root.join("recordings")).unwrap();
        image::RgbImage::from_pixel(8, 6, image::Rgb([255, 0, 0]))
            .save(root.join("screenshots/frame.PNG"))
            .unwrap();
        std::fs::write(root.join("recordings/clip.mp4"), b"incomplete capture").unwrap();
        std::fs::write(root.join("recordings/ignore.txt"), b"ignore").unwrap();
        let first = scan(&root, &HashSet::new()).unwrap();
        assert_eq!(first.len(), 2);
        let screenshot = first.iter().find(|a| !a.video).unwrap();
        assert_eq!(screenshot.image.as_ref().unwrap().size, [240, 180]);
        assert_eq!(
            screenshot.image.as_ref().unwrap().pixels[0],
            egui::Color32::RED
        );
        assert!(first.iter().find(|a| a.video).unwrap().error.is_some());
        let known = first.iter().map(|a| a.key.clone()).collect();
        let cached = scan(&root, &known).unwrap();
        assert!(cached
            .iter()
            .all(|a| a.image.is_none() && a.error.is_none()));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn deleting_a_capture_preserves_other_files_and_clears_cached_selection() {
        let root = std::env::temp_dir().join(format!("pockethle-delete-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let capture = root.join("capture.mp4");
        let other = root.join("other.png");
        std::fs::write(&capture, b"capture").unwrap();
        std::fs::write(&other, b"keep").unwrap();
        let mut gallery = Gallery {
            delete: Some(capture.clone()),
            ..Default::default()
        };
        assert!(capture.exists());
        assert!(!gallery.delete_confirm);
        gallery.delete_capture();
        assert!(!capture.exists());
        assert_eq!(std::fs::read(&other).unwrap(), b"keep");
        assert!(gallery.delete.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}
