//! NV attribute stacks. Only GL state is saved, never pixel or buffer storage.
//! The WinCE drivers keep a base frame plus fifteen pushed frames per stack.
use super::*;
use serde::{Deserialize, Serialize};

const LIMIT: usize = 15;
const CURRENT: u32 = 1;
const POINT: u32 = 2;
const LINE: u32 = 4;
const POLYGON: u32 = 8;
const LIGHTING: u32 = 0x40;
const FOG: u32 = 0x80;
const VIEWPORT: u32 = 0x800;
const TRANSFORM: u32 = 0x1000;
const ENABLE: u32 = 0x2000;
const HINT: u32 = 0x8000;
const TEXTURE: u32 = 0x40000;
const SCISSOR: u32 = 0x80000;
const CLIENT_ARRAYS: u32 = 2;

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Stacks {
    server: Vec<Server>,
    client: Vec<Option<Client>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Client {
    arrays: [ArrayPointer; 4],
    bindings: [u32; 2],
    coords: [ArrayPointer; MAX_TEXTURE_UNITS],
    unit: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Server {
    mask: u32,
    state: PipelineState,
    es: es11::Es11State,
    lighting: crate::lighting::LightingState,
    mode: MatrixMode,
    clear_color: [f32; 4],
    clear_depth: f32,
    color: [f32; 4],
    normal: [f32; 3],
    cull: CullMode,
    scissor: Option<(i32, i32, i32, i32)>,
    scissor_enabled: bool,
    unit: u32,
    textures: [TextureUnitState; MAX_TEXTURE_UNITS],
    combiner: bool,
}

impl Stacks {
    pub(super) fn validate(&self, driver: GlesDriver) -> Result<(), String> {
        if self.server.len() > LIMIT
            || self.client.len() > LIMIT
            || self
                .server
                .iter()
                .any(|f| f.unit as usize >= driver.texture_units())
            || self
                .client
                .iter()
                .flatten()
                .any(|f| f.unit as usize >= driver.coordinate_sets())
        {
            return Err("invalid saved NV attribute stack".into());
        }
        Ok(())
    }
    pub(super) fn textures(&self) -> impl Iterator<Item = u32> + '_ {
        self.server
            .iter()
            .filter(|s| s.mask & TEXTURE != 0)
            .flat_map(|s| s.textures.iter().map(|t| t.bound_texture))
    }
    pub(super) fn buffers(&self) -> impl Iterator<Item = u32> + '_ {
        self.client.iter().flatten().flat_map(|s| {
            s.bindings
                .into_iter()
                .chain(s.arrays.iter().chain(&s.coords).map(|p| p.buffer))
        })
    }
}

impl Context {
    pub fn push_client_attrib(&mut self, mask: u32) {
        if self.attributes.client.len() >= LIMIT {
            self.set_error(GL_STACK_OVERFLOW);
            return;
        }
        // The NV client table has a zero-size pixel-store entry. Pixel
        // alignment is not part of the driver vertex-array group.
        self.attributes
            .client
            .push((mask & CLIENT_ARRAYS != 0).then(|| Client {
                arrays: [
                    self.vertex_array,
                    self.color_array,
                    self.normal_array,
                    self.point_size_array,
                ],
                bindings: [self.array_buffer, self.element_array_buffer],
                coords: self.texture_units.map(|u| u.texcoord_array),
                unit: self.client_active_texture,
            }));
    }

    pub fn pop_client_attrib(&mut self) {
        let Some(frame) = self.attributes.client.pop() else {
            self.set_error(GL_STACK_UNDERFLOW);
            return;
        };
        if let Some(frame) = frame {
            [
                self.vertex_array,
                self.color_array,
                self.normal_array,
                self.point_size_array,
            ] = frame.arrays;
            [self.array_buffer, self.element_array_buffer] = frame.bindings;
            self.client_active_texture = frame.unit;
            for (unit, array) in self.texture_units.iter_mut().zip(frame.coords) {
                unit.texcoord_array = array;
            }
            self.collect_shared_objects();
        }
    }

