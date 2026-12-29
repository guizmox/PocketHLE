//! Vertex preparation, per-draw state and submission for the current GL context.
use super::*;

pub(super) struct Batch {
    mode: u32,
    pub(super) count: usize,
    // Byte offset into the bound u16 element buffer. None selects DrawArrays.
    element_offset: Option<usize>,
}
impl Batch {
    pub(super) fn primitive_size(&self) -> usize {
        match self.mode {
            GL_POINTS => 1,
            GL_LINES => 2,
            _ => 3,
        }
    }
    pub(super) fn primitive_starts(&self) -> impl Iterator<Item = usize> {
        let step = self.primitive_size();
        (0..self.count / step * step).step_by(step)
    }
    pub(super) unsafe fn submit(&self, gl: &Gl, first: usize, count: usize) {
        if let Some(offset) = self.element_offset {
            (gl.DrawElements)(
                self.mode,
                count as i32,
                GL_UNSIGNED_SHORT,
                (offset + first * 2) as *const c_void,
            );
        } else {
            (gl.DrawArrays)(self.mode, first as i32, count as i32);
        }
    }
}
impl Renderer {
    pub(super) fn pack_draw_vertices(
        &mut self,
        stream: Option<&VertexStream>,
        vertices: &[Vertex],
        mode: u32,
        layout: VertexLayout,
        state: &PipelineState,
        direct: bool,
        flat_direct: bool,
        guest_indices: Option<&[u16]>,
    ) -> Result<bool, String> {
        let mut indexed = stream.is_some_and(|s| !s.indices.is_empty());
        if stream.is_none() {
            let mut primitive = |v: &[Vertex]| {
                let provoking = *v.last().unwrap();
                for &vertex in v {
                    layout.pack(&mut self.scratch, vertex, provoking, state.smooth_shading);
                }
            };
            if flat_direct {
                pack_flat_triangles(&layout, &mut self.scratch, vertices);
            } else if direct {
                for vertex in vertices {
                    primitive(&[*vertex]);
                }
            } else {
                if !crate::raster::topology::visit(mode, vertices, primitive) {
                    return Err("unsupported GPU primitive".into());
                }
            }
            self.indices.clear();
            let mut packed = std::mem::take(&mut self.packed_scratch);
            packed.clear();
            indexed = !direct;
            if let Some(indices) = guest_indices {
                self.indices.extend_from_slice(indices);
                indexed = true;
            }
            if !direct {
                // Preserve the existing small-key path for ordinary draws.
                // Only a wide packed vertex needs the larger key/cache.
                indexed = if layout.floats <= 32 {
                    unique_records(
                        &self.scratch,
                        layout.floats,
                        &mut self.vertex_keys,
                        &mut packed,
                        &mut self.indices,
                    )
                } else {
                    unique_records(
                        &self.scratch,
                        layout.floats,
                        &mut self.wide_vertex_keys,
                        &mut packed,
                        &mut self.indices,
                    )
                };
            }
            // Do not increase transfer size for draws with little vertex reuse.
            if guest_indices.is_none() {
                indexed &= packed.len() * 4 + self.indices.len() * 2 < self.scratch.len() * 4;
            }
            if indexed && guest_indices.is_none() {
                std::mem::swap(&mut self.scratch, &mut packed);
            }
            self.packed_scratch = packed;
        }
        Ok(indexed)
    }

    pub(super) unsafe fn configure_points(
        &mut self,
        state: &PipelineState,
        mode: u32,
        point_sizes: bool,
    ) {
        let sprite = mode == GL_POINTS && state.point_sprite;
        if mode == GL_POINTS || self.point_drawing {
            if !self.host.es && self.point_sprite_mode != sprite {
                self.toggle(0x8861, sprite);
                self.point_sprite_mode = sprite;
            }
            self.uniform_1i(self.loc("pointArray"), i32::from(point_sizes));
            let point_params = [
                self.render_scale as f32,
                self.point_range[0],
                self.logical_point_range()[1] * self.render_scale as f32,
                if sprite { 1. } else { 0. },
            ];
            self.uniform_4fv(self.loc("pointArrayParams"), 1, point_params.as_ptr());
            let replacements =
                state
                    .point_coord_replace
                    .map(|enabled| if sprite && enabled { 1. } else { 0. });
            self.uniform_4fv(self.loc("pointReplace"), 1, replacements.as_ptr());
            self.uniform_4fv(self.loc("pointReplaceHigh"), 1, replacements[4..].as_ptr());
        }
        self.point_drawing = mode == GL_POINTS;
        self.uniform_1f(
            self.loc("pointSize"),
            ((if sprite {
                state.point_size.round()
            } else {
                state.point_size
            }) * self.render_scale as f32)
                .clamp(
                    self.point_range[0],
                    if mode == GL_POINTS {
                        self.logical_point_range()[1] * self.render_scale as f32
                    } else {
                        self.point_range[1]
                    },
                ),
        );
    }

