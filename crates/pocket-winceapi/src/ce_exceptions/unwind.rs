//! Stack frame lookup and integer context recovery for legacy CE ARM images.
use super::{read, CallCtx, KernelError};

const SP: usize = 13;
const LR: usize = 14;
const PC: usize = 15;
const PSR: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct Function {
    pub start: u32,
    pub end: u32,
    pub prologue: u32,
    pub handler: u32,
    pub data: u32,
    pub thumb: bool,
}

fn word(ctx: &mut CallCtx<'_>, address: u32) -> Result<Option<u32>, KernelError> {
    Ok(read(ctx.cpu, address, 4)?.map(|b| u32::from_le_bytes(b.try_into().unwrap())))
}

#[derive(Clone, Copy)]
struct Stack {
    base: u32,
    end: u32,
}

impl Stack {
    fn current(ctx: &CallCtx<'_>) -> Option<Self> {
        let kernel = &ctx.kernel;
        let fiber = kernel
            .fibers
            .active
            .get(&kernel.current_thread)
            .and_then(|pointer| kernel.fibers.objects.get(pointer))
            .and_then(|fiber| fiber.stack)
            .map(pocket_kernel::fibers::Stack::bounds);
        let (base, size) = match fiber {
            Some(range) => range,
            None if kernel.current_thread == 0 => kernel.main_thread.stack_region?,
            None => {
                let thread = kernel.threads.get(kernel.current_thread - 1)?;
                (
                    thread.stack_top.checked_sub(thread.stack_size)?,
                    thread.stack_size,
                )
            }
        };
        let end = base.checked_add(size)?;
        Some(Self { base, end })
    }

    fn contains(self, address: u32, length: u32) -> bool {
        address >= self.base && address <= self.end && length <= self.end - address
    }

    fn word(self, ctx: &mut CallCtx<'_>, address: u32) -> Result<Option<u32>, KernelError> {
        if address & 3 != 0 || !self.contains(address, 4) {
            return Ok(None);
        }
        word(ctx, address)
    }
}

/// CE packs the instruction count and mode into .pdata. Its exception
/// handler and handler data use relocated virtual addresses immediately
/// before the function. The bytes are owned by the normal image mappings.
pub(super) fn function(
    ctx: &mut CallCtx<'_>,
    address: u32,
) -> Result<Option<Function>, KernelError> {
    let owner = ctx
        .kernel
        .loaded_modules()
        .iter()
        .find(|m| {
            m.resident_regions
                .iter()
                .any(|&(base, size)| address.wrapping_sub(base) < size)
        })
        .map_or(ctx.kernel.image_base, |m| m.base);
    let Some(&(table, bytes)) = ctx.kernel.image_metadata.ce_function_tables.get(&owner) else {
        return Ok(None);
    };
    let mut lower = 0;
    let mut upper = bytes / 8;
    while lower < upper {
        let middle = lower + (upper - lower) / 2;
        let record = table + middle * 8;
        let Some(start) = word(ctx, record)?.map(|x| x & !1) else {
            return Ok(None);
        };
        if start > address {
            upper = middle;
            continue;
        }
        let Some(packed) = word(ctx, record + 4)? else {
            return Ok(None);
        };
        let thumb = packed & (1 << 30) == 0;
        let width = if thumb { 2 } else { 4 };
        let length = ((packed >> 8) & 0x003f_ffff) * width;
        let prologue_bytes = (packed & 0xff) * width;
        let Some(end) = start.checked_add(length) else {
            return Ok(None);
        };
        if address >= end {
            lower = middle + 1;
            continue;
        }
        if start < 8 || prologue_bytes > length {
            return Ok(None);
        }
        let (handler, data) = if packed & (1 << 31) != 0 {
            (
                word(ctx, start - 8)?.unwrap_or(0),
                word(ctx, start - 4)?.unwrap_or(0),
            )
        } else {
            (0, 0)
        };
        return Ok(Some(Function {
            start,
            end,
            prologue: start + prologue_bytes,
            handler,
            data,
            thumb,
        }));
    }
    Ok(None)
}

enum Operation {
    Allocate(u32),
    Save(u16),
    SaveAt(usize, u32),
    SetFrame(usize, u32),
    None,
}

fn arm(word: u32) -> Option<Operation> {
    if word >> 28 != 0xe {
        return None;
    }
    let plain = word & 0x0fff_ffff;
    let rd = ((plain >> 12) & 15) as usize;
    let imm = (plain & 255).rotate_right(((plain >> 8) & 15) * 2);
    Some(match plain {
        x if x & 0x0fff_0000 == 0x092d_0000 && x & 0xa000 == 0 => Operation::Save(x as u16),
        x if x & 0x0fff_f000 == 0x024d_d000 => Operation::Allocate(imm),
        x if x & 0x0fff_0fff == 0x052d_0004 && rd != SP && rd != PC => Operation::Save(1 << rd),
        x if x & 0x0fff_0000 == 0x058d_0000 && rd != SP && rd != PC => {
            Operation::SaveAt(rd, x & 0xfff)
        }
        x if x & 0x0fff_0fff == 0x01a0_000d && (4..=11).contains(&rd) => Operation::SetFrame(rd, 0),
        x if x & 0x0fff_0000 == 0x028d_0000 && (4..=11).contains(&rd) => {
            Operation::SetFrame(rd, imm)
        }
        // MOV of an argument into a previously saved register, and NOP.
        x if x & 0x0fff_0ffc == 0x01a0_0000 && rd < SP => Operation::None,
        0x01a0_c00d => Operation::None, // mov ip, sp in the ARM frame chain prologue
        _ => return None,
    })
}

