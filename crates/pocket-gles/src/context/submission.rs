//! Draw submission after guest state and index validation.
use super::*;
impl Context {
    pub(super) fn prepare_draw_arrays(
        &mut self,
        mem: &mut dyn GuestMemory,
        mode: u32,
        coordinate_units: u8,
        can_stream: bool,
        count: usize,
        lo: u32,
        hi: u32,
    ) -> Option<crate::gpu::geometry::Binding> {
        let mut vertex_store = None;
        let mut arrays = [ArrayPointer::default(); MAX_TEXTURE_UNITS + 4];
        arrays[0] = self.vertex_array;
        let mut array_count = 1;
        if self.color_array.enabled {
            arrays[array_count] = self.color_array;
            array_count += 1;
        }
        if self.lighting.enabled && self.normal_array.enabled {
            arrays[array_count] = self.normal_array;
            array_count += 1;
        }
        if mode == GL_POINTS && self.point_size_array.enabled {
            arrays[array_count] = self.point_size_array;
            array_count += 1;
        }
        for (unit, state) in self.texture_units.iter().enumerate() {
            let array = state.texcoord_array;
            if coordinate_units & (1 << unit) != 0 && array.enabled {
                arrays[array_count] = array;
                array_count += 1;
            }
        }
        let mut spans = [(0u32, 0u32); MAX_TEXTURE_UNITS + 4];
        let mut span_count = 0;
        let name = self.vertex_array.buffer;
        if can_stream
            && self.state.smooth_shading
            && arrays[..array_count].iter().all(|a| a.buffer == name)
        {
            vertex_store = if name != 0 {
                self.static_vertices(name, &arrays[..array_count], lo, hi)
            } else {
                mem.vertex_store().and_then(|(base, video)| {
                    let mut binding = self
                        .gpu
                        .as_ref()?
                        .geometry_binding(video, GL_ARRAY_BUFFER)?;
                    binding.offset = base as usize;
                    Some(binding)
                })
            };
        }
        for &array in &arrays[..array_count] {
            if array.buffer != 0 || vertex_store.is_some() {
                continue;
            }
            // Sparse draws and large gaps keep the element-by-element path.
            if hi - lo > (count as u32).saturating_mul(4) {
                continue;
            }
            if let Some(span) = array
                .byte_span(lo, hi)
                .filter(|span| span.len() <= 1024 * 1024)
            {
                spans[span_count] = (span.start, span.end);
                span_count += 1;
            }
        }
        spans[..span_count].sort_unstable_by_key(|s| s.0);
        let mut merged = 0;
        for i in 0..span_count {
            let (start, end) = spans[i];
            if merged > 0
                && start <= spans[merged - 1].1
                && end.max(spans[merged - 1].1) - spans[merged - 1].0 <= 1024 * 1024
            {
                spans[merged - 1].1 = end.max(spans[merged - 1].1);
            } else {
                spans[merged] = (start, end);
                merged += 1;
            }
        }
        for &(start, end) in &spans[..merged] {
            let len = (end - start) as usize;
            let mut bytes = self.array_read_pool.pop().unwrap_or_default();
            bytes.clear();
            if mem.read(start, len, &mut bytes) && bytes.len() >= len {
                bytes.truncate(len);
                self.prepared_arrays.push((start, bytes));
            } else {
                bytes.clear();
                self.array_read_pool.push(bytes);
            }
        }
        vertex_store
    }

    pub(super) fn submit_gpu(
        &mut self,
        mode: u32,
        verts: &[Vertex],
        stages: &[raster::TextureStage],
        smooth_range: Option<[f32; 2]>,
        direct_indexed: bool,
        dense: &[u16],
        sequential: bool,
        transforms: &crate::gpu::VertexTransforms,
    ) {
        let size = (self.target.width, self.target.height);
        if let Some(gpu) = self.gpu.as_mut() {
            if self.es11.pretransform {
                let names = std::array::from_fn(|i| self.texture_units[i].bound_texture);
                let result = if let Some(range) = smooth_range {
                    raster::smooth::draw(
                        &self.state,
                        size,
                        mode == GL_POINTS,
                        range,
                        verts,
                        |pass, strip| {
                            gpu.draw(
                                &self.target,
                                pass,
                                GL_TRIANGLE_STRIP,
                                strip,
                                stages,
                                &self.textures,
                                names,
                            )
                        },
                    )
                } else if mode == GL_POINTS {
                    let mut result = Ok(());
                    for v in verts {
                        let mut state = self.state.clone();
                        state.point_size = if v.point_width >= 0. {
                            v.point_width
                        } else {
                            self.state.point_size
                        };
                        if let Err(error) = gpu.draw(
                            &self.target,
                            &state,
                            mode,
                            &[*v],
                            stages,
                            &self.textures,
                            names,
                        ) {
                            result = Err(error);
                            break;
                        }
                    }
                    result
                } else {
                    gpu.draw(
                        &self.target,
                        &self.state,
                        mode,
                        verts,
                        stages,
                        &self.textures,
                        names,
                    )
                };
                if let Err(error) = result {
                    self.gpu_failure("clipped draw", error);
                }
                return;
            }
            let names = std::array::from_fn(|i| self.texture_units[i].bound_texture);
            let result = if direct_indexed {
                gpu.draw_indexed_object_space(
                    &self.target,
                    &self.state,
                    mode,
                    verts,
                    dense,
                    stages,
                    &self.textures,
                    names,
                    transforms,
                )
            } else {
                let draw = if sequential {
                    crate::gpu::Renderer::draw_arrays_object_space
                } else {
                    crate::gpu::Renderer::draw_object_space
                };
                draw(
                    gpu,
                    &self.target,
                    &self.state,
                    mode,
                    verts,
                    stages,
                    &self.textures,
                    names,
                    transforms,
                )
            };
            if let Err(e) = result {
                self.gpu_failure("draw", e);
            }
            return;
        }
    }

