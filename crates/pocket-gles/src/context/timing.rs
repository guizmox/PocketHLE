//! Experimental GLES 1.x throughput model. One queue per scoped emulator run,
//! shared by its guest EGL contexts. No guest reads or host GPU readbacks.
use super::*;
use std::cell::Cell;
use std::time::{Duration, Instant};

pub use pocket_profiles::gpu::Compatibility;
use pocket_profiles::{
    builtins,
    gpu::{Model, Pipeline},
    Id,
};

/// Only resolve the catalog when entering a run. Even a custom profile
/// leaves just one pointer in the per-thread queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile(Id);

impl Profile {
    pub const INTEL2700G: Self = Self(builtins::INTEL2700G);
    pub const GOFORCE5500: Self = Self(builtins::GOFORCE5500);
    pub const GOFORCE4500: Self = Self(builtins::GOFORCE4500);

    pub const fn from_id(id: Id) -> Self {
        Self(id)
    }

    fn model(self) -> Option<&'static Model> {
        let model = pocket_profiles::catalog().gpu(self.0.as_str());
        if model.is_none() {
            log::warn!("Unknown GPU profile {:?}, timing disabled", self.0);
        }
        model
    }
}

#[derive(Clone, Copy)]
struct Rates {
    pipeline: Pipeline,
    triangles: f64,
    pixels: f64,
}

impl Rates {
    fn new(model: &Model, ctx: &Context, mode: u32, indexed: bool) -> Self {
        let mut triangles = model.triangles_per_second;
        if mode == GL_TRIANGLE_STRIP {
            triangles = model.strip_triangles_per_second.unwrap_or(triangles);
        }
        if indexed {
            triangles = triangles.min(model.indexed_triangles_per_second.unwrap_or(triangles));
        }
        if ctx.vertex_array.ty == GL_FLOAT {
            triangles = triangles.min(model.float_triangles_per_second.unwrap_or(triangles));
        }
        if ctx.lighting.enabled
            && (model.one_light_triangles_per_second.is_some()
                || model.multi_light_triangles_per_second.is_some())
        {
            let count = ctx
                .lighting
                .lights
                .iter()
                .filter(|l| l.enabled)
                .take(2)
                .count();
            triangles = match count {
                0 => None,
                1 => model.one_light_triangles_per_second,
                _ => model.multi_light_triangles_per_second,
            }
            .unwrap_or(triangles);
        }
        let mut pixels = model.pixels_per_second;
        if ctx.state.blend {
            pixels = model.blended_pixels_per_second.unwrap_or(pixels);
        }
        Self {
            pipeline: model.pipeline,
            triangles: f64::from(triangles),
            pixels: f64::from(pixels),
        }
    }

    fn cost(self, triangles: u64, pixels: u64) -> Duration {
        let geometry = triangles as f64 / self.triangles;
        let fill = pixels as f64 / self.pixels;
        let seconds = match self.pipeline {
            Pipeline::Overlap => geometry.max(fill),
            Pipeline::Serial => geometry + fill,
        };
        Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Work {
    pub triangles: u64,
    pub estimated_pixels: u64,
    pub busy: Duration,
}

#[derive(Clone, Copy)]
struct Queue {
    model: &'static Model,
    end: Option<Instant>,
    work: Work,
    sampled: [Option<u32>; MAX_TEXTURE_UNITS],
}

thread_local! {
    static QUEUE: Cell<Option<Queue>> = const { Cell::new(None) };
}

/// Scope timing to one emulation thread. None isolates an unpaced child run.
pub fn with_profile<T>(profile: Option<Profile>, run: impl FnOnce() -> T) -> (T, Work) {
    with_model(profile.and_then(Profile::model), run)
}

fn with_model<T>(model: Option<&'static Model>, run: impl FnOnce() -> T) -> (T, Work) {
    struct Restore(Option<Queue>);
    impl Drop for Restore {
        fn drop(&mut self) {
            QUEUE.set(self.0);
        }
    }
    let _restore = Restore(QUEUE.replace(model.map(Queue::new)));
    let result = run();
    (result, QUEUE.get().map_or_else(Work::default, |q| q.work))
}

/// The active model follows the run scope, including suspended parent processes.
pub fn active_model() -> Option<&'static Model> {
    Some(QUEUE.get()?.model)
}

/// Absolute completion time, unchanged across cooperative wait retries.
pub fn deadline() -> Option<Instant> {
    QUEUE.get()?.end
}

/// Read the completion deadline and console timing flag in one lookup.
pub fn sync_timing() -> (Option<Instant>, bool) {
    QUEUE
        .get()
        .map_or((None, false), |q| (q.end, q.model.sync_to_lcd))
}

impl Queue {
    fn new(model: &'static Model) -> Self {
        Self {
            model,
            end: None,
            work: Work::default(),
            sampled: [None; MAX_TEXTURE_UNITS],
        }
    }