    pub(super) unsafe fn apply_pipeline(
        &mut self,
        target: &RenderTarget,
        state: &PipelineState,
        offset_factor: f32,
        offset_units: f32,
    ) {
        if self.pipeline.as_ref() != Some(state) {
            (self.gl.LineWidth)(
                (state.line_width * self.render_scale as f32)
                    .clamp(self.line_range[0], self.line_range[1]),
            );
            if !self.host.es {
                self.toggle(0x8642, true);
            }
            let (x, y, w, h) = state.viewport;
            let k = self.render_scale as i32;
            (self.gl.Viewport)(
                x.saturating_mul(k),
                y.saturating_mul(k),
                w.saturating_mul(k),
                h.saturating_mul(k),
            );
            self.scissor(state.scissor);
            self.toggle(GL_DEPTH_TEST, state.depth_test && !target.depth.is_empty());
            (self.gl.DepthFunc)(compare(state.depth_func));
            (self.gl.DepthMask)(state.depth_write as u8);
            self.toggle(GL_BLEND, state.blend && !state.logic_op);
            (self.gl.BlendFunc)(blend(state.blend_src), blend(state.blend_dst));
            self.toggle(GL_CULL_FACE, state.cull.is_some());
            if let Some(c) = state.cull {
                (self.gl.CullFace)(match c {
                    CullMode::Front => GL_FRONT,
                    CullMode::Back => GL_BACK,
                    CullMode::FrontAndBack => GL_FRONT_AND_BACK,
                });
            }
            (self.gl.FrontFace)(if state.front_face == FrontFace::Ccw {
                GL_CCW
            } else {
                GL_CW
            });
            (self.gl.ColorMask)(
                state.color_mask[0] as u8,
                state.color_mask[1] as u8,
                state.color_mask[2] as u8,
                state.color_mask[3] as u8,
            );
            self.toggle(GL_POLYGON_OFFSET_FILL, state.polygon_offset);
            (self.gl.PolygonOffset)(offset_factor, offset_units);
            self.pipeline = Some(state.clone());
        }
    }