    pub fn push_attrib(&mut self, mask: u32) {
        if self.attributes.server.len() >= LIMIT {
            self.set_error(GL_STACK_OVERFLOW);
            return;
        }
        self.attributes.server.push(Server {
            mask,
            state: self.state.clone(),
            es: self.es11.attribute_state(),
            lighting: self.lighting,
            mode: self.matrix_mode,
            clear_color: self.clear_color,
            clear_depth: self.clear_depth,
            color: self.current_color,
            normal: self.current_normal,
            cull: self.cull_mode,
            scissor: self.scissor_box,
            scissor_enabled: self.scissor_enabled,
            unit: self.active_texture,
            textures: self.texture_units,
            combiner: self.combiner_programs.is_enabled(),
        });
    }

    pub fn pop_attrib(&mut self) {
        let Some(f) = self.attributes.server.pop() else {
            self.set_error(GL_STACK_UNDERFLOW);
            return;
        };
        let has = |mask| f.mask & mask != 0;
        let old = f.state;
        let s = &mut self.state;
        if has(CURRENT) {
            self.current_color = f.color;
            self.current_normal = f.normal;
            self.es11.current_texcoords = f.es.current_texcoords;
            self.current_texcoord = f.textures[0].current_texcoord;
            for (unit, prev) in self.texture_units.iter_mut().zip(f.textures) {
                unit.current_texcoord = prev.current_texcoord;
            }
        }
        if has(POINT) {
            s.point_size = old.point_size;
            self.es11.point_min = f.es.point_min;
            self.es11.point_max = f.es.point_max;
            self.es11.point_max_changed = f.es.point_max_changed;
            self.es11.point_fade = f.es.point_fade;
            self.es11.attenuation = f.es.attenuation;
        }
        if has(POINT | ENABLE) {
            s.point_sprite = old.point_sprite;
        }
        if has(LINE) {
            s.line_width = old.line_width;
        }
        if has(VIEWPORT) {
            s.viewport = old.viewport;
            s.depth_range = old.depth_range;
        }
        if has(SCISSOR) {
            self.scissor_box = f.scissor;
        }
        if has(SCISSOR | ENABLE) {
            self.scissor_enabled = f.scissor_enabled;
        }
        s.scissor = if self.scissor_enabled {
            self.scissor_box
        } else {
            None
        };
        if has(POLYGON) {
            self.cull_mode = f.cull;
            s.front_face = old.front_face;
            s.polygon_factor = old.polygon_factor;
            s.polygon_units = old.polygon_units;
        }
        if has(POLYGON | ENABLE) {
            self.cull_enabled = old.cull.is_some();
            s.polygon_offset = old.polygon_offset;
        }
        if has(FOG) {
            s.fog_color = old.fog_color;
            s.fog_density = old.fog_density;
            s.fog_start = old.fog_start;
            s.fog_end = old.fog_end;
            s.fog_mode = old.fog_mode;
        }
        if has(FOG | ENABLE) {
            s.fog = old.fog;
        }
        if has(GL_DEPTH_BUFFER_BIT) {
            s.depth_write = old.depth_write;
            s.depth_func = old.depth_func;
            self.clear_depth = f.clear_depth;
        }
        if has(GL_DEPTH_BUFFER_BIT | ENABLE) {
            s.depth_test = old.depth_test;
        }
        if has(GL_STENCIL_BUFFER_BIT | ENABLE) {
            self.es11.stencil = f.es.stencil;
        }
        if has(GL_COLOR_BUFFER_BIT) {
            self.clear_color = f.clear_color;
            s.color_mask = old.color_mask;
            s.alpha_func = old.alpha_func;
            s.alpha_ref = old.alpha_ref;
            s.blend_src = old.blend_src;
            s.blend_dst = old.blend_dst;
            s.logic_mode = old.logic_mode;
        }
        if has(GL_COLOR_BUFFER_BIT | ENABLE) {
            s.alpha_test = old.alpha_test;
            s.blend = old.blend;
            s.logic_op = old.logic_op;
            self.es11.dither = f.es.dither;
        }
        if has(LIGHTING) {
            s.smooth_shading = old.smooth_shading;
            self.lighting = crate::lighting::LightingState {
                normalize: self.lighting.normalize,
                rescale: self.lighting.rescale,
                ..f.lighting
            };
        } else if has(ENABLE) {
            self.lighting.enabled = f.lighting.enabled;
            self.lighting.color_material = f.lighting.color_material;
            for (light, saved) in self.lighting.lights.iter_mut().zip(f.lighting.lights) {
                light.enabled = saved.enabled;
            }
        }
        if has(TRANSFORM) {
            self.matrix_mode = f.mode;
            self.es11.planes = f.es.planes;
        }
        if has(TRANSFORM | ENABLE) {
            self.es11.clip_enabled = f.es.clip_enabled;
            self.lighting.normalize = f.lighting.normalize;
            self.lighting.rescale = f.lighting.rescale;
        }
        if has(TEXTURE) {
            self.active_texture = f.unit;
            self.bound_texture = f.textures[0].bound_texture;
            self.es11.combiners = f.es.combiners;
            s.point_coord_replace = old.point_coord_replace;
            for (unit, prev) in self.texture_units.iter_mut().zip(f.textures) {
                *unit = TextureUnitState {
                    texcoord_array: unit.texcoord_array,
                    current_texcoord: unit.current_texcoord,
                    ..prev
                };
            }
        }
        if has(TEXTURE | ENABLE) {
            self.combiner_programs.set_enabled(f.combiner);
            for (unit, prev) in self.texture_units.iter_mut().zip(f.textures) {
                unit.texture_enabled = prev.texture_enabled;
            }
        }
        for (key, value) in f.es.auxiliary {
            if has(match key {
                0xb91..=0xb98 => GL_STENCIL_BUFFER_BIT,
                0xc50..=0xc54 | 0x8192 => HINT,
                _ => 0,
            }) {
                self.es11.auxiliary.insert(key, value);
            }
        }
        self.sync_cull();
        if has(ENABLE) {
            self.es11.extra_enables = f.es.extra_enables;
        } else {
            for (mask, cap) in [(POINT, GL_POINT_SMOOTH), (LINE, GL_LINE_SMOOTH)] {
                if has(mask) {
                    self.set_capability(cap, f.es.extra_enables.contains(&cap));
                }
            }
        }
        if has(TEXTURE) {
            self.collect_shared_objects();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nv_attrib_masks_and_bounded_stacks_survive_snapshot() {
        let mut c = Context::new(4, 4);
        c.driver = GlesDriver::GoForce5500;
        c.push_attrib(GL_COLOR_BUFFER_BIT);
        c.set_capability(GL_DEPTH_TEST, true);
        c.set_capability(GL_BLEND, true);
        c.push_client_attrib(CLIENT_ARRAYS);
        c.client_active_texture = 3;
        let mut c = c.capture_state(&mut None).unwrap().restore().unwrap();
        c.pop_attrib();
        c.pop_client_attrib();
        assert_eq!(c.client_active_texture, 0);
        assert!(c.state.depth_test && !c.state.blend);
        for _ in 0..LIMIT {
            c.push_attrib(ENABLE);
        }
        c.push_attrib(ENABLE);
        assert_eq!(c.take_error(), GL_STACK_OVERFLOW);
        for _ in 0..LIMIT {
            c.pop_attrib();
        }
        c.pop_attrib();
        assert_eq!(c.take_error(), GL_STACK_UNDERFLOW);
    }

    #[test]
    fn nv_attrib_retains_objects_across_name_reuse() {
        let mut c = Context::new(4, 4);
        c.driver = GlesDriver::Companion;
        c.bind_texture(GL_TEXTURE_2D, 9);
        let id = c.bound_texture;
        c.push_attrib(TEXTURE);
        c.delete_textures(&[9]);
        c.bind_texture(GL_TEXTURE_2D, 9);
        assert_ne!(id, c.bound_texture);
        c.pop_attrib();
        assert_eq!(id, c.bound_texture);
        assert!(c.textures.contains_key(&id));

        c.bind_buffer(GL_ARRAY_BUFFER, 9);
        let id = c.array_buffer;
        c.push_client_attrib(CLIENT_ARRAYS);
        c.delete_buffers(&[9]);
        c.bind_buffer(GL_ARRAY_BUFFER, 9);
        assert_ne!(id, c.array_buffer);
        c.pop_client_attrib();
        assert_eq!(id, c.array_buffer);
        assert!(c.buffers.contains_key(&id));
    }
}
