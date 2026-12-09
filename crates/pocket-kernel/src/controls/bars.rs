//! Native status/rebar state owns copied labels and borrows child HWNDs.
use super::*;
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NativeStatus {
    pub base: crate::StatusBar,
    pub simple: bool,
}
impl Default for NativeStatus {
    fn default() -> Self {
        Self {
            base: crate::StatusBar {
                parent: 0,
                height: crate::StatusBar::DEFAULT_HEIGHT,
                part_edges: vec![-1],
                part_text: Vec::new(),
                dirty: true,
            },
            simple: false,
        }
    }
}
impl std::ops::Deref for NativeStatus {
    type Target = crate::StatusBar;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
impl std::ops::DerefMut for NativeStatus {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.base
    }
}
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RebarBand {
    pub info: [u32; 19],
    pub text: Vec<u16>,
    pub rect: [i32; 4],
}
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RebarState {
    pub bands: Vec<RebarBand>,
    pub command_bands: bool,
    /// Borrowed image-list identity; image pixels stay in GDI.
    #[serde(skip)]
    pub image_list: u32,
}
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub status: std::collections::BTreeMap<u32, NativeStatus>,
    pub rebars: std::collections::BTreeMap<u32, RebarState>,
}
impl RebarBand {
    pub fn header_width(&self, image_width: i32) -> i32 {
        let explicit = if self.info[1] & 1024 != 0 {
            self.info[18].min(4096) as i32
        } else {
            0
        };
        let text = if self.text.is_empty() {
            0
        } else {
            crate::text::layout(None, &self.text)
                .width
                .saturating_add(8)
        };
        explicit
            .max(
                text.saturating_add(if self.info[1] & 8 != 0 && self.info[7] != u32::MAX {
                    image_width.saturating_add(4)
                } else {
                    0
                }),
            )
            .saturating_add(if self.info[2] & 0x100 != 0 { 0 } else { 6 })
    }
}
impl ChildWindow {
    pub(super) fn render_native_status(&self, s: &mut Surface<'_>) {
        let bar = &self.status_bar;
        if bar.simple {
            let single = crate::StatusBar {
                parent: bar.parent,
                height: self.h,
                part_edges: vec![-1],
                part_text: vec![bar.part_text.get(255).cloned().unwrap_or_default()],
                dirty: true,
            };
            single.render_at(
                s,
                self.x,
                self.y,
                self.w,
                self.h,
                self.background_color
                    .map(crate::framebuffer::colorref_to_rgb565),
            );
        } else {
            bar.base.render_at(
                s,
                self.x,
                self.y,
                self.w,
                self.h,
                self.background_color
                    .map(crate::framebuffer::colorref_to_rgb565),
            );
        }
    }
    pub(super) fn render_rebar(&self, s: &mut Surface<'_>, gdi: Option<&crate::gdi::GdiState>) {
        let list = gdi.and_then(|g| g.image_lists.get(&self.rebar.image_list));
        let image_width = list.map_or(0, |l| l.width.min(4096) as i32);
        s.fill_rect(self.x, self.y, self.w, self.h, Self::FACE);
        for b in &self.rebar.bands {
            if b.info[2] & 8 != 0 {
                continue;
            }
            let x = self.x.saturating_add(b.rect[0]);
            let y = self.y.saturating_add(b.rect[1]);
            let header = b
                .header_width(image_width)
                .min(b.rect[2].saturating_sub(b.rect[0]))
                .max(0);
            let clip = [
                x,
                y,
                x.saturating_add(header),
                y.saturating_add(b.rect[3].saturating_sub(b.rect[1])),
            ];
            if b.info[1] & 2 != 0 {
                s.fill_rect(
                    x,
                    y,
                    b.rect[2] - b.rect[0],
                    b.rect[3] - b.rect[1],
                    crate::framebuffer::colorref_to_rgb565(b.info[4]),
                );
            }
            let grip = if b.info[2] & 0x100 != 0 { 0 } else { 6 };
            if grip != 0 && header >= 6 {
                for dx in [2, 4] {
                    crate::gdi_frame::draw_edge(
                        s,
                        [x + dx, y + 3, x + dx + 2, clip[3].saturating_sub(3)],
                        5,
                        15,
                    );
                }
            }
            let image = list.and_then(|l| {
                (b.info[1] & 8 != 0)
                    .then(|| usize::try_from(b.info[7]).ok().and_then(|i| l.image(i, 0)))
                    .flatten()
            });
            if let (Some(list), Some(image)) = (list, image.as_ref()) {
                image.draw(
                    s,
                    x.saturating_add(grip + 2),
                    y.saturating_add((clip[3] - y - list.height as i32) / 2),
                    list.width,
                    list.height,
                    clip,
                );
            }
            if !b.text.is_empty() {
                let t = crate::text::layout(None, &b.text);
                t.draw(
                    s,
                    x.saturating_add(grip + 3 + if image.is_some() { image_width + 4 } else { 0 }),
                    y.saturating_add((b.rect[3].saturating_sub(b.rect[1]) - t.height) / 2),
                    if b.info[1] & 2 != 0 {
                        crate::framebuffer::colorref_to_rgb565(b.info[3])
                    } else {
                        Self::TEXT
                    },
                    clip,
                );
            }
        }
    }
}
impl Controls {
    pub fn snapshot_bars(&self) -> Snapshot {
        let mut s = Snapshot::default();
        for c in &self.children {
            match c.class {
                ControlClass::StatusBar => {
                    s.status.insert(c.hwnd, c.status_bar.clone());
                }
                ControlClass::Rebar => {
                    s.rebars.insert(c.hwnd, c.rebar.clone());
                }
                _ => (),
            }
        }
        s
    }
    pub fn restore_bars(&mut self, s: Snapshot) {
        for (h, b) in s.status {
            if let Some(c) = self.get_mut(h) {
                c.status_bar = b;
            }
        }
        for (h, b) in s.rebars {
            if let Some(c) = self.get_mut(h) {
                c.rebar = b;
            }
        }
    }
    pub fn validate_bars(&self, s: &Snapshot) -> Result<(), String> {
        if self
            .children
            .iter()
            .filter(|c| c.class == ControlClass::StatusBar)
            .count()
            != s.status.len()
            || self
                .children
                .iter()
                .filter(|c| c.class == ControlClass::Rebar)
                .count()
                != s.rebars.len()
        {
            return Err("checkpoint lacks native bar state".into());
        }
        for (h, b) in &s.status {
            if self
                .get(*h)
                .is_none_or(|c| c.class != ControlClass::StatusBar)
                || b.part_edges.len() > 256
                || b.part_text.len() > 256
                || b.part_text.iter().any(|t| t.len() > 16384)
                || !(0..=2052).contains(&b.height)
            {
                return Err("invalid checkpoint status bar".into());
            }
        }
        for (h, b) in &s.rebars {
            let mut children = std::collections::HashSet::new();
            if self.get(*h).is_none_or(|c| c.class != ControlClass::Rebar)
                || b.bands.len() > 256
                || b.bands.iter().any(|b| {
                    !(56..=76).contains(&b.info[0])
                        || !b.info[0].is_multiple_of(4)
                        || b.info[5] != 0
                        || b.info[6] != 0
                        || b.info[2] & !0x13f != 0
                        || b.rect[2] < b.rect[0]
                        || b.rect[3] < b.rect[1]
                        || i64::from(b.rect[2]) - i64::from(b.rect[0]) > 65536
                        || i64::from(b.rect[3]) - i64::from(b.rect[1]) > 1048576
                        || b.text.len() > 4096
                        || (b.info[8] != 0
                            && (self.get(b.info[8]).is_none_or(|c| c.parent != *h)
                                || !children.insert(b.info[8])))
                })
            {
                return Err("invalid checkpoint rebar".into());
            }
        }
        Ok(())
    }
}