    pub(super) unsafe fn upload_lighting(
        &mut self,
        state: &PipelineState,
        transforms: Option<&VertexTransforms>,
        draw_mode: u32,
    ) {
        let lighting = transforms.filter(|t| t.lighting.enabled);
        self.uniform_1i(self.loc("lightingEnabled"), lighting.is_some() as i32);
        self.uniform_1i(
            self.loc("twoSided"),
            (matches!(
                draw_mode,
                GL_TRIANGLES | GL_TRIANGLE_STRIP | GL_TRIANGLE_FAN
            ) && (lighting.is_some_and(|t| t.lighting.two_sided)
                || (transforms.is_none() && state.two_sided_lighting))) as i32,
        );
        if let Some(t) = lighting {
            let l = &t.lighting;
            self.uniform_matrix4fv(self.loc("normalMatrix"), 1, 0, t.normal_matrix.as_ptr());
            self.uniform_1i(
                self.loc("normalMode"),
                if l.normalize {
                    1
                } else if l.rescale {
                    2
                } else {
                    0
                },
            );
            let scale = (t.normal_matrix[8] * t.normal_matrix[8]
                + t.normal_matrix[9] * t.normal_matrix[9]
                + t.normal_matrix[10] * t.normal_matrix[10])
                .sqrt();
            self.uniform_1f(
                self.loc("normalRescale"),
                if scale > 0. { 1. / scale } else { 1. },
            );
            self.uniform_1i(self.loc("colorMaterial"), l.color_material as i32);
            let [x, y, z] = l.viewer_direction();
            for (name, value) in [
                ("viewerAndShininess", [x, y, z, l.shininess]),
                ("modelAmbient", l.model_ambient),
                ("materialAmbient", l.ambient),
                ("materialDiffuse", l.diffuse),
                ("materialSpecular", l.specular),
                ("materialEmission", l.emission),
            ] {
                self.uniform_4fv(self.loc(name), 1, value.as_ptr());
            }
            let ambient: [[f32; 4]; 8] = std::array::from_fn(|i| {
                let mut c = l.lights[i].ambient;
                c[3] = l.lights[i].enabled as u8 as f32;
                c
            });
            // Light alpha is unused (material alpha drives the output).
            // Pack the optional distance limit here to keep the ES uniform budget.
            let diffuse: [[f32; 4]; 8] = l.lights.map(|light| {
                let [r, g, b, _] = light.diffuse;
                [r, g, b, light.range.unwrap_or(-1.)]
            });
            let specular: [[f32; 4]; 8] = std::array::from_fn(|i| l.lights[i].specular);
            let positions: [[f32; 4]; 8] = std::array::from_fn(|i| l.lights[i].position);
            let spot: [[f32; 4]; 8] = std::array::from_fn(|i| {
                let a = l.lights[i];
                [
                    a.spot_direction[0],
                    a.spot_direction[1],
                    a.spot_direction[2],
                    if a.spot_cutoff == 180. {
                        -1.
                    } else {
                        a.spot_cutoff.to_radians().cos().max(0.)
                    },
                ]
            });
            let attenuation: [[f32; 4]; 8] = std::array::from_fn(|i| {
                let a = l.lights[i];
                [
                    a.attenuation[0],
                    a.attenuation[1],
                    a.attenuation[2],
                    a.spot_exponent,
                ]
            });
            for (name, values) in [
                ("lightAmbient[0]", &ambient),
                ("lightDiffuse[0]", &diffuse),
                ("lightSpecular[0]", &specular),
                ("lightPositions[0]", &positions),
                ("lightSpot[0]", &spot),
                ("lightAttenuation[0]", &attenuation),
            ] {
                self.uniform_4fv(self.loc(name), 8, values.as_ptr().cast());
            }
        }
    }

    pub(super) unsafe fn upload_transforms(
        &mut self,
        state: &PipelineState,
        transforms: Option<&VertexTransforms>,
        wide_draw: bool,
        affine: bool,
        simple: bool,
        untextured: bool,
    ) {
        self.uniform_1i(self.loc("objectSpace"), transforms.is_some() as i32);
        let projection = transforms.map(|t| &t.projection).unwrap_or(&IDENTITY);
        let modelview = transforms.map(|t| &t.modelview).unwrap_or(&IDENTITY);
        self.uniform_matrix4fv(self.loc("projectionMatrix"), 1, 0, projection.as_ptr());
        self.uniform_matrix4fv(self.loc("modelviewMatrix"), 1, 0, modelview.as_ptr());
        if !self.untextured_active {
            for (i, name) in TEXTURE_MATRICES
                .iter()
                .take(if wide_draw {
                    self.coordinate_capacity
                } else {
                    4
                })
                .enumerate()
            {
                let matrix = transforms.map(|t| &t.textures[i]).unwrap_or(&IDENTITY);
                self.uniform_matrix4fv(self.loc(name), 1, 0, matrix.as_ptr());
            }
        }
        self.uniform_2f(
            self.loc("depthRange"),
            state.depth_range.0,
            state.depth_range.1,
        );
        self.uniform_1i(
            self.loc("alphaMode"),
            if state.alpha_test {
                compare(state.alpha_func) as i32 - GL_NEVER as i32
            } else {
                7
            },
        );
        if !affine && !simple && !untextured {
            let mut shape = [0.; 4];
            if let Some(c) = state.coverage {
                let k = self.render_scale as f32;
                shape = [
                    c.center[0] * k,
                    c.center[1] * k,
                    c.radius * k,
                    c.half_length * k,
                ];
                self.uniform_2f(self.loc("coverageAxis"), c.axis[0], c.axis[1]);
            }
            self.uniform_4fv(self.loc("coverageShape"), 1, shape.as_ptr());
        }
    }

