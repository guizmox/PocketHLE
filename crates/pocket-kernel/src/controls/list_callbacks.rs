//! Native LVN_GETDISPINFO caches and in-flight columns. Text/image payloads
//! remain in Controls; ordinary GDI callback frames own their scratch memory.
use super::*;
use crate::gdi::ListPaintFrame;
use std::collections::{BTreeSet, HashMap};
#[derive(serde::Serialize, serde::Deserialize)]
struct RowCache {
    text: Vec<bool>,
    cached: Vec<BTreeSet<u32>>,
    image: Vec<bool>,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct FileDialogOwner {
    hwnd: u32,
    choices: Vec<(String, Vec<String>)>,
    combo: u32,
    image: u32,
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Snapshot {
    rows: HashMap<u32, RowCache>,
    columns: Vec<(usize, u32, u32, usize)>,
    file: Option<FileDialogOwner>,
}
impl Snapshot {
    pub(crate) fn capture(controls: &Controls, frames: &[ListPaintFrame]) -> Self {
        Self {
            file: controls.file_dialog.as_ref().map(|f| FileDialogOwner {
                hwnd: f.hwnd,
                choices: f.filter_choices.clone(),
                combo: f.filter_combo,
                image: f.image_list,
            }),
            rows: controls
                .children
                .iter()
                .filter(|c| {
                    !c.list_text_callbacks.is_empty()
                        || !c.list_cached_text.is_empty()
                        || !c.list_image_callbacks.is_empty()
                })
                .map(|c| {
                    (
                        c.hwnd,
                        RowCache {
                            text: c.list_text_callbacks.clone(),
                            cached: c.list_cached_text.clone(),
                            image: c.list_image_callbacks.clone(),
                        },
                    )
                })
                .collect(),
            columns: frames
                .iter()
                .map(|f| (f.thread, f.thunk, f.frame.sp, f.display_column))
                .collect(),
        }
    }
    pub(crate) fn validate(
        &self,
        controls: &Controls,
        gdi: &crate::gdi::GdiState,
        allocation: impl Fn(u32, u32) -> bool,
    ) -> Result<(), String> {
        let frames = &gdi.list_paint_frames;
        if self.file.is_some() != controls.file_dialog.is_some() {
            return Err("Missing file dialog metadata".into());
        }
        if let Some(FileDialogOwner {
            hwnd,
            choices,
            combo,
            image,
        }) = &self.file
        {
            let f = controls.file_dialog.as_ref().unwrap();
            if *hwnd != f.hwnd
                || choices.len() > 64
                || choices.iter().any(|(label, masks)| {
                    label.len() > 4096 || masks.len() > 1024 || masks.iter().any(|m| m.len() > 4096)
                })
                || *combo != 0
                    && controls
                        .get(*combo)
                        .is_none_or(|c| c.parent != *hwnd || c.class != ControlClass::ComboBox)
                || *image != 0 && !gdi.image_lists.contains_key(image)
            {
                return Err("Invalid file dialog metadata owner or quota".into());
            }
        }
        let mut total = 0usize;
        let mut cached = 0usize;
        if self.rows.len() > 4096 || self.columns.len() > 4096 || self.columns.len() != frames.len()
        {
            return Err("Invalid saved native list callback quota".into());
        }
        for (
            hwnd,
            RowCache {
                text,
                cached: columns,
                image,
            },
        ) in &self.rows
        {
            let c = controls
                .get(*hwnd)
                .ok_or("Missing native list callback owner")?;
            if c.class != ControlClass::ListView
                || text.len() > c.list_items.len()
                || columns.len() > c.list_items.len()
                || image.len() > c.list_items.len()
            {
                return Err("Invalid native list callback rows".into());
            }
            total += text.len() + columns.len() + image.len();
            for cols in columns {
                cached += cols.len();
                if cols.len() > 1024 {
                    return Err("Native list cache quota exceeded".into());
                }
            }
        }
        if total > 0x300000 || cached > 0x100000 {
            return Err("Native list cache quota exceeded".into());
        }
        let mut keys = std::collections::HashSet::new();
        for &(thread, thunk, sp, column) in &self.columns {
            let f = frames
                .iter()
                .find(|f| (f.thread, f.thunk, f.frame.sp) == (thread, thunk, sp))
                .ok_or("Missing native list continuation")?;
            let control = controls.get(f.hwnd);
            if !keys.insert((thread, thunk, sp))
                || column > 1024
                || (f.stage != 5 && control.is_none())
                || control.is_some_and(|c| c.list_report_columns.len() > 1024)
                || f.stage > 5
                || matches!(f.stage, 4 | 5) && !allocation(f.scratch, 2108)
                || f.stage == 5
                    && (f.dc != 0
                        || f.frame.args[0] != f.hwnd
                        || !matches!(f.frame.args[1], 0x1005 | 0x104b | 0x102d | 0x1073)
                        || f.item_flags == 0
                        || f.item_flags & !3 != 0)
            {
                return Err("Invalid native list continuation storage".into());
            }
        }
        Ok(())
    }
    pub(crate) fn restore(self, controls: &mut Controls, frames: &mut [ListPaintFrame]) {
        if let Some(FileDialogOwner {
            hwnd,
            choices,
            combo,
            image,
        }) = self.file
        {
            if let Some(f) = controls.file_dialog.as_mut().filter(|f| f.hwnd == hwnd) {
                f.filter_choices = choices;
                f.filter_combo = combo;
                f.image_list = image;
            }
        }
        for (
            hwnd,
            RowCache {
                text,
                cached,
                image,
            },
        ) in self.rows
        {
            if let Some(c) = controls.get_mut(hwnd) {
                c.list_text_callbacks = text;
                c.list_cached_text = cached;
                c.list_image_callbacks = image;
            }
        }
        for (thread, thunk, sp, column) in self.columns {
            if let Some(f) = frames
                .iter_mut()
                .find(|f| (f.thread, f.thunk, f.frame.sp) == (thread, thunk, sp))
            {
                f.display_column = column;
            }
        }
    }
}
