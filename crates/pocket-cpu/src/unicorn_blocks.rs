//! ARM32 work accounting and isolated translation-block timings.
use super::*;
use std::time::{Duration, Instant};
use unicorn_engine::uc_error;

fn count_blocks(cpu: &mut UnicornCpu, enabled: bool) -> uc_error {
    pacing::configure(&mut cpu.uc, u64::from(enabled), 0)
}

fn entries(cpu: &UnicornCpu) -> u64 {
    pacing::work(&cpu.uc).unwrap()
}

const BASE: u32 = 0x10000;
const DATA: u32 = BASE + 4096;

struct Workload {
    name: &'static str,
    words: Vec<u32>,
    thumb: bool,
    end: u32,
    blocks: u64,
    adds: u32,
    iterations: u32,
}

fn workloads() -> [Workload; 5] {
    // ARM: add r0,#1 (repeated), subs r1,#1, bne start.
    let mut long = vec![0xe2800001; 30];
    long.extend([0xe2511001, 0x1affffdf]);
    [
        Workload {
            name: "arm3",
            words: vec![0xe2800001, 0xe2511001, 0x1afffffc],
            thumb: false,
            end: 12,
            blocks: 1,
            adds: 1,
            iterations: 30_000_000,
        },
        // Thumb: adds r0,#1, subs r1,#1, bne start.
        Workload {
            name: "thumb3",
            words: vec![0x39013001, 0x0000d1fc],
            thumb: true,
            end: 6,
            blocks: 1,
            adds: 1,
            iterations: 30_000_000,
        },
        Workload {
            name: "arm32",
            words: long,
            thumb: false,
            end: 128,
            blocks: 1,
            adds: 30,
            iterations: 6_000_000,
        },
        // Store and reload the accumulator through a separate data page.
        Workload {
            name: "memory",
            words: vec![0xe2800001, 0xe5820000, 0xe5920000, 0xe2511001, 0x1afffffa],
            thumb: false,
            end: 20,
            blocks: 1,
            adds: 1,
            iterations: 8_000_000,
        },
        // bl sub, subs r1,#1, bne start, exit; sub: add r0,#1, bx lr.
        Workload {
            name: "call",
            words: vec![
                0xeb000002, 0xe2511001, 0x1afffffc, 0, 0xe2800001, 0xe12fff1e,
            ],
            thumb: false,
            end: 12,
            blocks: 3,
            adds: 1,
            iterations: 5_000_000,
        },
    ]
}

impl Workload {
    fn engine(&self) -> UnicornCpu {
        self.prepare(UnicornCpu::new().unwrap())
    }

    fn prepare(&self, mut cpu: UnicornCpu) -> UnicornCpu {
        cpu.map_region(BASE, 4096, Prot::READ | Prot::EXEC).unwrap();
        cpu.map_region(DATA, 4096, Prot::READ | Prot::WRITE)
            .unwrap();
        let code: Vec<_> = self.words.iter().flat_map(|w| w.to_le_bytes()).collect();
        cpu.write_mem(BASE, &code).unwrap();
        cpu
    }

    fn run(&self, cpu: &mut UnicornCpu, iterations: u32) -> Duration {
        cpu.write_reg(ArmReg::R0, 0).unwrap();
        cpu.write_reg(ArmReg::R1, iterations).unwrap();
        cpu.write_reg(ArmReg::R2, DATA).unwrap();
        let start = u64::from(BASE | u32::from(self.thumb));
        let end = u64::from(BASE + self.end);
        let now = Instant::now();
        cpu.uc.emu_start(start, end, 0, 0).unwrap();
        let elapsed = now.elapsed();
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), iterations * self.adds);
        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 0);
        elapsed
    }
}

#[test]
fn block_entries_follow_execution_and_cached_mode_changes() {
    for case in workloads() {
        let mut cpu = case.engine();
        case.run(&mut cpu, 7);
        assert_eq!(entries(&cpu), 0);
        assert_eq!(count_blocks(&mut cpu, true), uc_error::OK);
        case.run(&mut cpu, 17);
        case.run(&mut cpu, 33);
        assert_eq!(entries(&cpu), 50 * case.blocks, "{}", case.name);
        assert_eq!(count_blocks(&mut cpu, false), uc_error::OK);
        case.run(&mut cpu, 3);
        assert_eq!(entries(&cpu), 50 * case.blocks);
    }
}

