//! Portable source bytes rebuild host outline objects; no host font pointers persist.
use super::*;
use ab_glyph::Font as _;
use std::path::PathBuf;

const MAX_BYTES: usize = 32 * 1024 * 1024;
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct FontSources {
    data: Vec<Vec<u8>>,
    registrations: Vec<(PathBuf, usize)>,
    objects: Vec<(u32, usize)>,
}
impl FontSources {
    fn intern(&mut self, font: &ab_glyph::FontArc) -> Result<usize, String> {
        let bytes = font.font_data();
        if let Some(index) = self.data.iter().position(|b| b == bytes) {
            return Ok(index);
        }
        if self.data.len() >= 128
            || bytes.len() > 8 * 1024 * 1024
            || self
                .data
                .iter()
                .map(Vec::len)
                .sum::<usize>()
                .saturating_add(bytes.len())
                > MAX_BYTES
        {
            return Err("Font snapshot exceeds its resource budget".into());
        }
        self.data.push(bytes.to_vec());
        Ok(self.data.len() - 1)
    }
    pub(super) fn capture(gdi: &GdiState) -> Result<Self, String> {
        let mut out = Self::default();
        let mut start = 0usize;
        for (path, count, _) in &gdi.font_registrations {
            if *count == 0 || path.as_os_str().len() > 32768 {
                return Err("Invalid font registration".into());
            }
            let end = start
                .checked_add(*count)
                .ok_or("Invalid font registration count")?;
            let fonts = gdi
                .installed_fonts
                .get(start..end)
                .ok_or("Missing registered font faces")?;
            if fonts
                .iter()
                .any(|face| face.font.font_data() != fonts[0].font.font_data())
            {
                return Err("Font registration contains mixed sources".into());
            }
            let index = out.intern(&fonts[0].font)?;
            out.registrations.push((path.clone(), index));
            start = end;
        }
        if start != gdi.installed_fonts.len() {
            return Err("Unowned installed font faces".into());
        }
        let mut handles: Vec<_> = gdi.objects.iter().collect();
        handles.sort_by_key(|(h, _)| **h);
        for (&handle, object) in handles {
            if let GdiObject::Font(Font {
                resource: Some(resource),
                ..
            }) = object
            {
                let index = out.intern(resource)?;
                out.objects.push((handle, index));
            }
        }
        out.validate_extent()?;
        Ok(out)
    }
    fn validate_extent(&self) -> Result<(), String> {
        if self.data.len() > 128
            || self.registrations.len() > 4096
            || self.objects.len() > 65536
            || self.data.iter().any(|b| b.len() > 8 * 1024 * 1024)
            || self
                .data
                .iter()
                .try_fold(0usize, |n, b| n.checked_add(b.len()))
                .is_none_or(|n| n > MAX_BYTES)
        {
            return Err("Invalid saved font extent".into());
        }
        let weighted = self.data.iter().try_fold(0usize, |total, bytes| {
            let faces = ttf_parser::fonts_in_collection(bytes).unwrap_or(1) as usize;
            bytes
                .len()
                .checked_mul(faces)
                .and_then(|n| total.checked_add(n))
                .filter(|n| *n <= MAX_BYTES)
        });
        if weighted.is_none() {
            return Err("Saved font outlines exceed their resource budget".into());
        }
        self.registrations
            .iter()
            .try_fold(0usize, |total, (path, index)| {
                let bytes = self
                    .data
                    .get(*index)
                    .filter(|_| !path.as_os_str().is_empty() && path.as_os_str().len() <= 32768)
                    .ok_or("Invalid saved font registration")?;
                let count = ttf_parser::fonts_in_collection(bytes).unwrap_or(1) as usize;
                bytes
                    .len()
                    .checked_mul(count)
                    .and_then(|n| total.checked_add(n))
                    .filter(|n| *n <= MAX_BYTES)
                    .ok_or("Saved font registration budget exceeded")
            })?;
        Ok(())
    }
    pub(crate) fn restore(self, gdi: &mut GdiState) -> Result<(), String> {
        self.validate_extent()?;
        let sizes: Vec<_> = self.data.iter().map(Vec::len).collect();
        let mut resources = Vec::new();
        for bytes in self.data {
            resources.push(crate::text::parse_resources(bytes).ok_or("Invalid saved font source")?);
        }
        let mut seen = std::collections::HashSet::new();
        for (handle, index) in &self.objects {
            if !seen.insert(*handle)
                || !matches!(gdi.objects.get(handle), Some(GdiObject::Font(_)))
                || *index >= resources.len()
            {
                return Err("Invalid saved font object owner".into());
            }
        }
        gdi.clear_guest_fonts();
        for (path, index) in self.registrations {
            let bytes = sizes[index]
                .checked_mul(resources[index].len())
                .ok_or("Saved font size overflow")?;
            gdi.install_fonts(path, resources[index].clone(), bytes);
        }
        for (handle, index) in self.objects {
            let Some(GdiObject::Font(font)) = gdi.objects.get_mut(&handle) else {
                return Err("Saved font owner disappeared".into());
            };
            crate::text::bind_resource(&resources[index], font);
            if font.resource.is_none() {
                return Err("Saved font face does not match its LOGFONT".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn installed() -> (GdiState, u32, PathBuf) {
        let bytes = include_bytes!("../assets/fonts/LiberationSans-Regular.ttf").to_vec();
        let fonts = crate::text::parse_resources(bytes.clone()).unwrap();
        let name = fonts[0].family.clone();
        let path = PathBuf::from("/image/Windows/font.ttf");
        let mut gdi = GdiState::new();
        gdi.install_fonts(path.clone(), fonts, bytes.len());
        let mut font = Font::new(-14);
        for (dest, unit) in font.logfont[28..]
            .chunks_exact_mut(2)
            .zip(name.encode_utf16())
        {
            dest.copy_from_slice(&unit.to_le_bytes());
        }
        let h = gdi.create_logfont(font);
        (gdi, h, path)
    }
    #[test]
    fn sources_restore_installed_and_uninstalled_but_selected_fonts() {
        for remove in [false, true] {
            let (mut gdi, handle, path) = installed();
            if remove {
                assert!(gdi.remove_fonts(&path));
            }
            let (saved, fonts, _, _) = gdi.capture_checkpoint().unwrap();
            let saved: GdiSnapshot =
                serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
            let fonts: FontSources =
                serde_json::from_slice(&serde_json::to_vec(&fonts).unwrap()).unwrap();
            let mut restored = saved.restore().unwrap();
            fonts.restore(&mut restored).unwrap();
            assert_eq!(restored.installed_fonts.is_empty(), remove);
            assert!(
                matches!(restored.objects.get(&handle),Some(GdiObject::Font(f)) if f.resource.is_some())
            );
            if !remove {
                assert!(restored.remove_fonts(&path));
            }
        }
    }
    #[test]
    fn malformed_sources_are_rejected_before_publishing_resources() {
        let (gdi, handle, _) = installed();
        let (_, mut fonts, _, _) = gdi.capture_checkpoint().unwrap();
        fonts.objects.push((handle, usize::MAX));
        let mut fresh = GdiState::new();
        assert!(fonts.restore(&mut fresh).is_err());
        assert!(fresh.installed_fonts.is_empty());
    }
}