fn thumb(word: u16) -> Option<Operation> {
    Some(match word {
        w if w & 0xfe00 == 0xb400 => Operation::Save((w & 0xff) | ((w & 0x100) << 6)),
        w if w & 0xff80 == 0xb080 => Operation::Allocate(u32::from(w & 0x7f) * 4),
        w if w & 0xf800 == 0x9000 => {
            Operation::SaveAt(usize::from((w >> 8) & 7), u32::from(w & 0xff) * 4)
        }
        w if w & 0xfc00 == 0xac00 => {
            Operation::SetFrame(usize::from((w >> 8) & 7), u32::from(w & 0xff) * 4)
        }
        0x46c0 | 0xbf00 => Operation::None,
        _ => return None,
    })
}

pub(super) struct Unwound {
    pub registers: [u32; 17],
    pub in_body: bool,
}

enum ReturnOperation {
    AssignSp(usize, i32),
    LoadMultiple {
        register: usize,
        mask: u16,
        decrement_before: bool,
        writeback: bool,
    },
    LoadStack(usize),
    BranchLr,
}

fn arm_return(word: u32) -> Option<ReturnOperation> {
    if word >> 28 != 0xe {
        return None;
    }
    let plain = word & 0x0fff_ffff;
    let base = ((plain >> 16) & 15) as usize;
    let rd = ((plain >> 12) & 15) as usize;
    let immediate = || i32::try_from((plain & 255).rotate_right(((plain >> 8) & 15) * 2)).ok();
    Some(match plain {
        0x012f_ff1e | 0x01a0_f00e => ReturnOperation::BranchLr,
        x if x & 0x0fff_0fff == 0x049d_0004 && matches!(rd, LR | PC) => {
            ReturnOperation::LoadStack(rd)
        }
        x if x & 0x0fff_fff0 == 0x01a0_d000 && matches!(x & 15, 7 | 11 | 12 | 13) => {
            ReturnOperation::AssignSp((x & 15) as usize, 0)
        }
        x if x & 0x0fe0_f000 == 0x0280_d000 && matches!(base, 7 | 11 | 13) => {
            ReturnOperation::AssignSp(base, immediate()?)
        }
        x if x & 0x0fe0_f000 == 0x0240_d000 && matches!(base, 7 | 11 | 13) => {
            ReturnOperation::AssignSp(base, -immediate()?)
        }
        x if x & 0x0fd0_0000 == 0x0890_0000 && base == SP && x & 0xc000 != 0 => {
            ReturnOperation::LoadMultiple {
                register: base,
                mask: x as u16,
                decrement_before: false,
                writeback: x & 0x0020_0000 != 0,
            }
        }
        x if x & 0x0ff0_0000 == 0x0910_0000 && base == 11 && x & 0x6000 == 0x6000 => {
            ReturnOperation::LoadMultiple {
                register: base,
                mask: x as u16,
                decrement_before: true,
                writeback: false,
            }
        }
        _ => return None,
    })
}

fn thumb_return(word: u16) -> Option<ReturnOperation> {
    Some(match word {
        0x4770 => ReturnOperation::BranchLr,
        0x46bd => ReturnOperation::AssignSp(7, 0), // mov sp, r7
        w if w & 0xff80 == 0xb000 => ReturnOperation::AssignSp(SP, i32::from(w & 0x7f) * 4),
        w if w & 0xfe00 == 0xbc00 => ReturnOperation::LoadMultiple {
            register: SP,
            mask: (w & 0xff) | ((w & 0x100) << 7),
            decrement_before: false,
            writeback: true,
        },
        _ => return None,
    })
}

