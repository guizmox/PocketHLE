//! TrueType text for explicit WinCE LOGFONT requests. Stock fonts retain the
//! historical ASCII bitmap renderer; missing Unicode glyphs share an embedded fallback.
use crate::gdi::{Font, GdiObject, GdiState, Surface, STOCK_SYSTEM_FONT};
use ab_glyph::{point, Font as _, FontArc, Glyph, PxScale, ScaleFont};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

#[derive(Clone)]
struct Face {
    font: FontArc,
    shear: bool,
}
static FACES: OnceLock<Mutex<HashMap<String, Face>>> = OnceLock::new();

/// Shared font bytes for missing glyphs in guest text and host UI.
pub static UNICODE_FALLBACK_FONT: &[u8] = include_bytes!("../assets/fonts/Unifont-16.0.04.otf");

// Immutable host data shared by every layout; no guest path, handle or snapshot
// dependency. Only use it when the selected face lacks the requested character.
fn unicode_face() -> &'static Face {
    static UNICODE: OnceLock<Face> = OnceLock::new();
    UNICODE.get_or_init(|| Face {
        font: FontArc::try_from_slice(UNICODE_FALLBACK_FONT)
            .expect("embedded Unicode fallback font must be valid"),
        shear: false,
    })
}

pub fn selected(gdi: &GdiState, handle: u32) -> Option<Font> {
    if handle == STOCK_SYSTEM_FONT {
        return None;
    }
    match gdi.get(handle) {
        Some(GdiObject::Font(f)) => Some(f.clone()),
        _ => None,
    }
}

/// Virtual CE families and the outlines implementing them are one mapping.
/// Keep enumeration and GetTextFace aligned with the renderer's substitution.
struct BuiltinFace {
    name: &'static str,
    outlines: &'static str,
    files: [&'static str; 4],
}
const ARIAL: BuiltinFace = BuiltinFace {
    name: "Arial",
    outlines: "Sans",
    files: ["arial.ttf", "arialbd.ttf", "ariali.ttf", "arialbi.ttf"],
};
const TAHOMA: BuiltinFace = BuiltinFace {
    name: "Tahoma",
    outlines: "Tahoma",
    files: ["tahoma.ttf", "tahomabd.ttf", "tahoma.ttf", "tahomabd.ttf"],
};
const TIMES: BuiltinFace = BuiltinFace {
    name: "Times New Roman",
    outlines: "Serif",
    files: ["times.ttf", "timesbd.ttf", "timesi.ttf", "timesbi.ttf"],
};
const COURIER: BuiltinFace = BuiltinFace {
    name: "Courier New",
    outlines: "Mono",
    files: ["cour.ttf", "courbd.ttf", "couri.ttf", "courbi.ttf"],
};
fn builtin_face(name: &str) -> &'static BuiltinFace {
    match name {
        "times new roman" | "ms serif" => &TIMES,
        "courier new" | "courier" => &COURIER,
        "tahoma" | "ms sans serif" => &TAHOMA,
        _ => &ARIAL,
    }
}

pub fn builtin_families() -> [&'static str; 4] {
    [ARIAL.name, TAHOMA.name, TIMES.name, COURIER.name]
}

/// The selected resource keeps its requested identity, including after removal
/// or snapshot restore. Unbound requests use the same virtual family as resolve.
/// LOGFONT remains the caller's original request, as GetObject requires.
pub fn resolved_family_name(font: &Font) -> String {
    let requested = font.face_name();
    if font.resource.is_some() {
        requested
    } else {
        builtin_face(&requested.to_ascii_lowercase())
            .name
            .to_owned()
    }
}

