//! Pocket PC shell command bars. Resource ownership and commands stay with the guest.
pub const MAX_POPUP_PIXELS: u64 = 4 * 1024 * 1024;
use crate::{
    gdi::{GdiState, Surface, STOCK_SYSTEM_FONT},
    text, InputEvent, MenuItem,
};
use std::collections::HashMap;
pub const TRACKING_HANDLE: u32 = 0xfffffff0;
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum MenuCallback {
    Initialize,
    Measure { menu: u32, index: usize },
    Draw { dc: u32, saved: u32 },
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PopupLayout {
    pub menu: u32,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub selected: usize,
    pub rows: Vec<(usize, [i32; 4])>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MenuPaint {
    pub layout: PopupLayout,
    pub items: Vec<MenuItem>,
    pub states: Vec<u32>,
    pub dc: u32,
    pub bitmap: u32,
    pub next: usize,
    pub ready: bool,
}
pub enum PopupPresentation<'a> {
    Standard,
    Pending,
    OwnerDraw(&'a MenuPaint),
}
impl MenuPaint {
    /// A completed paint can cover a selection change while the new rows draw.
    pub fn covers(&self, layout: &PopupLayout, items: &[MenuItem]) -> bool {
        self.ready
            && self.layout.menu == layout.menu
            && self.layout.left == layout.left
            && self.layout.top == layout.top
            && self.layout.width == layout.width
            && self.layout.height == layout.height
            && self.layout.rows == layout.rows
            && self.items == items
    }
}
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct MenuDrawing {
    pub callback: Option<MenuCallback>,
    pub scratch: u32,
    pub paints: Vec<MenuPaint>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TrackingMenu {
    pub thread: usize,
    pub thunk: u32,
    pub frame: crate::GuestCallFrame,
    pub owner: u32,
    pub flags: u32,
    pub point: (i32, i32),
    pub result: Option<u32>,
    pub callback: bool,
    #[serde(skip)]
    pub drawing: MenuDrawing,
}

pub const HEIGHT: i32 = 26;
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Bar {
    #[serde(skip)]
    pub bounds: Option<[i32; 4]>,
    #[serde(skip)]
    pub close_button: bool,
    pub owner: u32,
    pub menu: u32,
    pub sip: bool,
    pub background: u16,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Popup {
    menu: u32,
    selected: usize,
    first: usize,
}
/// Toolbar records own their resource-loaded strips; caller HBITMAPs stay borrowed.
/// Labels live in the menu projection, never as retained guest text pointers.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Toolbar {
    pub state: crate::controls::ToolbarState,
    pub owned_bitmaps: Vec<u32>,
    pub strings: Vec<Vec<u16>>,
}
impl Toolbar {
    pub fn validate(&self, gdi: &GdiState, projected_items: usize) -> Result<(), String> {
        let state = &self.state;
        if self.strings.len() > 4096 || self.strings.iter().any(|s| s.len() > 4096) {
            return Err("invalid saved toolbar string pool".into());
        }
        let dimensions = [
            state.button_size.0,
            state.button_size.1,
            state.bitmap_size.0,
            state.bitmap_size.1,
        ];
        if !state.valid_help() {
            return Err("invalid saved toolbar help text".into());
        }
        if state.buttons.len() != projected_items
            || state.buttons.len() > 4096
            || state.bitmaps.len() > 4096
            || dimensions.iter().any(|&v| !(1..=4096).contains(&v))
            || state.pressed.is_some_and(|i| i >= state.buttons.len())
        {
            return Err("invalid saved shell toolbar".into());
        }
        let mut images = 0u32;
        for &(bitmap, count) in &state.bitmaps {
            images = images
                .checked_add(count)
                .filter(|&n| n <= 4096)
                .ok_or("invalid saved toolbar image count")?;
            if count == 0 || gdi.bitmap(bitmap).is_none() {
                return Err("missing saved toolbar bitmap".into());
            }
        }
        let mut owned = std::collections::HashSet::new();
        for &bitmap in &self.owned_bitmaps {
            if !owned.insert(bitmap)
                || !state.bitmaps.iter().any(|b| b.0 == bitmap)
                || crate::gdi::is_stock_handle(bitmap)
            {
                return Err("invalid saved toolbar bitmap ownership".into());
            }
        }
        Ok(())
    }
}
/// Explicit shell z-order requests override automatic native-window coverage.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TaskbarVisibility {
    #[default]
    Automatic,
    Shown,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
enum Adornment {
    Close,
    Ok,
    Help,
}

#[derive(Debug, Clone, Default, Hash, serde::Serialize, serde::Deserialize)]
pub struct CommandBarAdornments {
    buttons: std::collections::BTreeMap<u32, (bool, bool)>,
    pressed: Option<Adornment>,
}

impl CommandBarAdornments {
    pub fn validate(&self, layouts: &Layouts) -> Result<(), String> {
        if self.buttons.len() > 4096
            || self.buttons.iter().any(|(bar, &(ok, help))| {
                !(ok || help) || !layouts.bars.get(bar).is_some_and(|(_, close)| *close)
            })
            || self.pressed.is_some_and(|button| {
                !layouts
                    .close_capture
                    .is_some_and(|bar| self.extra_buttons(bar).any(|b| b == button))
            })
        {
            return Err("invalid checkpoint command bar adornments".into());
        }
        Ok(())
    }

    fn extra_buttons(&self, handle: u32) -> impl Iterator<Item = Adornment> {
        let (ok, help) = self.buttons.get(&handle).copied().unwrap_or_default();
        [ok.then_some(Adornment::Ok), help.then_some(Adornment::Help)]
            .into_iter()
            .flatten()
    }
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct ShellMenus {
    pub bars: HashMap<u32, Bar>,
    pub tracking: Option<TrackingMenu>,
    pub taskbar_visibility: TaskbarVisibility,
    pub gx_fullscreen: bool,
    pub taskbar_captured: bool,
    pub start_icon_hidden: bool,
    pub sip_button_hidden: bool,
    #[serde(skip)]
    pub measurements: HashMap<(u32, usize), (u32, u32)>,
    active: u32,
    column: usize,
    path: Vec<Popup>,
    captured: bool,
    #[serde(skip)]
    pub close_capture: Option<u32>,
    #[serde(skip)]
    pub command_bar_adornments: CommandBarAdornments,
}
#[derive(Debug, PartialEq)]
pub enum Action {
    Consumed,
    Command(u32, u32),
    Sip,
    Close(u32),
    Open(u32, u32),
}
fn label(item: &MenuItem) -> Vec<u16> {
    item.text
        .iter()
        .copied()
        .take_while(|c| *c != 9)
        .filter(|c| *c != 38)
        .collect()
}
fn enabled(item: &MenuItem, menu: u32, states: &HashMap<u32, HashMap<u32, u32>>) -> bool {
    item.kind & 0x800 == 0
        && states
            .get(&menu)
            .and_then(|m| m.get(&item.id))
            .copied()
            .unwrap_or(0)
            & 3
            == 0
}
impl ShellMenus {
    pub fn bounds(&self, handle: u32, width: i32, height: i32) -> [i32; 4] {
        self.bars
            .get(&handle)
            .and_then(|b| b.bounds)
            .unwrap_or([0, height - HEIGHT, width, height])
    }
    pub fn set_command_bar_adornments(&mut self, handle: u32, ok: bool, help: bool) {
        if let Some(bar) = self.bars.get_mut(&handle) {
            bar.close_button = true;
            if ok || help {
                self.command_bar_adornments
                    .buttons
                    .insert(handle, (ok, help));
            } else {
                self.command_bar_adornments.buttons.remove(&handle);
            }
            if self.close_capture == Some(handle) {
                self.close_capture = None;
                self.command_bar_adornments.pressed = None;
            }
        }
    }

    fn adornment_count(&self, handle: u32) -> i32 {
        if self.bars.get(&handle).is_some_and(|b| b.close_button) {
            1 + self.command_bar_adornments.extra_buttons(handle).count() as i32
        } else {
            0
        }
    }

    fn adornment_rects(&self, handle: u32) -> impl Iterator<Item = (Adornment, [i32; 4])> + '_ {
        let bounds = self
            .bars
            .get(&handle)
            .filter(|b| b.close_button)
            .and_then(|b| b.bounds);
        bounds.into_iter().flat_map(move |r| {
            let size = (r[3] - r[1] - 6).min(18).min(r[2] - r[0] - 6);
            std::iter::once(Adornment::Close)
                .chain(self.command_bar_adornments.extra_buttons(handle))
                .enumerate()
                .filter_map(move |(index, button)| {
                    let right = r[2] - 3 - index as i32 * (size + 3);
                    (size > 0 && right - size >= r[0])
                        .then_some((button, [right - size, r[1] + 3, right, r[1] + 3 + size]))
                })
        })
    }

    pub(crate) fn hits_bar(&self, handle: u32, x: i32, y: i32) -> bool {
        let Some(bar) = self.bars.get(&handle) else {
            return false;
        };
        if bar.menu == 0 && !bar.sip {
            self.adornment_rects(handle)
                .any(|(_, rect)| crate::windowing::contains(rect, x, y))
        } else {
            bar.bounds
                .is_some_and(|rect| crate::windowing::contains(rect, x, y))
        }
    }

    pub fn render_taskbar(
        &self,
        surface: &mut Surface<'_>,
        caption: &str,
        dialog: Option<&crate::controls::DialogPanel>,
    ) {
        let (width, height) = surface.dimensions();
        let width = width as i32;
        for y in 0..HEIGHT {
            let shade = (5 + y / 5) as u16;
            surface.fill_rect(
                0,
                y,
                width,
                1,
                (shade << 11) | ((shade + 7) << 5) | (shade + 12),
            );
        }
        // Decode the original application icon once, then scale at presentation.
        static ICON: std::sync::OnceLock<Option<(u32, u32, Vec<u8>)>> = std::sync::OnceLock::new();
        if let Some((iw, ih, bytes)) = ICON.get_or_init(|| {
            let decoder = png::Decoder::new(std::io::Cursor::new(include_bytes!(
                "../assets/pockethle_logo.png"
            )));
            let mut reader = decoder.read_info().ok()?;
            let mut bytes = vec![0; reader.output_buffer_size()];
            let info = reader.next_frame(&mut bytes).ok()?;
            if info.color_type != png::ColorType::Rgba {
                return None;
            }
            bytes.truncate(info.buffer_size());
            Some((info.width, info.height, bytes))
        }) {
            for y in 0..20u32 {
                for x in 0..20u32 {
                    let i = (((y * ih / 20) * iw + x * iw / 20) * 4) as usize;
                    let alpha = u32::from(bytes[i + 3]);
                    if alpha == 0 {
                        continue;
                    }
                    let px = 5 + x as i32;
                    let py = (HEIGHT - 20) / 2 + y as i32;
                    if px >= width || py >= height as i32 {
                        continue;
                    }
                    let offset = (py as usize * width as usize + px as usize) * 2;
                    let old = u16::from_le_bytes(
                        surface.pixels()[offset..offset + 2].try_into().unwrap(),
                    );
                    let bg = [
                        u32::from(old >> 11) * 255 / 31,
                        u32::from((old >> 5) & 63) * 255 / 63,
                        u32::from(old & 31) * 255 / 31,
                    ];
                    let c: [u8; 3] = std::array::from_fn(|n| {
                        ((u32::from(bytes[i + n]) * alpha + bg[n] * (255 - alpha)) / 255) as u8
                    });
                    surface.put_pixel(px, py, crate::framebuffer::pack_rgb565(c[0], c[1], c[2]));
                }
            }
        }
        let title_font = crate::gdi::Font::new(-12);
        let title = text::layout(
            Some(&title_font),
            &caption.encode_utf16().collect::<Vec<_>>(),
        );
        let title_right = dialog
            .and_then(|panel| panel.help_box().or_else(|| panel.ok_box()))
            .map_or(width - 5, |(left, ..)| left - 4);
        let title_clip = [30, 0, title_right.max(30), HEIGHT];
        title.draw(surface, 30, (HEIGHT - title.height) / 2, 0xffff, title_clip);
        if let Some(dialog) = dialog {
            dialog.render_caption_buttons(surface);
        }
        surface.fill_rect(0, HEIGHT - 1, width, 1, 0x3d5b);
    }

    /// End only this bar's popup tracking before its owned menu state disappears.
    pub fn remove_bar(&mut self, handle: u32) -> Option<Bar> {
        if self.active == handle || self.close_capture == Some(handle) {
            self.close();
            self.captured = false;
        }
        self.command_bar_adornments.buttons.remove(&handle);
        self.bars.remove(&handle)
    }
    pub fn close(&mut self) {
        self.close_capture = None;
        self.command_bar_adornments.pressed = None;
        if let Some(t) = self.tracking.as_mut() {
            t.result.get_or_insert(0);
        }
        self.path.clear();
        self.active = 0;
    }
    pub fn begin_tracking(&mut self, tracking: TrackingMenu, menu: u32) {
        self.close();
        self.measurements.clear();
        self.bars.insert(
            TRACKING_HANDLE,
            Bar {
                bounds: None,
                close_button: false,
                owner: tracking.owner,
                menu: 0,
                sip: false,
                background: crate::framebuffer::colorref_to_rgb565(crate::gdi_frame::system_color(
                    4,
                )),
            },
        );
        self.tracking = Some(tracking);
        self.active = TRACKING_HANDLE;
        self.captured = false;
        self.path.push(Popup {
            menu,
            selected: 0,
            first: 0,
        });
    }
    /// Bounds of the deepest popup published for presentation.
    pub fn popup_bounds(
        &self,
        width: i32,
        height: i32,
        menus: &HashMap<u32, Vec<MenuItem>>,
    ) -> Option<(u32, (i32, i32, i32, i32))> {
        self.popup_presentation(width, height, menus)
            .into_iter()
            .rfind(|(_, presentation)| !matches!(presentation, PopupPresentation::Pending))
            .map(|(p, _)| (p.menu, (p.left, p.top, p.width, p.height)))
    }
    pub fn active_popup(&self) -> Option<(u32, usize, usize)> {
        self.path.last().map(|p| (p.menu, p.selected, p.first))
    }
    pub fn active_handle(&self) -> Option<u32> {
        (!self.path.is_empty()).then_some(self.active)
    }
    pub fn popup_layout(
        &self,
        width: i32,
        height: i32,
        menus: &HashMap<u32, Vec<MenuItem>>,
    ) -> Option<PopupLayout> {
        self.popup_layouts(width, height, menus).pop()
    }

    /// Keep compositor bounds and rendered pixels on the same publication.
    pub fn popup_presentation(
        &self,
        width: i32,
        height: i32,
        menus: &HashMap<u32, Vec<MenuItem>>,
    ) -> Vec<(PopupLayout, PopupPresentation<'_>)> {
        self.popup_layouts(width, height, menus)
            .into_iter()
            .filter_map(|mut layout| {
                let items = menus.get(&layout.menu)?;
                let presentation = match &self.tracking {
                    Some(tracking) if items.iter().any(|item| item.kind & 0x100 != 0) => {
                        let paint = tracking
                            .drawing
                            .paints
                            .iter()
                            .find(|paint| paint.covers(&layout, items));
                        if let Some(paint) = paint {
                            layout.selected = paint.layout.selected;
                            PopupPresentation::OwnerDraw(paint)
                        } else {
                            PopupPresentation::Pending
                        }
                    }
                    _ => PopupPresentation::Standard,
                };
                Some((layout, presentation))
            })
            .collect()
    }

    pub fn popup_layouts(
        &self,
        width: i32,
        height: i32,
        menus: &HashMap<u32, Vec<MenuItem>>,
    ) -> Vec<PopupLayout> {
        let mut layouts: Vec<PopupLayout> = Vec::new();
        for (depth, p) in self.path.iter().enumerate() {
            let Some(items) = menus.get(&p.menu) else {
                break;
            };
            let border = 2;
            let available =
                (height - if self.tracking.is_some() { 0 } else { HEIGHT } - border * 2).max(1);
            let custom = self.tracking.is_some() && items.iter().any(|item| item.kind & 0x100 != 0);
            let w = if custom {
                (items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        self.measurements.get(&(p.menu, i)).map_or_else(
                            || (label(item).len() as i32 * 6 + 32).max(64),
                            |m| m.0 as i32,
                        )
                    })
                    .max()
                    .unwrap_or(64)
                    + border * 2)
                    .clamp(1, width.max(1))
            } else if self.tracking.is_some()
                || self
                    .bars
                    .get(&self.active)
                    .is_some_and(|b| b.bounds.is_some())
            {
                (items
                    .iter()
                    .map(|item| text::layout(None, &label(item)).width + 32)
                    .max()
                    .unwrap_or(64)
                    + border * 2)
                    .clamp(1, width.max(1))
            } else {
                width.max(1)
            };
            let mut rows = Vec::new();
            let mut used = 0;
            for (index, _) in items.iter().enumerate().skip(p.first) {
                let row_height = if custom {
                    self.measurements
                        .get(&(p.menu, index))
                        .map_or(20, |m| m.1 as i32)
                        .clamp(1, available)
                } else {
                    20
                };
                if used + row_height > available && !rows.is_empty() {
                    break;
                }
                rows.push((
                    index,
                    [
                        border,
                        border + used,
                        w - border,
                        border + used + row_height,
                    ],
                ));
                used += row_height;
            }
            let total_height = used + border * 2;
            let (left, top) = if depth > 0 {
                let parent = layouts.last().unwrap();
                let row_top = parent
                    .rows
                    .iter()
                    .find(|(index, _)| *index == parent.selected)
                    .map_or(parent.top, |(_, row)| row[1]);
                let right = parent.left + parent.width - border;
                let x = if right + w <= width {
                    right
                } else {
                    parent.left - w + border
                };
                (
                    x.clamp(0, (width - w).max(0)),
                    row_top.clamp(0, (height - total_height).max(0)),
                )
            } else if let Some(t) = &self.tracking {
                let mut x = t.point.0;
                let mut y = t.point.1;
                if t.flags & 8 != 0 {
                    x -= w;
                } else if t.flags & 4 != 0 {
                    x -= w / 2;
                }
                if t.flags & 0x20 != 0 {
                    y -= total_height;
                } else if t.flags & 0x10 != 0 {
                    y -= total_height / 2;
                }
                (
                    x.clamp(0, (width - w).max(0)),
                    y.clamp(0, (height - total_height).max(0)),
                )
            } else if let Some(r) = self.bars.get(&self.active).and_then(|b| b.bounds) {
                let offset = self
                    .titles(
                        self.active,
                        &self.bars[&self.active],
                        menus,
                        r[2] - r[0],
                        None,
                    )
                    .get(self.column)
                    .map_or(0, |t| t.0);
                (
                    offset.clamp(0, (width - w).max(0)),
                    r[3].min((height - total_height).max(0)).max(0),
                )
            } else {
                (0, height - HEIGHT - total_height)
            };
            for (_, r) in &mut rows {
                r[0] += left;
                r[2] += left;
                r[1] += top;
                r[3] += top;
            }
            layouts.push(PopupLayout {
                menu: p.menu,
                left,
                top,
                width: w,
                height: total_height,
                selected: p.selected,
                rows,
            });
        }
        layouts
    }
    fn point_row(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        menus: &HashMap<u32, Vec<MenuItem>>,
    ) -> Option<(usize, usize)> {
        self.popup_layouts(width, height, menus)
            .iter()
            .enumerate()
            .rev()
            .find_map(|(depth, layout)| {
                layout
                    .rows
                    .iter()
                    .find(|(_, r)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
                    .map(|(index, _)| (depth, *index))
            })
    }
    fn select_row(&mut self, depth: usize, index: usize, menus: &HashMap<u32, Vec<MenuItem>>) {
        let p = &self.path[depth];
        let submenu = menus
            .get(&p.menu)
            .and_then(|items| items.get(index))
            .map_or(0, |i| i.submenu);
        if p.selected != index || self.path.get(depth + 1).is_none_or(|p| p.menu != submenu) {
            self.path.truncate(depth + 1);
        }
        self.path[depth].selected = index;
    }
    fn choose_row(
        &mut self,
        depth: usize,
        menus: &HashMap<u32, Vec<MenuItem>>,
        states: &HashMap<u32, HashMap<u32, u32>>,
    ) -> Action {
        if self.path.len() > depth + 1 {
            self.path.truncate(depth + 2);
            return Action::Consumed;
        }
        self.choose(menus, states)
    }
    pub fn preferred_width(&self, handle: u32, menus: &HashMap<u32, Vec<MenuItem>>) -> i32 {
        let Some(bar) = self.bars.get(&handle) else {
            return 0;
        };
        Self::menu_title_width(menus.get(&bar.menu).map(Vec::as_slice).unwrap_or(&[]))
            + if bar.sip { 26 } else { 0 }
            + 24 * self.adornment_count(handle)
    }

    pub fn menu_title_width(items: &[MenuItem]) -> i32 {
        Self::title_widths(items, None).into_iter().sum()
    }
    fn title_widths(items: &[MenuItem], toolbar: Option<&Toolbar>) -> Vec<i32> {
        items
            .iter()
            .enumerate()
            .map(|(index, i)| {
                if let Some((state, b)) =
                    toolbar.and_then(|t| t.state.buttons.get(index).map(|b| (&t.state, b)))
                {
                    if b[2] & 8 != 0 {
                        return 0;
                    }
                    if b[2] & 0x100 != 0 {
                        return state.button_width(b);
                    }
                    if let Some(width) = crate::controls::ToolbarState::explicit_button_width(b) {
                        return width;
                    }
                }
                (label(i).len() as i32 * 6 + 10).max(24)
            })
            .collect()
    }
    fn titles(
        &self,
        handle: u32,
        bar: &Bar,
        menus: &HashMap<u32, Vec<MenuItem>>,
        width: i32,
        toolbar: Option<&Toolbar>,
    ) -> Vec<(i32, i32)> {
        let items = menus.get(&bar.menu).map(Vec::as_slice).unwrap_or(&[]);
        let offset = bar.bounds.map_or(0, |r| r[0]);
        let width = bar.bounds.map_or(width, |r| r[2] - r[0]);
        let available =
            (width - if bar.sip { 26 } else { 0 } - 24 * self.adornment_count(handle)).max(0);
        let desired = Self::title_widths(items, toolbar);
        let total: i32 = desired.iter().sum();
        let mut x = 0;
        desired
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let end = if i + 1 == desired.len() && toolbar.is_none() {
                    available
                } else if total > available {
                    desired[..=i].iter().sum::<i32>() * available / total
                } else {
                    x + d
                };
                let result = (offset.saturating_add(x), end - x);
                x = end;
                result
            })
            .collect()
    }
    pub fn item_rect(
        &self,
        handle: u32,
        index: usize,
        width: i32,
        menus: &HashMap<u32, Vec<MenuItem>>,
        toolbars: &HashMap<u32, Toolbar>,
    ) -> Option<[i32; 4]> {
        let bar = self.bars.get(&handle)?;
        let (x, w) = *self
            .titles(handle, bar, menus, width, toolbars.get(&handle))
            .get(index)?;
        let offset = bar.bounds.map_or(0, |r| r[0]);
        (w > 0).then_some([
            x - offset,
            0,
            x + w - offset,
            bar.bounds.map_or(HEIGHT, |r| r[3] - r[1]),
        ])
    }
    fn activate(
        &mut self,
        handle: u32,
        index: usize,
        menus: &HashMap<u32, Vec<MenuItem>>,
        states: &HashMap<u32, HashMap<u32, u32>>,
    ) -> Action {
        let Some(bar) = self.bars.get(&handle) else {
            return Action::Consumed;
        };
        let Some(item) = menus.get(&bar.menu).and_then(|v| v.get(index)) else {
            return Action::Consumed;
        };
        if !enabled(item, bar.menu, states) {
            return Action::Consumed;
        }
        self.active = handle;
        self.column = index;
        self.path.clear();
        if item.submenu != 0 {
            self.path.push(Popup {
                menu: item.submenu,
                selected: 0,
                first: 0,
            });
            Action::Open(bar.owner, item.submenu)
        } else {
            let a = Action::Command(bar.owner, item.id);
            self.close();
            a
        }
    }
    fn choose(
        &mut self,
        menus: &HashMap<u32, Vec<MenuItem>>,
        states: &HashMap<u32, HashMap<u32, u32>>,
    ) -> Action {
        let Some(p) = self.path.last() else {
            return Action::Consumed;
        };
        let Some(i) = menus.get(&p.menu).and_then(|v| v.get(p.selected)) else {
            return Action::Consumed;
        };
        if !enabled(i, p.menu, states) {
            return Action::Consumed;
        }
        let owner = self.bars.get(&self.active).map(|b| b.owner).unwrap_or(0);
        if i.submenu != 0 {
            if self.path.len() >= 16 {
                return Action::Consumed;
            }
            let menu = i.submenu;
            self.path.push(Popup {
                menu,
                selected: 0,
                first: 0,
            });
            Action::Open(owner, menu)
        } else {
            let a = Action::Command(owner, i.id);
            self.close();
            a
        }
    }
    pub fn input(
        &mut self,
        handle: u32,
        ev: InputEvent,
        width: i32,
        height: i32,
        menus: &HashMap<u32, Vec<MenuItem>>,
        states: &HashMap<u32, HashMap<u32, u32>>,
        toolbars: &HashMap<u32, Toolbar>,
    ) -> Option<Action> {
        let ev = match ev {
            InputEvent::MouseMessage { message, x, y, .. }
                if matches!(message, 0x204 | 0x205) && self.tracking.is_some() =>
            {
                if self.tracking.as_ref().unwrap().flags & 2 == 0 {
                    return Some(Action::Consumed);
                }
                if message == 0x204 {
                    InputEvent::PointerDown { x, y }
                } else {
                    InputEvent::PointerUp { x, y }
                }
            }
            other => other,
        };
        if !self.bars.contains_key(&handle) {
            self.close();
            return None;
        }
        if self.active != handle && self.close_capture != Some(handle) {
            self.close();
        }
        let rows = ((height - HEIGHT) / 20).max(1) as usize;
        let bar_rect = self.bars[&handle]
            .bounds
            .unwrap_or([0, height - HEIGHT, width, height]);
        if let Some(action) = self.adornment_input(handle, ev) {
            return Some(action);
        }
        if self.tracking.is_none() && self.bars[&handle].menu == 0 && !self.bars[&handle].sip {
            return None;
        }
        match ev {
            InputEvent::PointerDown { x, y } => {
                return self.menu_press(
                    handle,
                    (x.into(), y.into()),
                    (width, height),
                    bar_rect,
                    menus,
                    states,
                    toolbars,
                );
            }
            InputEvent::PointerUp { x, y } if self.captured => {
                self.captured = false;
                if (self.tracking.is_some()
                    || !crate::windowing::contains(bar_rect, i32::from(x), i32::from(y)))
                    && !self.path.is_empty()
                {
                    if let Some((depth, index)) =
                        self.point_row(i32::from(x), i32::from(y), width, height, menus)
                    {
                        self.select_row(depth, index, menus);
                        return Some(self.choose_row(depth, menus, states));
                    }
                    self.close();
                }
                return Some(Action::Consumed);
            }
            InputEvent::PointerMove { x, y } if !self.path.is_empty() => {
                if let Some((depth, index)) =
                    self.point_row(i32::from(x), i32::from(y), width, height, menus)
                {
                    self.select_row(depth, index, menus);
                    if menus
                        .get(&self.path[depth].menu)
                        .and_then(|items| items.get(index))
                        .is_some_and(|item| item.submenu != 0)
                    {
                        return Some(self.choose_row(depth, menus, states));
                    }
                }
                return Some(Action::Consumed);
            }
            InputEvent::KeyDown { vk } if !self.path.is_empty() => {
                return self.menu_key(handle, vk, rows, menus, states);
            }
            InputEvent::KeyUp { .. } if !self.path.is_empty() => return Some(Action::Consumed),
            _ => {}
        }
        None
    }

    fn adornment_input(&mut self, handle: u32, ev: InputEvent) -> Option<Action> {
        let adornment_at = |menus: &Self, x, y| {
            menus.adornment_rects(handle).find_map(|(button, rect)| {
                crate::windowing::contains(rect, i32::from(x), i32::from(y)).then_some(button)
            })
        };
        if let InputEvent::PointerDown { x, y } = ev {
            if let Some(button) = adornment_at(self, x, y).filter(|_| self.tracking.is_none()) {
                self.close();
                self.captured = false;
                self.close_capture = Some(handle);
                self.command_bar_adornments.pressed =
                    (button != Adornment::Close).then_some(button);
                return Some(Action::Consumed);
            }
        }
        if self.close_capture == Some(handle) {
            match ev {
                InputEvent::PointerUp { x, y } => {
                    self.close_capture = None;
                    let pressed = self
                        .command_bar_adornments
                        .pressed
                        .take()
                        .unwrap_or(Adornment::Close);
                    let owner = self.bars[&handle].owner;
                    return Some(if adornment_at(self, x, y) == Some(pressed) {
                        match pressed {
                            Adornment::Close => Action::Close(owner),
                            Adornment::Ok => Action::Command(owner, 1),
                            Adornment::Help => Action::Command(owner, 0x53),
                        }
                    } else {
                        Action::Consumed
                    });
                }
                InputEvent::PointerMove { .. } => return Some(Action::Consumed),
                InputEvent::PointerDown { .. } => {
                    self.close_capture = None;
                    self.command_bar_adornments.pressed = None;
                }
                _ => {}
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn menu_press(
        &mut self,
        handle: u32,
        (x, y): (i32, i32),
        (width, height): (i32, i32),
        bar_rect: [i32; 4],
        menus: &HashMap<u32, Vec<MenuItem>>,
        states: &HashMap<u32, HashMap<u32, u32>>,
        toolbars: &HashMap<u32, Toolbar>,
    ) -> Option<Action> {
        if self.tracking.is_none() && crate::windowing::contains(bar_rect, x, y) {
            self.captured = true;
            let bar = &self.bars[&handle];
            if bar.sip && x >= bar_rect[2] - 26 {
                self.close();
                return Some(Action::Sip);
            }
            let index = self
                .titles(
                    handle,
                    bar,
                    menus,
                    bar_rect[2] - bar_rect[0],
                    toolbars.get(&handle),
                )
                .iter()
                .position(|(a, w)| x >= *a && x < *a + *w);
            if index
                .is_some_and(|i| self.active == handle && self.column == i && !self.path.is_empty())
            {
                self.close();
                return Some(Action::Consumed);
            }
            return Some(
                index
                    .map(|i| self.activate(handle, i, menus, states))
                    .unwrap_or(Action::Consumed),
            );
        }
        if !self.path.is_empty() {
            self.captured = true;
            if let Some((depth, index)) = self.point_row(x, y, width, height, menus) {
                self.select_row(depth, index, menus);
                return Some(Action::Consumed);
            }
            self.close();
            return Some(Action::Consumed);
        }
        None
    }

    fn menu_key(
        &mut self,
        handle: u32,
        vk: u16,
        rows: usize,
        menus: &HashMap<u32, Vec<MenuItem>>,
        states: &HashMap<u32, HashMap<u32, u32>>,
    ) -> Option<Action> {
        match vk {
            0x1b | 0x25 if self.path.len() > 1 => {
                self.path.pop();
            }
            0x1b => {
                self.close();
            }
            0x0d | 0x20 => return Some(self.choose(menus, states)),
            0x27 if self.tracking.is_some() => {
                let p = self.path.last().unwrap();
                if menus
                    .get(&p.menu)
                    .and_then(|items| items.get(p.selected))
                    .is_some_and(|item| item.submenu != 0)
                {
                    return Some(self.choose(menus, states));
                }
            }
            0x25 | 0x27 if self.tracking.is_none() => {
                let count = menus.get(&self.bars[&handle].menu).map_or(0, Vec::len);
                if count > 0 {
                    return Some(self.activate(
                        handle,
                        (self.column + if vk == 0x25 { count - 1 } else { 1 }) % count,
                        menus,
                        states,
                    ));
                }
            }
            0x26 | 0x28 => {
                let p = self.path.last_mut().unwrap();
                let count = menus.get(&p.menu).map_or(0, Vec::len);
                if count > 0 {
                    p.selected = (p.selected + if vk == 0x26 { count - 1 } else { 1 }) % count;
                    p.first = p.first.min(p.selected);
                    if p.selected >= p.first + rows {
                        p.first = p.selected + 1 - rows;
                    }
                }
            }
            _ => {}
        }
        Some(Action::Consumed)
    }
    pub fn has_popup(&self, handle: u32) -> bool {
        self.active == handle && !self.path.is_empty()
    }

    pub fn render(
        &self,
        handle: u32,
        surface: &mut Surface<'_>,
        gdi: &GdiState,
        menus: &HashMap<u32, Vec<MenuItem>>,
        states: &HashMap<u32, HashMap<u32, u32>>,
    ) {
        self.render_bar(handle, surface, gdi, menus);
        self.render_popup(handle, surface, gdi, menus, states);
    }

    pub fn render_bar(
        &self,
        handle: u32,
        surface: &mut Surface<'_>,
        gdi: &GdiState,
        menus: &HashMap<u32, Vec<MenuItem>>,
    ) {
        self.render_bar_in(handle, surface, gdi, menus, (0, 0));
    }
    pub fn render_bar_in(
        &self,
        handle: u32,
        surface: &mut Surface<'_>,
        gdi: &GdiState,
        menus: &HashMap<u32, Vec<MenuItem>>,
        origin: (i32, i32),
    ) {
        let Some(bar) = self.bars.get(&handle) else {
            return;
        };
        let (w, h) = surface.dimensions();
        let (w, h) = (w as i32, h as i32);
        let bounds = self.bounds(handle, w, h);
        let x0 = bounds[0] - origin.0;
        let y = bounds[1] - origin.1;
        let bar_height = bounds[3] - bounds[1];
        let bar_width = bounds[2] - bounds[0];
        let font = text::selected(gdi, STOCK_SYSTEM_FONT);
        if handle != TRACKING_HANDLE {
            if bar.menu != 0 || bar.bounds.is_none() {
                surface.fill_rect(x0, y, bar_width, bar_height, bar.background);
            }
            surface.fill_rect(x0, y, bar_width, 1, 0x8410);
            if let Some(items) = menus.get(&bar.menu) {
                for (index, (item, (x, width))) in items
                    .iter()
                    .zip(self.titles(handle, bar, menus, w, gdi.shell_toolbars.get(&handle)))
                    .enumerate()
                {
                    let x = x - origin.0;
                    if width <= 0 {
                        continue;
                    }
                    let button = gdi
                        .shell_toolbars
                        .get(&handle)
                        .and_then(|t| t.state.buttons.get(index));
                    if button.is_some_and(|b| b[2] & 0x100 != 0) {
                        continue;
                    }
                    let active =
                        self.active == handle && self.column == index && !self.path.is_empty();
                    if active {
                        surface.fill_rect(x, y + 1, width, bar_height - 1, 0x0010);
                    }
                    if let (Some(toolbar), Some(button)) = (gdi.shell_toolbars.get(&handle), button)
                    {
                        toolbar
                            .state
                            .draw_image(surface, gdi, button[0], x + 4, y + 5);
                    }
                    text::layout(font.as_ref(), &label(item)).draw(
                        surface,
                        x + 5,
                        y + 7,
                        if active { 0xffff } else { 0 },
                        [x, y, x + width, y + bar_height],
                    );
                }
            }
            for (button, [left, top, right, bottom]) in self.adornment_rects(handle) {
                let rect = [
                    left - origin.0,
                    top - origin.1,
                    right - origin.0,
                    bottom - origin.1,
                ];
                let pressed = self.close_capture == Some(handle)
                    && self
                        .command_bar_adornments
                        .pressed
                        .unwrap_or(Adornment::Close)
                        == button;
                let state = if pressed { 0x200 } else { 0 };
                match button {
                    Adornment::Close => {
                        crate::gdi_frame::draw_frame_control(surface, rect, 1, state)
                    }
                    Adornment::Help => {
                        crate::gdi_frame::draw_frame_control(surface, rect, 1, state | 4)
                    }
                    Adornment::Ok => {
                        crate::gdi_frame::draw_frame_control(surface, rect, 4, state | 0x10);
                        let label = text::layout(font.as_ref(), &[b'O' as u16, b'K' as u16]);
                        label.draw(surface, rect[0] + 3, rect[1] + 3, 0, rect);
                    }
                }
            }
            if bar.sip {
                // A keyboard glyph, with a separate real SIP hit target.
                let icon_y = y + (HEIGHT - 12) / 2;
                surface.fill_rect(w - 23, icon_y, 19, 12, 0x8410);
                for row in 0..3 {
                    for col in 0..5 {
                        surface.fill_rect(w - 21 + col * 3, icon_y + 2 + row * 3, 2, 2, 0xffff);
                    }
                }
            }
        }
    }
    // Popups belong to the host presentation copy, not to guest-owned pixels.
    fn render_popup(
        &self,
        handle: u32,
        surface: &mut Surface<'_>,
        gdi: &GdiState,
        menus: &HashMap<u32, Vec<MenuItem>>,
        states: &HashMap<u32, HashMap<u32, u32>>,
    ) {
        let (w, h) = surface.dimensions();
        let (w, h) = (w as i32, h as i32);
        let font = text::selected(gdi, STOCK_SYSTEM_FONT);
        if self.active != handle {
            return;
        }
        for (layout, presentation) in self.popup_presentation(w, h, menus) {
            if matches!(presentation, PopupPresentation::Pending) {
                continue;
            }
            let Some(items) = menus.get(&layout.menu) else {
                continue;
            };
            let (left, top, w) = (layout.left, layout.top, layout.width);
            surface.fill_rect(
                left,
                top,
                w,
                layout.height,
                crate::framebuffer::colorref_to_rgb565(crate::gdi_frame::system_color(4)),
            );
            if let PopupPresentation::OwnerDraw(paint) = presentation {
                if let Some(bitmap) = gdi.bitmap(paint.bitmap) {
                    surface.blit_from_bytes(
                        left,
                        top,
                        0,
                        0,
                        bitmap.width as i32,
                        bitmap.height as i32,
                        &bitmap.pixels,
                        bitmap.width,
                        bitmap.height,
                    );
                }
            }
            for &(row, r) in &layout.rows {
                let item = &items[row];
                let yy = r[1];
                let row_height = r[3] - r[1];
                if item.kind & 0x800 != 0 && item.kind & 0x100 == 0 {
                    let y = yy + row_height / 2;
                    surface.fill_rect(
                        left + 4,
                        y,
                        w - 8,
                        1,
                        crate::framebuffer::colorref_to_rgb565(crate::gdi_frame::system_color(16)),
                    );
                    surface.fill_rect(
                        left + 4,
                        y + 1,
                        w - 8,
                        1,
                        crate::framebuffer::colorref_to_rgb565(crate::gdi_frame::system_color(20)),
                    );
                    continue;
                }
                let selected = row == layout.selected;
                if selected && item.kind & 0x100 == 0 {
                    surface.fill_rect(r[0], yy, r[2] - r[0], row_height, 0x0010);
                }
                let color = if !enabled(item, layout.menu, states) {
                    0x8410
                } else if selected {
                    0xffff
                } else {
                    0
                };
                if item.kind & 0x100 == 0 {
                    text::layout(font.as_ref(), &label(item)).draw(
                        surface,
                        left + 16,
                        yy + (row_height - text::layout(font.as_ref(), &[]).height) / 2,
                        color,
                        [left + 1, yy, left + w - 12, r[3]],
                    );
                }
                if states
                    .get(&layout.menu)
                    .and_then(|m| m.get(&item.id))
                    .copied()
                    .unwrap_or(0)
                    & 8
                    != 0
                {
                    surface.fill_rect(left + 5, yy + 8, 5, 5, color);
                }
                if item.submenu != 0 {
                    text::layout(font.as_ref(), &[62]).draw(
                        surface,
                        left + w - 10,
                        yy + (row_height - text::layout(font.as_ref(), &[]).height) / 2,
                        color,
                        [left, yy, left + w, r[3]],
                    );
                }
            }
            crate::windowing::draw_edge(
                surface,
                [left, top, left + w, top + layout.height],
                5,
                0xf,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_draw_popup_publishes_only_complete_rows_and_keeps_the_previous_selection() {
        let (mut shell, mut menus, _) = fixture();
        let items = menus.get_mut(&11).unwrap();
        items[0].kind = 0x100;
        shell.begin_tracking(
            TrackingMenu {
                thread: 0,
                thunk: 1,
                frame: crate::GuestCallFrame {
                    args: [0; 4],
                    sp: 0x1000,
                    lr: 0,
                },
                owner: 7,
                flags: 0,
                point: (240, 280),
                result: None,
                callback: false,
                drawing: MenuDrawing::default(),
            },
            11,
        );
        let layout = shell.popup_layout(240, 320, &menus).unwrap();
        assert!(shell.popup_bounds(240, 320, &menus).is_none());
        shell
            .tracking
            .as_mut()
            .unwrap()
            .drawing
            .paints
            .push(MenuPaint {
                layout,
                items: menus[&11].clone(),
                states: vec![0; 2],
                dc: 1,
                bitmap: 2,
                next: 1,
                ready: false,
            });
        assert!(shell.popup_bounds(240, 320, &menus).is_none());
        let paint = &mut shell.tracking.as_mut().unwrap().drawing.paints[0];
        paint.next = paint.layout.rows.len();
        paint.ready = true;
        assert!(shell.popup_bounds(240, 320, &menus).is_some());

        shell.path[0].selected = 1;
        assert_eq!(shell.popup_presentation(240, 320, &menus)[0].0.selected, 0);
        assert_eq!(shell.popup_layout(240, 320, &menus).unwrap().selected, 1);
        menus.get_mut(&11).unwrap()[0].id = 99;
        assert!(shell.popup_bounds(240, 320, &menus).is_none());
    }

    fn fixture() -> (
        ShellMenus,
        HashMap<u32, Vec<MenuItem>>,
        HashMap<u32, HashMap<u32, u32>>,
    ) {
        let mut shell = ShellMenus::default();
        shell.bars.insert(
            1,
            Bar {
                bounds: None,
                close_button: false,
                owner: 7,
                menu: 10,
                sip: true,
                background: 0xc618,
            },
        );
        let item = |id, text: &str, submenu| MenuItem {
            id,
            text: text.encode_utf16().collect(),
            submenu,
            ..Default::default()
        };
        let menus = HashMap::from([
            (10, vec![item(0, "&File", 11)]),
            (11, vec![item(80, "Disabled", 0), item(81, "Nested", 12)]),
            (12, vec![item(82, "Execute", 0)]),
        ]);
        let states = HashMap::from([(11, HashMap::from([(80, 3)]))]);
        (shell, menus, states)
    }
    #[test]
    fn removing_a_bar_cancels_only_its_own_popup_and_pointer_capture() {
        let (mut shell, menus, states) = fixture();
        shell.bars.insert(
            2,
            Bar {
                bounds: None,
                close_button: false,
                owner: 8,
                menu: 10,
                sip: false,
                background: 0,
            },
        );
        assert_eq!(
            shell.input(
                1,
                InputEvent::PointerDown { x: 10, y: 306 },
                240,
                320,
                &menus,
                &states,
                &HashMap::new()
            ),
            Some(Action::Open(7, 11))
        );
        assert!(!shell.path.is_empty());
        assert!(shell.captured);
        shell.remove_bar(2);
        assert_eq!(shell.active, 1);
        assert!(!shell.path.is_empty());
        shell.remove_bar(1);
        assert_eq!(shell.active, 0);
        assert!(shell.path.is_empty());
        assert!(!shell.captured);
    }
    #[test]
    fn shell_menu_pointer_opens_nested_menu_and_dispatches_real_command() {
        let (mut shell, menus, states) = fixture();
        let mut input = |ev| shell.input(1, ev, 240, 320, &menus, &states, &HashMap::new());
        assert_eq!(
            input(InputEvent::PointerDown { x: 10, y: 306 }),
            Some(Action::Open(7, 11))
        );
        assert_eq!(
            input(InputEvent::PointerUp { x: 10, y: 306 }),
            Some(Action::Consumed)
        );
        assert_eq!(
            input(InputEvent::PointerDown { x: 40, y: 264 }),
            Some(Action::Consumed)
        );
        assert_eq!(
            input(InputEvent::PointerUp { x: 40, y: 264 }),
            Some(Action::Consumed)
        );
        assert_eq!(
            input(InputEvent::PointerDown { x: 40, y: 283 }),
            Some(Action::Consumed)
        );
        assert_eq!(
            input(InputEvent::PointerUp { x: 40, y: 283 }),
            Some(Action::Open(7, 12))
        );
        assert_eq!(
            input(InputEvent::KeyDown { vk: 13 }),
            Some(Action::Command(7, 82))
        );
        assert_eq!(
            input(InputEvent::PointerDown { x: 230, y: 306 }),
            Some(Action::Sip)
        );
    }
    #[test]
    fn shell_menu_renders_only_reserved_bottom_strip_when_closed() {
        let (shell, menus, states) = fixture();
        let mut fb = crate::Framebuffer::new(240, 320);
        fb.fill(0x1234);
        shell.render(
            1,
            &mut Surface::Screen(&mut fb),
            &GdiState::new(),
            &menus,
            &states,
        );
        let pixel = |x: usize, y: usize| {
            u16::from_le_bytes(
                fb.pixels[(y * 240 + x) * 2..(y * 240 + x) * 2 + 2]
                    .try_into()
                    .unwrap(),
            )
        };
        assert_eq!(pixel(120, 293), 0x1234);
        assert_eq!(pixel(120, 300), 0xc618);
    }
    #[test]
    fn dropdown_uses_system_gray_without_overwriting_bar_or_guest_pixels() {
        let (mut shell, menus, states) = fixture();
        shell.bars.get_mut(&1).unwrap().background = 0x4321;
        let mut fb = crate::Framebuffer::new(240, 320);
        fb.fill(0x1234);
        shell.render_bar(1, &mut Surface::Screen(&mut fb), &GdiState::new(), &menus);
        shell.active = 1;
        shell.path.push(Popup {
            menu: 11,
            selected: 1,
            first: 0,
        });
        let popup = shell.popup_layout(240, 320, &menus).unwrap();
        shell.render_popup(
            1,
            &mut Surface::Screen(&mut fb),
            &GdiState::new(),
            &menus,
            &states,
        );
        let pixel = |x: i32, y: i32| {
            let offset = (y as usize * 240 + x as usize) * 2;
            u16::from_le_bytes(fb.pixels[offset..offset + 2].try_into().unwrap())
        };
        assert_eq!(pixel(210, 300), 0x4321);
        assert_eq!(pixel(120, 100), 0x1234);
        assert_eq!(pixel(popup.left + 2, popup.top + 2), 0xce59);
        let selected = popup.rows.iter().find(|(row, _)| *row == 1).unwrap().1;
        assert_eq!(pixel(selected[0] + 1, selected[1] + 1), 0x0010);
    }
    #[test]
    fn tracked_popup_accepts_secondary_selection_only_with_tpm_rightbutton() {
        for enabled in [false, true] {
            let (mut shell, menus, states) = fixture();
            shell.begin_tracking(
                TrackingMenu {
                    thread: 0,
                    thunk: 0,
                    frame: crate::GuestCallFrame {
                        args: [0; 4],
                        sp: 0,
                        lr: 0,
                    },
                    owner: 7,
                    flags: 0x100 | if enabled { 2 } else { 0 },
                    point: (20, 17),
                    result: None,
                    callback: false,
                    drawing: Default::default(),
                },
                12,
            );
            let right = |message| InputEvent::MouseMessage {
                message,
                x: 40,
                y: 25,
                data: 0,
            };
            shell.input(
                TRACKING_HANDLE,
                right(0x204),
                240,
                320,
                &menus,
                &states,
                &HashMap::new(),
            );
            let result = shell.input(
                TRACKING_HANDLE,
                right(0x205),
                240,
                320,
                &menus,
                &states,
                &HashMap::new(),
            );
            if enabled {
                assert_eq!(result, Some(Action::Command(7, 82)));
            } else {
                assert_eq!(result, Some(Action::Consumed));
                assert!(shell.tracking.as_ref().unwrap().result.is_none());
                shell.input(
                    TRACKING_HANDLE,
                    InputEvent::PointerDown { x: 40, y: 25 },
                    240,
                    320,
                    &menus,
                    &states,
                    &HashMap::new(),
                );
                assert_eq!(
                    shell.input(
                        TRACKING_HANDLE,
                        InputEvent::PointerUp { x: 40, y: 25 },
                        240,
                        320,
                        &menus,
                        &states,
                        &HashMap::new()
                    ),
                    Some(Action::Command(7, 82))
                );
            }
        }
    }

    #[test]
    fn context_menu_ignores_initial_hold_release_and_accepts_next_tap() {
        let (mut shell, menus, states) = fixture();
        shell.begin_tracking(
            TrackingMenu {
                thread: 0,
                thunk: 0,
                frame: crate::GuestCallFrame {
                    args: [0; 4],
                    sp: 0,
                    lr: 0,
                },
                owner: 7,
                flags: 0x100,
                point: (20, 17),
                result: None,
                callback: false,
                drawing: Default::default(),
            },
            12,
        );
        assert_eq!(
            shell.input(
                TRACKING_HANDLE,
                InputEvent::PointerUp { x: 134, y: 14 },
                240,
                320,
                &menus,
                &states,
                &HashMap::new()
            ),
            None
        );
        assert!(shell.tracking.as_ref().unwrap().result.is_none());
        shell.input(
            TRACKING_HANDLE,
            InputEvent::PointerDown { x: 40, y: 25 },
            240,
            320,
            &menus,
            &states,
            &HashMap::new(),
        );
        assert_eq!(
            shell.input(
                TRACKING_HANDLE,
                InputEvent::PointerUp { x: 40, y: 25 },
                240,
                320,
                &menus,
                &states,
                &HashMap::new()
            ),
            Some(Action::Command(7, 82))
        );
    }
    #[test]
    fn second_title_tap_closes_and_next_tap_reopens() {
        let (mut shell, menus, states) = fixture();
        for expected in [Action::Open(7, 11), Action::Consumed, Action::Open(7, 11)] {
            assert_eq!(
                shell.input(
                    1,
                    InputEvent::PointerDown { x: 10, y: 306 },
                    240,
                    320,
                    &menus,
                    &states,
                    &HashMap::new()
                ),
                Some(expected)
            );
            assert_eq!(
                shell.input(
                    1,
                    InputEvent::PointerUp { x: 10, y: 306 },
                    240,
                    320,
                    &menus,
                    &states,
                    &HashMap::new()
                ),
                Some(Action::Consumed)
            );
        }
    }
    #[test]
    fn separator_renders_a_line_and_never_dispatches_a_command() {
        let (mut shell, mut menus, states) = fixture();
        menus.get_mut(&11).unwrap().insert(
            0,
            MenuItem {
                kind: 0x800,
                ..Default::default()
            },
        );
        shell.input(
            1,
            InputEvent::PointerDown { x: 10, y: 306 },
            240,
            320,
            &menus,
            &states,
            &HashMap::new(),
        );
        shell.input(
            1,
            InputEvent::PointerUp { x: 10, y: 306 },
            240,
            320,
            &menus,
            &states,
            &HashMap::new(),
        );
        let mut fb = crate::Framebuffer::new(240, 320);
        shell.render(
            1,
            &mut Surface::Screen(&mut fb),
            &GdiState::new(),
            &menus,
            &states,
        );
        let layout = shell.popup_layout(240, 320, &menus).unwrap();
        let row = layout.rows[0].1;
        let y = row[1] + (row[3] - row[1]) / 2;
        let pixel = |x: i32, y: i32| {
            let at = (y as usize * 240 + x as usize) * 2;
            u16::from_le_bytes(fb.pixels[at..at + 2].try_into().unwrap())
        };
        assert_eq!(pixel(layout.left + 6, y), 0x8410);
        assert_eq!(pixel(layout.left + 6, y + 1), 0xffff);
        assert_ne!(pixel(layout.left, layout.top), 0);
        shell.input(
            1,
            InputEvent::PointerDown { x: 30, y: 244 },
            240,
            320,
            &menus,
            &states,
            &HashMap::new(),
        );
        assert_eq!(
            shell.input(
                1,
                InputEvent::PointerUp { x: 30, y: 244 },
                240,
                320,
                &menus,
                &states,
                &HashMap::new()
            ),
            Some(Action::Consumed)
        );
        assert!(!shell.path.is_empty());
    }
}

/// Scoped layout state keeps legacy shell/GDI snapshot records unchanged.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Layouts {
    pub bars: std::collections::BTreeMap<u32, ([i32; 4], bool)>,
    pub close_capture: Option<u32>,
}
impl ShellMenus {
    pub fn popup_handle(&self) -> Option<u32> {
        (!self.path.is_empty()).then_some(self.active)
    }
    pub fn snapshot_layouts(&self) -> Layouts {
        Layouts {
            bars: self
                .bars
                .iter()
                .filter_map(|(&h, b)| b.bounds.map(|r| (h, (r, b.close_button))))
                .collect(),
            close_capture: self.close_capture,
        }
    }
    pub fn validate_layouts(&self, layouts: &Layouts) -> Result<(), String> {
        if layouts.bars.len() > 4096
            || layouts.bars.iter().any(|(h, (r, _))| {
                !self.bars.contains_key(h)
                    || r[2] < r[0]
                    || r[3] < r[1]
                    || i64::from(r[2]) - i64::from(r[0]) > 65536
                    || i64::from(r[3]) - i64::from(r[1]) > 65536
            })
            || layouts
                .close_capture
                .is_some_and(|h| !layouts.bars.get(&h).is_some_and(|(_, close)| *close))
        {
            return Err("invalid checkpoint shell-bar layout".into());
        }
        Ok(())
    }
    pub fn restore_layouts(&mut self, layouts: Layouts) {
        for (h, (r, close)) in layouts.bars {
            if let Some(b) = self.bars.get_mut(&h) {
                b.bounds = Some(r);
                b.close_button = close;
            }
        }
        self.close_capture = layouts.close_capture;
    }
}
