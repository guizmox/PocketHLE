//! Shader selection uses the same immutable draw inputs as vertex layout.
use super::*;
#[derive(Clone, Copy)]
pub(super) struct Inputs<'a> {
    pub(super) target: &'a RenderTarget,
    pub(super) state: &'a PipelineState,
    pub(super) mode: u32,
    pub(super) vertices: &'a [Vertex],
    pub(super) stages: &'a [TextureStage],
    pub(super) textures: &'a HashMap<u32, Texture>,
    pub(super) names: [u32; MAX_TEXTURE_STAGES],
    pub(super) transforms: Option<&'a VertexTransforms>,
    pub(super) stream: Option<&'a VertexStream>,
}
pub(super) struct Programs {
    pub(super) eligible: bool,
    pub(super) edited: bool,
    pub(super) affine: bool,
    pub(super) simple: bool,
    pub(super) untextured: bool,
}
impl Inputs<'_> {
    pub(super) fn needs_range(self, sampled_units: Option<u8>) -> bool {
        let Self {
            stages,
            names,
            textures,
            ..
        } = self;
        stages.iter().any(|stage| {
            if sampled_units.is_some_and(|mask| mask & (1 << stage.unit) == 0) {
                return false;
            }
            textures.get(&names[stage.unit]).is_some_and(|tex| {
                let (lo, hi) = tex.lod_bounds();
                let (w, h) = tex.sampling_size();
                (lo > 0. || hi < w.max(h).checked_ilog2().unwrap_or(0) as f32) && tex.is_complete()
            })
        })
    }
    pub(super) fn layout(self) -> (VertexLayout, bool) {
        let Self {
            vertices,
            stages,
            stream,
            mode,
            transforms,
            state,
            ..
        } = self;
        // Packed guest streams already retain their native component count.
        // Only expanded vertices carrying nondefault r/q need a larger payload.
        let mask = if stream.is_none() {
            stages.iter().fold(0, |mask, stage| {
                if vertices
                    .iter()
                    .any(|v| v.texcoord[stage.unit][2] != 0. || v.texcoord[stage.unit][3] != 1.)
                {
                    mask | (1 << stage.unit)
                } else {
                    mask
                }
            })
        } else {
            0
        };
        let point_sizes = mode == GL_POINTS && state.point_size_array && transforms.is_some();
        let layout = if mask == 0 {
            VertexLayout::new(state, stages, transforms)
        } else {
            VertexLayout::with_projective_mask(state, stages, transforms, mask)
        };
        let layout = if point_sizes {
            layout.with_point_sizes()
        } else {
            layout
        };
        (layout, point_sizes)
    }
}
impl Renderer {
    pub(super) fn select_draw_programs(
        &mut self,
        inputs: Inputs<'_>,
        range: bool,
        wide_draw: bool,
        has_combiner: bool,
        replay_offset_units: f32,
    ) -> Result<Programs, String> {
        let Inputs {
            target,
            state,
            mode,
            vertices,
            stages,
            textures,
            names,
            transforms,
            stream,
        } = inputs;
        let vertex_count = stream.map_or(vertices.len(), |s| s.count);
        // Restrict edits to depth-tested perspective triangles. Keep special
        // fragment programs intact and use the full fixed shader for edits.
        let original = self.preview.is_some() && self.poll_preview()?;
        if self
            .material_scan
            .as_ref()
            .is_some_and(|scan| scan.output.expired())
        {
            self.material_scan = None;
        }
        let eligible = (self.draw_override.is_some()
            || self.material_scan.is_some()
            || self.replacements.is_some())
            && !self.in_attachment_pass()
            && state.depth_test
            && matches!(mode, GL_TRIANGLES | GL_TRIANGLE_STRIP | GL_TRIANGLE_FAN)
            // A combined camera transform can leave a nonzero constant in W.
            && transforms.is_some_and(|t| {
                t.projection[11] != 0. || stream.is_some_and(VertexStream::projected)
            })
            && state.coverage.is_none()
            && (self.goforce_5500 || (!has_combiner && !wide_draw))
            && !range;
        if eligible {
            if let Some(scan) = &mut self.material_scan {
                scan.observe(state, stages, names, textures, &self.attachments.resident);
            }
        }
        let edited = eligible
            && !original
            && self.draw_override.as_mut().is_some_and(|edit| {
                let resident = &self.attachments.resident;
                match &mut edit.material {
                    Selection::All => true,
                    Selection::One(m) => m.matches(state, stages, names, textures, resident),
                    Selection::Many(m) => m.matches(state, stages, names, textures, resident),
                }
            });
        let affine = !edited
            && state.coverage.is_none()
            && !has_combiner
            && !range
            && mode != GL_POINTS
            && !state.logic_op
            && affine_texture_coordinates(vertices, stages, transforms, stream);
        let simple_eligible = self.simple_available
            && replay_offset_units == 0.
            && affine
            && target.rgb565
            && !state.fog
            && !state.alpha_test
            && !state.logic_op
            && !state.two_sided_lighting
            && !transforms.is_some_and(|t| t.lighting.enabled && t.lighting.two_sided)
            && (stages.is_empty()
                || (stages.len() == 1
                    && stages[0].unit == 0
                    && matches!(stages[0].env, TexEnvMode::Modulate)
                    && stages[0].lod_bias == 0.
                    && textures.get(&names[0]).is_some_and(|t| {
                        t.is_complete()
                            && !t.min_filter.uses_mipmaps()
                            && t.min_lod == -1000.
                            && t.max_lod == 1000.
                    })));
        // Do not oscillate for isolated simple draws between complex states.
        // Texture ON/OFF is deliberately not a change of shader family here.
        self.simple_run = if simple_eligible {
            self.simple_run.saturating_add(1)
        } else {
            0
        };
        let simple = simple_eligible && (self.simple_active || self.simple_run >= 8);
        if self.simple_active && !simple {
            self.select_simple_program(false)?;
        }
        let untextured = !edited
            && state.coverage.is_none()
            && !has_combiner
            && replay_offset_units == 0.
            && !simple
            && stages.is_empty()
            && target.rgb565
            && mode != GL_POINTS
            && !state.logic_op
            && !state.alpha_test
            && !state.blend
            && (vertex_count >= 128 || self.untextured_active);
        if self.untextured_active && !untextured {
            self.select_untextured_program(false)?;
        }
        self.select_range_program(range)?;
        if !range {
            self.select_affine_program(affine);
        }
        if simple && !self.simple_active {
            self.select_simple_program(true)?;
        }
        if untextured && !self.untextured_active {
            self.select_untextured_program(true)?;
        }
        Ok(Programs {
            eligible,
            edited,
            affine,
            simple,
            untextured,
        })
    }
}