fn epilogue(
    ctx: &mut CallCtx<'_>,
    mut registers: [u32; 17],
    location: u32,
    function: Function,
    stack: Stack,
) -> Result<Option<([u32; 17], u32)>, KernelError> {
    if location < function.prologue {
        return Ok(None);
    }
    let width = if function.thumb { 2 } else { 4 };
    let end = function.end.min(location.saturating_add(width * 16));
    for address in (location..end).step_by(width as usize) {
        let Some(bytes) = read(ctx.cpu, address, width)? else {
            return Ok(None);
        };
        let operation = if function.thumb {
            thumb_return(u16::from_le_bytes(bytes.try_into().unwrap()))
        } else {
            arm_return(u32::from_le_bytes(bytes.try_into().unwrap()))
        };
        let Some(operation) = operation else {
            return Ok(None);
        };
        match operation {
            ReturnOperation::AssignSp(register, delta) => {
                let Some(sp) = registers[register].checked_add_signed(delta) else {
                    return Ok(None);
                };
                registers[SP] = sp;
            }
            ReturnOperation::LoadStack(register) => {
                let Some(value) = stack.word(ctx, registers[SP])? else {
                    return Ok(None);
                };
                let Some(sp) = registers[SP].checked_add(4) else {
                    return Ok(None);
                };
                registers[SP] = sp;
                if register == PC {
                    return Ok(Some((registers, value)));
                }
                registers[register] = value;
            }
            ReturnOperation::LoadMultiple {
                register,
                mask,
                decrement_before,
                writeback,
            } => {
                let bytes = mask.count_ones() * 4;
                let start = if decrement_before {
                    registers[register].checked_sub(bytes)
                } else {
                    Some(registers[register])
                };
                let Some(start) = start else { return Ok(None) };
                let mut address = start;
                for (register, value) in registers.iter_mut().enumerate().take(16) {
                    if mask & (1 << register) == 0 {
                        continue;
                    }
                    let Some(saved) = stack.word(ctx, address)? else {
                        return Ok(None);
                    };
                    let Some(next) = address.checked_add(4) else {
                        return Ok(None);
                    };
                    *value = saved;
                    address = next;
                }
                if writeback {
                    registers[register] = address;
                }
                if mask & (1 << PC) != 0 {
                    return Ok(Some((registers, registers[PC])));
                }
            }
            ReturnOperation::BranchLr => return Ok(Some((registers, registers[LR]))),
        }
    }
    Ok(None)
}

fn finish(
    mut registers: [u32; 17],
    return_address: u32,
    initial: [u32; 17],
    in_body: bool,
) -> Option<Unwound> {
    let next_pc = return_address & !1;
    let thumb = return_address & 1;
    if registers[SP] < initial[SP]
        || registers[SP] & 3 != 0
        || next_pc < 0x1000
        || (registers[SP] == initial[SP] && next_pc == initial[PC])
    {
        return None;
    }
    registers[PC] = next_pc;
    registers[PSR] = (registers[PSR] & !0x20) | (thumb << 5);
    Some(Unwound { registers, in_body })
}

pub(super) fn caller(
    ctx: &mut CallCtx<'_>,
    mut registers: [u32; 17],
    location: u32,
    function: Option<Function>,
) -> Result<Option<Unwound>, KernelError> {
    let Some(stack) = Stack::current(ctx) else {
        return Ok(None);
    };
    if !stack.contains(registers[SP], 0) {
        return Ok(None);
    }
    let initial = registers;
    if let Some(function) = function {
        if let Some((registers, target)) = epilogue(ctx, registers, location, function, stack)? {
            return Ok(finish(registers, target, initial, false)
                .filter(|frame| stack.contains(frame.registers[SP], 0)));
        }
        let width = if function.thumb { 2 } else { 4 };
        let executed = location.min(function.prologue);
        if executed < function.start || (executed - function.start) % width != 0 {
            return Ok(None);
        }
        for address in (function.start..executed).step_by(width as usize).rev() {
            let Some(bytes) = read(ctx.cpu, address, width)? else {
                return Ok(None);
            };
            let operation = if function.thumb {
                thumb(u16::from_le_bytes(bytes.try_into().unwrap()))
            } else {
                arm(u32::from_le_bytes(bytes.try_into().unwrap()))
            };
            let Some(operation) = operation else {
                return Ok(None);
            };
            match operation {
                Operation::Allocate(bytes) => {
                    let Some(sp) = registers[SP].checked_add(bytes) else {
                        return Ok(None);
                    };
                    registers[SP] = sp;
                }
                Operation::Save(mask) => {
                    for reg in 0..15 {
                        if mask & (1 << reg) == 0 {
                            continue;
                        }
                        let Some(value) = stack.word(ctx, registers[SP])? else {
                            return Ok(None);
                        };
                        let Some(sp) = registers[SP].checked_add(4) else {
                            return Ok(None);
                        };
                        registers[reg] = value;
                        registers[SP] = sp;
                    }
                }
                Operation::SaveAt(reg, offset) => {
                    let Some(address) = registers[SP].checked_add(offset) else {
                        return Ok(None);
                    };
                    let Some(value) = stack.word(ctx, address)? else {
                        return Ok(None);
                    };
                    registers[reg] = value;
                }
                // Restore SP from the established frame for functions which
                // have adjusted SP again since the prologue (for example alloca).
                Operation::SetFrame(reg, offset) => {
                    let Some(sp) = registers[reg].checked_sub(offset) else {
                        return Ok(None);
                    };
                    registers[SP] = sp;
                }
                Operation::None => {}
            }
        }
    }
    let in_body = function.is_some_and(|f| location >= f.prologue);
    Ok(finish(registers, registers[LR], initial, in_body)
        .filter(|frame| stack.contains(frame.registers[SP], 0)))
}
