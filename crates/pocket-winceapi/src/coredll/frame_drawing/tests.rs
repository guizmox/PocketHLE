use super::*;
use crate::bluetooth::tests::{call, setup};
use pocket_cpu::Cpu;
use pocket_kernel::gdi::{Bitmap, GDI_SCREEN_DC};
fn rect(cpu: &mut dyn Cpu, r: [i32; 4]) {
    cpu.write_mem(
        0x1100,
        &r.into_iter().flat_map(i32::to_le_bytes).collect::<Vec<_>>(),
    )
    .unwrap();
}
#[test]
fn rectangle_animation_validates_handles_and_memory_and_retires_its_wait() {
    let (mut cpu, mut k, mut d) = setup();
    let hwnd = 0x1234;
    k.window_rects.insert(hwnd, (0, 0, 150, 100));
    rect(&mut cpu, [10, 10, 20, 20]);
    let args = [hwnd, 0x1100, 1];
    let mut animate = |cpu: &mut pocket_cpu::stub::StubCpu, k: &mut KernelState, args: &[u32]| {
        call(cpu, k, &mut d, "coredll.dll", "RectangleAnimation", args)
    };
    assert_eq!(
        animate(&mut cpu, &mut k, &[0, 0x1100, 1]),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(
        animate(&mut cpu, &mut k, &[hwnd, u32::MAX, 1]),
        DispatchOutcome::ReturnedR0(0)
    );
    assert!(matches!(
        animate(&mut cpu, &mut k, &args),
        DispatchOutcome::JumpTo(_)
    ));
    assert_eq!(k.wait_deadlines.len(), 1);
    k.wait_deadlines
        .values_mut()
        .for_each(|deadline| *deadline = 0);
    assert_eq!(
        animate(&mut cpu, &mut k, &args),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(k.wait_deadlines.is_empty());
    k.registry.set_volatile_value(
        r"HKLM\System\GWE",
        "Animate",
        pocket_kernel::registry::RegistryValue::Dword(0),
    );
    assert_eq!(
        animate(&mut cpu, &mut k, &args),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(k.window_outline_borders().is_none());
}

#[test]
fn frame_draws_real_pixels_focus_is_reversible_and_clipping_survives_saved_dc() {
    let (mut cpu, mut k, mut d) = setup();
    let dc = k.gdi.create_memory_dc();
    let bitmap = k.gdi.register_dib(Bitmap::new(12, 12));
    k.gdi.dc_mut(dc).unwrap().selected_bitmap = Some(bitmap);
    rect(&mut cpu, [1, 1, 11, 11]);
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "DrawFrameControl",
            &[dc, 0x1100, 4, 16]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    let original = k.gdi.bitmap(bitmap).unwrap().pixels.clone();
    assert!(original.iter().any(|b| *b != 0));
    for _ in 0..2 {
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "DrawFocusRect",
                &[dc, 0x1100]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
    }
    assert_eq!(k.gdi.bitmap(bitmap).unwrap().pixels, original);
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "ExcludeClipRect",
            &[dc, 4, 0, 8, 12]
        ),
        DispatchOutcome::ReturnedR0(3)
    );
    let saved = k.gdi.save_dc(dc).unwrap();
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "IntersectClipRect",
        &[dc, 0, 0, 6, 12],
    );
    let before = k.gdi.bitmap(bitmap).unwrap().pixels.clone();
    rect(&mut cpu, [0, 0, 12, 12]);
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "DrawEdge",
        &[dc, 0x1100, 10, 15 | 0x800],
    );
    let after = &k.gdi.bitmap(bitmap).unwrap().pixels;
    for y in 0..12usize {
        for x in 4..12usize {
            let i = (y * 12 + x) * 2;
            assert_eq!(&after[i..i + 2], &before[i..i + 2]);
        }
    }
    assert!(k.gdi.restore_dc(dc, saved as i32));
    assert_eq!(
        k.gdi.dc(dc).unwrap().clip_rects.as_ref().unwrap(),
        &[[0, 0, 4, 12], [8, 0, 12, 12]]
    );
}
#[test]
fn rect_adjustment_probes_outputs_before_drawing_and_queries_do_not_publish() {
    let (mut cpu, mut k, mut d) = setup();
    rect(&mut cpu, [0, 0, 8, 8]);
    let before = k.framebuffer.frame_counter;
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "GetClipBox",
        &[GDI_SCREEN_DC, 0x1200],
    );
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "IntersectClipRect",
        &[GDI_SCREEN_DC, 0, 0, 0, 0],
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "DrawEdge",
            &[GDI_SCREEN_DC, 0x1100, 5, 15 | 0x2000]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(
        cpu.read_mem(0x1100, 16).unwrap(),
        [2i32, 2, 6, 6]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>()
    );
    assert_eq!(k.framebuffer.frame_counter, before);
    let dc = k.gdi.create_memory_dc();
    let bitmap = k.gdi.register_dib(Bitmap::new(8, 8));
    k.gdi.dc_mut(dc).unwrap().selected_bitmap = Some(bitmap);
    rect(&mut cpu, [0, 0, 8, 8]);
    let before = k.gdi.bitmap(bitmap).unwrap().pixels.clone();
    cpu.protect_region(0x1000, 0x1000, Prot::READ).unwrap();
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "DrawEdge",
            &[dc, 0x1100, 5, 15 | 0x2000]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(k.recorded_error(0), Some(87));
    assert_eq!(k.gdi.bitmap(bitmap).unwrap().pixels, before);
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "DrawEdge",
            &[dc, 0x1100, 5, 0x1f]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(k.recorded_error(0), Some(50));
}
#[test]
fn frame_primitives_flush_the_selected_dib_back_to_guest_memory() {
    let (mut cpu, mut k, mut d) = setup();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut header = [0u8; 40];
    header[0..4].copy_from_slice(&40u32.to_le_bytes());
    header[4..8].copy_from_slice(&8i32.to_le_bytes());
    header[8..12].copy_from_slice(&(-8i32).to_le_bytes());
    header[12..14].copy_from_slice(&1u16.to_le_bytes());
    header[14..16].copy_from_slice(&16u16.to_le_bytes());
    cpu.write_mem(0x2000, &header).unwrap();
    let DispatchOutcome::ReturnedR0(bitmap) = call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "CreateDIBSection",
        &[0, 0x2000, 0, 0x2100, 0, 0],
    ) else {
        panic!()
    };
    assert_ne!(bitmap, 0);
    let bits = cpu.read_u32_le(0x2100).unwrap();
    let dc = k.gdi.create_memory_dc();
    k.gdi.dc_mut(dc).unwrap().selected_bitmap = Some(bitmap);
    rect(&mut cpu, [0, 0, 8, 8]);
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "DrawFrameControl",
            &[dc, 0x1100, 3, 0]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert!(cpu.read_mem(bits, 128).unwrap().iter().any(|b| *b != 0));
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "DeleteObject",
        &[bitmap],
    );
    call(&mut cpu, &mut k, &mut d, "coredll.dll", "DeleteDC", &[dc]);
    assert!(k.heap.msize(bits).is_none());
}