    pub(super) unsafe fn upload_fog_and_alpha(&mut self, state: &PipelineState) {
        // The software pipeline compares alpha/ref at 8-bit fixed precision.
        // Upload the rounded reference as an exactly representable integer.
        self.uniform_1f(
            self.loc("alphaRef"),
            (state.alpha_ref.clamp(0., 1.) * 255. + 0.5).floor(),
        );
        let mode = if state.fog {
            match state.fog_mode {
                FogMode::Linear => 1,
                FogMode::Exp => 2,
                FogMode::Exp2 => 3,
            }
        } else {
            0
        };
        // Negative fragment modes select window Z. Vertex modes pass
        // the computed factor through vFog (fragment mode 4).
        let (vertex, fragment) = match state.fog_source {
            _ if mode == 0 => (0, 0),
            FogSource::EyeDepth => (0, mode),
            FogSource::WindowDepth => (0, -mode),
            FogSource::VertexDepth => (mode, 4),
            FogSource::VertexRange => (-mode, 4),
        };
        let params = [
            vertex as f32,
            state.fog_start,
            state.fog_end,
            state.fog_density,
        ];
        self.uniform_4fv(self.loc("vertexFog"), 1, params.as_ptr());
        self.uniform_1i(self.loc("fogMode"), fragment);
        self.uniform_4fv(self.loc("fogColor"), 1, state.fog_color.as_ptr());
        for (n, v) in [
            ("fogStart", state.fog_start),
            ("fogEnd", state.fog_end),
            ("fogDensity", state.fog_density),
        ] {
            self.uniform_1f(self.loc(n), v);
        }
    }

