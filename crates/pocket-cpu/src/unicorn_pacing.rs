//! Optional throughput model. Time is charged once per entered translation
//! block, with separate accounting for completed host-side CRT transfers.
use super::{CpuError, Unicorn, UnicornCpu};
use crate::{MemoryTransfer, RuntimeMath};
use pocket_profiles::{
    builtins,
    cpu::{MathCosts, Model},
    Id,
};
use std::time::{Duration, Instant};
use std::{cell::Cell, rc::Rc};
use unicorn_engine::{uc_ctl, uc_error, ControlType};

/// A validated profile is resolved once, before the first block is translated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArmProfile(Option<Id>);

impl ArmProfile {
    pub const UNLIMITED: Self = Self(None);
    pub const S3C2440: Self = Self::from_id(builtins::S3C2440);
    pub const GIZMONDO: Self = Self::from_id(builtins::GIZMONDO);
    pub const SA1110: Self = Self::from_id(builtins::SA1110);
    pub const PXA255: Self = Self::from_id(builtins::PXA255);
    pub const PXA270: Self = Self::from_id(builtins::PXA270_624);
    pub const PXA270_520: Self = Self::from_id(builtins::PXA270_520);

    pub const fn from_id(id: Id) -> Self {
        Self(Some(id))
    }
}

// Private Unicorn control 0x504F. Keep in sync with arm_memory_config.
#[repr(C)]
#[derive(Default)]
pub(super) struct MemoryCosts {
    pub refill: u32,
    pub translation: u32,
    pub page_switch: u32,
    pub window: u32,
    pub pair_cost: u32,
    pub sets: u32,
    pub ways: u32,
    pub random_replace: u32,
    pub line_shift: u32,
    pub cycle: u32,
    pub multi_setup: u32,
    pub write_slots: u32,
    pub word_cost: u32,
}

impl From<&Model> for MemoryCosts {
    fn from(model: &Model) -> Self {
        let c = &model.cache;
        let scale = model.units_per_cycle;
        let (refill, translation) = model.miss_units().expect("validated cache timing");
        Self {
            refill,
            translation,
            page_switch: c.page_switch_cycles * scale,
            window: c.window_cycles * scale,
            pair_cost: c.mixed_pair_cycles * scale,
            sets: c.sets,
            ways: c.ways,
            random_replace: u32::from(c.random_replace),
            line_shift: c.line_bytes.ilog2(),
            cycle: scale,
            multi_setup: c.multi_setup,
            write_slots: c.write_slots,
            // Estimate the service time of a 32-bit bus beat from bulk fills.
            word_cost: c.word_cycles.map_or_else(
                || (4 * model.units_per_us()).div_ceil(model.fill_mb_s),
                |cycles| cycles * scale,
            ),
        }
    }
}

/// The catalogue checks the 10-bit VFP and 8-bit scalar lanes before use.
fn jit_weights(model: &Model) -> (u64, u64) {
    let base = u32::from_le_bytes([
        model.block,
        model.instruction,
        model.divide_extra,
        model.float_extra,
    ]);
    // Native VFP thunks replace the same CE helpers as the dispatcher.
    let costs = [
        model.math.single_divide,
        model.math.double_arithmetic,
        model.math.double_divide,
    ];
    let mut weights = u64::from(base);
    for (i, cost) in costs.into_iter().enumerate() {
        weights |= u64::from(u32::from(cost) * model.units_per_cycle) << (32 + 10 * i);
    }
    let mut scalar = [0; 8];
    for (byte, cycles) in scalar.iter_mut().zip(model.single_ops) {
        *byte = (u32::from(cycles) * model.units_per_cycle) as u8;
    }
    (weights, u64::from_le_bytes(scalar))
}

pub(super) fn configure(uc: &mut Unicorn<'_, ()>, weights: u64, scalar: u64) -> uc_error {
    // SAFETY: stopped engine, two uint64_t arguments.
    unsafe {
        uc_ctl(
            uc.get_handle(),
            ControlType(0x4800_504du32 as _),
            weights,
            scalar,
        )
    }
}

pub(super) fn memory_cost(uc: &mut Unicorn<'_, ()>, costs: Option<&MemoryCosts>) -> uc_error {
    let config = costs.map_or(std::ptr::null(), std::ptr::from_ref);
    // SAFETY: stopped engine. Unicorn copies the repr(C) descriptor before return.
    unsafe { uc_ctl(uc.get_handle(), ControlType(0x4400_504fu32 as _), config) }
}

