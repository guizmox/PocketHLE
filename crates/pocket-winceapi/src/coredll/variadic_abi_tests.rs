use super::*;
use pocket_cpu::regs::ArmReg;
use pocket_cpu::{stub::StubCpu, Arch, Cpu, CpuError, StopReason};

// Keep the same deterministic memory/register fixture for both ABIs.
// Only the architecture (and thus the stack home area) changes.
pub(super) struct AbiCpu(pub(super) StubCpu, pub(super) Arch);
impl Cpu for AbiCpu {
    fn arch(&self) -> Arch {
        self.1
    }
    fn map_region(&mut self, va: u32, size: u32, prot: Prot) -> Result<(), CpuError> {
        self.0.map_region(va, size, prot)
    }
    fn check_guest_access(&self, va: u32, len: u32, required: Prot) -> Result<(), CpuError> {
        self.0.check_guest_access(va, len, required)
    }
    fn write_mem(&mut self, va: u32, bytes: &[u8]) -> Result<(), CpuError> {
        self.0.write_mem(va, bytes)
    }
    fn read_mem(&mut self, va: u32, size: u32) -> Result<Vec<u8>, CpuError> {
        self.0.read_mem(va, size)
    }
    fn read_reg(&mut self, reg: ArmReg) -> Result<u32, CpuError> {
        self.0.read_reg(reg)
    }
    fn write_reg(&mut self, reg: ArmReg, value: u32) -> Result<(), CpuError> {
        self.0.write_reg(reg, value)
    }
    fn add_code_hook(&mut self, va: u32) -> Result<(), CpuError> {
        self.0.add_code_hook(va)
    }
    fn add_instruction_hook(&mut self, va: u32) -> Result<(), CpuError> {
        self.0.add_instruction_hook(va)
    }
    fn add_code_hook_range(&mut self, lo: u32, hi: u32) -> Result<(), CpuError> {
        self.0.add_code_hook_range(lo, hi)
    }
    fn run_until_hook(&mut self, va: u32, limit: u64) -> Result<StopReason, CpuError> {
        self.0.run_until_hook(va, limit)
    }
    fn request_stop(&mut self) {
        self.0.request_stop();
    }
}
#[test]
fn printf_reads_stack_arguments_after_the_architecture_home_area() {
    for arch in [Arch::Arm, Arch::Mips] {
        let mut cpu = AbiCpu(StubCpu::new(), arch);
        cpu.map_region(0x1000, 0x3000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::Sp, 0x3000).unwrap();
        // Poison MIPS's a0-a3 home area: it contains no extra arguments.
        cpu.write_mem(0x3000, &[0xa5; 32]).unwrap();
        let stack = 0x3000 + cpu.stack_arg_offset();
        cpu.write_mem(stack, &7u32.to_le_bytes()).unwrap();
        cpu.write_mem(stack + 4, &9u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x1200, b"images/\0").unwrap();
        cpu.write_mem(0x1300, b"loading_\0").unwrap();
        cpu.write_reg(ArmReg::R2, 0x1200).unwrap();
        cpu.write_reg(ArmReg::R3, 0x1300).unwrap();
        let mut kernel = crate::gx::tests::fresh_kernel();
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: pocket_pe::ImportBinding::Name("sprintf".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            render_printf(&mut ctx, "%s%s%04u-%u", false, 2).unwrap(),
            "images/loading_0007-9"
        );
        assert_eq!(read_vararg_u32(&mut ctx, 4).unwrap(), 7);
        assert_eq!(read_vararg_u32(&mut ctx, 5).unwrap(), 9);
    }
}