    fn update_software_mips(&mut self, stages: &[raster::TextureStage]) {
        // Decode/generate only once per texture revision, and only in software.
        for stage in stages {
            let name = self.texture_units[stage.unit].bound_texture;
            if let Some(tex) = self.textures.get(&name) {
                let mips = tex.min_filter.uses_mipmaps();
                if mips || tex.rgba.is_empty() || tex.base_level != 0 {
                    if !self
                        .software_mips
                        .get(&name)
                        .is_some_and(|c| c.0 == tex.revision && c.1 == mips)
                    {
                        let mut levels = tex.upload_levels();
                        // Base zero is already owned by Texture; other bases
                        // and deferred compressed data must retain their snapshot.
                        if tex.base_level == 0 && !tex.rgba.is_empty() {
                            if let Some(base) = levels.first_mut() {
                                base.2 = Vec::new();
                            }
                        }
                        self.software_mips
                            .insert(name, (tex.revision, mips, levels));
                    }
                } else {
                    self.software_mips.remove(&name);
                }
            }
        }
    }

    pub(super) fn submit_software(
        &mut self,
        mode: u32,
        verts: &[Vertex],
        stages: &[raster::TextureStage],
        smooth_range: Option<[f32; 2]>,
        count: usize,
    ) {
        self.update_software_mips(stages);
        let size = (self.target.width, self.target.height);
        // Resolve the bound textures once per draw, not per fragment.
        let mut texs: [Option<&Texture>; raster::MAX_TEXTURE_STAGES] = [None; _];
        for stage in stages {
            texs[stage.unit] = self
                .textures
                .get(&self.texture_units[stage.unit].bound_texture);
        }
        log::debug!(
            "GLES draw mode=0x{mode:04x} indices={} stages={:?} active_unit={} vertex_array={} blend={} src={:?} dst={:?} alpha_test={} func={:?} ref={}",
            count,
            stages
                .iter()
                .map(|s| (s.unit, self.texture_units[s.unit].bound_texture, s.env))
                .collect::<Vec<_>>(),
            self.active_texture,
            self.vertex_array.enabled,
            self.state.blend,
            self.state.blend_src,
            self.state.blend_dst,
            self.state.alpha_test,
            self.state.alpha_func,
            self.state.alpha_ref,
        );
        let sample = SoftwareSampler {
            combiner: self.combiner_programs.active(),
            combiner_constants: self.combiner_programs.constants(),
            textures: texs,
            cache: &self.software_mips,
            names: std::array::from_fn(|i| self.texture_units[i].bound_texture),
        };

        if let Some(range) = smooth_range {
            let Ok(()) = raster::smooth::draw(
                &self.state,
                size,
                mode == GL_POINTS,
                range,
                verts,
                |pass, strip| {
                    for tri in strip.windows(3) {
                        raster::draw_triangle(
                            &mut self.target,
                            pass,
                            &sample,
                            stages,
                            [tri[0], tri[1], tri[2]],
                        );
                    }
                    Ok::<_, std::convert::Infallible>(())
                },
            );
            return;
        }
        match mode {
            GL_POINTS => {
                for v in verts {
                    raster::draw_point(&mut self.target, &self.state, &sample, stages, *v);
                }
                return;
            }
            GL_LINES | GL_LINE_STRIP | GL_LINE_LOOP => {
                raster::topology::visit(mode, verts, |v| {
                    raster::draw_line(&mut self.target, &self.state, &sample, stages, [v[0], v[1]]);
                });
                return;
            }
            _ => {}
        }

        let compatibility_pass = self
            .combiner_programs
            .active()
            .is_none()
            .then(|| self.state.intel2700g_depth_color_pass())
            .flatten();
        for pass in std::iter::once(&self.state).chain(compatibility_pass.as_ref()) {
            raster::topology::visit(mode, verts, |v| {
                raster::draw_triangle(&mut self.target, pass, &sample, stages, [v[0], v[1], v[2]]);
            });
        }
    }
}
