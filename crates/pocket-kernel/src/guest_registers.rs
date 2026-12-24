//! Register order shared by DLL continuations and the cooperative scheduler.
use pocket_cpu::{regs::ArmReg, Cpu, CpuError};

const REGS: [ArmReg; 17] = [
    ArmReg::R0,
    ArmReg::R1,
    ArmReg::R2,
    ArmReg::R3,
    ArmReg::R4,
    ArmReg::R5,
    ArmReg::R6,
    ArmReg::R7,
    ArmReg::R8,
    ArmReg::R9,
    ArmReg::R10,
    ArmReg::R11,
    ArmReg::R12,
    ArmReg::Sp,
    ArmReg::Lr,
    ArmReg::Pc,
    ArmReg::Cpsr,
];

pub(super) fn capture(cpu: &mut dyn Cpu) -> Result<[u32; 17], CpuError> {
    let mut values = [0; 17];
    for (value, reg) in values.iter_mut().zip(REGS) {
        *value = cpu.read_reg(reg)?;
    }
    Ok(values)
}

pub(super) fn restore(cpu: &mut dyn Cpu, values: &[u32; 17]) -> Result<(), CpuError> {
    // Select the register bank first. Restore CPSR again after PC, which can
    // change the instruction set on an interworking branch.
    cpu.write_reg(ArmReg::Cpsr, values[16])?;
    for (reg, value) in REGS.into_iter().zip(values) {
        cpu.write_reg(reg, *value)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::stub::StubCpu;

    #[test]
    fn register_slots_match_the_saved_guest_context() {
        for (index, reg) in REGS.into_iter().enumerate() {
            assert_eq!(reg as usize, index);
        }
    }

    #[test]
    fn switching_contexts_restores_every_register() {
        let mut cpu = StubCpu::new();
        let values = std::array::from_fn(|i| 0x1234_0000 + i as u32);
        restore(&mut cpu, &values).unwrap();
        let saved = capture(&mut cpu).unwrap();
        restore(&mut cpu, &[0; 17]).unwrap();
        assert_eq!(capture(&mut cpu).unwrap(), [0; 17]);
        restore(&mut cpu, &saved).unwrap();
        assert_eq!(capture(&mut cpu).unwrap(), values);
    }
}