pub(super) fn set_budget(uc: &mut Unicorn<'_, ()>, units: u32) -> Result<(), CpuError> {
    // SAFETY: private ARM control takes one unsigned int on a stopped engine.
    let result = unsafe { uc_ctl(uc.get_handle(), ControlType(0x4400_504eu32 as _), units) };
    if result != uc_error::OK {
        return Err(CpuError::Backend(format!(
            "setting ARM slice budget: {result:?}"
        )));
    }
    Ok(())
}

pub(super) fn work(uc: &Unicorn<'_, ()>) -> Result<u64, CpuError> {
    let mut total = 0u64;
    // SAFETY: one writable uint64_t pointer, never retained by Unicorn.
    let result = unsafe {
        uc_ctl(
            uc.get_handle(),
            ControlType(0x8400_504du32 as _),
            &raw mut total,
        )
    };
    if result != uc_error::OK {
        return Err(CpuError::Backend(format!("reading ARM work: {result:?}")));
    }
    Ok(total)
}

impl UnicornCpu {
    pub fn with_profile(profile: ArmProfile) -> Result<Self, CpuError> {
        Self::with_profile_and_vfp(profile, false)
    }

    pub fn with_profile_and_vfp(
        profile: ArmProfile,
        experimental_vfp: bool,
    ) -> Result<Self, CpuError> {
        let mut cpu = Self::new_with_vfp_mode(crate::Arch::Arm, experimental_vfp)?;
        let Some(id) = profile.0 else {
            return Ok(cpu);
        };
        let model = pocket_profiles::catalog()
            .cpu(id.as_str())
            .ok_or_else(|| CpuError::Backend(format!("unknown ARM profile {}", id.as_str())))?;
        let (weights, scalar) = jit_weights(model);
        let result = configure(&mut cpu.uc, weights, scalar);
        if result != uc_error::OK {
            return Err(CpuError::Backend(format!(
                "configuring ARM work: {result:?}"
            )));
        }
        let result = memory_cost(&mut cpu.uc, Some(&MemoryCosts::from(model)));
        if result != uc_error::OK {
            return Err(CpuError::Backend(format!(
                "configuring ARM memory: {result:?}"
            )));
        }
        cpu.pacer = Some(Box::new(Pacer::new(model, Instant::now())));
        Ok(cpu)
    }
}

#[derive(Clone)]
pub(super) struct MathMeter {
    costs: &'static MathCosts,
    pending: Rc<Cell<u64>>,
}

impl MathMeter {
    pub(super) fn charge(&self, op: RuntimeMath) {
        let cycles = match op {
            RuntimeMath::Transcendental => self.costs.transcendental,
            RuntimeMath::SingleSquareRoot => self.costs.single_sqrt,
            RuntimeMath::SingleDivide => self.costs.single_divide,
            RuntimeMath::DoubleArithmetic => self.costs.double_arithmetic,
            RuntimeMath::DoubleDivide => self.costs.double_divide,
            RuntimeMath::IntegerDivide => self.costs.integer_divide,
            RuntimeMath::SignedDivide64 => self.costs.signed_divide64,
            RuntimeMath::UnsignedDivide64 => self.costs.unsigned_divide64,
        };
        self.pending.set(self.pending.get() + u64::from(cycles));
    }
    pub(super) fn inline(&self, op: crate::arithmetic64::Arithmetic64) {
        use crate::arithmetic64::Arithmetic64::*;
        self.charge(match op {
            DoubleSine | DoubleCosine => RuntimeMath::Transcendental,
            SingleSquareRoot => RuntimeMath::SingleSquareRoot,
            SignedDivide | SignedRemainder => RuntimeMath::SignedDivide64,
            UnsignedDivide | UnsignedRemainder => RuntimeMath::UnsignedDivide64,
            _ => return,
        });
    }
}

pub(super) struct Pacer {
    model: &'static Model,
    previous: u64,
    deadline: Instant,
    transfers: Duration,
    // Both inline hooks and dispatched CRT calls feed the same per-engine count.
    pub(super) math: MathMeter,
}

impl Pacer {
    fn new(model: &'static Model, now: Instant) -> Self {
        Self {
            model,
            previous: 0,
            deadline: now,
            transfers: Duration::ZERO,
            math: MathMeter {
                costs: &model.math,
                pending: Rc::default(),
            },
        }
    }