fn resolve(request: &Font) -> Face {
    if let Some(font) = &request.resource {
        return Face {
            font: font.clone(),
            shear: false,
        };
    }
    let name = request.face_name().to_lowercase();
    let bold = request.field(16) >= 600;
    let italic = request.logfont[20] != 0;
    let key = format!("{name}/{bold}/{italic}");
    let mut cache = FACES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(face) = cache.get(&key) {
        return face.clone();
    }
    // Only known file names are used: a guest face name is never a host path.
    let spec = builtin_face(&name);
    let (windows, family) = (spec.files, spec.outlines);
    let index = usize::from(bold) + 2 * usize::from(italic);
    let mut roots = Vec::new();
    if let Some(root) = std::env::var_os("POCKETHLE_FONTS_DIR") {
        roots.push(PathBuf::from(root));
    }
    // Opt-in external directory on every platform. Do not depend on host fonts:
    // bundled fonts give Android and Windows identical default substitution.
    let mut found = None;
    for root in roots {
        let path = root.join(windows[index]);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() <= 8 * 1024 * 1024) {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(font) = FontArc::try_from_vec(bytes) {
                    found = Some(Face {
                        font,
                        shear: italic && family == "Tahoma",
                    });
                    break;
                }
            }
        }
    }
    let face = found.unwrap_or_else(|| {
        let bytes: &[u8] = match (family, bold, italic) {
            ("Sans", false, false) => include_bytes!("../assets/fonts/LiberationSans-Regular.ttf"),
            ("Sans", true, false) => include_bytes!("../assets/fonts/LiberationSans-Bold.ttf"),
            ("Sans", false, true) => include_bytes!("../assets/fonts/LiberationSans-Italic.ttf"),
            ("Sans", true, true) => include_bytes!("../assets/fonts/LiberationSans-BoldItalic.ttf"),
            ("Serif", false, false) => {
                include_bytes!("../assets/fonts/LiberationSerif-Regular.ttf")
            }
            ("Serif", true, false) => include_bytes!("../assets/fonts/LiberationSerif-Bold.ttf"),
            ("Serif", false, true) => include_bytes!("../assets/fonts/LiberationSerif-Italic.ttf"),
            ("Serif", true, true) => {
                include_bytes!("../assets/fonts/LiberationSerif-BoldItalic.ttf")
            }
            ("Mono", false, false) => include_bytes!("../assets/fonts/LiberationMono-Regular.ttf"),
            ("Mono", true, false) => include_bytes!("../assets/fonts/LiberationMono-Bold.ttf"),
            ("Mono", false, true) => include_bytes!("../assets/fonts/LiberationMono-Italic.ttf"),
            ("Mono", true, true) => include_bytes!("../assets/fonts/LiberationMono-BoldItalic.ttf"),
            ("Tahoma", false, _) => include_bytes!("../assets/fonts/WineTahoma.ttf"),
            ("Tahoma", true, _) => include_bytes!("../assets/fonts/WineTahoma-Bold.ttf"),
            _ => unreachable!(),
        };
        log::debug!(
            "GDI font substitution: {:?} bold={} italic={} -> bundled {}",
            request.face_name(),
            bold,
            italic,
            family
        );
        Face {
            font: FontArc::try_from_slice(bytes).expect("bundled valid font"),
            shear: italic && family == "Tahoma",
        }
    });
    // A guest can request arbitrary face names; keep host memory bounded.
    if cache.len() >= 128 {
        cache.clear();
    }
    cache.insert(key, face.clone());
    face
}

/// Guest-loaded faces belong to one GdiState, never the global fallback cache.
#[derive(Debug, Clone)]
pub struct InstalledFont {
    pub family: String,
    pub full_name: String,
    pub style: String,
    pub weight: u16,
    pub italic: bool,
    /// OpenType OS/2 Unicode and code-page ranges for this collection face.
    pub signature: [u32; 6],
    pub font: FontArc,
}
pub fn parse_resources(bytes: Vec<u8>) -> Option<Vec<InstalledFont>> {
    if bytes.len() > 8 * 1024 * 1024 {
        return None;
    }
    let count = ttf_parser::fonts_in_collection(&bytes).unwrap_or(1);
    if count == 0 || count > 32 || bytes.len().saturating_mul(count as usize) > 32 * 1024 * 1024 {
        return None;
    }
    let mut fonts = Vec::new();
    for index in 0..count {
        let face = ttf_parser::Face::parse(&bytes, index).ok()?;
        let name = |id| {
            face.names()
                .into_iter()
                .filter(|n| n.name_id == id)
                .find_map(|n| n.to_string())
        };
        let family = name(1)?;
        if family.is_empty() || family.encode_utf16().count() > 31 {
            return None;
        }
        let full_name = name(4).unwrap_or_else(|| family.clone());
        let style = name(2).unwrap_or_else(|| "Regular".into());
        let weight = face.weight().to_number();
        let italic = face.is_italic();
        let signature = signature_from_face(&face);
        let font = ab_glyph::FontVec::try_from_vec_and_index(bytes.clone(), index).ok()?;
        fonts.push(InstalledFont {
            family,
            full_name,
            style,
            weight,
            italic,
            signature,
            font: FontArc::new(font),
        });
    }
    Some(fonts)
}
/// Coverage comes from the selected face's OS/2 table, including the actual
/// collection index for installed fonts, rather than guessing from its name.
fn signature_from_face(face: &ttf_parser::Face<'_>) -> [u32; 6] {
    let mut signature = [0; 6];
    if let Some(table) = face.raw_face().table(ttf_parser::Tag::from_bytes(b"OS/2")) {
        for (index, offset) in [42, 46, 50, 54, 78, 82].into_iter().enumerate() {
            if let Some(bytes) = table.get(offset..offset + 4) {
                signature[index] = u32::from_be_bytes(bytes.try_into().unwrap());
            }
        }
    }
    signature
}