#[test]
fn block_entries_are_local_and_include_faulting_blocks() {
    let case = &workloads()[0];
    let mut cpu = case.engine();
    let mut other = case.engine();
    assert_eq!(count_blocks(&mut cpu, true), uc_error::OK);
    for engine in [&mut cpu, &mut other] {
        // ldr r0,[r1] with r1 pointing outside the map.
        engine
            .write_mem(BASE, &0xe5910000u32.to_le_bytes())
            .unwrap();
        engine.write_reg(ArmReg::R1, DATA + 4096).unwrap();
        assert!(matches!(
            engine.run_until_hook(BASE, 0),
            Err(CpuError::GuestAccess { address, access: crate::GuestAccess::Read, .. })
                if address == DATA + 4096
        ));
    }
    assert_eq!(entries(&other), 0);
    assert_eq!(entries(&cpu), 1);
    let mut mips = UnicornCpu::new_for_arch(Arch::Mips).unwrap();
    assert_eq!(count_blocks(&mut mips, true), uc_error::ARG);
}

fn benchmark(count: bool) {
    for case in workloads() {
        let mut cpu = case.engine();
        if count {
            assert_eq!(count_blocks(&mut cpu, true), uc_error::OK);
        }
        let warmup = case.iterations / 10;
        case.run(&mut cpu, warmup);
        let elapsed = case.run(&mut cpu, case.iterations);
        if count {
            assert_eq!(
                entries(&cpu),
                case.blocks * u64::from(warmup + case.iterations)
            );
        }
        println!("{} {}", case.name, elapsed.as_nanos());
    }
}

#[test]
#[ignore = "Release timing only"]
fn benchmark_unlimited() {
    benchmark(false);
}

#[test]
#[ignore = "Release timing only"]
fn benchmark_counted() {
    benchmark(true);
}

#[test]
fn arm_and_thumb_charge_the_same_three_instruction_loop() {
    for case in workloads().iter().take(2) {
        let mut cpu = case.engine();
        assert_eq!(
            pacing::configure(&mut cpu.uc, u32::from_le_bytes([2, 1, 0, 0]).into(), 0),
            uc_error::OK
        );
        case.run(&mut cpu, 31);
        assert_eq!(entries(&cpu), 31 * (2 + 3));
    }
}

#[test]
fn accelerated_operations_are_charged_once_and_stops_are_free() {
    // Use independent weights to check decoding and the native control ABI.
    for (words, extra) in [
        (vec![0xe2800001, 0xe2800001], 0),
        (vec![0xe71cf011], 7),                                      // sdiv
        (vec![0xe73cf011], 7),                                      // udiv
        (vec![0xee000a10, 0xee001a90, 0xee300a20, 0xee100a10], 13), // vmov, vmov, vadd, vmov
        (vec![0xeeb40a60, 0xeef1fa10], 13),                         // vcmp, vmrs
    ] {
        let mut cpu = workloads()[0].engine();
        let code: Vec<_> = words.iter().flat_map(|w: &u32| w.to_le_bytes()).collect();
        cpu.write_mem(BASE, &code).unwrap();
        assert_eq!(
            pacing::configure(&mut cpu.uc, u32::from_le_bytes([3, 2, 7, 13]).into(), 0),
            uc_error::OK
        );
        cpu.uc
            .emu_start(BASE.into(), u64::from(BASE) + code.len() as u64, 0, 0)
            .unwrap();
        assert_eq!(entries(&cpu), 3 + 2 * words.len() as u64 + extra);
    }
}

#[test]
fn gizmondo_arm_and_thumb_charge_half_cycle_units() {
    for case in workloads().iter().take(2) {
        let mut cpu = case.prepare(UnicornCpu::with_profile(ArmProfile::Gizmondo).unwrap());
        case.run(&mut cpu, 31);
        assert_eq!(entries(&cpu), 31 * (6 + 3 * 3));
    }
}

