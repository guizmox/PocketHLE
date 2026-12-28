//! Optional throughput model. Time is charged once per entered translation
//! block, with separate accounting for completed host-side CRT transfers.
use super::{CpuError, Unicorn, UnicornCpu};
use crate::{MemoryTransfer, RuntimeMath};
use std::time::{Duration, Instant};
use std::{cell::Cell, rc::Rc};
use unicorn_engine::{uc_ctl, uc_error, ControlType};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArmProfile {
    #[default]
    PocketHleCpu,
    /// Estimated from the HP iPAQ rx3715. Not cycle accurate.
    S3c2440,
    /// S3C2440 with the console memory system.
    Gizmondo,
    /// StrongARM SA-1110 at 206 MHz. Throughput only, not processor identity.
    Sa1110,
    /// Intel XScale PXA255 at 400 MHz, estimated from Pocket PC measurements.
    Pxa255,
    /// Intel XScale PXA270 at 624 MHz in maximum performance mode.
    Pxa270,
    /// Same XScale core at the XDA Flame clock.
    Pxa270At520,
}

#[derive(Clone, Copy)]
struct MathCosts {
    transcendental: u32,
    single_sqrt: u32,
    single_divide: u32,
    double_arithmetic: u32,
    double_divide: u32,
    integer_divide: u32,
    signed_divide64: u32,
    unsigned_divide64: u32,
}

impl MathCosts {
    const ZERO: Self = Self {
        transcendental: 0,
        single_sqrt: 0,
        single_divide: 0,
        double_arithmetic: 0,
        double_divide: 0,
        integer_divide: 0,
        signed_divide64: 0,
        unsigned_divide64: 0,
    };
    fn cycles(&self, op: RuntimeMath) -> u32 {
        match op {
            RuntimeMath::Transcendental => self.transcendental,
            RuntimeMath::SingleSquareRoot => self.single_sqrt,
            RuntimeMath::SingleDivide => self.single_divide,
            RuntimeMath::DoubleArithmetic => self.double_arithmetic,
            RuntimeMath::DoubleDivide => self.double_divide,
            RuntimeMath::IntegerDivide => self.integer_divide,
            RuntimeMath::SignedDivide64 => self.signed_divide64,
            RuntimeMath::UnsignedDivide64 => self.unsigned_divide64,
        }
    }
}

struct Model {
    mhz: u32,
    // Integer fixed-point weights keep fractional costs out of the JIT.
    units_per_cycle: u32,
    block: u8,
    instruction: u8,
    divide_extra: u8,
    float_extra: u8,
    // Extra cycles for F32 add/sub, multiply, integer and precision conversion, compare.
    single_ops: [u8; 5],
    math: MathCosts,
    fill_mb_s: u32,
    copy_mb_s: u32,
    cache: DataCache,
    // Empirical cost of concurrent code and data turnover, in cycles.
    mixed_pair_cycles: u32,
    // Measured extra cycles per line and page miss, if available.
    measured_miss_cycles: Option<(u32, u32)>,
    page_switch_cycles: u32,
}

// All three families use 32-byte lines. XScale assumes normal
// write-allocating pages. Read-allocate cores buffer misses instead.
#[derive(Clone, Copy)]
enum DataCache {
    StrongArm,
    Arm920T,
    XScale,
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
    pub cycle: u32,
    pub multi_setup: u32,
    pub write_slots: u32,
    pub word_cost: u32,
}

// Shared PocketPC estimate from mixed workloads. This is a throughput
// correction, not the physical latency of a line refill.
const WINDOW_CYCLES: u32 = 32_768;

// Throughput estimates, not instruction latencies. The extra weights cover
// software arithmetic replaced by ARM divide and VFP in native CE thunks.
const S3C2440: Model = Model {
    mhz: 400,
    units_per_cycle: 1,
    block: 2,
    instruction: 1,
    divide_extra: 24,
    float_extra: 27,
    math: MathCosts::ZERO,
    fill_mb_s: 227,
    copy_mb_s: 62,
    cache: DataCache::Arm920T,
    mixed_pair_cycles: 0,
    measured_miss_cycles: None,
    single_ops: [0; 5],
    page_switch_cycles: 0,
};

// Three HARDWARE DIAG runs on console. Both ARM and Thumb loops need about
// 1.5 cycles per unit of baseline work. Half-cycle units retain integer JIT
// weights. Runtime helpers pay only the remainder after loop overhead.
const GIZMONDO: Model = Model {
    units_per_cycle: 2,
    block: 6,
    instruction: 3,
    divide_extra: 2 * 84,
    float_extra: 2 * 27,
    math: MathCosts {
        single_sqrt: 4425,
        single_divide: 150,
        double_arithmetic: 190,
        double_divide: 392,
        integer_divide: 84,
        signed_divide64: 940,
        unsigned_divide64: 1110,
        ..MathCosts::ZERO
    },
    fill_mb_s: 186,                        // 182087 KiB/s
    copy_mb_s: 60,                         // 59001 KiB/s
    measured_miss_cycles: Some((80, 160)), // HARDWARE DIAG: ~200 ns per line, ~400 ns per page
    // Estimate comparison cost from the two comparisons in the reciprocal series.
    single_ops: [42, 36, 50, 16, 88],
    page_switch_cycles: 32,
    ..S3C2440
};

