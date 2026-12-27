//! Optional throughput model. Time is charged once per entered translation
//! block, with separate accounting for completed host-side CRT transfers.
use super::{CpuError, Unicorn, UnicornCpu};
use crate::MemoryTransfer;
use std::time::{Duration, Instant};
use std::{cell::Cell, rc::Rc};
use unicorn_engine::{uc_ctl, uc_error, ControlType};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArmProfile {
    #[default]
    PocketHleCpu,
    /// Estimated from the HP iPAQ rx3715. Not cycle accurate.
    S3c2440,
    /// StrongARM SA-1110 at 206 MHz. Throughput only, not processor identity.
    Sa1110,
    /// Intel XScale PXA255 at 400 MHz, estimated from Pocket PC measurements.
    Pxa255,
    /// Intel XScale PXA270 at 624 MHz in maximum performance mode.
    Pxa270,
}

struct Model {
    mhz: u32,
    // Integer fixed-point weights keep fractional costs out of the JIT.
    units_per_cycle: u32,
    block: u8,
    instruction: u8,
    divide_extra: u8,
    float_extra: u8,
    transcendental_cycles: u32,
    fill_mb_s: u32,
    copy_mb_s: u32,
}

// Throughput estimates, not instruction latencies. The extra weights cover
// software arithmetic replaced by ARM divide and VFP in native CE thunks.
const S3C2440: Model = Model {
    mhz: 400,
    units_per_cycle: 1,
    block: 2,
    instruction: 1,
    divide_extra: 24,
    float_extra: 27,
    transcendental_cycles: 0,
    fill_mb_s: 227,
    copy_mb_s: 62,
};

const SA1110: Model = Model {
    mhz: 206,
    units_per_cycle: 4,
    block: 10,
    instruction: 4,
    divide_extra: 72,
    float_extra: 84,
    // Aggregate software libm estimate, not the latency of a hardware opcode.
    transcendental_cycles: 11_400,
    fill_mb_s: 92,
    copy_mb_s: 74,
};

// VOBenchmark arithmetic scales with the XScale clock. Bulk transfers
// depend on the device memory system and use separate measured rates.
const PXA255: Model = Model::xscale(400, 335, 105);
const PXA270: Model = Model::xscale(624, 351, 115);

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
            transcendental_cycles: 11_300,
            fill_mb_s,
            copy_mb_s,
        }
    }

    fn units_per_us(&self) -> u32 {
        self.mhz * self.units_per_cycle
    }

    fn weights(&self) -> u32 {
        u32::from_le_bytes([
            self.block,
            self.instruction,
            self.divide_extra,
            self.float_extra,
        ])
    }
}

pub(super) fn configure(uc: &mut Unicorn<'_, ()>, weights: u32) -> uc_error {
    // SAFETY: private ARM control takes one unsigned int on a stopped engine.
    unsafe { uc_ctl(uc.get_handle(), ControlType(0x4400_504du32 as _), weights) }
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
            ArmProfile::Sa1110 => &SA1110,
            ArmProfile::Pxa255 => &PXA255,
            ArmProfile::Pxa270 => &PXA270,
        };
        let result = configure(&mut cpu.uc, model.weights());
        if result != uc_error::OK {
            return Err(CpuError::Backend(format!(
                "configuring ARM work: {result:?}"
            )));
        }
        cpu.pacer = Some(Box::new(Pacer::new(model, Instant::now())));
        Ok(cpu)
    }
}

pub(super) struct Pacer {
    model: &'static Model,
    previous: u64,
    deadline: Instant,
    transfers: Duration,
    // Both inline hooks and dispatched CRT calls feed the same per-engine count.
    pub(super) transcendental_calls: Rc<Cell<u64>>,
}

impl Pacer {
    fn new(model: &'static Model, now: Instant) -> Self {
        Self {
            model,
            previous: 0,
            deadline: now,
            transfers: Duration::ZERO,
            transcendental_calls: Rc::default(),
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
        let cycles =
            self.transcendental_calls.replace(0) * u64::from(self.model.transcendental_cycles);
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
    fn each_model_charges_one_millisecond_for_two_full_slices() {
        let now = Instant::now();
        for model in [&SA1110, &S3C2440, &PXA255, &PXA270] {
            let mut pacer = Pacer::new(model, now);
            let work = u64::from(pacer.slice_budget()) * 2;
            assert_eq!(pacer.advance(work, now), Duration::from_millis(1));
        }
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
        let mut slow = Pacer::new(&PXA255, start);
        assert_eq!(fast.model.weights(), slow.model.weights());
        // The same work takes 25 ms at 624 MHz and 39 ms at 400 MHz.
        let work = 15_600_000;
        assert_eq!(fast.advance(work, start), Duration::from_millis(25));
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
        cpu.account_transcendental();
        let p = cpu.pacer.as_mut().unwrap();
        assert_eq!(p.transcendental_calls.get(), 3);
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
    fn work_counter_wraps_without_a_time_jump() {
        let now = Instant::now();
        let mut p = Pacer::new(&S3C2440, now);
        p.previous = u64::MAX - 399_999;
        assert_eq!(p.advance(0, now), Duration::from_millis(1));
    }
}
