//! Experimental GLES 1.x throughput model. One queue per scoped emulator run,
//! shared by its guest EGL contexts. No guest reads or host GPU readbacks.
use super::*;
use std::cell::Cell;
use std::time::{Duration, Instant};

/// Guest throughput models. These do not identify or configure the guest driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Intel2700G,
    GoForce5500,
    GoForce4500,
}

#[derive(Clone, Copy)]
struct Rates {
    triangles: f64,
    pixels: f64,
}

impl Profile {
    fn rates(self, ctx: &Context, mode: u32, indexed: bool) -> Rates {
        let (triangles, pixels) = match self {
            Self::Intel2700G => (831_000., 84_000_000.),
            // Khronos, NVIDIA GoForce 5500 handheld GPU, 14 February 2006.
            Self::GoForce5500 => (2_600_000., 200_000_000.),
            Self::GoForce4500 => {
                // Three Gizmondo runs, HARDWARE DIAG b4108279d01a6d24.
                // Isolated costs include driver work. Use the tightest measured
                // bound rather than multiplying penalties for combined states.
                let mut rate: f64 = if mode == GL_TRIANGLE_STRIP {
                    411_000.
                } else {
                    323_000.
                };
                if indexed {
                    rate = rate.min(205_000.);
                }
                if ctx.vertex_array.ty == GL_FLOAT || ctx.state.depth_test {
                    rate = rate.min(195_000.);
                }
                if ctx.lighting.enabled {
                    let lights = ctx
                        .lighting
                        .lights
                        .iter()
                        .filter(|l| l.enabled)
                        .take(2)
                        .count();
                    rate = match lights {
                        0 => rate,
                        1 => 89_000.,
                        _ => 81_000.,
                    };
                }
                let kipixels = if ctx.state.blend { 28_601. } else { 55_539. };
                (rate, kipixels * 1024.)
            }
        };
        Rates { triangles, pixels }
    }
}

impl Rates {
    fn cost(self, triangles: u64, pixels: u64) -> Duration {
        // Geometry and fill can overlap. Use the slower stage for each draw.
        Duration::from_secs_f64(
            (triangles as f64 / self.triangles).max(pixels as f64 / self.pixels),
        )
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
    profile: Profile,
    end: Option<Instant>,
    work: Work,
}

thread_local! {
    static QUEUE: Cell<Option<Queue>> = const { Cell::new(None) };
}

/// Scope timing to one emulation thread. None isolates an unpaced child run.
pub fn with_profile<T>(profile: Option<Profile>, run: impl FnOnce() -> T) -> (T, Work) {
    struct Restore(Option<Queue>);
    impl Drop for Restore {
        fn drop(&mut self) {
            QUEUE.set(self.0);
        }
    }
    let _restore = Restore(QUEUE.replace(profile.map(Queue::new)));
    let result = run();
    (result, QUEUE.get().map_or_else(Work::default, |q| q.work))
}

/// Absolute completion time, unchanged across cooperative wait retries.
pub fn deadline() -> Option<Instant> {
    QUEUE.get()?.end
}

impl Queue {
    fn new(profile: Profile) -> Self {
        Self {
            profile,
            end: None,
            work: Work::default(),
        }
    }

