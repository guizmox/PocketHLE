//! Declarative material edits for one game session. No GLSL or paths supplied by the file.
use super::Renderer;
pub use super::{material::Sample, MaterialKey};
use std::cell::RefCell;

pub const LIMIT: usize = 16 * 1024;

pub const MAX_RULES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub material: MaterialKey,
    pub color: [[f32; 3]; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask: Option<[f32; 4]>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    version: u8,
    game: String,
    material: Option<MaterialKey>,
    color: Option<[[f32; 3]; 3]>,
    mask: Option<[f32; 4]>,
    materials: Option<Vec<Rule>>,
}

pub struct Pack {
    pub game: String,
    rules: Vec<Rule>,
}

impl Pack {
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    fn install(&self, renderer: &mut Renderer) -> Result<(), String> {
        if let [rule] = self.rules.as_slice() {
            return renderer.set_draw_override(None, Some(&rule.expression()), Some(rule.material));
        }
        // All materials share one program. Omit mask math entirely for unmasked packs.
        let mask = if self.rules.iter().any(|r| r.mask.is_some()) {
            "if (edits[3].w > 0.0) return mix(rgb, c, smoothstep(0.0, edits[3].w, dot(rgb, edits[3].xyz)));"
        } else {
            ""
        };
        let fragment = format!(
            "#define POCKET_SURFACE_RGB pocketRGB\n
            uniform vec4 edits[4];
            vec3 pocketRGB(vec3 rgb) {{
                vec3 c = vec3(dot(rgb,edits[0].xyz),dot(rgb,edits[1].xyz),dot(rgb,edits[2].xyz));
                {mask}
                return c;
            }}
            {}",
            super::FRAGMENT
        );
        renderer.host.make_current()?;
        let program =
            unsafe { renderer.compile_draw_variant(super::VERTEX, &fragment, &["edits[0]"])? };
        let filter =
            super::material::Multi::new(&self.rules, program.1["edits[0]"], !mask.is_empty());
        renderer.replace_override(Some(Box::new(super::DrawOverride {
            program,
            material: super::Selection::Many(Box::new(filter)),
        })));
        Ok(())
    }
}

impl Renderer {
    pub fn scan_materials(&mut self, output: std::sync::mpsc::Sender<Sample>) {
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
    let rules = match (d.version, d.material, d.color, d.mask, d.materials) {
        (1, Some(material), Some(color), mask, None) => vec![Rule {
            material,
            color,
            mask,
        }],
        (2, None, None, None, Some(rules)) => rules,
        _ => return Err("Invalid graphics pack version or fields".into()),
    };
    if d.game.trim().is_empty() || !(1..=MAX_RULES).contains(&rules.len()) {
        return Err(format!("Specify a game and 1–{MAX_RULES} materials"));
    }
    for (i, rule) in rules.iter().enumerate() {
        let k = rule.material;
        if k.unit >= 4
            || k.texture.width == 0
            || k.texture.height == 0
            || !rule
                .color
                .iter()
                .flatten()
                .chain(rule.mask.iter().flatten())
                .all(|v| (-8.0..=8.0).contains(v))
            || rule.mask.is_some_and(|m| m[3] < 0.001)
        {
            return Err(format!("Invalid graphics pack material {}", i + 1));
        }
        if rules[..i].iter().any(|r| r.material == k) {
            return Err(format!("Duplicate material {}", i + 1));
        }
    }
    Ok(Pack {
        game: d.game,
        rules,
    })
}

impl Rule {
    fn expression(&self) -> String {
        let dot = |[r, g, b]: [f32; 3]| format!("dot(rgb,vec3({r:?},{g:?},{b:?}))");
        let [r, g, b] = self.color.map(dot);
        let mut rgb = format!("vec3({r},{g},{b})");
        if let Some([r, g, b, width]) = self.mask {
            rgb = format!(
                "mix(rgb,{rgb},smoothstep(0.0,{width:?},{}))",
                dot([r, g, b])
            );
        }
        rgb
    }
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
            if let Err(e) = p.install(renderer) {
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
    fn multi_pack_rejects_duplicate_or_invalid_rules_as_a_unit() {
        let first = parse(SAMPLE.as_bytes()).unwrap().rules[0];
        let mut second = first;
        second.material.blend = true;
        let encode = |rules: &[Rule]| {
            serde_json::to_vec(&serde_json::json!({"version":2,"game":"test","materials":rules}))
                .unwrap()
        };
        assert_eq!(
            parse(&encode(&[first, second])).unwrap().rules(),
            &[first, second]
        );
        assert!(parse(&encode(&[first, first])).is_err());
        assert!(parse(&encode(&[])).is_err());
        let mut invalid = second;
        invalid.color[2][1] = 9.;
        assert!(parse(&encode(&[first, invalid])).is_err());
        let list: Vec<_> = (0..=MAX_RULES)
            .map(|i| {
                let mut r = first;
                r.material.texture.crc32 = i as u32;
                r
            })
            .collect();
        assert!(parse(&encode(&list[..MAX_RULES])).is_ok());
        assert!(parse(&encode(&list)).is_err());
    }

    #[test]
    fn bounded_numeric_pack_is_scoped() {
        let p = parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(p.rules[0].material.texture.crc32, 0xb1eeb896);
        assert!(p.rules[0].expression().contains("smoothstep"));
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
