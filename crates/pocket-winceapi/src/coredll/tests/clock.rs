#[test]
fn system_time_to_file_time_rejects_an_invalid_date_without_writing() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    let convert = |cpu: &mut _, kernel: &mut _, dispatcher: &mut _| {
        call(
            cpu,
            kernel,
            dispatcher,
            "coredll.dll",
            "SystemTimeToFileTime",
            &[0x1000, 0x1100],
        )
    };
    let write_date = |cpu: &mut dyn pocket_cpu::Cpu, year: u16| {
        let date: Vec<_> = [year, 2, 0, 29, 0, 0, 0, 0]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1000, &date).unwrap();
    };
    cpu.write_mem(0x1100, &[0xff; 8]).unwrap();
    for year in [0, 2025] {
        write_date(&mut cpu, year);
        assert_eq!(
            convert(&mut cpu, &mut kernel, &mut dispatcher),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x1100, 8).unwrap(), [0xff; 8]);
    }
    write_date(&mut cpu, 2024);
    assert_eq!(
        convert(&mut cpu, &mut kernel, &mut dispatcher),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_ne!(cpu.read_mem(0x1100, 8).unwrap(), [0xff; 8]);
}

/// Zuma's sound engine stops a stream by setting a request byte and
/// then spinning on `Sleep(0)` until its `waveOutProc` sets an
/// acknowledgement byte (`ZumaPPC.exe` 1.50, `0x000e80e8` spinning,
/// `0x000e896c` acknowledging). Nothing but a buffer-done callback
/// ends that loop, so `Sleep` has to be able to deliver one — when
/// only the message pump could, the game wedged at 100% CPU on
/// shutdown and on any mid-game stream stop.
///
/// The callback itself calls `Sleep(0)` before acknowledging, which
/// is why the nested leg below matters: treating that as "the
/// callback returned" would move SP out from under it.
#[test]
fn performance_counter_uses_monotonic_microseconds_and_matching_frequency() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    cpu.write_reg(ArmReg::R0, 0x1000).unwrap();
    let before = monotonic_micros();
    {
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            query_performance_counter(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
    }
    let ticks = u64::from_le_bytes(cpu.read_mem(0x1000, 8).unwrap().try_into().unwrap());
    assert!(ticks >= before && ticks <= monotonic_micros());
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        query_performance_frequency(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        u64::from_le_bytes(ctx.cpu.read_mem(0x1000, 8).unwrap().try_into().unwrap()),
        1_000_000
    );
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
    assert_eq!(
        query_performance_counter(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
}
