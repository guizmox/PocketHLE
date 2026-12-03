//! Independent ownership metadata for native popup drawing. Bitmap pixels and
//! memory DCs remain in the ordinary GDI record; guest frames own callback memory.
use super::*;
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct MenuDrawingSnapshot {
    measurements: HashMap<(u32, usize), (u32, u32)>,
    drawing: Option<crate::shell_menu::MenuDrawing>,
}
impl MenuDrawingSnapshot {
    pub(crate) fn capture(gdi: &GdiState) -> Self {
        Self {
            measurements: gdi.shell_menus.measurements.clone(),
            drawing: gdi.shell_menus.tracking.as_ref().map(|t| t.drawing.clone()),
        }
    }
    pub(crate) fn validate(
        &self,
        gdi: &GdiState,
        menus: &HashMap<u32, Vec<crate::MenuItem>>,
        allocation: impl Fn(u32, u32) -> bool,
        owner: impl Fn(usize, u32) -> bool,
        exports: &HashMap<u32, HashMap<String, u32>>,
    ) -> Result<(), String> {
        if self.measurements.len() > 4096
            || self.measurements.iter().any(|((menu, row), (w, h))| {
                !(1..=16384).contains(w)
                    || !(1..=16384).contains(h)
                    || menus.get(menu).is_none_or(|items| *row >= items.len())
            })
            || self.drawing.is_some() != gdi.shell_menus.tracking.is_some()
        {
            return Err("Invalid saved popup drawing owner or measurements".into());
        }
        if let Some(t) = gdi.shell_menus.tracking.as_ref() {
            if !owner(t.thread, t.owner)
                || t.callback != self.drawing.as_ref().is_some_and(|d| d.callback.is_some())
            {
                return Err("Invalid saved popup window/thread owner".into());
            }
        }
        if let Some(d) = &self.drawing {
            if d.paints.len() > 16
                || (d.callback.is_some() != (d.scratch != 0))
                || (d.scratch != 0
                    && d.scratch
                        .checked_sub(48)
                        .is_none_or(|base| !allocation(base, crate::callback_frame::BYTES)))
            {
                return Err("Invalid saved popup callback storage".into());
            }
            if d.callback.is_some() {
                let t = gdi.shell_menus.tracking.as_ref().unwrap();
                let key = format!(
                    "{}{}:{:08x}:{:08x}",
                    crate::callback_frame::WINCE_ROOT,
                    t.thread,
                    t.frame.sp,
                    t.thunk
                );
                if !exports
                    .values()
                    .any(|e| e.get(&key) == Some(&(d.scratch - 48)))
                {
                    return Err("Saved popup callback has no canonical continuation".into());
                }
                if let Some(crate::shell_menu::MenuCallback::Draw { dc, saved }) = d.callback {
                    if saved == 0
                        || !d.paints.iter().any(|p| p.dc == dc)
                        || gdi
                            .saved_dcs
                            .get(&dc)
                            .is_none_or(|levels| saved as usize > levels.len())
                    {
                        return Err("Invalid saved popup DC restoration lease".into());
                    }
                }
            }
            let pixels: u64 = d
                .paints
                .iter()
                .map(|p| {
                    u64::from(p.layout.width.max(0) as u32)
                        * u64::from(p.layout.height.max(0) as u32)
                })
                .sum();
            if pixels > crate::shell_menu::MAX_POPUP_PIXELS {
                return Err("Saved popup pixel quota exceeded".into());
            }
            let mut handles = std::collections::HashSet::new();
            for p in &d.paints {
                let Some(bitmap) = gdi.bitmap(p.bitmap) else {
                    return Err("Missing saved popup bitmap".into());
                };
                if p.layout.width <= 0
                    || p.layout.height <= 0
                    || bitmap.width != p.layout.width as u32
                    || bitmap.height != p.layout.height as u32
                    || bitmap.dib_bits_va.is_some()
                    || gdi.dc(p.dc).is_none_or(|dc| {
                        dc.surface != DcSurface::Memory || (dc.selected_bitmap != Some(p.bitmap)
                            && !matches!(d.callback,Some(crate::shell_menu::MenuCallback::Draw{dc: pending,saved})
                                if pending==p.dc && saved>0 && gdi.saved_dcs.get(&pending)
                                    .and_then(|v|v.get(saved as usize-1)).is_some_and(|saved|saved.selected_bitmap==Some(p.bitmap))))
                    })
                    || !handles.insert(p.dc)
                    || !handles.insert(p.bitmap)
                    || p.items.len() > 4096 || p.items.iter().any(|i|i.text.len()>4096)
                    || p.states.len() != p.items.len()
                    || !menus.contains_key(&p.layout.menu)
                    || p.layout.rows.len() > 4096
                    || p.next > p.layout.rows.len()
                    || p.layout.rows.iter().any(|(i, r)| {
                        *i >= p.items.len()
                            || r[0] < p.layout.left
                            || r[1] < p.layout.top
                            || r[2] > p.layout.left.saturating_add(p.layout.width)
                            || r[3] > p.layout.top.saturating_add(p.layout.height)
                            || r[0] > r[2]
                            || r[1] > r[3]
                    })
                {
                    return Err("Invalid saved popup bitmap/DC ownership or layout".into());
                }
            }
        }
        Ok(())
    }
    pub(crate) fn validate_archive(
        &self,
        gdi: &GdiSnapshot,
        menus: &HashMap<u32, Vec<crate::MenuItem>>,
        heap: &crate::HeapSnapshot,
        owner: impl Fn(usize, u32) -> bool,
        exports: &HashMap<u32, HashMap<String, u32>>,
    ) -> Result<(), String> {
        self.validate(
            &gdi.0,
            menus,
            |p, n| heap.has_allocation_at_least(p, n),
            owner,
            exports,
        )
    }
    pub(crate) fn restore(self, gdi: &mut GdiState) {
        gdi.shell_menus.measurements = self.measurements;
        if let Some(t) = gdi.shell_menus.tracking.as_mut() {
            t.drawing = self.drawing.unwrap_or_default();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_menu::{MenuDrawing, MenuPaint, PopupLayout, TrackingMenu};
    #[test]
    fn abandoned_callbacks_release_all_host_paints_but_never_free_the_borrowed_scratch_twice() {
        let mut gdi = GdiState::new();
        let mut heap = crate::Heap::new(0x50000000, 0x10000);
        let original = gdi.objects.len();
        for abandoned in [true, false] {
            let base = heap.alloc_cpp(crate::callback_frame::BYTES).unwrap();
            let dc = gdi.create_memory_dc();
            let bitmap = gdi.create_compatible_bitmap(10, 10);
            gdi.select_into(dc, bitmap);
            gdi.shell_menus.tracking = Some(TrackingMenu {
                thread: 0,
                thunk: 1,
                frame: crate::GuestCallFrame {
                    args: [0; 4],
                    sp: 0x1000,
                    lr: 0,
                },
                owner: 7,
                flags: 0,
                point: (0, 0),
                result: None,
                callback: true,
                drawing: MenuDrawing {
                    callback: Some(crate::shell_menu::MenuCallback::Initialize),
                    scratch: base + 48,
                    paints: vec![MenuPaint {
                        layout: PopupLayout {
                            menu: 1,
                            left: 0,
                            top: 0,
                            width: 10,
                            height: 10,
                            selected: 0,
                            rows: vec![],
                        },
                        items: vec![],
                        states: vec![],
                        dc,
                        bitmap,
                        next: 0,
                        ready: true,
                    }],
                },
            });
            if abandoned {
                heap.free(base);
            }
            gdi.reap_popup(&heap, |_| !abandoned);
            assert!(gdi.shell_menus.tracking.is_none());
            assert!(gdi.bitmap(bitmap).is_none());
            assert!(gdi.dc(dc).is_none());
            if !abandoned {
                assert!(heap.msize(base).is_some());
                heap.free(base);
            }
            assert_eq!(gdi.objects.len(), original);
        }
    }
}
