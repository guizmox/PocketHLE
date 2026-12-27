//! ARM32 work accounting and isolated translation-block timings.
use super::*;
use std::time::{Duration, Instant};
use unicorn_engine::uc_error;

fn count_blocks(cpu: &mut UnicornCpu, enabled: bool) -> uc_error {
    pacing::configure(&mut cpu.uc, u64::from(enabled))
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
            pacing::configure(&mut cpu.uc, u32::from_le_bytes([2, 1, 0, 0]).into()),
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
            pacing::configure(&mut cpu.uc, u32::from_le_bytes([3, 2, 7, 13]).into()),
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
        (0xee30_0a20, 27),     // vadd.f32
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
        assert_eq!(pacing::memory_cost(&mut cpu.uc, 7, 11), uc_error::OK);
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
        assert_eq!(pacing::memory_cost(&mut cpu.uc, 0, 0), uc_error::OK);
        assert_eq!(run(&mut cpu, DATA + 64), 97);
    }
}

#[test]
fn stores_do_not_fill_read_lines_and_faults_still_reach_unicorn() {
    let mut cpu = workloads()[0].engine();
    cpu.write_mem(BASE, &0xe5820000u32.to_le_bytes()).unwrap(); // str r0,[r2]
    cpu.write_mem(BASE + 4, &0xe5920000u32.to_le_bytes())
        .unwrap(); // ldr r0,[r2]
    cpu.write_reg(ArmReg::R2, DATA).unwrap();
    assert_eq!(pacing::memory_cost(&mut cpu.uc, 7, 11), uc_error::OK);
    cpu.uc
        .emu_start(BASE.into(), (BASE + 4).into(), 0, 0)
        .unwrap();
    assert_eq!(entries(&cpu), 11);
    cpu.uc
        .emu_start((BASE + 4).into(), (BASE + 8).into(), 0, 0)
        .unwrap();
    assert_eq!(entries(&cpu), 18);
    cpu.write_reg(ArmReg::R2, 0).unwrap();
    assert!(matches!(
        cpu.run_until_hook(BASE + 4, 0),
        Err(CpuError::GuestAccess {
            address: 0,
            access: crate::GuestAccess::Read,
            ..
        })
    ));
}

#[test]
fn only_calibrated_profiles_charge_memory() {
    let case = &workloads()[3];
    for profile in [
        ArmProfile::PocketHleCpu,
        ArmProfile::Gizmondo,
        ArmProfile::S3c2440,
    ] {
        let mut cpu = case.prepare(UnicornCpu::with_profile(profile).unwrap());
        case.run(&mut cpu, 5);
        let cold = entries(&cpu);
        case.run(&mut cpu, 5);
        let warm = entries(&cpu) - cold;
        assert_eq!(
            cold - warm,
            if profile == ArmProfile::Gizmondo {
                480
            } else {
                0
            }
        );
        if profile == ArmProfile::PocketHleCpu {
            assert_eq!(cold, 0);
        }
    }
}
