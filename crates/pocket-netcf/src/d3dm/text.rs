//! Text is a final screen-space pass on the resolved RGB565 image.
use super::{fault, Display, Fault, Graphics, Member, Value};
use crate::metadata::d3dm::FontProperty;
use pocket_kernel::{
    framebuffer::pack_rgb565,
    gdi::{Bitmap, Font, Surface},
    text,
};
use std::collections::HashSet;

/// Keep value-type copies independent. Face names refer to the session string table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FontDescription {
    pub(crate) face: Option<usize>,
    height: i32,
    width: i32,
    weight: i32,
    charset: u8,
    precision: u8,
    pitch: u8,
    quality: u8,
}
impl FontDescription {
    pub(crate) fn set(&mut self, property: FontProperty, value: Value) -> Result<(), Fault> {
        use FontProperty::*;
        let Value::Int(v) = value else {
            return Err(Fault::InvalidD3dmCall);
        };
        let byte = || u8::try_from(v).map_err(|_| Fault::InvalidD3dmCall);
        match property {
            Height if v.unsigned_abs() <= 256 => self.height = v,
            Width if (0..=256).contains(&v) => self.width = v,
            Weight if (0..=1000).contains(&v) => self.weight = v,
            CharSet => self.charset = byte()?,
            OutputPrecision => self.precision = byte()?,
            PitchAndFamily => self.pitch = byte()?,
            Quality => self.quality = byte()?,
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        Ok(())
    }
    pub(crate) fn font(&self, face: &str) -> Font {
        let mut font = Font::new(self.height);
        let raw = &mut font.logfont;
        raw[4..8].copy_from_slice(&self.width.to_le_bytes());
        raw[16..20].copy_from_slice(&self.weight.to_le_bytes());
        raw[23] = self.charset;
        raw[24] = self.precision;
        raw[26] = self.quality;
        raw[27] = self.pitch;
        for (pair, unit) in raw[28..90].chunks_exact_mut(2).zip(face.encode_utf16()) {
            pair.copy_from_slice(&unit.to_le_bytes());
        }
        font
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Sprites {
    pub ids: HashSet<usize>,
    pub active: Option<usize>,
}
impl Sprites {
    pub fn create(&mut self, id: usize) -> Result<(), Fault> {
        if self.ids.len() >= 256 {
            return Err(Fault::Budget);
        }
        self.ids.try_reserve(1).map_err(|_| Fault::Budget)?;
        if !self.ids.insert(id) {
            return Err(Fault::InvalidD3dmCall);
        }
        Ok(())
    }
}

impl Display {
    pub(super) fn text_event(&mut self, member: Member, args: &[Value]) -> Result<(), Fault> {
        use Value::{Int, Reference};
        const ALPHA_BLEND: i32 = 0x10;
        const SORT_TEXTURE: i32 = 0x20;
        // Fonts and sprites have no volatile GPU objects. Reset is valid
        // only for a live resource outside a scene.
        match (member, args) {
            (Member::FontReset, [Reference(id)])
                if self.fonts.contains_key(id) && !self.device.in_scene() =>
            {
                Ok(())
            }
            (Member::SpriteReset, [Reference(id)])
                if self.sprites.ids.contains(id) && !self.device.in_scene() =>
            {
                Ok(())
            }
            (Member::SpriteBegin, [Reference(id), Int(flags)])
                if self.sprites.ids.contains(id)
                    && self.sprites.active.is_none()
                    && self.device.in_scene() =>
            {
                // All glyphs target the same overlay, so texture sorting
                // preserves submission order.
                if flags & !(ALPHA_BLEND | SORT_TEXTURE) != 0 {
                    return Err(Fault::UnsupportedD3dmState);
                }
                self.sprites.active = Some(*id);
                Ok(())
            }
            (Member::SpriteEnd, [Reference(id)]) if self.sprites.active == Some(*id) => {
                self.sprites.active = None;
                Ok(())
            }
            _ => Err(Fault::InvalidD3dmCall),
        }
    }
    pub(super) fn present(&mut self) -> Result<(), Fault> {
        if self.device.in_scene() {
            return Err(Fault::InvalidD3dmCall);
        }
        self.passes.resolve(&mut self.device).map_err(fault)?;
        if self.device.overlay_active() {
            let bitmap = self.overlay.as_mut().ok_or(Fault::InvalidD3dmCall)?;
            self.device
                .present_overlay(&mut bitmap.pixels)
                .map_err(fault)
        } else {
            self.device.present().map_err(fault)
        }
    }
}

const WORD_BREAK: i32 = 0x10;
const EXPAND_TABS: i32 = 0x40;
const NO_CLIP: i32 = 0x100;

struct TextBox {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    flags: i32,
}
impl TextBox {
    fn at(x: i32, y: i32) -> Self {
        Self {
            x,
            y,
            width: 0,
            height: 0,
            flags: NO_CLIP,
        }
    }
    fn validate(&self) -> Result<(), Fault> {
        if self.flags & !(WORD_BREAK | EXPAND_TABS | NO_CLIP) != 0
            || self.x.unsigned_abs() > 65536
            || self.y.unsigned_abs() > 65536
            || !(0..=65536).contains(&self.width)
            || !(0..=65536).contains(&self.height)
        {
            return Err(Fault::UnsupportedD3dmState);
        }
        Ok(())
    }
}

impl Graphics {
    pub(crate) fn draw_text(&mut self, args: &[Value], string: &str) -> Result<Value, Fault> {
        use Value::{Int, Null, Point, Rectangle, Reference};
        let [Reference(id), sprite, _, rest @ ..] = args else {
            return Err(Fault::InvalidD3dmCall);
        };
        let d = self.display.as_mut().ok_or(Fault::InvalidD3dmCall)?;
        match sprite {
            Null if d.sprites.active.is_none() => {}
            Reference(id) if d.sprites.active == Some(*id) => {}
            _ => return Err(Fault::InvalidD3dmCall),
        }
        let font = d.fonts.get(id).ok_or(Fault::InvalidD3dmCall)?;
        let (bounds, argb) = match *rest {
            [Point(x, y), Int(color)] | [Int(x), Int(y), Int(color)] => (TextBox::at(x, y), color),
            [Rectangle(x, y, width, height), Int(flags), Int(color)] => (
                TextBox {
                    x,
                    y,
                    width,
                    height,
                    flags,
                },
                color,
            ),
            _ => return Err(Fault::UnsupportedD3dmState),
        };
        bounds.validate()?;
        let [alpha, r, g, b] = argb.to_be_bytes();
        if alpha != 255 || string.len() > 4096 {
            return Err(Fault::UnsupportedD3dmState);
        }
        let (w, h) = d.device.size();
        d.passes.resolve(&mut d.device).map_err(fault)?;
        let bitmap = d.overlay.get_or_insert_with(|| Bitmap::new(w, h));
        d.device.begin_overlay(&mut bitmap.pixels).map_err(fault)?;
        Ok(Int(draw_lines(
            bitmap,
            font,
            string,
            bounds,
            pack_rgb565(r, g, b),
        )))
    }
}

// Measure the paragraph once. Break only at spaces, keeping UTF-16
// surrogate pairs and words wider than the destination intact.
fn wrap(units: &[u16], advances: &[i32], width: i32, mut emit: impl FnMut(&[u16])) {
    let mut start = 0;
    let mut base = 0;
    let mut end = 0;
    const SPACE: u16 = b' ' as u16;
    while end < units.len() {
        let previous_end = end;
        while end < units.len() && units[end] == SPACE {
            end += 1;
        }
        let word = end;
        while end < units.len() && units[end] != SPACE {
            end += 1;
        }
        if previous_end > start && word < end && advances[end - 1] - base > width {
            emit(&units[start..previous_end]);
            start = word;
            base = advances[word - 1];
        }
    }
    emit(&units[start..]);
}

fn draw_lines(bitmap: &mut Bitmap, font: &Font, string: &str, bounds: TextBox, color: u16) -> i32 {
    let TextBox {
        x,
        y,
        width,
        height,
        flags,
    } = bounds;
    let mut clip = [0, 0, bitmap.width as i32, bitmap.height as i32];
    if flags & NO_CLIP == 0 {
        clip = [
            x.max(0),
            y.max(0),
            clip[2].min(x + width),
            clip[3].min(y + height),
        ];
    }
    let mut top = y;
    for line in string.lines() {
        let mut units = Vec::with_capacity(line.len());
        for unit in line.encode_utf16() {
            if flags & EXPAND_TABS != 0 && unit == 9 {
                units.resize(units.len() + 8 - units.len() % 8, 32);
            } else {
                units.push(unit);
            }
        }
        let layout = text::layout(Some(font), &units);
        let mut draw = |layout: &text::Layout| {
            if top < clip[3]
                && top + layout.height > clip[1]
                && clip[0] < clip[2]
                && clip[1] < clip[3]
            {
                layout.draw(&mut Surface::Bitmap(bitmap), x, top, color, clip);
            }
            top += layout.height;
        };
        if flags & WORD_BREAK != 0 && layout.width > width {
            wrap(&units, &layout.advances, width, |part| {
                draw(&text::layout(Some(font), part))
            });
        } else {
            draw(&layout);
        }
    }
    top - y
}
impl Graphics {
    pub(crate) fn measure(
        &self,
        machine: &mut super::Machine,
        args: &[Value],
        string: &str,
    ) -> Result<Value, Fault> {
        use Value::{Int, Rectangle, Reference};
        let [Reference(font), sprite, _, address, Int(0)] = args else {
            return Err(Fault::UnsupportedD3dmState);
        };
        let d = self.display.as_ref().ok_or(Fault::InvalidD3dmCall)?;
        if string.len() > 4096
            || !(matches!(sprite, Value::Null)
                || matches!(sprite,Reference(id) if d.sprites.ids.contains(id)))
        {
            return Err(Fault::InvalidD3dmCall);
        }
        let font = d.fonts.get(font).ok_or(Fault::InvalidD3dmCall)?;
        let Some(Rectangle(x, y, 0, 0)) = machine.read_address(*address) else {
            return Err(Fault::UnsupportedD3dmState);
        };
        let layout =
            pocket_kernel::text::layout(Some(font), &string.encode_utf16().collect::<Vec<_>>());
        let bounds = Rectangle(x, y, layout.width, layout.height);
        machine.write_address(*address, bounds)?;
        Ok(bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn font_construction_keeps_a_copy_of_the_description() {
        let mut description = FontDescription::default();
        for (property, value) in [
            (FontProperty::Height, 15),
            (FontProperty::Weight, 700),
            (FontProperty::CharSet, 1),
        ] {
            description.set(property, Value::Int(value)).unwrap();
        }
        let first = description.font("Arial");
        description
            .set(FontProperty::Height, Value::Int(11))
            .unwrap();
        let second = description.font("Arial");
        assert_eq!((first.height, second.height), (15, 11));
        assert_eq!(first.face_name(), "Arial");
        assert_eq!(second.field(16), 700);
        assert_eq!(second.logfont[23], 1);
        assert!(description
            .set(FontProperty::Height, Value::Int(i32::MIN))
            .is_err());
        assert_eq!(description.font("Arial").height, 11);
    }

    #[test]
    fn wrapping_keeps_words_and_clips_at_the_rectangle() {
        let font = Font::new(12);
        let width = text::layout(Some(&font), &"Alpha".encode_utf16().collect::<Vec<_>>()).width;
        let mut bitmap = Bitmap::new(96, 48);
        let bounds = TextBox {
            x: 4,
            y: 3,
            width,
            height: 19,
            flags: WORD_BREAK,
        };
        assert_eq!(
            draw_lines(&mut bitmap, &font, "Alpha  Alpha\r\nAlpha", bounds, 0xffff),
            36
        );
        let mut reference = Bitmap::new(96, 48);
        draw_lines(
            &mut reference,
            &font,
            "Alpha\nAlpha\nAlpha",
            TextBox::at(4, 3),
            0xffff,
        );
        assert!(bitmap.pixels.iter().any(|&v| v != 0));
        for (idx, p) in bitmap.pixels.chunks_exact(2).enumerate() {
            let (x, y) = ((idx % 96) as i32, idx / 96);
            if (4..4 + width).contains(&x) && (3..22).contains(&y) {
                assert_eq!(p, &reference.pixels[idx * 2..idx * 2 + 2]);
            } else {
                assert_eq!(p, [0, 0]);
            }
        }
        assert!(TextBox {
            flags: 1,
            ..TextBox::at(0, 0)
        }
        .validate()
        .is_err());
    }

    #[test]
    fn sprite_text_requires_matching_live_batch() {
        use Value::{Int, Null, Reference as Ref};
        let mut machine = crate::vm::Machine::new(500);
        let device = pocket_d3dm::Device::new((64, 64), false, 1).unwrap();
        let mut d = Display::new(&mut machine, 20, 21, device).unwrap();
        d.sprites.create(22).unwrap();
        d.fonts.insert(23, Font::new(12));
        let begin = [Ref(22), Int(48)];
        assert!(d.text_event(Member::SpriteBegin, &begin).is_err());
        assert!(d.text_event(Member::FontReset, &[Ref(22)]).is_err());
        d.device.begin_scene().unwrap();
        assert!(d
            .text_event(Member::SpriteBegin, &[Ref(22), Int(1)])
            .is_err());
        d.text_event(Member::SpriteBegin, &begin).unwrap();
        assert!(d.text_event(Member::SpriteBegin, &begin).is_err());
        assert!(d.text_event(Member::SpriteReset, &[Ref(22)]).is_err());
        assert!(d.text_event(Member::SpriteEnd, &[Ref(23)]).is_err());
        let mut g = Graphics {
            display: Some(Box::new(d)),
            ..Default::default()
        };
        let draw = [Ref(23), Ref(22), Null, Int(0), Int(0), Int(-1)];
        assert_eq!(g.draw_text(&draw, "Hi").unwrap(), Int(12));
        g.display(20)
            .unwrap()
            .text_event(Member::SpriteEnd, &[Ref(22)])
            .unwrap();
        assert!(g.draw_text(&draw, "Hi").is_err());
    }

    #[test]
    fn line_breaks_advance_without_drawing_control_glyphs() {
        let font = pocket_kernel::gdi::Font::new(-12);
        let mut bitmap = Bitmap::new(64, 64);
        let height = draw_lines(&mut bitmap, &font, "ABC\nABC", TextBox::at(0, 0), u16::MAX);
        assert!(height > 0 && height <= 64);
        let (first, rest) = bitmap.pixels.split_at(height as usize * 64);
        assert!(first.iter().any(|&p| p != 0));
        assert_eq!(first, &rest[..first.len()]);
        let mut crlf = Bitmap::new(64, 64);
        assert_eq!(
            draw_lines(&mut crlf, &font, "ABC\r\nABC", TextBox::at(0, 0), u16::MAX),
            height
        );
        assert_eq!(bitmap.pixels, crlf.pixels);
    }
}