const SA1110: Model = Model {
    mhz: 206,
    units_per_cycle: 4,
    block: 10,
    instruction: 4,
    divide_extra: 72,
    float_extra: 84,
    // Aggregate software libm estimate, not the latency of a hardware opcode.
    math: MathCosts {
        transcendental: 11_400,
        ..MathCosts::ZERO
    },
    fill_mb_s: 92,
    copy_mb_s: 74,
    mixed_pair_cycles: 7_200,
    cache: DataCache::StrongArm,
    measured_miss_cycles: None,
    single_ops: [0; 5],
    page_switch_cycles: 0,
};

// VOBenchmark arithmetic scales with the XScale clock. Bulk transfers
// depend on the device memory system and use separate measured rates.
const PXA255: Model = Model::xscale(400, 335, 105);
const PXA270: Model = Model::xscale(624, 351, 115);
// Keep the transfer estimates independent of the CPU clock.
const PXA270_520: Model = Model { mhz: 520, ..PXA270 };

impl Model {
    const fn xscale(mhz: u32, fill_mb_s: u32, copy_mb_s: u32) -> Self {
        Self {
            mhz,
            units_per_cycle: 1,
            block: 2,
            instruction: 1,
            divide_extra: 23,
            float_extra: 30,
            // Family estimate from PXA255 Whetstone, not individual latencies.
            math: MathCosts {
                transcendental: 11_300,
                ..MathCosts::ZERO
            },
            fill_mb_s,
            copy_mb_s,
            cache: DataCache::XScale,
            mixed_pair_cycles: 6_400,
            measured_miss_cycles: None,
            single_ops: [0; 5],
            page_switch_cycles: 0,
        }
    }

    fn units_per_us(&self) -> u32 {
        self.mhz * self.units_per_cycle
    }

    fn memory_units(&self) -> (u32, u32) {
        if let Some((line, page)) = self.measured_miss_cycles {
            return (line * self.units_per_cycle, page * self.units_per_cycle);
        }

        // Provisional estimate: split a 32-byte copy equally between read
        // and write. Use the console's 2:1 page/line ratio until measured.
        let line = (16 * self.units_per_us()).div_ceil(self.copy_mb_s);
        (line, 2 * line)
    }

    fn memory_costs(&self) -> MemoryCosts {
        let (sets, ways, write_slots, multi_setup) = match self.cache {
            DataCache::StrongArm => (8, 32, 8, 0),
            DataCache::Arm920T => (8, 64, 4, 0),
            DataCache::XScale => (32, 32, 0, 2),
        };
        let (refill, translation) = self.memory_units();
        let scale = self.units_per_cycle;
        MemoryCosts {
            refill,
            translation,
            page_switch: self.page_switch_cycles * scale,
            window: if self.mixed_pair_cycles == 0 {
                0
            } else {
                WINDOW_CYCLES * scale
            },
            pair_cost: self.mixed_pair_cycles * scale,
            sets,
            ways,
            random_replace: u32::from(matches!(self.cache, DataCache::Arm920T)),
            cycle: scale,
            multi_setup,
            write_slots,
            // Estimate the service time of a 32-bit bus beat from bulk fills.
            word_cost: (4 * self.units_per_us()).div_ceil(self.fill_mb_s),
        }
    }

    fn weights(&self) -> u64 {
        let base = u32::from_le_bytes([
            self.block,
            self.instruction,
            self.divide_extra,
            self.float_extra,
        ]);
        // Native VFP thunks replace the same CE helpers as the dispatcher.
        let costs = [
            self.math.single_divide,
            self.math.double_arithmetic,
            self.math.double_divide,
        ];
        let mut weights = u64::from(base);
        for (i, cost) in costs.into_iter().enumerate() {
            let cost = cost * self.units_per_cycle;
            assert!(cost < 1024);
            weights |= u64::from(cost) << (32 + 10 * i);
        }
        weights
    }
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
        let model = match profile {
            ArmProfile::PocketHleCpu => return Ok(cpu),
            ArmProfile::S3c2440 => &S3C2440,
            ArmProfile::Gizmondo => &GIZMONDO,
            ArmProfile::Sa1110 => &SA1110,
            ArmProfile::Pxa255 => &PXA255,
            ArmProfile::Pxa270 => &PXA270,
            ArmProfile::Pxa270At520 => &PXA270_520,
        };
        let mut scalar = [0; 8];
        for (byte, cycles) in scalar.iter_mut().zip(model.single_ops) {
            *byte = u8::try_from(u32::from(cycles) * model.units_per_cycle)
                .expect("scalar weight exceeds one byte");
        }
        let result = configure(&mut cpu.uc, model.weights(), u64::from_le_bytes(scalar));
        if result != uc_error::OK {
            return Err(CpuError::Backend(format!(
                "configuring ARM work: {result:?}"
            )));
        }
        let result = memory_cost(&mut cpu.uc, Some(&model.memory_costs()));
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
        let cycles = u64::from(self.costs.cycles(op));
        self.pending.set(self.pending.get() + cycles);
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
        self.model.units_per_us() * 500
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
        if delay < Duration::from_micros(500) {
            Duration::ZERO
        } else {
            delay
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for model in [&SA1110, &S3C2440, &GIZMONDO, &PXA255, &PXA270, &PXA270_520] {
            let mut pacer = Pacer::new(model, now);
            let work = u64::from(pacer.slice_budget()) * 2;
            assert_eq!(pacer.advance(work, now), Duration::from_millis(1));
        }
    }

