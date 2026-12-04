//! Image metadata has one owner; pixels remain in the ordinary GDI record.
use super::*;
use std::collections::BTreeMap;
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct ImageState {
    overlays: BTreeMap<u32, [Option<usize>; 15]>,
    drag: Option<crate::imaging::ImageDrag>,
}
pub(super) fn validate_images(gdi: &GdiState) -> Result<(), String> {
    if gdi
        .icons
        .keys()
        .chain(gdi.image_lists.keys())
        .any(|handle| {
            *handle == 0
                || is_stock_handle(*handle)
                || gdi.objects.contains_key(handle)
                || gdi.regions.contains_key(handle)
        })
        || gdi
            .icons
            .keys()
            .any(|handle| gdi.image_lists.contains_key(handle))
        || gdi.icons.len() > 65536
        || gdi.image_lists.len() > 4096
        || gdi.icons.values().any(|image| !image.valid())
        || gdi.image_lists.values().any(|list| {
            list.width == 0
                || list.height == 0
                || list.width > 4096
                || list.height > 4096
                || list.images.len() > 4096
                || list.images.len() as u64 * u64::from(list.width) * u64::from(list.height)
                    > crate::imaging::MAX_IMAGE_PIXELS
                || list.images.iter().any(|image| {
                    !image.valid() || image.width != list.width || image.height != list.height
                })
        })
    {
        return Err("Invalid saved GDI image geometry".into());
    }
    let [large, small] = GdiState::SHELL_IMAGE_LISTS.map(|handle| gdi.image_lists.get(&handle));
    match (large, small) {
        (None, None) => {}
        (Some(large), Some(small))
            if (large.width, large.height) == (32, 32)
                && (small.width, small.height) == (16, 16)
                && large.images.len() == small.images.len() => {}
        _ => return Err("Invalid saved shell image-list pair".into()),
    }
    Ok(())
}
impl ImageState {
    pub(crate) fn capture(gdi: &GdiState) -> Result<Self, String> {
        let saved = Self {
            overlays: gdi
                .image_lists
                .iter()
                .filter(|(_, list)| list.overlays.iter().any(Option::is_some))
                .map(|(handle, list)| (*handle, list.overlays))
                .collect(),
            drag: gdi.image_drag.clone(),
        };
        saved.validate(gdi)?;
        Ok(saved)
    }
    pub(crate) fn validate_window(&self, exists: impl Fn(u32) -> bool) -> Result<(), String> {
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| drag.window != 0 && !exists(drag.window))
        {
            return Err("Saved drag image has no window owner".into());
        }
        Ok(())
    }
    fn validate(&self, gdi: &GdiState) -> Result<(), String> {
        validate_images(gdi)?;
        if self.overlays.len() > 4096
            || self.overlays.iter().any(|(handle, slots)| {
                gdi.image_lists.get(handle).is_none_or(|list| {
                    slots
                        .iter()
                        .flatten()
                        .any(|index| *index >= list.images.len())
                })
            })
        {
            return Err("Invalid saved image overlay owner".into());
        }
        if self.drag.as_ref().is_some_and(|drag| {
            drag.list_handle == 0
                || !gdi.image_lists.contains_key(&drag.list_handle)
                || (drag.visible && !drag.entered)
        }) {
            return Err("Invalid saved drag image list owner".into());
        }
        Ok(())
    }
    pub(crate) fn restore(self, gdi: &mut GdiState) -> Result<(), String> {
        self.validate(gdi)?;
        for (handle, slots) in self.overlays {
            gdi.image_lists.get_mut(&handle).unwrap().overlays = slots;
        }
        gdi.image_drag = self.drag;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_image_metadata_is_rejected_before_publication() {
        let mut gdi = GdiState::new();
        let list = gdi.create_image_list(1, 1);
        gdi.image_lists
            .get_mut(&list)
            .unwrap()
            .images
            .push(crate::imaging::Image::new(1, 1).unwrap());
        let mut saved = ImageState::capture(&gdi).unwrap();
        saved.overlays.insert(list, [Some(9); 15]);
        assert!(saved.restore(&mut gdi).is_err());
        assert!(gdi.image_lists[&list].overlays.iter().all(Option::is_none));
        gdi.image_lists.get_mut(&list).unwrap().images[0]
            .alpha
            .clear();
        assert!(ImageState::capture(&gdi).is_err());
    }
    #[test]
    fn wrapped_allocation_does_not_replace_a_live_list_or_region() {
        let mut gdi = GdiState::new();
        let list = gdi.create_image_list(1, 1);
        gdi.next_handle = list;
        let region = gdi.create_region(vec![]);
        assert_ne!(list, region);
        gdi.next_handle = region;
        let icon = gdi.register_icon(crate::imaging::Image::new(1, 1).unwrap());
        assert_ne!(region, icon);
        assert!(gdi.image_lists.contains_key(&list));
    }
}