    // Bound guest work between tick-page refreshes independently of host speed.
    pub(super) fn slice_budget(&self) -> u32 {
        self.model.units_per_us() * Model::SLICE_US
    }

    pub(super) fn transfer(&mut self, kind: MemoryTransfer, bytes: u32) {
        let rate = match kind {
            MemoryTransfer::Fill => self.model.fill_mb_s,
            MemoryTransfer::Copy => self.model.copy_mb_s,
        };
        self.transfers += Duration::from_nanos(u64::from(bytes) * 1000 / u64::from(rate));
    }

    pub(super) fn delay(&mut self, uc: &Unicorn<'_, ()>) -> Result<Duration, CpuError> {
        Ok(self.advance(work(uc)?, Instant::now()))
    }

    fn advance(&mut self, total: u64, now: Instant) -> Duration {
        let units = total.wrapping_sub(self.previous);
        self.previous = total;
        let hz = u64::from(self.model.units_per_us()) * 1_000_000;
        let work = Duration::new(
            units / hz,
            ((units % hz) * 1000 / u64::from(self.model.units_per_us())) as u32,
        );
        let cycles = self.math.pending.replace(0);
        let math = Duration::from_nanos(cycles * 1000 / u64::from(self.model.mhz));
        self.deadline += work + math + std::mem::take(&mut self.transfers);
        // Short scheduler delays must not accumulate as extra guest time.
        // Discard lag beyond one polling quantum, including real pauses.
        if now.saturating_duration_since(self.deadline) > Duration::from_millis(5) {
            self.deadline = now;
        }
        let delay = self.deadline.saturating_duration_since(now);
        if delay < Duration::from_micros(u64::from(Model::SLICE_US)) {
            Duration::ZERO
        } else {
            delay
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(profile: ArmProfile) -> &'static Model {
        pocket_profiles::catalog()
            .cpu(profile.0.unwrap().as_str())
            .unwrap()
    }

    #[test]
    fn toml_coefficients_preserve_the_original_jit_encoding() {
        let console = model(ArmProfile::GIZMONDO);
        assert_eq!(
            jit_weights(console),
            (0x36a80306 | 300 << 32 | 380 << 42 | 784 << 52, 0xb020644854)
        );
        assert_eq!(jit_weights(model(ArmProfile::S3C2440)), (0x1b180102, 0));
        assert_eq!(jit_weights(model(ArmProfile::SA1110)), (0x5448040a, 0));
        assert_eq!(jit_weights(model(ArmProfile::PXA270)), (0x1e170102, 0));
    }

    #[test]
    fn bundled_cache_geometry_and_charges_stay_calibrated() {
        for profile in [
            ArmProfile::SA1110,
            ArmProfile::S3C2440,
            ArmProfile::PXA255,
            ArmProfile::PXA270,
            ArmProfile::PXA270_520,
            ArmProfile::GIZMONDO,
        ] {
            let cpu = model(profile);
            let costs = MemoryCosts::from(cpu);
            assert_eq!(costs.line_shift, 5);
            let line = (16 * cpu.units_per_us()).div_ceil(cpu.copy_mb_s);
            let expected = if profile == ArmProfile::GIZMONDO {
                (160, 320)
            } else {
                (line, line * 2)
            };
            assert_eq!((costs.refill, costs.translation), expected);
        }
    }

    #[test]
    fn custom_cache_coefficients_reach_the_jit_in_fixed_point_units() {
        let mut custom = model(ArmProfile::GIZMONDO).clone();
        custom.cache.line_bytes = 64;
        custom.cache.measured_miss_cycles = Some((11, 31));
        custom.cache.word_cycles = Some(7);
        custom.cache.mixed_pair_cycles = 130;
        custom.cache.window_cycles = 5000;
        custom.validate().unwrap();
        let costs = MemoryCosts::from(&custom);
        assert_eq!(costs.line_shift, 6);
        assert_eq!((costs.refill, costs.translation), (22, 62));
        assert_eq!(costs.word_cost, 14);
        assert_eq!((costs.pair_cost, costs.window), (260, 10000));
    }

    #[test]
    fn slice_budget_rejects_an_incorrect_argument_count() {
        let cpu = UnicornCpu::new().unwrap();
        // SAFETY: pass the actual unsigned budget even when declaring zero arguments.
        let result = unsafe { uc_ctl(cpu.uc.get_handle(), ControlType(0x4000_504eu32 as _), 0u32) };
        assert_eq!(result, uc_error::ARG);
    }

    #[test]
    fn memory_control_rejects_an_incorrect_argument_count() {
        let cpu = UnicornCpu::new().unwrap();
        // SAFETY: supply the complete payload even though the count is wrong.
        let result = unsafe {
            uc_ctl(
                cpu.uc.get_handle(),
                ControlType(0x4800_504fu32 as _),
                std::ptr::null::<MemoryCosts>(),
            )
        };
        assert_eq!(result, uc_error::ARG);
    }

    #[test]
    fn each_model_charges_one_millisecond_for_two_full_slices() {
        let now = Instant::now();
        for profile in [
            ArmProfile::SA1110,
            ArmProfile::S3C2440,
            ArmProfile::GIZMONDO,
            ArmProfile::PXA255,
            ArmProfile::PXA270,
            ArmProfile::PXA270_520,
        ] {
            let mut pacer = Pacer::new(model(profile), now);
            let work = u64::from(pacer.slice_budget()) * 2;
            assert_eq!(pacer.advance(work, now), Duration::from_millis(1));
        }
    }

    #[test]
    fn console_and_pocket_pc_share_the_clock_but_not_work_or_bulk_rates() {
        let start = Instant::now();
        let gizmondo = model(ArmProfile::GIZMONDO);
        let samsung = model(ArmProfile::S3C2440);
        let mut console = Pacer::new(gizmondo, start);
        assert_eq!(gizmondo.mhz, samsung.mhz);
        assert_ne!(jit_weights(gizmondo), jit_weights(samsung));
        assert_eq!(gizmondo.mhz, 400);
        assert_ne!(gizmondo.fill_mb_s, samsung.fill_mb_s);
        console.transfer(MemoryTransfer::Copy, 60_000);
        console.transfer(MemoryTransfer::Fill, 186_000);
        assert_eq!(console.advance(0, start), Duration::from_millis(2));
    }

    #[test]
    fn equal_clocks_keep_distinct_work_and_transfer_costs() {
        let start = Instant::now();
        let mut xscale = Pacer::new(model(ArmProfile::PXA255), start);
        let mut samsung = Pacer::new(model(ArmProfile::S3C2440), start);
        let cpu = UnicornCpu::with_profile(ArmProfile::PXA255).unwrap();
        let selected = cpu.pacer.as_ref().unwrap();
        assert_eq!(jit_weights(selected.model), jit_weights(xscale.model));
        assert_ne!(jit_weights(selected.model), jit_weights(samsung.model));
        for p in [&mut xscale, &mut samsung] {
            p.transfer(MemoryTransfer::Copy, selected.model.copy_mb_s * 1000);
            p.transfer(MemoryTransfer::Fill, selected.model.fill_mb_s * 1000);
        }
        assert_eq!(xscale.advance(0, start), Duration::from_millis(2));
        assert!(samsung.advance(0, start) > Duration::from_millis(3));
    }

    #[test]
    fn xscale_clock_and_bulk_rates_are_independent() {
        let cpu = UnicornCpu::with_profile(ArmProfile::PXA270).unwrap();
        let mut fast = cpu.pacer.unwrap();
        let start = fast.deadline;
        let mut flame = UnicornCpu::with_profile(ArmProfile::PXA270_520)
            .unwrap()
            .pacer
            .unwrap();
        assert_eq!(jit_weights(fast.model), jit_weights(flame.model));
        let mut slow = Pacer::new(model(ArmProfile::PXA255), start);
        assert_eq!(jit_weights(fast.model), jit_weights(slow.model));
        // The same work takes 25 ms at 624 MHz and 39 ms at 400 MHz.
        let work = 15_600_000;
        assert_eq!(fast.advance(work, start), Duration::from_millis(25));
        assert_eq!(
            flame.advance(work, flame.deadline),
            Duration::from_millis(30)
        );
        assert_eq!(slow.advance(work, start), Duration::from_millis(39));
        fast.transfer(MemoryTransfer::Copy, 115_000);
        fast.transfer(MemoryTransfer::Fill, 351_000);
        assert_eq!(fast.advance(work, fast.deadline), Duration::from_millis(2));
    }

    #[test]
    fn small_slices_accumulate_and_slow_hosts_do_not_get_extra_delays() {
        let now = Instant::now();
        let mut p = Pacer::new(model(ArmProfile::S3C2440), now);
        assert_eq!(p.advance(100_000, now), Duration::ZERO);
        assert_eq!(p.advance(400_000, now), Duration::from_millis(1));
        let later = now + Duration::from_secs(2);
        assert_eq!(p.advance(800_000, later), Duration::ZERO);
        assert_eq!(p.advance(1_200_000, later), Duration::from_millis(1));
    }

    #[test]
    fn short_scheduler_delays_do_not_shift_the_work_deadline() {
        let start = Instant::now();
        let mut p = Pacer::new(model(ArmProfile::SA1110), start);
        let ms = u64::from(p.model.units_per_us()) * 1000;
        assert_eq!(p.advance(ms, start), Duration::from_millis(1));
        let wake = start + Duration::from_millis(4);
        assert!(p.advance(2 * ms, wake).is_zero());
        assert_eq!(p.advance(5 * ms, wake), Duration::from_millis(1));
        let resumed = start + Duration::from_millis(20);
        assert!(p.advance(6 * ms, resumed).is_zero());
        assert_eq!(p.advance(7 * ms, resumed), Duration::from_millis(1));
    }

    #[test]
    fn transfer_costs_include_elapsed_host_time_and_are_not_repeated() {
        let now = Instant::now();
        let mut p = Pacer::new(model(ArmProfile::S3C2440), now);
        p.transfer(MemoryTransfer::Copy, p.model.copy_mb_s * 1000);
        p.transfer(MemoryTransfer::Fill, p.model.fill_mb_s * 2000);
        assert_eq!(
            p.advance(0, now + Duration::from_millis(1)),
            Duration::from_millis(2)
        );
        assert_eq!(p.advance(0, now + Duration::from_millis(3)), Duration::ZERO);
    }

    #[test]
    fn inline_and_dispatched_math_share_one_charge() {
        use crate::{arithmetic64::Arithmetic64, regs::ArmReg, Cpu, Prot, StopReason};
        let mut cpu = UnicornCpu::with_profile(ArmProfile::SA1110).unwrap();
        cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
        cpu.write_mem(0x1200, &[0x1e, 0xff, 0x2f, 0xe1, 0x1e, 0xff, 0x2f, 0xe1])
            .unwrap();
        cpu.add_code_hook(0x1100).unwrap();
        for op in [
            Arithmetic64::DoubleSine,
            Arithmetic64::DoubleCosine,
            Arithmetic64::DoubleSquareRoot,
        ] {
            assert!(cpu.install_inline_arithmetic64(0x1200, op).unwrap());
            cpu.write_reg(ArmReg::Lr, 0x1100).unwrap();
            assert_eq!(
                cpu.run_until_hook(0x1200, 0).unwrap(),
                StopReason::Hook(0x1100)
            );
        }
        cpu.account_math(RuntimeMath::Transcendental);
        let p = cpu.pacer.as_mut().unwrap();
        assert_eq!(p.math.pending.get(), 3 * 11_400);
        let start = p.deadline;
        p.advance(0, start);
        assert_eq!(
            p.deadline - start,
            Duration::from_nanos(3 * 11_400 * 1000 / 206)
        );
        let end = p.deadline;
        p.advance(0, end);
        assert_eq!(p.deadline, end);
    }

    #[test]
    fn console_math_is_scoped_and_excludes_unverified_double_sqrt() {
        use crate::arithmetic64::Arithmetic64;
        for (model, expected) in [
            (model(ArmProfile::GIZMONDO), 4425 + 1110 + 940),
            (model(ArmProfile::S3C2440), 0),
            (model(ArmProfile::PXA270), 0),
        ] {
            let start = Instant::now();
            let mut pacer = Pacer::new(model, start);
            let hook = pacer.math.clone();
            hook.inline(Arithmetic64::SingleSquareRoot);
            hook.inline(Arithmetic64::DoubleSquareRoot);
            hook.inline(Arithmetic64::UnsignedDivide);
            pacer.math.charge(RuntimeMath::SignedDivide64);
            assert_eq!(pacer.math.pending.get(), expected);
            pacer.advance(0, start);
            assert_eq!(hook.pending.get(), 0);
        }
    }

    #[test]
    fn work_counter_wraps_without_a_time_jump() {
        let now = Instant::now();
        let mut p = Pacer::new(model(ArmProfile::S3C2440), now);
        p.previous = u64::MAX - 399_999;
        assert_eq!(p.advance(0, now), Duration::from_millis(1));
    }
}