    fn push(&mut self, now: Instant, rates: Rates, triangles: u64, pixels: u64) {
        let cost = rates.cost(triangles, pixels);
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

/// Uncompressed client texels, excluding unpack padding. HARDWARE DIAG
/// measured 4,888 KiB/s for RGB565. Other layouts use the same byte rate.
pub fn upload(bytes: usize) {
    let Some(mut queue) = QUEUE.get() else { return };
    if bytes != 0 && queue.profile == Profile::GoForce4500 {
        queue.enqueue(
            Instant::now(),
            Duration::from_secs_f64(bytes as f64 / (4888. * 1024.)),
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
    let rates = queue.profile.rates(ctx, mode, indexed);
    queue.push(now, rates, triangles as u64, pixels.round() as u64);
    QUEUE.set(Some(queue));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_rates_use_guest_state_and_convert_kipixels() {
        let mut ctx = Context::new(4, 4);
        ctx.vertex_array.ty = GL_FIXED;
        let rate = |ctx: &Context| Profile::GoForce4500.rates(ctx, GL_TRIANGLES, false);
        assert_eq!(rate(&ctx).triangles, 323_000.);
        assert_eq!(
            Profile::GoForce4500
                .rates(&ctx, GL_TRIANGLE_STRIP, false)
                .triangles,
            411_000.
        );
        assert_eq!(
            Profile::GoForce4500
                .rates(&ctx, GL_TRIANGLES, true)
                .triangles,
            205_000.
        );
        assert_eq!(rate(&ctx).cost(2, 55_539 * 1024), Duration::from_secs(1));
        ctx.state.blend = true;
        assert_eq!(rate(&ctx).cost(2, 28_601 * 1024), Duration::from_secs(1));
        ctx.state.depth_test = true;
        assert_eq!(rate(&ctx).triangles, 195_000.);
        ctx.state.depth_test = false;
        ctx.vertex_array.ty = GL_FLOAT;
        assert_eq!(rate(&ctx).triangles, 195_000.);
        ctx.lighting.enabled = true;
        ctx.lighting.lights[0].enabled = true;
        assert_eq!(rate(&ctx).triangles, 89_000.);
        ctx.lighting.lights[1].enabled = true;
        assert_eq!(rate(&ctx).triangles, 81_000.);
        assert_eq!(
            Profile::GoForce5500
                .rates(&ctx, GL_TRIANGLES, true)
                .triangles,
            2_600_000.
        );
    }

    #[test]
    fn both_profiles_charge_the_limiting_stage() {
        let ctx = Context::new(4, 4);
        for (profile, triangles, pixels) in [
            (Profile::Intel2700G, 831, 84_000),
            (Profile::GoForce5500, 2_600, 200_000),
        ] {
            for (t, p) in [(triangles, 0), (0, pixels), (triangles, pixels)] {
                assert_eq!(
                    profile.rates(&ctx, GL_TRIANGLES, false).cost(t, p),
                    Duration::from_millis(1)
                );
            }
        }
    }

    #[test]
    fn nested_profiles_isolate_work_and_restore_the_rate() {
        let mut ctx = Context::new(4, 4);
        let mut draw = || submit(&mut ctx, GL_TRIANGLES, 7800, false, |_, _| None);
        let (inner, outer) = with_profile(Some(Profile::Intel2700G), || {
            draw();
            let (_, disabled) = with_profile(None, &mut draw);
            assert_eq!(disabled.triangles, 0);
            let (_, inner) = with_profile(Some(Profile::GoForce5500), &mut draw);
            draw();
            inner
        });
        assert_eq!(inner.busy, Duration::from_millis(1));
        assert_eq!(
            outer.busy,
            Profile::Intel2700G
                .rates(&ctx, GL_TRIANGLES, false)
                .cost(2600, 0)
                * 2
        );
        assert!(deadline().is_none());
    }

    #[test]
    fn uploads_charge_only_console_payloads_and_share_the_draw_queue() {
        for profile in [None, Some(Profile::Intel2700G), Some(Profile::GoForce5500)] {
            with_profile(profile, || {
                upload(128 * 1024);
                assert!(deadline().is_none());
            });
        }
        let (_, work) = with_profile(Some(Profile::GoForce4500), || {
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
    fn completion_overlaps_host_time_and_bounds_backlog() {
        let start = Instant::now();
        let mut q = Queue::new(Profile::Intel2700G);
        let rates = q.profile.rates(&Context::new(4, 4), GL_TRIANGLES, false);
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
            let (_, work) = with_profile(Some(Profile::Intel2700G), || {
                submit(&mut ctx, mode, indices.len(), false, |_, i| {
                    Some(corners[indices[i]])
                });
                let end = deadline().unwrap();
                with_profile(Some(Profile::GoForce5500), || assert!(deadline().is_none()));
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
        submit(&mut ctx, GL_TRIANGLES, 3, false, |_, _| panic!("disabled"));
        with_profile(Some(Profile::Intel2700G), || {
            submit(&mut ctx, GL_TRIANGLES, 2, false, |_, _| panic!("empty"));
            submit(&mut ctx, GL_LINES, 4, false, |_, _| panic!("lines"));
            assert!(deadline().is_none());
        });
        let failed = std::panic::catch_unwind(|| {
            let mut ctx = Context::new(4, 4);
            with_profile(Some(Profile::Intel2700G), || {
                submit(&mut ctx, GL_TRIANGLES, 3, false, |_, _| Some([f32::NAN; 4]));
                panic!("test unwind");
            })
        });
        assert!(failed.is_err());
        assert!(QUEUE.get().is_none());
    }
}