/// Additive CE bar metadata. Existing control and toolbar records keep their
/// schemas; neither resources nor guest string pointers are duplicated here.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Extensions {
    pub rebar_images: std::collections::BTreeMap<u32, u32>,
    pub toolbar_help: std::collections::BTreeMap<u32, Vec<Vec<u16>>>,
}
impl Extensions {
    pub fn capture(controls: &Controls, gdi: &crate::gdi::GdiState) -> Self {
        let mut state = Self::default();
        for h in controls.window_handles() {
            let Some(c) = controls.get(h) else {
                continue;
            };
            if c.class == ControlClass::Rebar && c.rebar.image_list != 0 {
                state.rebar_images.insert(h, c.rebar.image_list);
            }
            if c.class == ControlClass::Toolbar && !c.toolbar.tooltips.is_empty() {
                state.toolbar_help.insert(h, c.toolbar.tooltips.clone());
            }
        }
        for (&h, t) in &gdi.shell_toolbars {
            if !t.state.tooltips.is_empty() {
                state.toolbar_help.insert(h, t.state.tooltips.clone());
            }
        }
        state
    }
    pub fn validate(
        &self,
        controls: &Controls,
        shell: &std::collections::HashMap<u32, crate::shell_menu::Toolbar>,
    ) -> Result<(), String> {
        if self.rebar_images.len() > 4096 || self.toolbar_help.len() > 4096 {
            return Err("checkpoint bar extension quota".into());
        }
        if self.rebar_images.keys().any(|h| {
            controls
                .get(*h)
                .is_none_or(|c| c.class != ControlClass::Rebar)
        }) {
            return Err("checkpoint rebar image list has no owner".into());
        }
        for (h, text) in &self.toolbar_help {
            if (controls
                .get(*h)
                .is_none_or(|c| c.class != ControlClass::Toolbar)
                && !shell.contains_key(h))
                || text.len() > 4096
                || text.iter().any(|t| t.len() > 4096)
                || text.iter().map(Vec::len).sum::<usize>() > 65536
            {
                return Err("invalid checkpoint toolbar help".into());
            }
        }
        Ok(())
    }
    pub fn restore(self, controls: &mut Controls, gdi: &mut crate::gdi::GdiState) {
        for (h, image) in self.rebar_images {
            if let Some(c) = controls.get_mut(h) {
                c.rebar.image_list = image;
            }
        }
        for (h, text) in self.toolbar_help {
            if let Some(c) = controls.get_mut(h) {
                c.toolbar.tooltips = text.clone();
            }
            if let Some(t) = gdi.shell_toolbars.get_mut(&h) {
                t.state.tooltips = text;
            }
        }
    }
}