/// Built-in substitutions resolve the same outlines used for metrics/rendering.
pub fn builtin_signature(font: &Font) -> [u32; 6] {
    let face = resolve(font);
    ttf_parser::Face::parse(face.font.font_data(), 0)
        .map(|face| signature_from_face(&face))
        .unwrap_or([0; 6])
}

pub fn bind_resource(resources: &[InstalledFont], font: &mut Font) {
    let name = font.face_name();
    let weight = font.field(16).max(400);
    let italic = font.logfont[20] != 0;
    font.resource = resources
        .iter()
        .filter(|f| f.family.eq_ignore_ascii_case(&name) || f.full_name.eq_ignore_ascii_case(&name))
        .min_by_key(|f| {
            (
                u32::from(f.italic != italic),
                (i32::from(f.weight) - weight).unsigned_abs(),
            )
        })
        .map(|f| f.font.clone());
}

pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub ascent: i32,
    /// Cumulative advance per UTF-16 code unit, as GetTextExtentExPointW requires.
    pub advances: Vec<i32>,
    face: Option<Face>,
    glyphs: Vec<Glyph>,
    fallback: Vec<Glyph>,
    legacy: Vec<(char, i32)>,
    underline: bool,
    strikeout: bool,
    monochrome: bool,
}

pub fn layout(font: Option<&Font>, text: &[u16]) -> Layout {
    layout_dx(font, text, None)
}

fn requested_scale(font: &Font, face: &Face) -> PxScale {
    let pixels = if font.height == 0 {
        12.0
    } else {
        font.height.unsigned_abs().clamp(1, 256) as f32
    };
    // Positive LOGFONT height is the cell, negative height is the EM square.
    let y = if font.height < 0 {
        pixels * face.font.height_unscaled()
            / face
                .font
                .units_per_em()
                .unwrap_or(face.font.height_unscaled())
    } else {
        pixels
    };
    let mut scale = PxScale { x: y, y };
    if font.field(4) != 0 {
        let sf = face.font.as_scaled(scale);
        let average = ('A'..='Z')
            .chain('a'..='z')
            .map(|c| sf.h_advance(sf.glyph_id(c)))
            .sum::<f32>()
            / 52.0;
        scale.x *= (font.field(4).unsigned_abs().clamp(1, 256) as f32) / average.max(1.0);
    }
    scale
}

fn italic_shift(baseline: i32, row: i32) -> i32 {
    ((baseline - row) as f32 * 0.2).round() as i32
}

/// ABC spacing belongs to the selected outline face. Its default glyph is
/// used for unmapped characters, independently of text drawing fallbacks.
pub fn abc_widths(
    font: &Font,
    characters: std::ops::RangeInclusive<u16>,
) -> impl Iterator<Item = [i32; 3]> {
    let face = resolve(font);
    let scale = requested_scale(font, &face);
    characters.map(move |unit| {
        let scaled = face.font.as_scaled(scale);
        let id =
            char::from_u32(u32::from(unit)).map_or(ab_glyph::GlyphId(0), |ch| scaled.glyph_id(ch));
        let advance = scaled.h_advance(id).round() as i32;
        let glyph = id.with_scale_and_position(scale, point(0.0, 0.0));
        let (left, right) = face.font.outline_glyph(glyph).map_or((0, 0), |outline| {
            let bounds = outline.px_bounds();
            if face.shear {
                // The Tahoma substitution can use the renderer's
                // baseline-relative italic shear.
                (
                    bounds.min.x as i32 + italic_shift(0, bounds.max.y as i32 - 1),
                    bounds.max.x as i32 + italic_shift(0, bounds.min.y as i32),
                )
            } else {
                (bounds.min.x as i32, bounds.max.x as i32)
            }
        });
        [left, right - left, advance - right]
    })
}

