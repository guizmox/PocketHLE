//! Guest-resident legacy MSVC metadata. All links are absolute guest
//! addresses. A class has one public, nonvirtual base at most, at offset 0.
use super::*;

// A distinct root keeps old checkpoints' smaller data block and all pointers
// into it intact. New objects in those sessions acquire this block lazily.
const ROOT: &str = "__PocketHLE_WinCE_CppRuntimeDataV2";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Exception,
    BadCast,
    BadTypeId,
    TypeInfo,
}
use Class::*;

const CLASSES: [(Class, &str); 4] = [
    (Exception, ".?AVexception@std@@"),
    (BadCast, ".?AVbad_cast@std@@"),
    (BadTypeId, ".?AVbad_typeid@std@@"),
    (TypeInfo, ".?AVtype_info@@"),
];
#[derive(Clone, Copy)]
pub(super) enum Thrown {
    Cast,
    TypeId,
}
impl Thrown {
    pub(super) fn class(self) -> Class {
        match self {
            Self::Cast => BadCast,
            Self::TypeId => BadTypeId,
        }
    }
}
const THROWS: [Thrown; 2] = [Thrown::Cast, Thrown::TypeId];

// Class block, in bytes. Reserve two base pointers and two virtual slots
// even for classes that use only one. Counts exclude the padding.
const BASE: u32 = 8 + 24; // TypeDescriptor header and decorated name
const BASES: u32 = BASE + 6 * 4;
const HIERARCHY: u32 = BASES + 2 * 4;
const LOCATOR: u32 = HIERARCHY + 4 * 4;
const VTABLE: u32 = LOCATOR + 5 * 4 + 4; // locator pointer at vfptr[-1]
const STRIDE: u32 = VTABLE + 2 * 4;
const CATCHABLES: u32 = CLASSES.len() as u32 * STRIDE;
const THROW_INFO: u32 = CATCHABLES + 3 * 28;
const THROW_STRIDE: u32 = 16 + 12; // ThrowInfo and CatchableTypeArray
const SIZE: u32 = THROW_INFO + THROWS.len() as u32 * THROW_STRIDE;

#[derive(Clone, Copy)]
pub(super) struct Data(u32);

impl Data {
    fn descriptor(self, class: Class) -> u32 {
        self.0 + class as u32 * STRIDE
    }
    pub(super) fn vtable(self, class: Class) -> u32 {
        self.descriptor(class) + VTABLE
    }
    fn catchable(self, class: Class) -> u32 {
        self.0 + CATCHABLES + class as u32 * 28
    }
    pub(super) fn throw_info(self, thrown: Thrown) -> u32 {
        self.0 + THROW_INFO + thrown as u32 * THROW_STRIDE
    }
}

fn checked(pointer: u32) -> Result<Data, KernelError> {
    if pointer == 0 || pointer.checked_add(SIZE).is_none() {
        return Err(invalid());
    }
    Ok(Data(pointer))
}

pub(super) fn data(ctx: &mut CallCtx<'_>) -> Result<Data, KernelError> {
    let module = crate::guest_callbacks::owner(ctx, DELETE_EXCEPTION)?;
    let names = &ctx.kernel.dynamic_exports[&module];
    if let Some(&pointer) = names.get(ROOT) {
        return checked(pointer);
    }
    let export = |name: &str| {
        names
            .get(name)
            .copied()
            .filter(|&p| p != 0)
            .ok_or_else(|| KernelError::Loader(format!("COREDLL export {name} is missing")))
    };
    let (delete, what, delete_type, destroy, copy) = (
        export(DELETE_EXCEPTION)?,
        export(WHAT)?,
        export(DELETE_TYPE_INFO)?,
        export(DESTROY_THROWN)?,
        export(EXCEPTION_COPY)?,
    );
    let p = allocate(ctx, SIZE)?;
    let data = Data(p);
    let mut bytes = vec![0; SIZE as usize];
    let write = |bytes: &mut [u8], address: u32, words: &[u32]| {
        let start = (address - p) as usize;
        for (slot, word) in bytes[start..start + words.len() * 4]
            .chunks_exact_mut(4)
            .zip(words)
        {
            slot.copy_from_slice(&word.to_le_bytes());
        }
    };
    for (class, name) in CLASSES {
        let ty = data.descriptor(class);
        write(&mut bytes, ty, &[data.vtable(TypeInfo), 0]);
        let start = (ty - p + 8) as usize;
        bytes[start..start + name.len()].copy_from_slice(name.as_bytes());
        let nested = u32::from(matches!(class, BadCast | BadTypeId));
        write(&mut bytes, ty + BASE, &[ty, nested, 0, u32::MAX, 0, 0]);
        write(&mut bytes, ty + BASES, &[ty + BASE]);
        if nested != 0 {
            write(
                &mut bytes,
                ty + BASES + 4,
                &[data.descriptor(Exception) + BASE],
            );
        }
        write(&mut bytes, ty + HIERARCHY, &[0, 0, nested + 1, ty + BASES]);
        write(&mut bytes, ty + LOCATOR, &[0, 0, 0, ty, ty + HIERARCHY]);
        write(&mut bytes, ty + VTABLE - 4, &[ty + LOCATOR]);
        if class == TypeInfo {
            write(&mut bytes, ty + VTABLE, &[delete_type]);
        } else {
            write(&mut bytes, ty + VTABLE, &[delete, what]);
            write(
                &mut bytes,
                data.catchable(class),
                &[0, ty, 0, u32::MAX, 0, 12, copy],
            );
        }
    }
    for thrown in THROWS {
        let class = thrown.class();
        let info = data.throw_info(thrown);
        write(&mut bytes, info, &[0, destroy, 0, info + 16]);
        write(
            &mut bytes,
            info + 16,
            &[2, data.catchable(class), data.catchable(Exception)],
        );
    }
    if let Err(error) = ctx.cpu.write_mem(p, &bytes) {
        ctx.kernel.heap.free(p);
        return Err(error.into());
    }
    ctx.kernel
        .dynamic_exports
        .get_mut(&module)
        .ok_or_else(invalid)?
        .insert(ROOT.into(), p);
    Ok(data)
}

/// The callback constructs the std::exception subobject. Complete a derived
/// catch by value only for our own matching ThrowInfo and CatchableType.
/// A base catch intentionally keeps the base vtable (object slicing).
pub(crate) fn finish_catch_copy(
    ctx: &mut CallCtx<'_>,
    throw: u32,
    conversion: u32,
    destination: u32,
) -> Result<(), KernelError> {
    let Some(&pointer) = ctx
        .kernel
        .dynamic_exports
        .values()
        .find_map(|names| names.get(ROOT))
    else {
        return Ok(());
    };
    let data = checked(pointer)?;
    for thrown in THROWS {
        let class = thrown.class();
        if throw == data.throw_info(thrown) && conversion == data.catchable(class) {
            return put(ctx, destination, data.vtable(class));
        }
    }
    Ok(())
}