#[test]
fn gizmondo_native_vfp_charges_precision_and_operation_once() {
    for (word, cost) in [
        (0xee80_0a20u32, 150), // vdiv.f32
        (0xee80_0b01, 392),    // vdiv.f64
        (0xee30_0b01, 190),    // vadd.f64
        (0xee20_0b01, 190),    // vmul.f64
        (0xee30_0a20, 42),     // vadd.f32
        (0xee30_0a60, 42),     // vsub.f32
        (0xee20_0a20, 36),     // vmul.f32
        (0xeeb8_0ac0, 50),     // vcvt.f32.s32
        (0xeebd_0ac0, 50),     // vcvt.s32.f32
        (0xeeb7_0ac0, 16),     // vcvt.f64.f32
        (0xeeb7_0bc0, 16),     // vcvt.f32.f64
        (0xeeb4_0a60, 88),     // vcmp.f32 s0, s1
        (0xeeb4_0ae0, 88),     // vcmpe.f32 s0, s1
        (0xeeb5_0a40, 88),     // vcmp.f32 s0, #0
        (0xeeb5_0ac0, 88),     // vcmpe.f32 s0, #0
        (0xeeb4_0b41, 27),     // vcmp.f64
        (0xeeb0_0ac0, 27),     // vabs.f32
        (0xeef1_fa10, 0),      // vmrs
        (0xee00_0a10, 0),      // vmov
    ] {
        let mut cpu = UnicornCpu::with_profile(ArmProfile::Gizmondo).unwrap();
        cpu.map_region(BASE, 4096, Prot::READ | Prot::EXEC).unwrap();
        cpu.write_mem(BASE, &word.to_le_bytes()).unwrap();
        cpu.uc
            .emu_start(BASE.into(), u64::from(BASE + 4), 0, 0)
            .unwrap();
        assert_eq!(entries(&cpu), 6 + 3 + 2 * cost);
    }
}

#[test]
fn changing_scalar_costs_invalidates_translated_blocks() {
    let mut cpu = workloads()[0].engine();
    cpu.write_mem(BASE, &0xee30_0a20u32.to_le_bytes()).unwrap();
    let weights = u64::from(u32::from_le_bytes([1, 0, 0, 3]));
    for (scalar, expected) in [(0, 4), (7, 8), (0, 4)] {
        assert_eq!(
            pacing::configure(&mut cpu.uc, weights, scalar),
            uc_error::OK
        );
        let before = entries(&cpu);
        cpu.uc
            .emu_start(BASE.into(), (BASE + 4).into(), 0, 0)
            .unwrap();
        assert_eq!(entries(&cpu) - before, expected);
    }
}

#[test]
fn thumb_comparison_uses_the_high_weight_byte_only_while_paced() {
    let mut cpu = workloads()[0].engine();
    // Thumb-2 VCMP.F32 s0, s1 followed by VMRS r0, FPSCR.
    let code = [0xeeb4_0a60u32, 0xeef1_0a10]
        .into_iter()
        .flat_map(|op| op.rotate_left(16).to_le_bytes())
        .collect::<Vec<_>>();
    cpu.write_mem(BASE, &code).unwrap();
    let weights = u64::from(u32::from_le_bytes([1, 2, 0, 3]));
    for (base, scalar, expected) in [
        (0, 0, 0),
        (weights, 0, 8),
        (weights, 176u64 << 32, 181),
        (weights, 0, 8),
        (0, 0, 0),
    ] {
        assert_eq!(pacing::configure(&mut cpu.uc, base, scalar), uc_error::OK);
        let before = entries(&cpu);
        cpu.uc
            .emu_start(u64::from(BASE | 1), u64::from(BASE + 8), 0, 0)
            .unwrap();
        assert_eq!(entries(&cpu) - before, expected);
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap() >> 28, 0b0110);
    }
}

#[test]
fn unlimited_profile_has_no_counter_or_memory_delay() {
    let mut cpu = UnicornCpu::with_profile(ArmProfile::default()).unwrap();
    assert_eq!(ArmProfile::default(), ArmProfile::PocketHleCpu);
    assert!(cpu.pacer.is_none());
    cpu.account_transfer(crate::MemoryTransfer::Copy, u32::MAX);
    assert!(cpu.execution_delay().unwrap().is_zero());
    assert_eq!(entries(&cpu), 0);
}

#[test]
fn paced_chains_yield_before_the_next_block_and_resume_exactly_once() {
    for case in workloads().iter().take(2) {
        let mut cpu = case.engine();
        assert_eq!(count_blocks(&mut cpu, true), uc_error::OK);
        pacing::set_budget(&mut cpu.uc, 3).unwrap();
        cpu.write_reg(ArmReg::R1, 7).unwrap();
        let start = u64::from(BASE | u32::from(case.thumb));
        for expected in [3, 6, 7] {
            cpu.uc
                .emu_start(start, u64::from(BASE + case.end), 0, 0)
                .unwrap();
            assert_eq!(entries(&cpu), expected);
            assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), expected as u32);
            if expected < 7 {
                assert_eq!(cpu.read_reg(ArmReg::Pc).unwrap(), BASE);
            }
        }
    }
}

