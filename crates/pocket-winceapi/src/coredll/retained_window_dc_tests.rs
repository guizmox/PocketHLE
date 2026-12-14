use super::tests::{dummy_thunk, fresh_kernel, scanf_cpu};
use super::*;

fn visible_window() -> pocket_kernel::KernelState {
    let mut kernel = fresh_kernel();
    kernel.framebuffer = pocket_kernel::framebuffer::deferred::DeferredFramebuffer::new(
        pocket_kernel::Framebuffer::new(240, 320),
    )
    .unwrap();
    kernel.window_rects.insert(FAKE_HWND, (0, 0, 240, 320));
    kernel.window_visibility.insert(FAKE_HWND, true);
    kernel
}

#[test]
fn bitblt_to_retained_window_dc_is_visible_without_release_or_endpaint() {
    let mut cpu = scanf_cpu();
    let mut kernel = visible_window();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let destination = window_dc(&mut ctx, FAKE_HWND);
    let source = ctx.kernel.gdi.create_memory_dc();
    let bitmap = ctx.kernel.gdi.create_compatible_bitmap(240, 320);
    ctx.kernel.gdi.dc_mut(source).unwrap().selected_bitmap = Some(bitmap);
    pocket_kernel::gdi::Surface::Bitmap(ctx.kernel.gdi.bitmap_mut(bitmap).unwrap())
        .fill_rect(0, 0, 240, 320, 0x07e0);
    let offset = (100 * 240 + 50) * 2;
    assert_ne!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[offset..offset + 2],
        &0x07e0u16.to_le_bytes()
    );
    for (reg, value) in [
        (ArmReg::R0, destination),
        (ArmReg::R1, 0),
        (ArmReg::R2, 0),
        (ArmReg::R3, 240),
    ] {
        ctx.cpu.write_reg(reg, value).unwrap();
    }
    let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
    for (index, value) in [320u32, source, 0, 0, 0x00cc0020].into_iter().enumerate() {
        ctx.cpu
            .write_mem(sp + index as u32 * 4, &value.to_le_bytes())
            .unwrap();
    }
    assert_eq!(bit_blt(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[offset..offset + 2],
        &0x07e0u16.to_le_bytes()
    );
    assert_eq!(window_dc(&mut ctx, FAKE_HWND), destination);
    // A later direct frame must survive an ordinary offscreen blit and
    // an empty EndPaint; do not replay the now-unchanged window backing.
    ctx.kernel.framebuffer.fill(0x001f);
    let direct_frame = ctx.kernel.framebuffer.frame_counter;
    ctx.cpu.write_reg(ArmReg::R0, source).unwrap();
    bit_blt(&mut ctx).unwrap();
    ctx.kernel.present_window_surfaces();
    assert_eq!(ctx.kernel.framebuffer.frame_counter, direct_frame);
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[offset..offset + 2],
        &0x001fu16.to_le_bytes()
    );
    // Painting a hidden window changes its backing, not the visible frame.
    ctx.kernel.window_visibility.insert(FAKE_HWND, false);
    ctx.cpu.write_reg(ArmReg::R0, destination).unwrap();
    bit_blt(&mut ctx).unwrap();
    assert_eq!(ctx.kernel.framebuffer.frame_counter, direct_frame);
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[offset..offset + 2],
        &0x001fu16.to_le_bytes()
    );
}

#[test]
fn dib_updates_are_visible_on_a_retained_window_dc() {
    let mut cpu = scanf_cpu();
    let mut kernel = visible_window();
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let window = window_dc(&mut ctx, FAKE_HWND);
    // Top-down 2x2 RGB565 bitmap with explicit channel masks.
    let header = [
        40u32,
        2,
        (-2i32) as u32,
        0x0010_0001,
        3,
        8,
        0,
        0,
        0,
        0,
        0xf800,
        0x07e0,
        0x001f,
    ];
    let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
    let stack = [2u32, 0, 0, 0, 2, 0x1100, 0x1000, 0];
    for (base, words) in [(0x1000, &header[..]), (sp, &stack[..])] {
        for (index, word) in words.iter().enumerate() {
            ctx.cpu
                .write_mem(base + index as u32 * 4, &word.to_le_bytes())
                .unwrap();
        }
    }
    ctx.cpu.write_mem(0x1100, &[0xe0, 7].repeat(4)).unwrap();
    for (reg, value) in [
        (ArmReg::R0, window),
        (ArmReg::R1, 50),
        (ArmReg::R2, 100),
        (ArmReg::R3, 2),
    ] {
        ctx.cpu.write_reg(reg, value).unwrap();
    }
    assert_eq!(
        set_di_bits_to_device(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(2)
    );
    let offset = (100 * 240 + 50) * 2;
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[offset..offset + 2],
        &0x07e0u16.to_le_bytes()
    );
}
