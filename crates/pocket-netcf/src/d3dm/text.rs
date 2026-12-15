//! Text is a final screen-space pass on the resolved RGB565 image.
use super::{fault, Display, Fault, Graphics, Value};
use pocket_kernel::{
    framebuffer::pack_rgb565,
    gdi::{Bitmap, Surface},
    text,
};

impl Display {
    pub(super) fn present(&mut self) -> Result<(), Fault> {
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

impl Graphics {
    pub(crate) fn draw_text(&mut self, args: &[Value], string: &str) -> Result<Value, Fault> {
        use Value::{Int, Null, Point, Reference};
        let (id, x, y, argb) = match args {
            [Reference(id), Null, _, Point(x, y), Int(color)]
            | [Reference(id), Null, _, Int(x), Int(y), Int(color)] => (*id, *x, *y, *color),
            _ => return Err(Fault::UnsupportedD3dmState),
        };
        let d = self.display.as_mut().ok_or(Fault::InvalidD3dmCall)?;
        let font = d.fonts.get(&id).ok_or(Fault::InvalidD3dmCall)?;
        let [alpha, r, g, b] = argb.to_be_bytes();
        if alpha != 255
            || string.len() > 4096
            || x.unsigned_abs() > 65536
            || y.unsigned_abs() > 65536
        {
            return Err(Fault::UnsupportedD3dmState);
        }
        let (w, h) = d.device.size();
        let bitmap = d.overlay.get_or_insert_with(|| Bitmap::new(w, h));
        d.device.begin_overlay(&mut bitmap.pixels).map_err(fault)?;
        let height = draw_lines(bitmap, font, string, x, y, pack_rgb565(r, g, b));
        Ok(Int(height))
    }
}

fn draw_lines(
    bitmap: &mut Bitmap,
    font: &pocket_kernel::gdi::Font,
    string: &str,
    x: i32,
    y: i32,
    color: u16,
) -> i32 {
    let (w, h) = (bitmap.width, bitmap.height);
    let mut top = y;
    for line in string.lines() {
        let units: Vec<_> = line.encode_utf16().collect();
        let layout = text::layout(Some(font), &units);
        layout.draw(
            &mut Surface::Bitmap(bitmap),
            x,
            top,
            color,
            [0, 0, w as i32, h as i32],
        );
        top += layout.height;
    }
    top - y
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_breaks_advance_without_drawing_control_glyphs() {
        let font = pocket_kernel::gdi::Font::new(-12);
        let mut bitmap = Bitmap::new(64, 64);
        let height = draw_lines(&mut bitmap, &font, "ABC\nABC", 0, 0, u16::MAX);
        assert!(height > 0 && height <= 64);
        let (first, rest) = bitmap.pixels.split_at(height as usize * 64);
        assert!(first.iter().any(|&p| p != 0));
        assert_eq!(first, &rest[..first.len()]);
        let mut crlf = Bitmap::new(64, 64);
        assert_eq!(
            draw_lines(&mut crlf, &font, "ABC\r\nABC", 0, 0, u16::MAX),
            height
        );
        assert_eq!(bitmap.pixels, crlf.pixels);
    }
}
