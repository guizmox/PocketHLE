//! Legacy 32-bit MSVC RTTI. A missing conversion is distinct from a
//! malformed locator or an unreadable displacement.
use super::*;

struct Object {
    complete: u32,
    descriptor: u32,
    hierarchy: u32,
}

fn locate(ctx: &mut CallCtx<'_>, vfptr: u32) -> Result<Option<Object>, KernelError> {
    let Some([vtable]) = words(ctx, vfptr)? else {
        return Ok(None);
    };
    let Some(slot) = vtable.checked_sub(4) else {
        return Ok(None);
    };
    let Some([locator]) = words(ctx, slot)? else {
        return Ok(None);
    };
    let Some([0, offset, construction, descriptor, hierarchy]) = words(ctx, locator)? else {
        return Ok(None);
    };
    if words::<2>(ctx, descriptor)?.is_none() {
        return Ok(None);
    }
    let mut address = i64::from(vfptr) - i64::from(offset);
    if construction != 0 {
        let Some(field) = vfptr.checked_sub(construction) else {
            return Ok(None);
        };
        let Some([delta]) = words(ctx, field)? else {
            return Ok(None);
        };
        address -= i64::from(delta as i32);
    }
    let Ok(complete) = u32::try_from(address) else {
        return Ok(None);
    };
    if !crate::guest_memory::access(ctx, complete, 1, Prot::READ)? {
        return Ok(None);
    }
    Ok(Some(Object {
        complete,
        descriptor,
        hierarchy,
    }))
}

const NOT_VISIBLE: u32 = 1;
const AMBIGUOUS: u32 = 2;
const PRIVATE_BASE: u32 = 4;
const PRIVATE_IN_OBJECT: u32 = 8;
const INACCESSIBLE: u32 = NOT_VISIBLE | PRIVATE_BASE | PRIVATE_IN_OBJECT;

/// Two paths through a virtual diamond may designate the same subobject.
#[derive(Default)]
struct Candidates {
    address: Option<u32>,
    ambiguous: bool,
}
impl Candidates {
    fn add(&mut self, address: u32) {
        self.ambiguous |= *self.address.get_or_insert(address) != address;
    }
    fn unique(self) -> Option<u32> {
        self.address.filter(|_| !self.ambiguous)
    }
}

fn convert(
    ctx: &mut CallCtx<'_>,
    object: Object,
    source: u32,
    from: u32,
    to: u32,
) -> Result<Option<u32>, KernelError> {
    let [signature, _, count, bases] = require(ctx, object.hierarchy)?;
    if signature != 0 || !(1..=MAX_BASES).contains(&count) || bases == 0 {
        return Err(invalid());
    }
    let source_name = type_name(ctx, from)?;
    let target_name = type_name(ctx, to)?;
    let mut source_visible = false;
    let mut cross = Candidates::default();
    let mut down = Candidates::default();
    // Base descriptors are in preorder. Each nested count bounds one
    // subtree. Remember the nearest enclosing target for a downcast.
    let mut scope: Vec<(u32, Option<u32>, bool)> = Vec::new();
    for index in 0..count {
        while scope.last().is_some_and(|s| s.0 < index) {
            scope.pop();
        }
        let [base] = require(ctx, bases.checked_add(index * 4).ok_or_else(invalid)?)?;
        let [descriptor, nested, member, table, slot, flags] = require(ctx, base)?;
        let end = index.checked_add(nested).ok_or_else(invalid)?;
        let (limit, mut enclosing, parent_visible) =
            scope.last().copied().unwrap_or((count - 1, None, true));
        if end > limit
            || (index == 0 && (end != limit || descriptor != object.descriptor))
            || (table as i32) < -1
        {
            return Err(invalid());
        }
        let visible = parent_visible && flags & INACCESSIBLE == 0;
        let name = type_name(ctx, descriptor)?;
        if name == source_name || name == target_name {
            let address =
                crate::ce_exceptions::adjusted_ptr(ctx, object.complete, [member, table, slot])?
                    .ok_or_else(invalid)?;
            if !crate::guest_memory::access(ctx, address, 1, Prot::READ)? {
                return Err(invalid());
            }
            if name == target_name && visible {
                enclosing = Some(address);
                cross.add(address);
                cross.ambiguous |= flags & AMBIGUOUS != 0;
            }
            if name == source_name && address == source && visible {
                source_visible = true;
                if let Some(target) = enclosing {
                    down.add(target);
                }
            }
        }
        scope.push((end, enclosing, visible));
    }
    Ok(if !source_visible {
        None
    } else if down.address.is_some() {
        down.unique()
    } else {
        cross.unique()
    })
}

pub(super) fn dynamic_cast(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer == 0 {
        return done(0);
    }
    let delta = ctx.arg_u32(1)? as i32;
    let from = ctx.arg_u32(2)?;
    let target = ctx.arg_u32(3)?;
    let reference = ctx.arg_u32(4)? != 0;
    let Some(object) = locate(ctx, pointer)? else {
        return raise(ctx, b"Access violation - no RTTI data!", Thrown::TypeId);
    };
    let source = u32::try_from(i64::from(pointer) - i64::from(delta)).map_err(|_| invalid())?;
    match convert(ctx, object, source, from, target)? {
        Some(address) => done(address),
        None if reference => raise(ctx, b"Bad dynamic_cast!", Thrown::Cast),
        None => done(0),
    }
}

pub(super) fn type_id(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    if object == 0 {
        return raise(ctx, b"Attempted a typeid of NULL pointer!", Thrown::TypeId);
    }
    match locate(ctx, object)? {
        Some(object) => done(object.descriptor),
        None => raise(ctx, b"Bad read pointer - no RTTI data!", Thrown::TypeId),
    }
}

pub(super) fn cast_to_void(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer == 0 {
        return done(0);
    }
    match locate(ctx, pointer)? {
        Some(object) => done(object.complete),
        None => raise(ctx, b"Access violation - no RTTI data!", Thrown::TypeId),
    }
}