    pub(super) unsafe fn bind_draw_textures(
        &mut self,
        names: [u32; MAX_TEXTURE_STAGES],
        wide_draw: bool,
        sampled_units: Option<u8>,
        stages: &[TextureStage],
        textures: &HashMap<u32, Texture>,
        replacement: Option<(usize, u32)>,
        eligible: bool,
    ) -> Result<(), String> {
        for (i, name) in names
            .into_iter()
            .take(if wide_draw { MAX_SAMPLERS } else { 4 })
            .enumerate()
        {
            // NV coordinate routes and sampled textures are independent.
            // Keep all needed vertex coordinates, but do not bind/upload
            // textures or send sampler state for an unreferenced unit.
            if sampled_units.is_some_and(|mask| mask & (1 << i) == 0) {
                continue;
            }
            (self.gl.ActiveTexture)(GL_TEXTURE0 + i as u32);
            let stage = stages.iter().find(|s| s.unit == i);
            let mut id = self.white;
            let mut lod_limit = [1., 1., 0., 0.];
            if stage.is_some() {
                if let Some(tex) = textures.get(&name).filter(|t| t.is_complete()) {
                    let image = replacement
                        .filter(|(unit, _)| *unit == i)
                        .map(|(_, id)| id)
                        .or_else(|| {
                            if !eligible {
                                return None;
                            }
                            let r = self.replacements.as_mut()?;
                            if tex.gpu_copy.is_some() || self.attachments.resident.contains(&name) {
                                return None;
                            }
                            r.lookup(name, tex)
                        });
                    if let Some(image) = image {
                        id = image;
                        (self.gl.BindTexture)(GL_TEXTURE_2D, id);
                        let params = (tex.min_filter, tex.mag_filter, tex.wrap_s, tex.wrap_t);
                        if self.texture_params.get(&id) != Some(&params) {
                            self.params(params.0, params.1, params.2, params.3);
                            self.texture_params.insert(id, params);
                        }
                    } else {
                        (id, lod_limit) = self.bind_sampled_texture(name, tex)?;
                    }
                }
            }
            (self.gl.BindTexture)(GL_TEXTURE_2D, id);
            self.uniform_1i(self.loc(SAMPLERS[i]), i as i32);
            self.uniform_1i(
                self.loc(ENVIRONMENTS[i]),
                stage.map_or(-1, |s| match s.env {
                    TexEnvMode::Modulate => 0,
                    TexEnvMode::Replace => 1,
                    TexEnvMode::Decal => 2,
                    TexEnvMode::Blend => 3,
                    TexEnvMode::Add => 4,
                    TexEnvMode::Combine(_) => 5,
                    TexEnvMode::ModulateColor => 6,
                    TexEnvMode::RecipAddSignedAlpha => 7,
                    TexEnvMode::TextureAlphaModulate => 8,
                    TexEnvMode::FactorAlphaModulate => 9,
                    TexEnvMode::FragmentAlphaModulate => 10,
                    TexEnvMode::AddBlend => 11,
                    TexEnvMode::Dot3Rgba => 12,
                }),
            );
            if self.range_active {
                let (lo, hi) = textures
                    .get(&name)
                    .map_or((-1000., 1000.), |t| t.lod_bounds());
                self.uniform_2f(
                    self.loc(
                        [
                            "lodRange0",
                            "lodRange1",
                            "lodRange2",
                            "lodRange3",
                            "lodRange4",
                            "lodRange5",
                        ][i],
                    ),
                    lo,
                    hi,
                );
            }
            self.uniform_4fv(self.loc(LOD_LIMITS[i]), 1, lod_limit.as_ptr());
            self.uniform_1f(self.loc(LOD_BIASES[i]), stage.map_or(0.0, |s| s.lod_bias));
            if let Some(s) = stage {
                self.uniform_4fv(self.loc(ENV_COLORS[i]), 1, s.env_color.as_ptr());
                if let TexEnvMode::Combine(c) = s.env {
                    let op = |v| match v {
                        0x1e01 => 0.,
                        0x2100 => 1.,
                        0x104 => 2.,
                        0x8574 => 3.,
                        0x8575 => 4.,
                        0x84e7 => 5.,
                        0x86ae => 6.,
                        _ => 7.,
                    };
                    let source = |v| match v {
                        0x1702 => 0.,
                        0x8576 => 1.,
                        0x8577 => 2.,
                        _ => 3.,
                    };
                    let source_vector =
                        |a: [u32; 3]| [source(a[0]), source(a[1]), source(a[2]), 0.];
                    let operand = |a: [u32; 3], base: u32| {
                        [
                            (a[0] - base) as f32,
                            (a[1] - base) as f32,
                            (a[2] - base) as f32,
                            0.,
                        ]
                    };
                    for (parameter, (_, value)) in [
                        (
                            "combineOps",
                            [
                                op(c.rgb),
                                op(c.alpha),
                                c.rgb_scale as f32,
                                c.alpha_scale as f32,
                            ],
                        ),
                        ("combineRgbSource", source_vector(c.rgb_sources)),
                        ("combineAlphaSource", source_vector(c.alpha_sources)),
                        ("combineRgbOperand", operand(c.rgb_operands, 0x300)),
                        ("combineAlphaOperand", operand(c.alpha_operands, 0x302)),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        self.uniform_4fv(
                            self.loc(COMBINE_UNIFORMS[parameter][i]),
                            1,
                            value.as_ptr(),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) unsafe fn bind_vertex_attributes(
        &mut self,
        stream: Option<&VertexStream>,
        layout: VertexLayout,
        attribute_limit: usize,
        wide_draw: bool,
    ) {
        let resident = stream.and_then(|s| s.vertex_store);
        let buffer = resident.map_or(self.buffer, |b| b.name);
        (self.gl.BindBuffer)(GL_ARRAY_BUFFER, buffer);
        if resident.is_none() {
            let (data, length) = stream
                .map(|s| (s.bytes.as_ptr().cast::<c_void>(), s.bytes.len()))
                .unwrap_or((self.scratch.as_ptr().cast(), self.scratch.len() * 4));
            (self.gl.BufferData)(GL_ARRAY_BUFFER, length as isize, data, 0x88e0);
        }
        if let Some(stream) = stream {
            if self.stream_buffer != buffer || self.stream_layout != Some(stream.attributes) {
                self.stream_buffer = buffer;
                for (i, attr) in stream.attributes.iter().take(attribute_limit).enumerate() {
                    if let Some(attr) = attr {
                        (self.gl.EnableVertexAttribArray)(i as u32);
                        (self.gl.VertexAttribPointer)(
                            i as u32,
                            attr.size,
                            attr.ty,
                            attr.normalized,
                            attr.stride,
                            attr.offset as *const c_void,
                        );
                    } else {
                        (self.gl.DisableVertexAttribArray)(i as u32);
                    }
                }
                self.stream_layout = Some(stream.attributes);
            }
            for (i, attr) in stream
                .attributes
                .iter()
                .take(if wide_draw {
                    self.coordinate_capacity + 4
                } else {
                    8
                })
                .enumerate()
            {
                if attr.is_none() {
                    (self.gl.VertexAttrib4fv)(i as u32, stream.constants[i].as_ptr());
                }
            }
            self.attribute_layout = None;
        } else {
            if self.attribute_layout != Some(layout) {
                for (i, attribute) in layout.attributes.iter().take(attribute_limit).enumerate() {
                    if let Some((size, offset)) = attribute {
                        (self.gl.EnableVertexAttribArray)(i as u32);
                        (self.gl.VertexAttribPointer)(
                            i as u32,
                            *size,
                            GL_FLOAT,
                            0,
                            (layout.floats * 4) as i32,
                            (*offset * 4) as *const c_void,
                        );
                    } else {
                        (self.gl.DisableVertexAttribArray)(i as u32);
                    }
                }
                self.attribute_layout = Some(layout);
            }
            self.stream_layout = None;
        }
    }

    pub(super) unsafe fn prepare_batch(
        &self,
        stream: Option<&VertexStream>,
        layout: VertexLayout,
        indexed: bool,
        draw_mode: u32,
    ) -> Batch {
        let elements = stream.and_then(|s| s.index_store);
        let offset = elements.map_or(0, |b| b.offset);
        if indexed {
            let indices = stream
                .map(|s| s.indices.as_slice())
                .unwrap_or(&self.indices);
            (self.gl.BindBuffer)(
                GL_ELEMENT_ARRAY_BUFFER,
                elements.map_or(self.index_buffer, |b| b.name),
            );
            if elements.is_none() {
                (self.gl.BufferData)(
                    GL_ELEMENT_ARRAY_BUFFER,
                    (indices.len() * 2) as isize,
                    indices.as_ptr().cast(),
                    0x88e0,
                );
            }
            Batch {
                mode: draw_mode,
                count: indices.len(),
                element_offset: Some(offset),
            }
        } else {
            Batch {
                mode: draw_mode,
                count: stream.map_or(self.scratch.len() / layout.floats, |s| s.count),
                element_offset: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_submission_ignores_incomplete_primitives() {
        for (mode, count, starts) in [
            (GL_POINTS, 3, vec![0, 1, 2]),
            (GL_LINES, 5, vec![0, 2]),
            (GL_TRIANGLES, 8, vec![0, 3]),
        ] {
            for element_offset in [None, Some(12)] {
                let batch = Batch {
                    mode,
                    count,
                    element_offset,
                };
                assert_eq!(batch.primitive_starts().collect::<Vec<_>>(), starts);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Bias {
    pub(super) offset_factor: f32,
    pub(super) offset_units: f32,
    pub(super) replay_offset_units: f32,
    pub(super) replay: bool,
}

impl Renderer {
    pub(super) fn select_attribute_width(
        &mut self,
        stages: &[TextureStage],
    ) -> Result<(bool, usize), String> {
        // A sampled high unit still needs its white fallback when its image
        // is incomplete and therefore absent from the enabled stage list.
        let wide_draw = stages.iter().any(|s| s.unit >= 4)
            || self
                .combiner
                .as_ref()
                .is_some_and(|(p, _)| !p.supports_texture_units(4));
        if wide_draw && self.coordinate_capacity == 4 {
            return Err("texture coordinates exceed host shader limits".into());
        }
        let attribute_limit = if wide_draw || self.last_wide_draw {
            self.coordinate_capacity + 4
        } else {
            8
        };
        if wide_draw != self.last_wide_draw {
            // Clear the extended attributes once when returning to the compact path.
            self.attribute_layout = None;
            self.stream_layout = None;
        }
        self.last_wide_draw = wide_draw;
        Ok((wide_draw, attribute_limit))
    }
    pub(super) fn draw_bias(&mut self, state: &PipelineState, mode: u32) -> Result<Bias, String> {
        let (offset_factor, mut offset_units) = state.polygon_offset_parameters();
        let compatibility_pass = (self.combiner.is_none()
            && matches!(mode, GL_TRIANGLES | GL_TRIANGLE_STRIP | GL_TRIANGLE_FAN))
        .then(|| state.intel2700g_depth_color_pass())
        .flatten();
        let mut replay_offset_units = compatibility_pass
            .as_ref()
            .filter(|pass| pass.polygon_offset)
            .map_or(0., |pass| pass.polygon_offset_parameters().1);
        if state.intel2700g_depth_bias
            && ((state.polygon_offset && offset_units != 0.) || replay_offset_units != 0.)
        {
            let step = match self.depth_bias_step {
                Some((format, step)) if format == self.depth_format => step,
                _ => {
                    let step = unsafe { depth_bias::measure(self)? };
                    self.depth_bias_step = Some((self.depth_format, step));
                    step
                }
            };
            offset_units /= state.polygon_offset_resolution() * step;
            replay_offset_units /= state.polygon_offset_resolution() * step;
        }
        Ok(Bias {
            offset_factor,
            offset_units,
            replay_offset_units,
            replay: compatibility_pass.is_some(),
        })
    }
    pub(super) unsafe fn replay_depth_color(
        &mut self,
        state: &PipelineState,
        bias: Bias,
        batch: &Batch,
    ) {
        let Bias {
            offset_factor,
            offset_units,
            replay_offset_units,
            ..
        } = bias;
        // Reuse uploaded vertices, indices, textures and shader uniforms.
        // The nearest unbiased depth from the first pass remains intact.
        (self.gl.DepthMask)(0);
        if replay_offset_units != 0. {
            self.toggle(GL_POLYGON_OFFSET_FILL, true);
            (self.gl.PolygonOffset)(0., replay_offset_units);
            self.uniform_1i(self.loc("alphaMode"), 2);
            self.uniform_1f(self.loc("alphaRef"), 255.);
        }
        batch.submit(&self.gl, 0, batch.count);
        (self.gl.DepthMask)(state.depth_write as u8);
        if replay_offset_units != 0. {
            self.toggle(GL_POLYGON_OFFSET_FILL, state.polygon_offset);
            (self.gl.PolygonOffset)(offset_factor, offset_units);
            self.uniform_1i(
                self.loc("alphaMode"),
                if state.alpha_test {
                    compare(state.alpha_func) as i32 - GL_NEVER as i32
                } else {
                    7
                },
            );
            self.uniform_1f(
                self.loc("alphaRef"),
                (state.alpha_ref.clamp(0., 1.) * 255. + 0.5).floor(),
            );
        }
    }
    pub(super) unsafe fn setup_feedback(
        &mut self,
        state: &PipelineState,
        ordered: bool,
        framebuffer_fetch: bool,
        channels: u8,
    ) {
        self.uniform_1i(
            self.loc("logicMode"),
            if state.logic_op {
                (state.logic_mode - 0x1500) as i32
            } else {
                -1
            },
        );
        if ordered || framebuffer_fetch {
            let levels = if self.rgb565 {
                [31., 63., 31., 255.]
            } else {
                [255.; 4]
            };
            self.uniform_4fv(self.loc("logicLevels"), 1, levels.as_ptr());
            self.uniform_1i(
                self.loc("logicDestination"),
                if self.coordinate_capacity > 4 { 5 } else { 4 },
            );
            let loc = self.loc("logicSize");
            (self.gl.Uniform2f)(loc, self.width as f32, self.height as f32);
            (self.gl.ActiveTexture)(GL_TEXTURE0 + if self.coordinate_capacity > 4 { 5 } else { 4 });
            if self.logic_destination == 0 {
                (self.gl.GenTextures)(1, &mut self.logic_destination);
            }
            (self.gl.BindTexture)(GL_TEXTURE_2D, self.logic_destination);
            self.params(
                Filter::Nearest,
                Filter::Nearest,
                Wrap::ClampToEdge,
                Wrap::ClampToEdge,
            );
        }
        if framebuffer_fetch && !ordered {
            // A previous draw may have changed other channels without
            // invalidating any value that this combiner will sample.
            if channels & self.destination_valid_channels != channels
                || self.destination_format != Some((self.width, self.height, self.rgb565))
            {
                self.copy_destination(true);
            }
        }
    }
}

pub(super) fn primitive_mode(
    mode: u32,
    smooth: bool,
    sequential: bool,
    ordered: bool,
    has_indices: bool,
) -> (u32, bool, bool) {
    let flat_direct = !ordered && direct_flat_triangles(mode, smooth, has_indices);
    let direct = flat_direct
        || (!ordered
            && sequential
            && smooth
            && matches!(
                mode,
                GL_TRIANGLES | GL_TRIANGLE_STRIP | GL_TRIANGLE_FAN | GL_POINTS | GL_LINES
            ));
    let draw_mode = if direct {
        mode
    } else {
        match mode {
            GL_POINTS => GL_POINTS,
            GL_LINES | GL_LINE_STRIP | GL_LINE_LOOP => GL_LINES,
            _ => GL_TRIANGLES,
        }
    };
    (draw_mode, flat_direct, direct)
}