    #[test]
    fn console_and_pocket_pc_share_the_clock_but_not_work_or_bulk_rates() {
        let start = Instant::now();
        let mut console = Pacer::new(&GIZMONDO, start);
        assert_eq!(GIZMONDO.mhz, S3C2440.mhz);
        assert_ne!(GIZMONDO.weights(), S3C2440.weights());
        assert_eq!(GIZMONDO.mhz, 400);
        assert_ne!(GIZMONDO.fill_mb_s, S3C2440.fill_mb_s);
        console.transfer(MemoryTransfer::Copy, 60_000);
        console.transfer(MemoryTransfer::Fill, 186_000);
        assert_eq!(console.advance(0, start), Duration::from_millis(2));
    }

    #[test]
    fn equal_clocks_keep_distinct_work_and_transfer_costs() {
        let start = Instant::now();
        let mut xscale = Pacer::new(&PXA255, start);
        let mut samsung = Pacer::new(&S3C2440, start);
        let cpu = UnicornCpu::with_profile(ArmProfile::Pxa255).unwrap();
        let selected = cpu.pacer.as_ref().unwrap();
        assert_eq!(selected.model.weights(), PXA255.weights());
        assert_ne!(selected.model.weights(), samsung.model.weights());
        for p in [&mut xscale, &mut samsung] {
            p.transfer(MemoryTransfer::Copy, PXA255.copy_mb_s * 1000);
            p.transfer(MemoryTransfer::Fill, PXA255.fill_mb_s * 1000);
        }
        assert_eq!(xscale.advance(0, start), Duration::from_millis(2));
        assert!(samsung.advance(0, start) > Duration::from_millis(3));
    }

    #[test]
    fn xscale_clock_and_bulk_rates_are_independent() {
        let cpu = UnicornCpu::with_profile(ArmProfile::Pxa270).unwrap();
        let mut fast = cpu.pacer.unwrap();
        let start = fast.deadline;
        let mut flame = UnicornCpu::with_profile(ArmProfile::Pxa270At520)
            .unwrap()
            .pacer
            .unwrap();
        assert_eq!(fast.model.weights(), flame.model.weights());
        let mut slow = Pacer::new(&PXA255, start);
        assert_eq!(fast.model.weights(), slow.model.weights());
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
        let mut p = Pacer::new(&S3C2440, now);
        assert_eq!(p.advance(100_000, now), Duration::ZERO);
        assert_eq!(p.advance(400_000, now), Duration::from_millis(1));
        let later = now + Duration::from_secs(2);
        assert_eq!(p.advance(800_000, later), Duration::ZERO);
        assert_eq!(p.advance(1_200_000, later), Duration::from_millis(1));
    }

    #[test]
    fn short_scheduler_delays_do_not_shift_the_work_deadline() {
        let start = Instant::now();
        let mut p = Pacer::new(&SA1110, start);
        let ms = u64::from(SA1110.units_per_us()) * 1000;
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
        let mut p = Pacer::new(&S3C2440, now);
        p.transfer(MemoryTransfer::Copy, S3C2440.copy_mb_s * 1000);
        p.transfer(MemoryTransfer::Fill, S3C2440.fill_mb_s * 2000);
        assert_eq!(
            p.advance(0, now + Duration::from_millis(1)),
            Duration::from_millis(2)
        );
        assert_eq!(p.advance(0, now + Duration::from_millis(3)), Duration::ZERO);
    }

    #[test]
    fn inline_and_dispatched_math_share_one_charge() {
        use crate::{arithmetic64::Arithmetic64, regs::ArmReg, Cpu, Prot, StopReason};
        let mut cpu = UnicornCpu::with_profile(ArmProfile::Sa1110).unwrap();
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
        for (model, expected) in [(&GIZMONDO, 4425 + 1110 + 940), (&S3C2440, 0), (&PXA270, 0)] {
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
        let mut p = Pacer::new(&S3C2440, now);
        p.previous = u64::MAX - 399_999;
        assert_eq!(p.advance(0, now), Duration::from_millis(1));
    }
}