#[test]
fn memory_timing_tracks_executed_guest_addresses_only() {
    // ARM and Thumb LDR r0, [r2]. Leave block accounting disabled to
    // isolate the memory charges, including a change on an already linked TB.
    for (word, thumb) in [(0xe5920000u32, false), (0x6810, true)] {
        let mut cpu = workloads()[0].engine();
        cpu.write_mem(BASE, &word.to_le_bytes()).unwrap();
        let run = |cpu: &mut UnicornCpu, addr| {
            cpu.write_reg(ArmReg::R2, addr).unwrap();
            cpu.uc
                .emu_start(
                    u64::from(BASE | u32::from(thumb)),
                    u64::from(BASE + if thumb { 2 } else { 4 }),
                    0,
                    0,
                )
                .unwrap();
            entries(cpu)
        };
        assert_eq!(run(&mut cpu, DATA), 0);
        assert_eq!(
            pacing::memory_cost(&mut cpu.uc, 7, 11, true, None, 0),
            uc_error::OK
        );
        cpu.write_mem(DATA, &42u32.to_le_bytes()).unwrap();
        assert_eq!(run(&mut cpu, DATA), 18);
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 42);
        assert_eq!(run(&mut cpu, DATA + 28), 18);
        assert_eq!(run(&mut cpu, DATA + 32), 25);
        assert_eq!(run(&mut cpu, BASE), 43);
        // Congruent streams can coexist until a third displaces the older one.
        let other = DATA + 128 * 1024;
        let third = other + 128 * 1024;
        for addr in [other, third] {
            cpu.map_region(addr, 4096, Prot::READ).unwrap();
        }
        assert_eq!(run(&mut cpu, other), 61);
        assert_eq!(run(&mut cpu, DATA), 61);
        assert_eq!(run(&mut cpu, third), 79);
        assert_eq!(run(&mut cpu, other), 97);
        assert_eq!(
            pacing::memory_cost(&mut cpu.uc, 0, 0, true, None, 0),
            uc_error::OK
        );
        assert_eq!(run(&mut cpu, DATA + 64), 97);
    }
}

#[test]
fn stores_warm_read_lines_and_faults_still_reach_unicorn() {
    let mut cpu = workloads()[0].engine();
    cpu.write_mem(BASE, &0xe5820000u32.to_le_bytes()).unwrap(); // str r0,[r2]
    cpu.write_mem(BASE + 4, &0xe5920000u32.to_le_bytes())
        .unwrap(); // ldr r0,[r2]
    cpu.write_reg(ArmReg::R2, DATA).unwrap();
    assert_eq!(
        pacing::memory_cost(&mut cpu.uc, 7, 11, true, None, 0),
        uc_error::OK
    );
    cpu.uc
        .emu_start(BASE.into(), (BASE + 4).into(), 0, 0)
        .unwrap();
    assert_eq!(entries(&cpu), 18);
    cpu.uc
        .emu_start((BASE + 4).into(), (BASE + 8).into(), 0, 0)
        .unwrap();
    assert_eq!(entries(&cpu), 18);
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    // The second attempt takes the timing shortcut but must still fault.
    for _ in 0..2 {
        assert!(matches!(
            cpu.run_until_hook(BASE + 4, 0),
            Err(CpuError::GuestAccess {
                address: 0,
                access: crate::GuestAccess::Read,
                ..
            })
        ));
        assert_eq!(entries(&cpu), 36);
    }
}

#[test]
fn thumb_stores_share_tags_without_hiding_protection_faults() {
    let mut cpu = workloads()[0].engine();
    // STR r0, [r2] followed by LDR r0, [r2].
    cpu.write_mem(BASE, &0x6810_6010u32.to_le_bytes()).unwrap();
    cpu.write_reg(ArmReg::R2, DATA).unwrap();
    cpu.write_reg(ArmReg::R0, 42).unwrap();
    assert_eq!(
        pacing::memory_cost(&mut cpu.uc, 7, 11, true, None, 0),
        uc_error::OK
    );
    let start = u64::from(BASE | 1);
    cpu.uc.emu_start(start, u64::from(BASE + 4), 0, 0).unwrap();
    assert_eq!(entries(&cpu), 18);

    // BASE is executable and readable but not writable. Warm it by reading.
    cpu.write_reg(ArmReg::R2, BASE).unwrap();
    cpu.uc
        .emu_start(start + 2, u64::from(BASE + 4), 0, 0)
        .unwrap();
    assert_eq!(entries(&cpu), 36);
    assert_eq!(
        cpu.uc.emu_start(start, u64::from(BASE + 2), 0, 0),
        Err(uc_error::WRITE_PROT)
    );
    assert_eq!(entries(&cpu), 36);
}

