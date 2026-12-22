//! One declarative edit per game session. No GLSL or paths supplied by the file.
pub use super::MaterialKey;
use super::Renderer;
use std::cell::RefCell;

pub const LIMIT: usize = 16 * 1024;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    version: u8,
    game: String,
    material: MaterialKey,
    color: [[f32; 3]; 3],
    mask: Option<[f32; 4]>,
}

pub struct Pack {
    pub game: String,
    key: MaterialKey,
    rgb: String,
}

impl Renderer {
    pub fn scan_materials(&mut self, output: std::sync::mpsc::Sender<MaterialKey>) {
        self.material_scan = Some(Box::new(super::material::Scan {
            until: std::time::Instant::now() + std::time::Duration::from_millis(500),
            output,
            keys: Vec::new(),
            textures: Default::default(),
        }));
    }

    /// Never replace an active game pack for a preview.
    pub fn highlight_material(&mut self, key: MaterialKey) -> Result<(), String> {
        if self.draw_override.is_some() && self.highlight_until.is_none() {
            return Err("Disable the graphics pack and restart before highlighting.".into());
        }
        self.set_draw_override(None, Some("vec3(1.,0.,1.)"), Some(key))?;
        self.highlight_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
        Ok(())
    }
}

pub fn parse(bytes: &[u8]) -> Result<Pack, String> {
    if bytes.len() > LIMIT {
        return Err("Graphics pack exceeds 16 KiB".into());
    }
    let d: Descriptor = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if d.version != 1
        || d.game.trim().is_empty()
        || d.material.unit >= 4
        || d.material.texture.width == 0
        || d.material.texture.height == 0
        || !d
            .color
            .iter()
            .flatten()
            .chain(d.mask.iter().flatten())
            .all(|v| (-8.0..=8.0).contains(v))
        || d.mask.is_some_and(|m| m[3] < 0.001)
    {
        return Err("Invalid graphics pack version, target or color values".into());
    }
    let dot = |[r, g, b]: [f32; 3]| format!("dot(rgb,vec3({r:?},{g:?},{b:?}))");
    let [r, g, b] = d.color.map(dot);
    let mut rgb = format!("vec3({r},{g},{b})");
    if let Some([r, g, b, width]) = d.mask {
        rgb = format!(
            "mix(rgb,{rgb},smoothstep(0.0,{width:?},{}))",
            dot([r, g, b])
        );
    }
    Ok(Pack {
        game: d.game,
        key: d.material,
        rgb,
    })
}

// Contexts can be recreated during restore. Never serialize the host selection.
thread_local! {
    static ACTIVE: RefCell<Option<Pack>> = const { RefCell::new(None) };
}

#[must_use]
pub struct Scope(Option<Pack>, std::marker::PhantomData<std::rc::Rc<()>>);

pub fn enter(pack: Option<Pack>) -> Scope {
    Scope(ACTIVE.replace(pack), std::marker::PhantomData)
}

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.set(self.0.take());
    }
}

pub(super) fn apply(renderer: &mut Renderer) {
    ACTIVE.with_borrow(|active| {
        if let Some(p) = active {
            if let Err(e) = renderer.set_draw_override(None, Some(&p.rgb), Some(p.key)) {
                log::warn!("Graphics pack disabled: {e}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &str = include_str!("../../../../examples/shaders/ChicaneBlue.phgfx");

    #[cfg(unix)]
    #[test]
    #[ignore = "requires native GL and GLES"]
    fn pack_follows_new_renderers_only_within_the_game() {
        {
            let _scope = enter(Some(parse(SAMPLE.as_bytes()).unwrap()));
            assert!(Renderer::new(4, 4).unwrap().draw_override.is_some());
            assert!(Renderer::new_es_for_test(4, 4)
                .unwrap()
                .draw_override
                .is_some());
        }
        assert!(Renderer::new(4, 4).unwrap().draw_override.is_none());
    }

    #[test]
    fn bounded_numeric_pack_is_scoped() {
        let p = parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(p.key.texture.crc32, 0xb1eeb896);
        assert!(p.rgb.contains("smoothstep"));
        {
            let _game = enter(Some(p));
            {
                let _child = enter(None);
                ACTIVE.with_borrow(|a| assert!(a.is_none()));
            }
            ACTIVE.with_borrow(|a| assert_eq!(a.as_ref().unwrap().game, "GZGA200016"));
        }
        ACTIVE.with_borrow(|a| assert!(a.is_none()));
        for invalid in [
            SAMPLE.replace("0.12", "0"),
            SAMPLE.replace("0.12", "1e50"),
            SAMPLE.replace("\"unit\": 0", "\"unit\": 4"),
            SAMPLE.replace("\"version\": 1", "\"version\": 2"),
            SAMPLE.replace("\"game\"", "\"source\""),
            " ".repeat(LIMIT + 1),
        ] {
            assert!(parse(invalid.as_bytes()).is_err());
        }
    }
}