pub fn layout_dx(font: Option<&Font>, text: &[u16], dx: Option<&[i32]>) -> Layout {
    let face = font.map(resolve);
    let mut result = Layout {
        width: 0,
        height: 8,
        ascent: 8,
        advances: Vec::new(),
        face,
        glyphs: Vec::new(),
        fallback: Vec::new(),
        legacy: Vec::new(),
        underline: false,
        strikeout: false,
        monochrome: false,
    };
    let mut cursor = 0.0f32;
    let mut offset = 0usize;
    let mut scaled = None;
    if let (Some(f), Some(face)) = (font, result.face.as_ref()) {
        let scale = requested_scale(f, face);
        let sf = face.font.as_scaled(scale);
        // GDI exposes integer ascent/descent, rounded independently. A ceil
        // of the combined floating height adds a pixel to ordinary UI fonts
        // (Tahoma at 11 px EM becomes 14 instead of 11 + 2 = 13), shifting
        // dialog-unit layouts relative to pixel-positioned child controls.
        result.ascent = (sf.ascent().round() as i32).max(0);
        result.height = if f.height > 0 {
            f.height.clamp(1, 256)
        } else {
            result.ascent + ((-sf.descent()).round() as i32).max(0)
        }
        .max(1);
        result.underline = f.logfont[21] != 0;
        result.strikeout = f.logfont[22] != 0;
        result.monochrome = f.logfont[26] == 3; // NONANTIALIASED_QUALITY
        scaled = Some(scale);
    }
    for decoded in char::decode_utf16(text.iter().copied()) {
        let ch = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
        let units = ch.len_utf16();
        let primary = result.face.as_ref().zip(scaled);
        let missing = primary.map_or(!(' '..='~').contains(&ch), |(face, _)| {
            face.font.glyph_id(ch).0 == 0
        });
        let fallback = missing
            .then(unicode_face)
            .filter(|face| face.font.glyph_id(ch).0 != 0);
        let advance = if let Some(face) = fallback {
            // Match the selected cell and its baseline, retaining explicit width.
            let y = result.height as f32;
            let ratio = scaled.map_or(1.0, |scale| scale.x / scale.y);
            let scale = PxScale { x: y * ratio, y };
            let sf = face.font.as_scaled(scale);
            let id = sf.glyph_id(ch);
            let baseline = if primary.is_some() {
                result.ascent as f32
            } else {
                sf.ascent()
            };
            result
                .fallback
                .push(id.with_scale_and_position(scale, point(cursor, baseline)));
            sf.h_advance(id)
        } else if let Some((face, scale)) = primary {
            let sf = face.font.as_scaled(scale);
            let id = sf.glyph_id(ch);
            result
                .glyphs
                .push(id.with_scale_and_position(scale, point(cursor, result.ascent as f32)));
            sf.h_advance(id)
        } else {
            result.legacy.push((ch, cursor.round() as i32));
            6.0
        };
        cursor += dx
            .and_then(|values| values.get(offset..offset + units))
            .map(|values| values.iter().map(|&v| v.clamp(-4096, 4096) as f32).sum())
            .unwrap_or(advance);
        for _ in 0..units {
            result.advances.push(cursor.round() as i32);
        }
        offset += units;
    }
    result.width = cursor.round() as i32;
    result
}

/// GDI LOGFONT escapement in counterclockwise tenths of a degree.
#[derive(Clone, Copy)]
pub struct TextQuarterTurn {
    anchor: (i32, i32),
    turns: i32,
}

impl TextQuarterTurn {
    pub fn new(x: i32, y: i32, escapement: i32) -> Option<Self> {
        let angle = escapement.rem_euclid(3600);
        (matches!(angle, 900 | 1800 | 2700)).then_some(Self {
            anchor: (x, y),
            turns: angle / 900,
        })
    }