    fn texture_cost(
        &mut self,
        ctx: &Context,
        stages: &[raster::TextureStage],
        rates: &mut Rates,
    ) -> Duration {
        let mut units = 0u32;
        let mut changes = 0;
        let program = ctx.combiner_programs.active();
        for stage in stages {
            let i = stage.unit;
            if program.is_some_and(|p| p.texture_units() & (1 << i) == 0) {
                continue; // Coordinate input only.
            }
            units += 1;
            let name = ctx.texture_units[i].bound_texture;
            if self.sampled[i].replace(name).is_some_and(|old| old != name) {
                changes += 1;
            }
        }
        if units > 1 && self.model.extra_texture_us != 0 {
            let extra = f64::from(self.model.extra_texture_us) * 1e-6
                / f64::from(self.model.reference_pixels);
            rates.pixels = (rates.pixels.recip() + f64::from(units - 1) * extra).recip();
        }
        Duration::from_micros(u64::from(self.model.texture_switch_us) * changes)
    }

    fn push(&mut self, now: Instant, rates: Rates, triangles: u64, pixels: u64) {
        // Submission overlaps rendering, so this is a floor per draw.
        let cost = rates
            .cost(triangles, pixels)
            .max(Duration::from_micros(u64::from(self.model.draw_us)));
        self.work.triangles = self.work.triangles.saturating_add(triangles);
        self.work.estimated_pixels = self.work.estimated_pixels.saturating_add(pixels);
        self.enqueue(now, cost);
    }