#[test]
fn mixed_pressure_requires_both_replacements_and_fills_and_is_bounded() {
    // All three entry lines compete for one two-way set. Each call enters
    // one block and fetches one word, regardless of the host scheduling.
    for thumb in [false, true] {
        let mut cpu = workloads()[0].engine();
        let pcs = [BASE, BASE + 8192, BASE + 16384];
        let ldr = if thumb { 0x6810u32 } else { 0xe5920000 };
        for pc in pcs {
            if pc != BASE {
                cpu.map_region(pc, 4096, Prot::READ | Prot::EXEC).unwrap();
            }
            cpu.write_mem(pc, &ldr.to_le_bytes()).unwrap();
        }
        assert_eq!(count_blocks(&mut cpu, true), uc_error::OK);
        let reset = |cpu: &mut UnicornCpu, window| {
            assert_eq!(
                pacing::memory_cost(&mut cpu.uc, 1, 0, true, Some((window, 10)), 0),
                uc_error::OK
            );
        };
        let access = |cpu: &mut UnicornCpu, i: usize, n: u32| {
            let pc = pcs[i % 3];
            cpu.write_reg(ArmReg::R2, DATA + n * 32).unwrap();
            let start = u64::from(pc | u32::from(thumb));
            let end = u64::from(pc + if thumb { 2 } else { 4 });
            let before = entries(cpu);
            cpu.uc.emu_start(start, end, 0, 0).unwrap();
            entries(cpu) - before
        };

        reset(&mut cpu, 64);
        for i in 0..22 {
            let extra = if (2..18).contains(&i) { 10 } else { 0 };
            assert_eq!(access(&mut cpu, i, i as u32), 2 + extra);
        }

        // Fills in an earlier window cannot pay for later code turnover.
        reset(&mut cpu, 2);
        assert_eq!(access(&mut cpu, 0, 0), 2);
        assert_eq!(access(&mut cpu, 1, 1), 2);
        assert_eq!(access(&mut cpu, 2, 1), 1);
        assert_eq!(access(&mut cpu, 2, 2), 12);
        // Code tags survive window boundaries, pending events do not.
        assert_eq!(access(&mut cpu, 0, 2), 1);
        assert_eq!(access(&mut cpu, 0, 2), 1);
        assert_eq!(access(&mut cpu, 0, 3), 2);
        assert_eq!(access(&mut cpu, 1, 3), 11);

        // An idle window suspends code tracking. A refill wakes it without
        // pairing with earlier code churn, even across separate emu_start calls.
        reset(&mut cpu, 2);
        assert_eq!(access(&mut cpu, 0, 0), 2);
        assert_eq!(access(&mut cpu, 1, 0), 1);
        for i in 0..8 {
            assert_eq!(access(&mut cpu, i, 0), 1);
        }
        assert_eq!(access(&mut cpu, 2, 1), 2);
        assert_eq!(access(&mut cpu, 2, 1), 11);

        reset(&mut cpu, 0);
        for i in 0..6 {
            assert_eq!(access(&mut cpu, i, i as u32), 2);
        }
    }
}

#[test]
fn profiles_charge_cold_lines_and_pages_once() {
    // One access per block. Subtract the warm cost to isolate memory charges.
    for (profile, line, page, write_allocate) in [
        (ArmProfile::PocketHleCpu, 0, 0, false),
        (ArmProfile::Gizmondo, 160, 320, false),
        (ArmProfile::S3c2440, 104, 208, false),
        (ArmProfile::Sa1110, 179, 358, false),
        (ArmProfile::Pxa255, 61, 122, true),
        (ArmProfile::Pxa270At520, 73, 146, true),
        (ArmProfile::Pxa270, 87, 174, true),
    ] {
        let mut cpu = workloads()[0].prepare(UnicornCpu::with_profile(profile).unwrap());
        let load = BASE;
        let store = BASE + 4;
        cpu.write_mem(load, &0xe5920000u32.to_le_bytes()).unwrap();
        cpu.write_mem(store, &0xe5820000u32.to_le_bytes()).unwrap();
        let mut access = |pc: u32, addr| {
            let before = entries(&cpu);
            cpu.write_reg(ArmReg::R2, addr).unwrap();
            cpu.uc.emu_start(pc.into(), (pc + 4).into(), 0, 0).unwrap();
            entries(&cpu) - before
        };
        let cold = access(load, DATA);
        let warm = access(load, DATA + 4);
        assert_eq!(cold, warm + line + page, "{profile:?}");
        let written = access(store, DATA + 32);
        assert_eq!(
            written,
            warm + if write_allocate { line } else { 0 },
            "{profile:?}"
        );
        assert_eq!(access(store, DATA + 36), warm, "{profile:?}");
        assert_eq!(
            access(load, DATA + 32),
            warm + if write_allocate { 0 } else { line },
            "{profile:?}"
        );
        assert_eq!(access(load, DATA), warm, "{profile:?}");
        assert_eq!(warm == 0, profile == ArmProfile::PocketHleCpu);
    }
}