    pub fn point(self, x: i32, y: i32) -> (i32, i32) {
        let dx = x.saturating_sub(self.anchor.0);
        let dy = y.saturating_sub(self.anchor.1);
        let (dx, dy) = match self.turns {
            1 => (dy, dx.saturating_neg()),
            2 => (dx.saturating_neg(), dy.saturating_neg()),
            _ => (dy.saturating_neg(), dx),
        };
        (
            self.anchor.0.saturating_add(dx),
            self.anchor.1.saturating_add(dy),
        )
    }

    pub fn bounds(self, [left, top, right, bottom]: [i32; 4]) -> [i32; 4] {
        let (ax, ay) = self.point(left, top);
        let (bx, by) = self.point(right.saturating_sub(1), bottom.saturating_sub(1));
        [
            ax.min(bx),
            ay.min(by),
            ax.max(bx).saturating_add(1),
            ay.max(by).saturating_add(1),
        ]
    }
}

impl Layout {
    pub fn draw(&self, surface: &mut Surface<'_>, x: i32, y: i32, color: u16, clip: [i32; 4]) {
        self.draw_mapped(surface, x, y, color, clip, None);
    }

    pub fn draw_quarter_turn(
        &self,
        surface: &mut Surface<'_>,
        x: i32,
        y: i32,
        color: u16,
        clip: [i32; 4],
        turn: TextQuarterTurn,
    ) {
        self.draw_mapped(surface, x, y, color, clip, Some(turn));
    }

    fn draw_mapped(
        &self,
        surface: &mut Surface<'_>,
        x: i32,
        y: i32,
        color: u16,
        clip: [i32; 4],
        turn: Option<TextQuarterTurn>,
    ) {
        let map = |x, y| turn.map_or((x, y), |turn| turn.point(x, y));
        let primary = self
            .face
            .as_ref()
            .map(|face| (face, self.glyphs.as_slice()));
        let fallback =
            (!self.fallback.is_empty()).then(|| (unicode_face(), self.fallback.as_slice()));
        for (face, glyphs) in primary.into_iter().chain(fallback) {
            for glyph in glyphs {
                if let Some(outline) = face.font.outline_glyph(glyph.clone()) {
                    let bounds = outline.px_bounds();
                    outline.draw(|gx, gy, mut coverage| {
                        let py = bounds.min.y as i32 + gy as i32;
                        let shear = if face.shear {
                            italic_shift(self.ascent, py)
                        } else {
                            0
                        };
                        let px = x
                            .saturating_add(bounds.min.x as i32)
                            .saturating_add(gx as i32)
                            .saturating_add(shear);
                        let py = y.saturating_add(py);
                        if self.monochrome {
                            coverage = if coverage >= 0.5 { 1.0 } else { 0.0 };
                        }
                        let (px, py) = map(px, py);
                        blend(surface, px, py, color, coverage, clip);
                    });
                }
            }
        }
        {
            for &(ch, advance) in &self.legacy {
                crate::font::draw_char_sized_clipped(
                    surface,
                    x.saturating_add(advance),
                    y,
                    ch,
                    color,
                    6,
                    8,
                    clip,
                );
            }
        }
        for line in [
            self.underline.then_some(self.ascent + 1),
            self.strikeout.then_some(self.ascent * 2 / 3),
        ]
        .into_iter()
        .flatten()
        {
            let (sw, sh) = surface.dimensions();
            let range = if turn.is_some() {
                x..x.saturating_add(self.width.min(sw.max(sh) as i32))
            } else {
                x.max(clip[0]).max(0)..x.saturating_add(self.width).min(clip[2]).min(sw as i32)
            };
            for px in range {
                let (px, py) = map(px, y.saturating_add(line));
                blend(surface, px, py, color, 1.0, clip);
            }
        }
    }
}