    fn enqueue(&mut self, now: Instant, cost: Duration) {
        self.work.busy = self.work.busy.saturating_add(cost);
        // Bound pending latency even for pathological overdraw in guest arrays.
        let pending = self.end.unwrap_or(now).saturating_duration_since(now);
        self.end = Some(now + pending.saturating_add(cost).min(Duration::from_secs(1)));
    }
}

/// Charge only pixels actually written, once per attachment.
#[inline]
pub(super) fn clear(target: &raster::RenderTarget, state: &raster::PipelineState, mask: u32) {
    let Some(mut queue) = QUEUE.get() else { return };
    if queue.model.clear_us == 0 {
        return;
    }
    let color = mask & GL_COLOR_BUFFER_BIT != 0
        && target.writable_color_mask(state.color_mask) != [false; 4];
    let depth = mask & GL_DEPTH_BUFFER_BIT != 0 && state.depth_write && !target.depth.is_empty();
    let Some((x0, y0, x1, y1)) = target.scissor_bounds(state.scissor) else {
        return;
    };
    let writes =
        f64::from(x1 - x0) * f64::from(y1 - y0) * f64::from(u8::from(color) + u8::from(depth));
    if writes > 0. {
        queue.enqueue(
            Instant::now(),
            Duration::try_from_secs_f64(
                writes
                    * (f64::from(queue.model.clear_us) * 1e-6
                        / f64::from(queue.model.reference_pixels)),
            )
            .unwrap_or(Duration::MAX),
        );
        QUEUE.set(Some(queue));
    }
}

/// Client texels without unpack padding. Use the RGB565 rate for all
/// uncompressed layouts.
pub fn upload(bytes: usize) {
    queue_upload(bytes, |m| m.upload_kib_per_second);
}

/// HARDWARE DIAG c80a4ef1abfb3725 measured DXT1 in compressed bytes.
/// Other compressed formats have no measured transfer rate.
#[inline]
pub fn compressed_upload(format: u32, bytes: usize) {
    if matches!(
        format,
        GL_COMPRESSED_RGB_S3TC_DXT1_EXT | GL_COMPRESSED_RGBA_S3TC_DXT1_EXT
    ) {
        queue_upload(bytes, |m| m.dxt1_kib_per_second);
    }
}

#[inline]
fn queue_upload(bytes: usize, rate: impl FnOnce(&Model) -> Option<u32>) {
    let Some(mut queue) = QUEUE.get() else { return };
    let Some(kib_per_second) = rate(queue.model) else {
        return;
    };
    if bytes != 0 {
        queue.enqueue(
            Instant::now(),
            Duration::from_secs_f64(bytes as f64 / (f64::from(kib_per_second) * 1024.)),
        );
        QUEUE.set(Some(queue));
    }
}

// Streamed positions must already be staged or backed by a VBO.
pub(super) struct NoGuest;
impl GuestMemory for NoGuest {
    fn read(&mut self, _: u32, _: usize, _: &mut Vec<u8>) -> bool {
        false
    }
}

pub(super) fn submit(
    ctx: &mut Context,
    mode: u32,
    count: usize,
    indexed: bool,
    stages: &[raster::TextureStage],
    vertex: impl Fn(&mut Context, usize) -> Option<[f32; 4]>,
) {
    let Some(mut queue) = QUEUE.get() else { return };
    let triangles = match mode {
        GL_TRIANGLES => count / 3,
        GL_TRIANGLE_STRIP | GL_TRIANGLE_FAN => count.saturating_sub(2),
        _ => return,
    };
    if triangles == 0 {
        return;
    }
    let now = Instant::now();
    let mvp = (ctx.gpu.is_some() && !ctx.es11.pretransform).then(|| ctx.mvp());
    let mut point = |index| {
        let p = vertex(ctx, index)?;
        let [x, y, _, w] = mvp.as_ref().map_or(p, |m| matrix::transform(m, p));
        if w <= 0. || !w.is_finite() || !x.is_finite() || !y.is_finite() {
            return None;
        }
        Some(((x / w).clamp(-1., 1.), (y / w).clamp(-1., 1.)))
    };
    // Sample evenly in submission order. Approximate projected area before
    // depth/culling, using guest viewport dimensions even with host scaling.
    let samples = triangles.min(8);
    let mut area = 0.;
    for sample in 0..samples {
        let i = (sample as u64 * triangles as u64 / samples as u64) as usize;
        let (a, b) = match mode {
            GL_TRIANGLES => (3 * i, 3 * i + 1),
            GL_TRIANGLE_FAN => (0, i + 1),
            _ => (i, i + 1),
        };
        if let (Some((x, y)), Some((u, v)), Some((s, t))) = (point(a), point(b), point(b + 1)) {
            area += ((u - x) * (t - y) - (s - x) * (v - y)).abs();
        }
    }
    let (_, _, w, h) = ctx.state.viewport;
    let pixels =
        f64::from(area) * f64::from(w) * f64::from(h) * triangles as f64 / (8. * samples as f64);
    let mut rates = Rates::new(queue.model, ctx, mode, indexed);
    if queue.model.texture_switch_us != 0 || queue.model.extra_texture_us != 0 {
        let switch = queue.texture_cost(ctx, stages, &mut rates);
        if !switch.is_zero() {
            queue.enqueue(now, switch);
        }
    }
    queue.push(now, rates, triangles as u64, pixels.round() as u64);
    QUEUE.set(Some(queue));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_gpu_cannot_inherit_a_parent_queue() {
        with_profile(Some(Profile::GOFORCE4500), || {
            let missing = Profile::from_id(Id::new("no_such_gpu"));
            with_profile(Some(missing), || {
                assert!(active_model().is_none());
                assert_eq!(sync_timing(), (None, false));
            });
            assert_eq!(
                active_model().unwrap().compatibility,
                Compatibility::GoForce4500
            );
        });
    }

    #[test]
    fn custom_identity_and_timing_are_independent_of_compatibility() {
        static CUSTOM: std::sync::OnceLock<Model> = std::sync::OnceLock::new();
        let model = CUSTOM.get_or_init(|| Model {
            identity: pocket_profiles::gpu::Identity {
                name: "Sample GPU".into(),
                vendor: "Example".into(),
                vendor_id: 0x1234,
                device_id: 0x5678,
            },
            triangles_per_second: 2_000,
            reference_pixels: 64,
            clear_us: 25,
            draw_us: 600,
            upload_kib_per_second: Some(1_000),
            ..Profile::INTEL2700G.model().unwrap().clone()
        });
        model.validate().unwrap();
        let mut ctx = Context::new(8, 8);
        let (_, work) = with_model(Some(model), || {
            let active = active_model().unwrap();
            assert_eq!(active.compatibility, Compatibility::Intel2700G);
            assert_eq!(active.identity.name, "Sample GPU");
            assert_eq!(active.identity.vendor, "Example");
            assert_eq!(active.identity.vendor_id, 0x1234);
            assert_eq!(active.identity.device_id, 0x5678);
            assert!(!sync_timing().1);
            ctx.clear(GL_COLOR_BUFFER_BIT);
            submit(&mut ctx, GL_TRIANGLES, 3, false, &[], |_, _| None);
            submit(&mut ctx, GL_TRIANGLES, 6, false, &[], |_, _| None);
            upload(1024);
        });
        assert_eq!(work.busy, Duration::from_micros(25 + 600 + 1_000 + 1_000));
        assert!(active_model().is_none());
    }

    #[test]
    fn very_low_custom_rates_saturate_without_overflow() {
        let rates = Rates {
            pipeline: Pipeline::Serial,
            triangles: 1.,
            pixels: 1.,
        };
        assert_eq!(rates.cost(0, u64::MAX), Duration::MAX);
    }

    #[test]
    fn console_clear_uses_writable_attachments_and_clipped_target_area() {
        let mut ctx = Context::new(320, 240);
        let both = GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT;
        let plane = Duration::from_micros(601);
        let cost = |ctx: &mut Context, mask| {
            with_profile(Some(Profile::GOFORCE4500), || ctx.clear(mask))
                .1
                .busy
        };
        ctx.set_viewport(0, 0, 1, 1);
        assert_eq!(cost(&mut ctx, both), plane * 2);
        ctx.state.depth_write = false;
        assert_eq!(cost(&mut ctx, both), plane);
        ctx.state.scissor = Some((-160, 0, 320, 240));
        assert_eq!(cost(&mut ctx, both), plane / 2);
        ctx.state.scissor = Some((i32::MAX, 0, i32::MAX, 240));
        assert_eq!(cost(&mut ctx, both), Duration::ZERO);
        ctx.state.scissor = None;
        ctx.state.color_mask = [false, false, false, true];
        ctx.target.rgb565 = true;
        assert_eq!(cost(&mut ctx, both), Duration::ZERO);
        ctx.driver = crate::context::GlesDriver::Gizmondo;
        assert_eq!(cost(&mut ctx, GL_STENCIL_BUFFER_BIT), plane);
        ctx.target.depth.clear();
        assert_eq!(cost(&mut ctx, both), Duration::ZERO);
        assert_eq!(cost(&mut ctx, GL_STENCIL_BUFFER_BIT), Duration::ZERO);
    }

    #[test]
    fn invalid_or_unprofiled_clears_do_not_queue_work() {
        let mut ctx = Context::new(8, 8);
        for profile in [None, Some(Profile::INTEL2700G), Some(Profile::GOFORCE5500)] {
            with_profile(profile, || {
                ctx.clear(GL_COLOR_BUFFER_BIT);
                assert!(deadline().is_none());
            });
        }
        with_profile(Some(Profile::GOFORCE4500), || {
            ctx.clear(GL_COLOR_BUFFER_BIT | 1);
            assert_eq!(ctx.take_error(), GL_INVALID_VALUE);
            ctx.clear(0);
            ctx.clear(GL_STENCIL_BUFFER_BIT);
            assert!(deadline().is_none());
        });
    }

    #[test]
    fn console_submission_floor_overlaps_rendering() {
        let mut ctx = Context::new(320, 240);
        ctx.vertex_array.ty = GL_FIXED;
        let (_, work) = with_profile(Some(Profile::GOFORCE4500), || {
            ctx.clear(GL_COLOR_BUFFER_BIT);
            for _ in 0..64 {
                submit(&mut ctx, GL_TRIANGLES, 6, false, &[], |_, _| None);
            }
        });
        assert_eq!(work.busy, Duration::from_micros(601 + 64 * 12));
        let (_, large) = with_profile(Some(Profile::GOFORCE4500), || {
            submit(&mut ctx, GL_TRIANGLES, 993, false, &[], |_, _| None);
        });
        assert_eq!(large.busy, Duration::from_millis(1));
    }

    #[test]
    fn only_sampled_texture_changes_cost_time_on_the_console() {
        let mut ctx = Context::new(320, 240);
        ctx.set_viewport(0, 0, 320, 240);
        let draw = |ctx: &mut Context| {
            let (stages, n) = ctx.texture_stages();
            let start = QUEUE.get().unwrap().work.busy;
            submit(ctx, GL_TRIANGLE_STRIP, 4, false, &stages[..n], |_, i| {
                Some(
                    [
                        [-1., -1., 0., 1.],
                        [1., -1., 0., 1.],
                        [-1., 1., 0., 1.],
                        [1., 1., 0., 1.],
                    ][i],
                )
            });
            QUEUE.get().unwrap().work.busy - start
        };
        let bind = |ctx: &mut Context, name| {
            ctx.bind_texture(GL_TEXTURE_2D, name);
            ctx.tex_image_2d(GL_TEXTURE_2D, 0, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, &[255; 4]);
            ctx.set_capability(GL_TEXTURE_2D, true);
        };
        with_profile(Some(Profile::GOFORCE4500), || {
            bind(&mut ctx, 1);
            let one = draw(&mut ctx);
            ctx.bind_texture(GL_TEXTURE_2D, 1);
            assert_eq!(draw(&mut ctx), one);
            ctx.bind_texture(GL_TEXTURE_2D, 2); // incomplete
            assert_eq!(draw(&mut ctx), one);
            bind(&mut ctx, 2);
            assert_eq!(draw(&mut ctx), one + Duration::from_micros(48));
            assert_eq!(draw(&mut ctx), one);
            ctx.set_active_texture(1);
            bind(&mut ctx, 3);
            let two = draw(&mut ctx);
            assert_eq!((two - one).as_micros(), 1272);
            ctx.set_capability(GL_TEXTURE_2D, false);
            ctx.bind_texture(GL_TEXTURE_2D, 1);
            assert_eq!(draw(&mut ctx), one);
            with_profile(Some(Profile::INTEL2700G), || {
                let single = draw(&mut ctx);
                ctx.set_capability(GL_TEXTURE_2D, true);
                assert_eq!(draw(&mut ctx), single);
                ctx.bind_texture(GL_TEXTURE_2D, 2);
                assert_eq!(draw(&mut ctx), single);
            });
            assert_eq!(draw(&mut ctx), two + Duration::from_micros(48));
        });
    }

    #[test]
    fn console_rates_use_guest_state_and_convert_kipixels() {
        let mut ctx = Context::new(4, 4);
        ctx.vertex_array.ty = GL_FIXED;
        let rate = |ctx: &Context| {
            Rates::new(
                Profile::GOFORCE4500.model().unwrap(),
                ctx,
                GL_TRIANGLES,
                false,
            )
        };
        assert_eq!(rate(&ctx).triangles, 331_000.);
        assert_eq!(
            Rates::new(
                Profile::GOFORCE4500.model().unwrap(),
                &ctx,
                GL_TRIANGLE_STRIP,
                false
            )
            .triangles,
            794_000.
        );
        assert_eq!(
            Rates::new(
                Profile::GOFORCE4500.model().unwrap(),
                &ctx,
                GL_TRIANGLES,
                true
            )
            .triangles,
            269_000.
        );
        assert_eq!(rate(&ctx).cost(2, 57_129 * 1024), Duration::from_secs(1));
        ctx.state.blend = true;
        assert_eq!(rate(&ctx).cost(2, 29_018 * 1024), Duration::from_secs(1));
        ctx.state.depth_test = true;
        assert_eq!(rate(&ctx).triangles, 331_000.);
        ctx.state.depth_test = false;
        ctx.vertex_array.ty = GL_FLOAT;
        assert_eq!(rate(&ctx).triangles, 252_000.);
        ctx.lighting.enabled = true;
        ctx.lighting.lights[0].enabled = true;
        assert_eq!(rate(&ctx).triangles, 100_000.);
        ctx.lighting.lights[1].enabled = true;
        assert_eq!(rate(&ctx).triangles, 90_000.);
        assert_eq!(
            Rates::new(
                Profile::GOFORCE5500.model().unwrap(),
                &ctx,
                GL_TRIANGLES,
                true
            )
            .triangles,
            2_600_000.
        );
    }

    #[test]
    fn pipeline_controls_how_geometry_and_fill_are_combined() {
        let ctx = Context::new(4, 4);
        for (profile, triangles, pixels) in [
            (Profile::INTEL2700G, 831, 84_000),
            (Profile::GOFORCE5500, 2_600, 200_000),
        ] {
            let mut model = profile.model().unwrap().clone();
            assert_eq!(model.pipeline, Pipeline::Overlap);
            for (pipeline, combined_ms) in [(Pipeline::Overlap, 2), (Pipeline::Serial, 3)] {
                model.pipeline = pipeline;
                let rates = Rates::new(&model, &ctx, GL_TRIANGLES, false);
                assert_eq!(rates.cost(triangles, 0), Duration::from_millis(1));
                assert_eq!(rates.cost(0, pixels), Duration::from_millis(1));
                assert_eq!(
                    rates.cost(triangles, 2 * pixels),
                    Duration::from_millis(combined_ms)
                );
            }
        }
    }

    #[test]
    fn nested_profiles_isolate_work_and_restore_the_rate() {
        let mut ctx = Context::new(4, 4);
        let mut draw = || submit(&mut ctx, GL_TRIANGLES, 7800, false, &[], |_, _| None);
        let (inner, outer) = with_profile(Some(Profile::INTEL2700G), || {
            draw();
            let (_, disabled) = with_profile(None, &mut draw);
            assert_eq!(disabled.triangles, 0);
            let (_, inner) = with_profile(Some(Profile::GOFORCE5500), &mut draw);
            draw();
            inner
        });
        assert_eq!(inner.busy, Duration::from_millis(1));
        assert_eq!(
            outer.busy,
            Rates::new(
                Profile::INTEL2700G.model().unwrap(),
                &ctx,
                GL_TRIANGLES,
                false
            )
            .cost(2600, 0)
                * 2
        );
        assert!(deadline().is_none());
    }

    #[test]
    fn uploads_charge_only_console_payloads_and_share_the_draw_queue() {
        for profile in [None, Some(Profile::INTEL2700G), Some(Profile::GOFORCE5500)] {
            with_profile(profile, || {
                upload(128 * 1024);
                compressed_upload(GL_COMPRESSED_RGB_S3TC_DXT1_EXT, 32 * 1024);
                assert!(deadline().is_none());
            });
        }
        let (_, work) = with_profile(Some(Profile::GOFORCE4500), || {
            upload(0);
            assert!(deadline().is_none());
            upload(256 * 256 * 2);
            let first = deadline().unwrap();
            upload(128 * 128 * 2);
            assert!(deadline().unwrap() >= first + Duration::from_millis(6));
        });
        assert_eq!(
            work.busy,
            Duration::from_secs_f64(128. / 4888.) + Duration::from_secs_f64(32. / 4888.)
        );
        assert_eq!(work.triangles, 0);
    }

    #[test]
    fn console_dxt1_upload_batch_uses_compressed_payload_size() {
        let (_, work) = with_profile(Some(Profile::GOFORCE4500), || {
            compressed_upload(GL_COMPRESSED_RGBA_S3TC_DXT5_EXT, 64 * 1024);
            assert!(deadline().is_none());
            for _ in 0..8 {
                compressed_upload(GL_COMPRESSED_RGB_S3TC_DXT1_EXT, 32 * 1024);
            }
        });
        assert_eq!(work.busy, Duration::from_secs_f64(32. / 41_802.) * 8);
    }

    #[test]
    fn completion_overlaps_host_time_and_bounds_backlog() {
        let start = Instant::now();
        let mut q = Queue::new(Profile::INTEL2700G.model().unwrap());
        let rates = Rates::new(q.model, &Context::new(4, 4), GL_TRIANGLES, false);
        q.push(start, rates, 8310, 0);
        q.push(start + Duration::from_millis(4), rates, 2, 840_000);
        assert_eq!(q.end, Some(start + Duration::from_millis(20)));
        q.push(start + Duration::from_millis(30), rates, 8310, 840_000);
        assert_eq!(q.end, Some(start + Duration::from_millis(40)));
        assert_eq!(q.work.busy, Duration::from_millis(30));
        q.push(start, rates, u64::MAX, u64::MAX);
        assert_eq!(q.end, Some(start + Duration::from_secs(1)));
    }

    #[test]
    fn quad_topologies_charge_one_guest_viewport() {
        let mut ctx = Context::new(4, 4);
        ctx.set_viewport(0, 0, 480, 640);
        let corners = [
            [-1., -1., 0., 1.],
            [1., -1., 0., 1.],
            [1., 1., 0., 1.],
            [-1., 1., 0., 1.],
        ];
        for (mode, indices) in [
            (GL_TRIANGLES, &[0, 1, 2, 2, 3, 0][..]),
            (GL_TRIANGLE_STRIP, &[0, 1, 3, 2]),
            (GL_TRIANGLE_FAN, &[0, 1, 2, 3]),
        ] {
            let (_, work) = with_profile(Some(Profile::INTEL2700G), || {
                submit(&mut ctx, mode, indices.len(), false, &[], |_, i| {
                    Some(corners[indices[i]])
                });
                let end = deadline().unwrap();
                with_profile(Some(Profile::GOFORCE5500), || assert!(deadline().is_none()));
                assert_eq!(deadline(), Some(end));
            });
            assert_eq!(work.triangles, 2);
            assert_eq!(work.estimated_pixels, 480 * 640);
            assert!(deadline().is_none());
        }
    }

    #[test]
    fn disabled_and_empty_draws_skip_sampling_and_unwind_restores_scope() {
        let mut ctx = Context::new(4, 4);
        submit(&mut ctx, GL_TRIANGLES, 3, false, &[], |_, _| {
            panic!("disabled")
        });
        with_profile(Some(Profile::INTEL2700G), || {
            submit(&mut ctx, GL_TRIANGLES, 2, false, &[], |_, _| {
                panic!("empty")
            });
            submit(&mut ctx, GL_LINES, 4, false, &[], |_, _| panic!("lines"));
            assert!(deadline().is_none());
        });
        let failed = std::panic::catch_unwind(|| {
            let mut ctx = Context::new(4, 4);
            with_profile(Some(Profile::INTEL2700G), || {
                submit(&mut ctx, GL_TRIANGLES, 3, false, &[], |_, _| {
                    Some([f32::NAN; 4])
                });
                panic!("test unwind");
            })
        });
        assert!(failed.is_err());
        assert!(QUEUE.get().is_none());
    }
}
