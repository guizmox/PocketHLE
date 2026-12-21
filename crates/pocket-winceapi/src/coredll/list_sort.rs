//! LVM_SORTITEMS. A heap sort needs only a bounded continuation frame across
//! guest comparisons. No host recursion or borrowed rows across guest calls.
use super::*;
use crate::guest_callbacks::{self, Frame, WINCE};

pub(super) const FRAME: u32 = u32::from_be_bytes(*b"LVST");
const CHILDREN: u32 = 1;
const PARENT: u32 = 2;

pub(super) fn start(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    param: u32,
    compare: u32,
) -> Result<DispatchOutcome, KernelError> {
    let c = ctx.kernel.controls.get(hwnd).unwrap();
    if compare == 0 || c.style & 0x1000 != 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let count = c.list_items.len() as u32;
    if count < 2 {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let f = Frame::enter(ctx, WINCE, owner)?;
    for (i, v) in [hwnd, FRAME, param, compare, count, count / 2, count]
        .into_iter()
        .enumerate()
    {
        f.set(ctx, i as u32, v)?;
    }
    step(ctx, f, 0)
}

pub(super) fn resume(ctx: &mut CallCtx<'_>, f: Frame) -> Result<DispatchOutcome, KernelError> {
    let phase = f.phase(ctx)?;
    step(ctx, f, phase)
}

fn step(ctx: &mut CallCtx<'_>, f: Frame, phase: u32) -> Result<DispatchOutcome, KernelError> {
    let hwnd = f.get(ctx, 0)?;
    let param = f.get(ctx, 2)?;
    let compare = f.get(ctx, 3)?;
    let count = f.get(ctx, 4)?;
    let mut start = f.get(ctx, 5)?;
    let mut end = f.get(ctx, 6)?;
    let mut root = f.get(ctx, 7)?;
    let mut child = f.get(ctx, 8)?;
    let less = (ctx.arg_u32(0)? as i32) < 0;
    let Some(c) = ctx
        .kernel
        .controls
        .get_mut(hwnd)
        .filter(|c| c.class == ControlClass::ListView && c.list_items.len() == count as usize)
    else {
        return f.finish(ctx, 0);
    };
    // A comparator can re-enter USER or overwrite its guest stack.
    if end < 2
        || end > count
        || start > end / 2
        || phase > PARENT
        || (phase != 0
            && (root >= end / 2 || child >= end || (phase == CHILDREN && child + 1 >= end)))
    {
        return f.finish(ctx, 0);
    }
    let mut sift = false;
    if phase == PARENT && less {
        c.swap_list_rows(root as usize, child as usize);
        root = child;
        sift = true;
    }
    let (a, b, next) = if phase == CHILDREN {
        child += u32::from(less);
        (root, child, PARENT)
    } else {
        if !sift || root >= end / 2 {
            if start > 0 {
                start -= 1;
                root = start;
            } else {
                end -= 1;
                c.swap_list_rows(0, end as usize);
                if end == 1 {
                    repaint_controls(ctx);
                    return f.finish(ctx, 1);
                }
                root = 0;
            }
        }
        child = root * 2 + 1;
        if child + 1 < end {
            (child, child + 1, CHILDREN)
        } else {
            (root, child, PARENT)
        }
    };
    let args = [
        c.list_items[a as usize].1,
        c.list_items[b as usize].1,
        param,
    ];
    for (i, v) in [start, end, root, child].into_iter().enumerate() {
        f.set(ctx, 5 + i as u32, v)?;
    }
    f.call_args(ctx, next, compare, &args)
}