/// Copied toolbar labels, stored separately from historical control records.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ToolbarLabels(
    std::collections::BTreeMap<u32, std::collections::BTreeMap<usize, Vec<u16>>>,
);

impl ToolbarLabels {
    pub fn capture(controls: &Controls) -> Self {
        Self(
            controls
                .window_handles()
                .into_iter()
                .filter_map(|h| {
                    let toolbar = &controls.get(h)?.toolbar;
                    (!toolbar.labels.is_empty()).then(|| (h, toolbar.labels.clone()))
                })
                .collect(),
        )
    }

    pub fn validate(&self, controls: &Controls) -> Result<(), String> {
        if self.0.len() > 4096 {
            return Err("checkpoint toolbar label quota".into());
        }
        for (&h, labels) in &self.0 {
            let Some(control) = controls.get(h).filter(|c| c.class == ControlClass::Toolbar) else {
                return Err("checkpoint toolbar labels have no owner".into());
            };
            if labels
                .iter()
                .any(|(&index, text)| index >= control.toolbar.buttons.len() || text.len() > 4096)
                || labels.values().map(Vec::len).sum::<usize>() > 65536
            {
                return Err("invalid checkpoint toolbar labels".into());
            }
        }
        Ok(())
    }

    pub fn restore(self, controls: &mut Controls) {
        for (h, labels) in self.0 {
            if let Some(control) = controls.get_mut(h) {
                control.toolbar.labels = labels;
            }
        }
    }
}