#[test]
fn clip_queries_and_fully_clipped_drawing_keep_gpu_authority_without_readback() {
    use pocket_kernel::framebuffer::deferred::{CpuPixelSource, MaterializedPixels};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    #[derive(Debug)]
    struct ReadbackGuard {
        size: (u32, u32),
        reads: AtomicUsize,
    }
    impl CpuPixelSource for ReadbackGuard {
        fn logical_size(&self) -> (u32, u32) {
            self.size
        }
        fn native_size(&self) -> (u32, u32) {
            self.size
        }
        fn materialize(&self) -> Result<MaterializedPixels, String> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            Err("unexpected pixel read for a metadata operation".into())
        }
    }
    let (mut cpu, mut k, mut d) = setup();
    let source = Arc::new(ReadbackGuard {
        size: k.framebuffer.logical_size(),
        reads: AtomicUsize::new(0),
    });
    k.framebuffer.publish_gpu(source.clone()).unwrap();
    let epoch = k.framebuffer.authority_epoch();
    let revision = k.framebuffer.revision();
    rect(&mut cpu, [0, 0, 8, 8]);
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "GetClipBox",
            &[GDI_SCREEN_DC, 0x1200]
        ),
        DispatchOutcome::ReturnedR0(2)
    );
    call(
        &mut cpu,
        &mut k,
        &mut d,
        "coredll.dll",
        "IntersectClipRect",
        &[GDI_SCREEN_DC, 0, 0, 0, 0],
    );
    assert_eq!(
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "DrawFrameControl",
            &[GDI_SCREEN_DC, 0x1100, 4, 16]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    assert_eq!(source.reads.load(Ordering::Relaxed), 0);
    assert_eq!(k.framebuffer.authority_epoch(), epoch);
    assert_eq!(k.framebuffer.revision(), revision);
}