#[test]
fn gizmondo_only_charges_page_switches_on_refills_to_resident_pages() {
    let mut cpu = workloads()[0].prepare(UnicornCpu::with_profile(ArmProfile::Gizmondo).unwrap());
    let other = DATA + 4096;
    cpu.map_region(other, 4096, Prot::READ | Prot::WRITE)
        .unwrap();
    let load = BASE;
    let store = BASE + 4;
    cpu.write_mem(load, &0xe5920000u32.to_le_bytes()).unwrap();
    cpu.write_mem(store, &0xe5820000u32.to_le_bytes()).unwrap();
    let mut access = |pc: u32, addr| {
        let before = entries(&cpu);
        cpu.write_reg(ArmReg::R2, addr).unwrap();
        cpu.uc.emu_start(pc.into(), (pc + 4).into(), 0, 0).unwrap();
        entries(&cpu) - before
    };
    let (base, line, page, switch) = (9, 160, 320, 64);
    assert_eq!(access(load, DATA), base + line + page);
    assert_eq!(access(load, other), base + line + page);
    assert_eq!(access(load, DATA + 32), base + line + switch);
    assert_eq!(access(load, DATA + 64), base + line);
    assert_eq!(access(load, other), base);
    assert_eq!(access(load, DATA + 96), base + line + switch);
    assert_eq!(access(store, other + 32), base);
    assert_eq!(access(load, DATA + 128), base + line + switch);
}

#[test]
fn loads_and_stores_share_line_and_page_recency() {
    // The addresses compete for the same two line tags and two page tags.
    let mut cpu = workloads()[0].engine();
    let b = DATA + 128 * 1024;
    let c = DATA + 256 * 1024;
    for addr in [b, c] {
        cpu.map_region(addr, 4096, Prot::READ | Prot::WRITE)
            .unwrap();
    }
    cpu.write_mem(BASE, &0xe5920000u32.to_le_bytes()).unwrap(); // ldr r0, [r2]
    cpu.write_mem(BASE + 4, &0xe5820000u32.to_le_bytes())
        .unwrap(); // str r0, [r2]
    assert_eq!(
        pacing::memory_cost(&mut cpu.uc, 7, 11, true, None, 0),
        uc_error::OK
    );
    let mut access = |pc: u32, addr| {
        let before = entries(&cpu);
        cpu.write_reg(ArmReg::R2, addr).unwrap();
        cpu.uc.emu_start(pc.into(), (pc + 4).into(), 0, 0).unwrap();
        entries(&cpu) - before
    };
    let load = BASE;
    let store = BASE + 4;
    assert_eq!(access(load, DATA), 18);
    assert_eq!(access(store, DATA + 4), 0);
    assert_eq!(access(store, DATA + 32), 7); // same page, new line
    assert_eq!(access(load, DATA + 32), 0);
    assert_eq!(access(store, b), 18);
    assert_eq!(access(load, DATA), 0); // promote DATA again
    assert_eq!(access(store, c), 18); // evict b
    assert_eq!(access(load, DATA), 0);
    assert_eq!(access(store, b), 18);
    assert_eq!(access(store, c), 18); // evict both tags for DATA
    assert_eq!(access(load, DATA), 18);
    assert_eq!(access(load, DATA + 4), 0);
    assert_eq!(
        pacing::memory_cost(&mut cpu.uc, 3, 5, true, None, 0),
        uc_error::OK
    );
    let before = entries(&cpu);
    cpu.uc
        .emu_start(BASE.into(), (BASE + 4).into(), 0, 0)
        .unwrap();
    assert_eq!(entries(&cpu) - before, 8);
}