fn blend(surface: &mut Surface<'_>, x: i32, y: i32, color: u16, coverage: f32, clip: [i32; 4]) {
    let (w, h) = surface.dimensions();
    if coverage <= 0.0
        || x < 0
        || y < 0
        || x >= w as i32
        || y >= h as i32
        || x < clip[0]
        || y < clip[1]
        || x >= clip[2]
        || y >= clip[3]
    {
        return;
    }
    let offset = (y as usize * w as usize + x as usize) * 2;
    let pixels = surface.pixels();
    let bg = u16::from_le_bytes([pixels[offset], pixels[offset + 1]]);
    let a = (coverage.clamp(0.0, 1.0) * 255.0).round() as u32;
    let channel = |shift, mask: u16| {
        let fg = ((color >> shift) & mask) as u32;
        let bg = ((bg >> shift) & mask) as u32;
        ((fg * a + bg * (255 - a) + 127) / 255) as u16
    };
    surface.put_pixel(
        x,
        y,
        (channel(11, 31) << 11) | (channel(5, 63) << 5) | channel(0, 31),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gdi_integer_cell_metrics_round_ascent_and_descent_before_dialog_layout() {
        let face =
            FontArc::try_from_slice(include_bytes!("../assets/fonts/WineTahoma.ttf")).unwrap();
        let mut f = Font::new(-11);
        f.resource = Some(face);
        let line = layout(Some(&f), &[]);
        assert_eq!((line.ascent, line.height), (11, 13));
        let metrics = metrics_w(Some(&f));
        let at = |i| i32::from_le_bytes(metrics[i..i + 4].try_into().unwrap());
        assert_eq!((at(0), at(4), at(8), at(12)), (13, 11, 2, 2));
        assert_eq!(at(0), at(4) + at(8));
        for height in [1, 11, 16, 24] {
            f.height = height;
            f.logfont[..4].copy_from_slice(&height.to_le_bytes());
            assert_eq!(layout(Some(&f), &[]).height, height);
        }
    }

    #[test]
    fn font_truetype_metrics_unicode_and_clipping() {
        let f = Font::new(-16);
        let thin = layout(Some(&f), &"iii".encode_utf16().collect::<Vec<_>>());
        let wide = layout(Some(&f), &"WWWé".encode_utf16().collect::<Vec<_>>());
        assert!(wide.width > thin.width * 2);
        assert_eq!(wide.advances.last(), Some(&wide.width));
        let mut bitmap = crate::gdi::Bitmap::new(80, 32);
        let mut surface = Surface::Bitmap(&mut bitmap);
        wide.draw(&mut surface, 0, 0, 0xffff, [3, 2, 25, 20]);
        let mut painted = false;
        for y in 0..32 {
            for x in 0..80 {
                let off = (y * 80 + x) * 2;
                let pixel = u16::from_le_bytes([surface.pixels()[off], surface.pixels()[off + 1]]);
                if !(3..25).contains(&x) || !(2..20).contains(&y) {
                    assert_eq!(pixel, 0);
                }
                painted |= pixel != 0;
            }
        }
        assert!(painted);
    }
    #[test]
    fn clockwise_escapement_rotates_the_glyphs_around_the_text_origin() {
        let font = Font::new(-16);
        let text: Vec<_> = "Resume".encode_utf16().collect();
        let layout = layout(Some(&font), &text);
        let mut regular = crate::gdi::Bitmap::new(128, 128);
        let mut rotated = crate::gdi::Bitmap::new(128, 128);
        let turn = TextQuarterTurn::new(64, 16, 2700).unwrap();
        layout.draw(
            &mut Surface::Bitmap(&mut regular),
            64,
            16,
            0xffff,
            [0, 0, 128, 128],
        );
        layout.draw_quarter_turn(
            &mut Surface::Bitmap(&mut rotated),
            64,
            16,
            0xffff,
            [0, 0, 128, 128],
            turn,
        );
        let mut painted = false;
        for (index, pixel) in regular.pixels.chunks_exact(2).enumerate() {
            if pixel != [0, 0] {
                let (x, y) = ((index % 128) as i32, (index / 128) as i32);
                let offset = ((16 + x - 64) * 128 + (64 - y + 16)) as usize * 2;
                assert_eq!(&rotated.pixels[offset..offset + 2], pixel);
                painted = true;
            }
        }
        assert!(painted);
    }

    #[test]
    fn font_explicit_spacing_and_surrogates() {
        let f = Font::new(14);
        let text: Vec<_> = "A😀B".encode_utf16().collect();
        let result = layout_dx(Some(&f), &text, Some(&[5, 4, 6, 8]));
        assert_eq!(result.advances, [5, 15, 15, 23]);
        assert_eq!(result.width, 23);
        assert_eq!(layout(None, &[65, 66]).width, 12);
    }
}

/// TEXTMETRICW from the face actually selected by the renderer.
pub fn metrics_w(font: Option<&Font>) -> [u8; 60] {
    let mut out = [0; 60];
    let sample: Vec<u16> = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
        .encode_utf16()
        .collect();
    let m = layout(font, &sample);
    let (mut internal, mut external, mut max_width) = (0, 0, 6);
    let (mut first, mut last) = (32u16, 126u16);
    let mut pitch = 0;
    if let (Some(face), Some(glyph)) = (m.face.as_ref(), m.glyphs.first()) {
        let sf = face.font.as_scaled(glyph.scale);
        let em = face
            .font
            .units_per_em()
            .unwrap_or(face.font.height_unscaled())
            * sf.scale_factor().vertical;
        internal = (m.height as f32 - em).round().max(0.0) as i32;
        external = sf.line_gap().round().max(0.0) as i32;
        max_width = (0..face.font.glyph_count().min(65536))
            .map(|i| sf.h_advance(ab_glyph::GlyphId(i as u16)))
            .fold(0f32, f32::max)
            .ceil() as i32;
        let points: Vec<_> = face
            .font
            .codepoint_ids()
            .map(|(_, c)| c as u32)
            .filter(|c| *c <= 65535)
            .collect();
        first = points.iter().copied().min().unwrap_or(32) as u16;
        last = points.iter().copied().max().unwrap_or(126) as u16;
        let fixed = (' '..='~')
            .map(|c| sf.h_advance(sf.glyph_id(c)))
            .all(|w| (w - sf.h_advance(sf.glyph_id('M'))).abs() < 0.01);
        pitch = 4 | u8::from(!fixed);
    }
    let weight = font.map(|f| f.field(16)).filter(|w| *w != 0).unwrap_or(400);
    let values = [
        m.height,
        m.ascent,
        (m.height - m.ascent).max(0),
        internal,
        external,
        ((m.width as f32) / 52.0).round() as i32,
        max_width,
        weight,
        0,
        96,
        96,
    ];
    for (chunk, value) in out[..44].chunks_exact_mut(4).zip(values) {
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    for (chunk, value) in out[44..52].chunks_exact_mut(2).zip([first, last, 63, 32]) {
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    if let Some(f) = font {
        out[52] = f.logfont[20];
        out[53] = f.logfont[21];
        out[54] = f.logfont[22];
        out[55] = pitch | (f.logfont[27] & 0xf0);
        out[56] = f.logfont[23];
    }
    out
}

/// NEWTEXTMETRICW appends design-unit metrics, not the selected pixel size.
pub fn new_metrics_w(font: &Font) -> [u8; 76] {
    let mut out = [0; 76];
    out[..60].copy_from_slice(&metrics_w(Some(font)));
    let face = resolve(font);
    let mut flags = (u32::from(font.field(16) >= 600) * 0x20)
        | u32::from(font.logfont[20] != 0)
        | (u32::from(font.logfont[21] != 0) << 1)
        | (u32::from(font.logfont[22] != 0) << 4);
    if flags == 0 {
        flags = 0x40;
    }
    let values = [
        flags,
        face.font
            .units_per_em()
            .unwrap_or(face.font.height_unscaled())
            .round()
            .max(1.0) as u32,
        face.font.height_unscaled().round().max(1.0) as u32,
        face.font
            .h_advance_unscaled(face.font.glyph_id('x'))
            .round()
            .max(0.0) as u32,
    ];
    for (field, value) in out[60..].chunks_exact_mut(4).zip(values) {
        field.copy_from_slice(&value.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod enumeration_metrics_tests {
    use super::*;
    #[test]
    fn design_units_do_not_change_with_requested_pixel_size() {
        let mut small = Font::new(-12);
        let mut large = Font::new(-30);
        let a = new_metrics_w(&small);
        let b = new_metrics_w(&large);
        assert_eq!(&a[64..], &b[64..]);
        assert_ne!(&a[..4], &b[..4]);
        assert_eq!(u32::from_le_bytes(a[64..68].try_into().unwrap()), 2048);
        assert!(u32::from_le_bytes(a[72..76].try_into().unwrap()) > 16);
        small.logfont[16..20].copy_from_slice(&700u32.to_le_bytes());
        small.logfont[20] = 1;
        large.logfont[21] = 1;
        assert_eq!(new_metrics_w(&small)[60], 0x21);
        assert_eq!(new_metrics_w(&large)[60], 2);
    }
}

#[cfg(test)]
mod resolved_family_tests {
    use super::*;

    fn requested(name: &str, weight: i32, italic: bool) -> Font {
        let mut font = Font::new(-16);
        font.logfont[16..20].copy_from_slice(&weight.to_le_bytes());
        font.logfont[20] = u8::from(italic);
        for (out, unit) in font.logfont[28..]
            .chunks_exact_mut(2)
            .zip(name.encode_utf16())
        {
            out.copy_from_slice(&unit.to_le_bytes());
        }
        font
    }

    #[test]
    fn reported_substitution_matches_rendered_family_without_rewriting_logfont() {
        for (name, family) in [
            ("Unavailable Face", "Arial"),
            ("字体不存在", "Arial"),
            ("", "Arial"),
            ("mS SaNs SeRiF", "Tahoma"),
            ("MS Serif", "Times New Roman"),
            ("courier", "Courier New"),
            ("Times New Roman", "Times New Roman"),
        ] {
            for (weight, italic) in [(400, false), (700, false), (400, true), (700, true)] {
                let request = requested(name, weight, italic);
                let original = request.logfont;
                assert_eq!(resolved_family_name(&request), family);
                assert!(builtin_families().contains(&family));
                let expected = requested(family, weight, italic);
                let sample: Vec<_> = "Font mapping 123".encode_utf16().collect();
                let actual = layout(Some(&request), &sample);
                let expected = layout(Some(&expected), &sample);
                assert_eq!(
                    (actual.width, actual.height, actual.advances),
                    (expected.width, expected.height, expected.advances)
                );
                assert_eq!(request.logfont, original);
            }
        }
    }

    #[test]
    fn installed_face_identity_survives_resource_registration_removal_and_restore() {
        let bytes = include_bytes!("../assets/fonts/LiberationSerif-Regular.ttf").to_vec();
        let fonts = parse_resources(bytes.clone()).unwrap();
        let family = fonts[0].family.clone();
        let path = PathBuf::from("/Windows/face.ttf");
        let mut gdi = GdiState::new();
        gdi.install_fonts(path.clone(), fonts, bytes.len());
        let handle = gdi.create_logfont(requested(&family, 400, false));
        assert!(gdi.remove_fonts(&path));
        let (saved, resources, _, _) = gdi.capture_checkpoint().unwrap();
        let mut restored = saved.restore().unwrap();
        resources.restore(&mut restored).unwrap();
        for state in [&gdi, &restored] {
            let Some(GdiObject::Font(font)) = state.get(handle) else {
                panic!("lost font");
            };
            assert!(font.resource.is_some());
            assert_eq!(resolved_family_name(font), family);
        }
    }
}

#[cfg(test)]
mod unicode_fallback_tests {
    use super::*;

    #[test]
    fn missing_glyphs_use_shared_outlines_preserving_ascii_and_utf16_spacing() {
        let ascii: Vec<_> = "Font 123".encode_utf16().collect();
        let stock = layout(None, &ascii);
        assert_eq!((stock.width, stock.height), (48, 8));
        assert!(stock.fallback.is_empty());
        assert_eq!(stock.legacy.len(), 8);
        let label: Vec<_> = "ＭＳ Ｐゴシック 中文".encode_utf16().collect();
        let mut font = Font::new(-16);
        font.logfont[26] = 3;
        let original = font.logfont;
        for selected in [None, Some(&font)] {
            let line = layout_dx(selected, &label, Some(&vec![12; label.len()]));
            assert_eq!(line.width, label.len() as i32 * 12);
            assert!(!line.fallback.is_empty());
            assert!(line.fallback.iter().all(|glyph| glyph.id.0 != 0));
            let mut frame = crate::Framebuffer::new(200, 30);
            frame.pixels.fill(0xff);
            line.draw(&mut Surface::Screen(&mut frame), 0, 0, 0, [0, 0, 12, 24]);
            assert!(frame.pixels.chunks_exact(2).any(|p| p != [255, 255]));
            for row in frame.pixels.chunks_exact(400) {
                assert!(row[24..].iter().all(|&b| b == 255));
            }
        }
        assert_eq!(font.logfont, original);
    }
}
