use super::*;
use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu, Prot};
use pocket_kernel::{test_support::fresh_kernel, Thunk};
use pocket_pe::ImportBinding;

fn thunk(name: &str) -> Thunk {
    Thunk {
        thunk_va: 0,
        iat_va: 0,
        dll: "d3dm.com".into(),
        binding: ImportBinding::Name(name.into()),
        friendly_name: None,
    }
}
pub(super) fn fixture(gpu: bool, f: impl FnOnce(&mut CallCtx, u32, u32)) {
    let _dispatcher = WinCeDispatcher::new();
    crate::gles::configure_gpu_renderer(gpu);
    let mut kernel = fresh_kernel();
    kernel.framebuffer.resize(64, 64);
    let mut cpu = StubCpu::new();
    for (p, len) in [(0x1000, 0x2000), (0x5000_0000, 0x10000)] {
        cpu.map_region(p, len, Prot::READ | Prot::WRITE).unwrap();
    }
    let exports = kernel.dynamic_exports.entry(D3DM_COM_HANDLE).or_default();
    for k in [
        Kind::Factory,
        Kind::Device,
        Kind::Vertex,
        Kind::Index,
        Kind::Texture,
        Kind::Surface,
    ] {
        for &(n, _) in k.methods() {
            let addr = 0x10000 + 4 * exports.len() as u32;
            exports.entry(n.into()).or_insert(addr);
        }
    }
    let mut c = CallCtx {
        kernel: &mut kernel,
        cpu: &mut cpu,
        thunk: &thunk("CreateDevice"),
    };
    for sdk in [119, 120] {
        c.cpu.write_reg(ArmReg::R0, sdk).unwrap();
        let DispatchOutcome::ReturnedR0(factory) = create(&mut c).unwrap() else {
            panic!()
        };
        if sdk != 120 {
            assert_eq!(factory, 0);
            continue;
        }
        assert_ne!(factory, 0);
        let [table] = read(&mut c, factory).unwrap();
        assert_eq!(
            read::<1>(&mut c, table + 16 * 4).unwrap()[0],
            c.kernel.dynamic_exports[&D3DM_COM_HANDLE]["CreateDevice"]
        );
        write(&mut c, 0x1000, &[0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0]).unwrap();
        c.cpu.write_reg(ArmReg::R0, factory).unwrap();
        c.cpu.write_reg(ArmReg::Sp, 0x1800).unwrap();
        write(&mut c, 0x1800, &[0, 0x1000, 0x1100]).unwrap();
        assert!(matches!(
            invoke(&mut c).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        ));
        let [dev] = read(&mut c, 0x1100).unwrap();
        assert_ne!(dev, 0);
        f(&mut c, factory, dev);
        assert!(capture().unwrap().is_none());
        return;
    }
    panic!()
}
pub(super) fn call(c: &mut CallCtx, id: u32, name: &str, args: &[u32]) -> Result<u32> {
    let mut a = [0; 8];
    a[..args.len()].copy_from_slice(args);
    SESSION.with_borrow_mut(|s| s.call(c, id, name, a))
}
#[cfg(feature = "experimental-gpu-timing")]
#[test]
fn adapter_description_follows_the_profiled_gpu() {
    use crate::gles::timing::{with_profile, Profile};
    fixture(false, |c, factory, device| {
        for (profile, name) in [
            (Profile::INTEL2700G, "Intel(r) 2700G Multimedia Accelerator"),
            (Profile::GOFORCE5500, "NVIDIA GoForce 5500"),
            (Profile::GOFORCE4500, "NVIDIA GoForce 4500"),
        ] {
            with_profile(Some(profile), || {
                call(c, factory, "GetAdapterIdentifier", &[0, 0, 0x1200]).unwrap();
                let expected: Vec<_> = name
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect();
                assert_eq!(
                    c.cpu.read_mem(0x1600, expected.len() as u32).unwrap(),
                    expected
                );
            });
        }
        call(c, factory, "Release", &[]).unwrap();
        call(c, device, "Release", &[]).unwrap();
    });
}

#[test]
fn com_identity_caps_and_session_isolation() {
    assert_eq!(
        crate::resolve_ordinal("D3DM.dll", 1).as_deref(),
        Some("Direct3DMobileCreate")
    );
    assert_eq!(abi::DEVICE[12], ("Present", 4));
    assert_eq!(abi::DEVICE[54], ("DrawIndexedPrimitive", 6));
    fixture(false, |c, f, d| {
        assert!(capture().unwrap().is_some());
        let saved = crate::gles::suspend();
        assert!(capture().unwrap().is_none());
        crate::gles::resume(saved);
        assert_eq!(
            call(c, d, "QueryInterface", &[0x1200, 0x1100]),
            Err(Hresult(0x8000_4002))
        );
        assert_eq!(read::<1>(c, 0x1100), Ok([0]));
        c.cpu.write_mem(0x1200, &abi::DEVICE_IID).unwrap();
        assert_eq!(call(c, d, "QueryInterface", &[0x1200, 0x1100]), Ok(0));
        assert_eq!(read::<1>(c, 0x1100), Ok([d]));
        assert_eq!(call(c, d, "Release", &[]), Ok(1));
        // Exercise the fixed-width guest layout even when GPU timing is disabled.
        device::identifier(c, 0x1200, "Sample GPU", 0x1234_5678, 0x9abc_def0).unwrap();
        assert_eq!(
            read::<4>(c, 0x1200 + 2056).unwrap(),
            [0x1234_5678, 0x9abc_def0, 0, 0]
        );
        call(c, f, "GetAdapterIdentifier", &[0, 0, 0x1200]).unwrap();
        assert_eq!(read::<2>(c, 0x1200 + 2056).unwrap(), [0, 0]);
        let [lo, hi] = read(c, 0x1200 + 2048).unwrap();
        assert_eq!(lo & 0xffff, 0);
        assert_eq!(
            format!("{}.{}.{}", hi >> 16, hi & 0xffff, lo >> 16),
            env!("CARGO_PKG_VERSION")
        );
        write(c, 0x1200 + 156, &[42]).unwrap();
        assert_eq!(call(c, f, "GetDeviceCaps", &[0, 0, 0x1200]), Ok(0));
        assert_eq!(read::<1>(c, 0x1200 + 156), Ok([42]));
        assert_eq!(call(c, d, "Reset", &[0]), Err(INVALID));
        assert_eq!(call(c, f, "Release", &[]), Ok(1));
        assert_eq!(call(c, d, "Release", &[]), Ok(0));
    });
}
#[cfg(feature = "experimental-gpu-timing")]
#[test]
fn native_draws_feed_the_paired_gpu_queue() {
    use crate::gles::timing::{with_profile, Profile};
    for profile in [Profile::INTEL2700G, Profile::GOFORCE5500] {
        let (_, work) = with_profile(Some(profile), || indexed_triangle(1));
        assert!(work.triangles > 0);
        assert!(!work.busy.is_zero());
    }
}

#[test]
fn indexed_triangle_survives_release_and_failed_lock() {
    indexed_triangle(1);
}

#[test]
#[ignore = "requires host OpenGL"]
fn indexed_triangle_with_native_video_buffers() {
    indexed_triangle(0);
}

fn indexed_triangle(pool: u32) {
    triangle(pool, 0)
}
#[test]
fn multisampled_display_and_offscreen_depth() {
    triangle(1, 2);
    triangle(1, 4);
}
#[test]
#[ignore = "requires host GL"]
fn desktop_multisampling() {
    triangle(0, 4);
}
fn triangle(pool: u32, samples: u32) {
    fixture(pool == 0, |c, f, d| {
        if samples != 0 {
            call(c, f, "CheckDeviceMultiSampleType", &[0, 0, 4, 1, samples]).unwrap();
            write(c, 0x1010, &[samples]).unwrap();
            call(c, d, "Reset", &[0x1000]).unwrap();
        }
        if pool == 1 {
            assert_eq!(
                call(c, d, "CreateVertexBuffer", &[60, 0, 0x43, 0, 0x1100]),
                Err(UNAVAILABLE)
            );
            assert_eq!(read::<1>(c, 0x1100), Ok([0]));
        }
        assert_eq!(
            call(c, d, "CreateVertexBuffer", &[60, 0, 0x43, 1, 0]),
            Err(INVALID)
        );
        assert_eq!(
            call(c, d, "CreateVertexBuffer", &[60, 0, 0x43, pool, 0x1100]),
            Ok(0)
        );
        let [v] = read(c, 0x1100).unwrap();
        assert_eq!(call(c, v, "Lock", &[59, 2, 0x1100, 0]), Err(INVALID));
        assert_eq!(call(c, v, "Lock", &[0, 0, 0x1100, 0]), Ok(0));
        assert_eq!(call(c, v, "Lock", &[0, 0, 0x1100, 0]), Err(INVALID));
        let [data] = read(c, 0x1100).unwrap();
        for (n, (x, y)) in [(32f32, 4f32), (60., 60.), (4., 60.)]
            .into_iter()
            .enumerate()
        {
            write(
                c,
                data + n as u32 * 20,
                &[
                    x.to_bits(),
                    y.to_bits(),
                    0.5f32.to_bits(),
                    if samples == 0 { 1f32 } else { 0.5 + n as f32 }.to_bits(),
                    0xffff0000,
                ],
            )
            .unwrap();
        }
        assert_eq!(call(c, v, "Unlock", &[]), Ok(0));
        assert_eq!(call(c, v, "Unlock", &[]), Err(INVALID));
        assert_eq!(call(c, d, "SetStreamSource", &[0, v, 20]), Ok(0));
        assert_eq!(
            call(c, d, "CreateIndexBuffer", &[6, 0, 27, pool, 0x1100]),
            Ok(0)
        );
        let [i] = read(c, 0x1100).unwrap();
        call(c, i, "Lock", &[0, 6, 0x1100, 0]).unwrap();
        let [ptr] = read(c, 0x1100).unwrap();
        c.cpu.write_mem(ptr, &[0, 0, 1, 0, 2, 0]).unwrap();
        call(c, i, "Unlock", &[]).unwrap();
        call(c, d, "SetIndices", &[i]).unwrap();
        for id in [v, i] {
            call(c, id, "Release", &[]).unwrap();
        }
        call(c, d, "Clear", &[0, 0, 1, 0xff0000ff]).unwrap();
        call(c, d, "BeginScene", &[]).unwrap();
        call(c, d, "SetRenderState", &[7, 1]).unwrap();
        assert_eq!(call(c, d, "Reset", &[0x1000]), Err(INVALID));
        call(c, d, "GetRenderTarget", &[0x1100]).unwrap();
        let [back] = read(c, 0x1100).unwrap();
        call(c, d, "CreateRenderTarget", &[48, 48, 4, samples, 0, 0x1100]).unwrap();
        let [color] = read(c, 0x1100).unwrap();
        call(
            c,
            d,
            "CreateDepthStencilSurface",
            &[48, 48, 23, samples, 0x1100],
        )
        .unwrap();
        let [depth] = read(c, 0x1100).unwrap();
        call(c, d, "SetRenderTarget", &[color, depth]).unwrap();
        call(c, d, "Clear", &[0, 0, 7, 0xff0000ff, 1f32.to_bits(), 42]).unwrap();
        for (i, v) in [(48, 1), (22, 1), (26, 3), (27, 43)] {
            call(c, d, "SetRenderState", &[i, v]).unwrap();
        }
        roundtrip(c);
        let sample = |x: usize, y: usize| {
            SESSION.with_borrow_mut(|s| {
                assert_eq!(
                    s.display.as_mut().unwrap().device.accelerated_targets(),
                    pool == 0
                );
                s.capture_targets().unwrap();
                let offset = (y * 48 + x) * 4;
                if samples != 0 {
                    s.targets
                        .samples
                        .resolve(&mut s.display.as_mut().unwrap().device, color)
                        .unwrap()[offset..offset + 4]
                        .to_vec()
                } else {
                    s.targets.colors[&color].target.color[offset..offset + 4].to_vec()
                }
            })
        };
        call(c, d, "DrawIndexedPrimitive", &[4, 0, 0, 3, 0, 1]).unwrap();
        assert_eq!(sample(32, 32), [0, 0, 255, 255]);
        call(c, d, "SetRenderState", &[27, 42]).unwrap();
        call(c, d, "DrawIndexedPrimitive", &[4, 0, 0, 3, 0, 1]).unwrap();
        assert_eq!(sample(32, 32), [255, 0, 0, 255]);
        // The narrow end of the triangle is at the top in guest coordinates.
        assert_eq!(sample(20, 10), [0, 0, 255, 255]);
        assert_eq!(sample(20, 38), [255, 0, 0, 255]);
        // Clearing only color preserves depth. Equal fragments must pass
        // the default LEQUAL comparison even without automatic display depth.
        call(c, d, "Clear", &[0, 0, 1, 0xff0000ff]).unwrap();
        call(c, d, "DrawIndexedPrimitive", &[4, 0, 0, 3, 0, 1]).unwrap();
        assert_eq!(sample(32, 32), [255, 0, 0, 255]);
        call(c, d, "SetRenderState", &[22, 0]).unwrap();
        call(c, d, "SetRenderTarget", &[back, 0]).unwrap();
        for id in [back, color, depth] {
            call(c, id, "Release", &[]).unwrap();
        }
        assert_eq!(
            call(c, d, "DrawIndexedPrimitive", &[4, 0, 0, 2, 0, 1]),
            Err(INVALID)
        );
        call(c, d, "DrawIndexedPrimitive", &[4, 0, 0, 3, 0, 1]).unwrap();
        call(c, d, "EndScene", &[]).unwrap();
        call(c, d, "Present", &[]).unwrap();
        let pixels = &c.kernel.framebuffer.cpu().unwrap().pixels;
        assert_eq!(&pixels[..2], &31u16.to_le_bytes());
        let mid = (32 * 64 + 32) * 2;
        assert_eq!(&pixels[mid..mid + 2], &0xf800u16.to_le_bytes());
        if samples != 0 {
            assert!(pixels
                .chunks_exact(2)
                .any(|p| p[0] & 31 != 0 && p[1] & 248 != 0));
            let before = pixels.clone();
            roundtrip(c);
            call(c, d, "Present", &[]).unwrap();
            assert_eq!(before, c.kernel.framebuffer.cpu().unwrap().pixels);
        }
        call(c, d, "Release", &[]).unwrap();
        call(c, f, "Release", &[]).unwrap();
    });
}
#[test]
fn texture_pitch_partial_updates_and_device_lifetime() {
    fixture(false, |c, f, d| {
        assert_eq!(
            call(c, d, "CreateTexture", &[u32::MAX, 1, 1, 0, 4, 1, 0x1100]),
            Err(INVALID)
        );
        call(c, d, "CreateTexture", &[4, 2, 1, 0, 4, 1, 0x1100]).unwrap();
        let [t] = read(c, 0x1100).unwrap();
        call(c, t, "LockRect", &[0, 0x1100, 0, 0]).unwrap();
        let [pitch, p] = read(c, 0x1100).unwrap();
        assert_eq!(pitch, 8);
        call(c, t, "UnlockRect", &[]).unwrap();
        call(c, d, "SetTexture", &[0, t]).unwrap();
        write(c, 0x1200, &[1, 1, 3, 2]).unwrap();
        call(c, t, "LockRect", &[0, 0x1100, 0x1200, 0]).unwrap();
        assert_eq!(read(c, 0x1100), Ok([8, p + 10]));
        call(c, t, "UnlockRect", &[]).unwrap();
        for id in [f, d, t] {
            call(c, id, "Release", &[]).unwrap();
        }
    });
}

#[test]
fn texture_surface_retains_container_and_excludes_locks_while_drawing() {
    fixture(false, |c, f, d| {
        call(c, d, "CreateTexture", &[4, 4, 1, 16, 4, 1, 0x1100]).unwrap();
        let [t] = read(c, 0x1100).unwrap();
        call(c, t, "GetSurfaceLevel", &[0, 0x1100]).unwrap();
        let [surface] = read(c, 0x1100).unwrap();
        call(c, surface, "GetDC", &[0x1100]).unwrap();
        let [dc] = read(c, 0x1100).unwrap();
        assert_ne!(dc, 0);
        assert_eq!(call(c, t, "LockRect", &[0, 0x1100, 0, 0]), Err(INVALID));
        assert_eq!(call(c, surface, "ReleaseDC", &[0]), Err(INVALID));
        call(c, surface, "ReleaseDC", &[dc]).unwrap();
        assert_eq!(call(c, t, "Release", &[]), Ok(1));
        call(c, surface, "LockRect", &[0x1100, 0, 1]).unwrap();
        call(c, surface, "UnlockRect", &[]).unwrap();
        for id in [d, f, surface] {
            call(c, id, "Release", &[]).unwrap();
        }
    });
}

#[test]
fn fixed_transforms_round_trip_and_reject_nonfinite_updates() {
    fixture(false, |c, f, d| {
        let mut matrix = [0; 16];
        for i in [0, 5, 10, 15] {
            matrix[i] = 1 << 16;
        }
        matrix[12] = (-32768i32) as u32;
        write(c, 0x1200, &matrix).unwrap();
        call(c, d, "SetTransform", &[0, 0x1200, 31]).unwrap();
        write(c, 0x1200, &[f32::NAN.to_bits()]).unwrap();
        assert_eq!(call(c, d, "SetTransform", &[0, 0x1200, 30]), Err(INVALID));
        call(c, d, "GetTransform", &[0, 0x1300, 0x1400]).unwrap();
        assert_eq!(read::<1>(c, 0x1400), Ok([30]));
        assert_eq!(read::<16>(c, 0x1300).unwrap().map(f32::from_bits)[12], -0.5);
        call(c, d, "Release", &[]).unwrap();
        call(c, f, "Release", &[]).unwrap();
    });
}

fn roundtrip(c: &CallCtx) {
    let saved = capture().unwrap().unwrap();
    let mut bytes = Vec::new();
    pocket_snapshot::write_value(&mut bytes, &saved).unwrap();
    take();
    let saved = pocket_snapshot::read_value(&mut bytes.as_slice(), bytes.len() as u64).unwrap();
    restore_snapshot(Some(saved), c.kernel).unwrap();
}

#[test]
fn mip_lock_survives_snapshot_and_system_texture_survives_reset() {
    fixture(false, |c, f, d| {
        call(c, d, "CreateTexture", &[8, 4, 0, 0, 4, 1, 0x1100]).unwrap();
        let [tex] = read(c, 0x1100).unwrap();
        assert_eq!(call(c, tex, "GetLevelCount", &[]), Ok(4));
        call(c, tex, "LockRect", &[2, 0x1100, 0, 0]).unwrap();
        let [pitch, ptr] = read(c, 0x1100).unwrap();
        assert_eq!(pitch, 4);
        write(c, ptr, &[0xf800f800]).unwrap();
        roundtrip(c);
        assert_eq!(call(c, d, "Reset", &[0x1000]), Err(INVALID));
        assert_eq!(call(c, tex, "UnlockRect", &[0]), Err(INVALID));
        call(c, tex, "UnlockRect", &[2]).unwrap();
        call(c, d, "SetTextureStageState", &[0, 13, 1]).unwrap();
        call(c, d, "SetTexture", &[0, tex]).unwrap();
        call(c, d, "Reset", &[0x1000]).unwrap();
        call(c, d, "SetTexture", &[0, tex]).unwrap();
        call(c, tex, "LockRect", &[2, 0x1100, 0, 1]).unwrap();
        assert_eq!(read::<1>(c, ptr), Ok([0xf800f800]));
        call(c, tex, "UnlockRect", &[2]).unwrap();
        for id in [tex, d, f] {
            call(c, id, "Release", &[]).unwrap();
        }
    });
}

#[test]
fn offscreen_color_depth_and_texture_switch_across_snapshot() {
    texture_switch(false);
}
#[cfg(unix)]
#[test]
#[ignore = "requires OpenGL ES 3"]
fn es3_offscreen_stencil_and_texture() {
    let host = pocket_gles::gpu::ProgrammableHost::new_programmable().unwrap();
    pocket_gles::gpu::with_shared_context_source(Some(host.shared_source()), || {
        indexed_triangle(0);
        triangle(0, 2);
        texture_switch(true);
        surface_transfers(true);
    });
}
#[test]
#[ignore = "requires host OpenGL"]
fn gpu_texture_switch() {
    texture_switch(true);
    surface_transfers(true)
}
fn texture_switch(gpu: bool) {
    fixture(gpu, |c, f, d| {
        call(c, d, "GetBackBuffer", &[0, 0, 0x1100]).unwrap();
        let [back] = read(c, 0x1100).unwrap();
        call(c, d, "CreateRenderTarget", &[16, 8, 4, 0, 0, 0x1100]).unwrap();
        let [rt] = read(c, 0x1100).unwrap();
        call(c, d, "CreateDepthStencilSurface", &[16, 8, 23, 0, 0x1100]).unwrap();
        let [z] = read(c, 0x1100).unwrap();
        call(c, d, "SetRenderTarget", &[rt, z]).unwrap();
        call(c, d, "Clear", &[0, 0, 7, 0xffff0000, 0.5f32.to_bits(), 45]).unwrap();
        write(c, 0x1280, &[1, 0, 4, 2]).unwrap();
        call(
            c,
            d,
            "Clear",
            &[1, 0x1280, 7, 0xff00ff00, 0.25f32.to_bits(), 77],
        )
        .unwrap();
        roundtrip(c);
        assert_eq!(call(c, d, "SetRenderTarget", &[back, z]), Err(INVALID));
        SESSION.with_borrow(|s| {
            assert_eq!(s.targets.color, rt);
            let pixels = &s.targets.colors[&rt].target.color;
            assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
            assert_eq!(&pixels[4..8], &[0, 255, 0, 255]);
            assert_eq!(&pixels[452..456], &[255, 0, 0, 255]);
        });
        call(c, d, "CreateTexture", &[16, 8, 1, 1, 4, 0, 0x1100]).unwrap();
        let [tex] = read(c, 0x1100).unwrap();
        call(c, tex, "GetSurfaceLevel", &[0, 0x1100]).unwrap();
        let [level] = read(c, 0x1100).unwrap();
        assert_eq!(call(c, d, "SetRenderTarget", &[level, back]), Err(INVALID));
        SESSION.with_borrow(|s| {
            assert_eq!(s.targets.color, rt);
            assert!(!s.targets.colors.contains_key(&level));
        });
        call(c, d, "SetRenderTarget", &[level, z]).unwrap();
        call(c, d, "Clear", &[0, 0, 1, 0xff00ff00, 0, 0]).unwrap();
        // A transfer can read a live target before a snapshot or unbind.
        let copy = created(c, d, "CreateImageSurface", &[16, 8, 4]);
        for (src, expected) in [(level, 0x07e007e0), (rt, 0x07e0f800)] {
            call(c, d, "CopyRects", &[src, 0, 0, copy, 0]).unwrap();
            call(c, copy, "LockRect", &[0x1200, 0, 1]).unwrap();
            let [_, ptr] = read(c, 0x1200).unwrap();
            assert_eq!(read(c, ptr), Ok([expected]));
            call(c, copy, "UnlockRect", &[]).unwrap();
        }
        call(c, copy, "Release", &[]).unwrap();
        roundtrip(c);
        call(c, d, "SetRenderTarget", &[back, 0]).unwrap();
        SESSION.with_borrow_mut(|s| {
            assert_eq!(
                s.display.as_mut().unwrap().device.accelerated_targets(),
                gpu
            );
            s.capture_targets().unwrap();
            let mut pixels = [0; 512];
            s.display
                .as_ref()
                .unwrap()
                .device
                .read_level(s.resources[&tex].texture.as_ref().unwrap(), 0, &mut pixels)
                .unwrap();
            assert_eq!(&pixels[..4], &[0, 255, 0, 255]);
        });
        for id in [level, tex, rt, z, back, d, f] {
            call(c, id, "Release", &[]).unwrap();
        }
    });
}

#[test]
fn releasing_texture_last_breaks_active_target_cycle() {
    fixture(false, |c, factory, device| {
        call(c, device, "CreateTexture", &[8, 8, 1, 1, 4, 0, 0x1100]).unwrap();
        let [texture] = read(c, 0x1100).unwrap();
        call(c, texture, "GetSurfaceLevel", &[0, 0x1100]).unwrap();
        let [surface] = read(c, 0x1100).unwrap();
        call(c, device, "SetRenderTarget", &[surface, 0]).unwrap();
        for id in [surface, device, factory, texture] {
            call(c, id, "Release", &[]).unwrap();
        }
        for id in [texture, surface, device, factory] {
            assert_eq!(c.kernel.heap.msize(id), None, "leaked object {id:#x}");
        }
    });
}

fn created(c: &mut CallCtx, id: u32, name: &str, args: &[u32]) -> u32 {
    let mut a = args.to_vec();
    a.push(0x1100);
    call(c, id, name, &a).unwrap();
    read::<1>(c, 0x1100).unwrap()[0]
}
#[test]
fn copies_are_atomic_and_swapchain_survives_checkpoint() {
    surface_transfers(false)
}
fn surface_transfers(gpu: bool) {
    fixture(gpu, |c, f, d| {
        let src = created(c, d, "CreateImageSurface", &[4, 4, 4]);
        let dst = created(c, d, "CreateImageSurface", &[4, 4, 4]);
        call(c, d, "ColorFill", &[src, 0, 0xffff0000]).unwrap();
        write(c, 0x1300, &[0, 0, 2, 2, 2, 2, 8, 8]).unwrap();
        assert_eq!(
            call(c, d, "CopyRects", &[src, 0x1300, 2, dst, 0]),
            Err(INVALID)
        );
        call(c, dst, "LockRect", &[0x1200, 0, 1]).unwrap();
        let [_, p] = read(c, 0x1200).unwrap();
        assert_eq!(read(c, p), Ok([0]));
        call(c, dst, "UnlockRect", &[]).unwrap();
        call(c, d, "CopyRects", &[src, 0, 0, dst, 0]).unwrap();
        assert_eq!(read(c, p), Ok([0xf800f800]));
        write(c, 0x1014, &[3]).unwrap();
        let chain = created(c, d, "CreateAdditionalSwapChain", &[0x1000]);
        let back = created(c, chain, "GetBackBuffer", &[0, 0]);
        call(c, d, "StretchRect", &[src, 0, back, 0, 1]).unwrap();
        call(c, d, "ColorFill", &[back, 0x1300, 0xff00ff00]).unwrap();
        roundtrip(c);
        call(c, chain, "Present", &[]).unwrap();
        let front = created(c, d, "CreateImageSurface", &[64, 64, 2]);
        call(c, d, "GetFrontBuffer", &[front]).unwrap();
        call(c, front, "LockRect", &[0x1200, 0, 1]).unwrap();
        let [_, p] = read(c, 0x1200).unwrap();
        assert_eq!(read(c, p), Ok([0xff00ff00]));
        assert_eq!(read(c, p + 8), Ok([0xffff0000]));
        call(c, front, "UnlockRect", &[]).unwrap();
        write(c, 0x1400, &[2, 0, 4, 2]).unwrap();
        call(c, chain, "Present", &[0x1300, 0x1400]).unwrap();
        assert_eq!(
            &c.kernel.framebuffer.cpu().unwrap().pixels[..10],
            &[224, 7, 224, 7, 224, 7, 224, 7, 0, 248]
        );
        for id in [d, f, front, src, dst, chain, back] {
            call(c, id, "Release", &[]).unwrap();
        }
    })
}
#[test]
fn palette_updates_and_dirty_mip_uploads() {
    fixture(false, |c, f, d| {
        call(c, f, "CheckProfile", &[0, 0, 0]).unwrap();
        call(c, f, "CheckDeviceFormatConversion", &[0, 0, 4, 2]).unwrap();
        write(c, 0x1900, &[0x123456]).unwrap();
        call(c, d, "SetPaletteEntries", &[1, 0x1900]).unwrap();
        let from = created(c, d, "CreateTexture", &[4, 4, 0, 0, 12, 1]);
        let to = created(c, d, "CreateTexture", &[4, 4, 0, 0, 12, 0]);
        call(c, d, "UpdateTexture", &[from, to]).unwrap();
        call(c, d, "SetCurrentTexturePalette", &[1]).unwrap();
        roundtrip(c);
        call(c, d, "GetPaletteEntries", &[1, 0x2000]).unwrap();
        assert_eq!(read(c, 0x2000), Ok([0x123456]));
        SESSION.with_borrow(|s| {
            let mut px = [0; 4];
            s.display
                .as_ref()
                .unwrap()
                .device
                .read_level(s.resources[&to].texture.as_ref().unwrap(), 2, &mut px)
                .unwrap();
            assert_eq!(px, [0x56, 0x34, 0x12, 255]);
            assert!(s.extra.clean.contains(&from));
        });
        call(c, from, "AddDirtyRect", &[0]).unwrap();
        SESSION.with_borrow(|s| assert!(!s.extra.clean.contains(&from)));
        for id in [d, f, from, to] {
            call(c, id, "Release", &[]).unwrap();
        }
    })
}
#[test]
fn transform_vertices_and_state_queries() {
    fixture(false, |c, f, d| {
        let src = created(c, d, "CreateVertexBuffer", &[12, 0, 0, 1]);
        let dst = created(c, d, "CreateVertexBuffer", &[16, 0, 3, 1]);
        call(c, src, "Lock", &[0, 0, 0x1200, 0]).unwrap();
        let [p] = read(c, 0x1200).unwrap();
        write(c, p, &[2f32.to_bits(), 0, 0]).unwrap();
        call(c, src, "Unlock", &[]).unwrap();
        call(c, d, "SetStreamSource", &[0, src, 12]).unwrap();
        call(c, d, "SetRenderState", &[37, 0]).unwrap();
        write(c, 0x1280, &[0, 63]).unwrap();
        call(c, d, "SetClipStatus", &[0x1280]).unwrap();
        call(c, d, "ProcessVertices", &[0, 0, 1, dst, 0]).unwrap();
        call(c, d, "GetClipStatus", &[0x1280]).unwrap();
        assert_eq!(read(c, 0x1280), Ok([2, 2]));
        call(c, dst, "Lock", &[0, 0, 0x1200, 1]).unwrap();
        let [p] = read(c, 0x1200).unwrap();
        assert_eq!(
            read(c, p),
            Ok([96f32.to_bits(), 32f32.to_bits(), 0, 1f32.to_bits()])
        );
        call(c, dst, "Unlock", &[]).unwrap();
        call(c, d, "GetMaterial", &[0x1900, 0x1800]).unwrap();
        call(c, d, "GetLight", &[0, 0x1900, 0x1800]).unwrap();
        assert_eq!(read(c, 0x1900), Ok([3]));
        call(c, d, "ValidateDevice", &[0x1800]).unwrap();
        assert_eq!(read(c, 0x1800), Ok([1]));
        for id in [src, dst, d, f] {
            call(c, id, "Release", &[]).unwrap();
        }
    })
}
#[test]
fn driver_query_and_lit_perspective_output() {
    fixture(false, |c, f, d| {
        write(c, 0x1800, &[0x12345678]).unwrap();
        assert_eq!(call(c, d, "GetInfo", &[42, 0x1800, 4]), Ok(1));
        assert_eq!(read(c, 0x1800), Ok([0x12345678]));
        assert_eq!(call(c, d, "GetInfo", &[42, 0, 4]), Err(INVALID));
        let viewport = [4, 8, 32, 16, 0, 0.5f32.to_bits()];
        write(c, 0x1a00, &viewport).unwrap();
        call(c, d, "SetViewport", &[0x1a00]).unwrap();
        write(c, 0x1a00, &[u32::MAX]).unwrap();
        assert_eq!(call(c, d, "SetViewport", &[0x1a00]), Err(INVALID));
        roundtrip(c);
        call(c, d, "GetViewport", &[0x1a00]).unwrap();
        assert_eq!(read(c, 0x1a00), Ok(viewport));
        let src = created(c, d, "CreateVertexBuffer", &[24, 0, 8, 1]);
        let dst = created(c, d, "CreateVertexBuffer", &[40, 0, 0x43, 1]);
        call(c, src, "Lock", &[0, 0, 0x1200, 0]).unwrap();
        let [p] = read(c, 0x1200).unwrap();
        write(c, p, &[1., 0., 1., 0., 0., -1.].map(f32::to_bits)).unwrap();
        call(c, src, "Unlock", &[]).unwrap();
        call(c, d, "SetStreamSource", &[0, src, 24]).unwrap();
        let mut projection = pocket_gles::IDENTITY;
        projection[15] = 2.;
        write(c, 0x1300, &projection.map(f32::to_bits)).unwrap();
        call(c, d, "SetTransform", &[2, 0x1300, 30]).unwrap();
        let mut material = [0f32; 13];
        material[0] = 1.;
        material[3] = 1.;
        write(c, 0x1400, &material.map(f32::to_bits)).unwrap();
        call(c, d, "SetMaterial", &[0x1400, 30]).unwrap();
        call(c, d, "LightEnable", &[0, 1]).unwrap();
        call(c, d, "ProcessVertices", &[0, 1, 1, dst, 0]).unwrap();
        call(c, dst, "Lock", &[20, 20, 0x1200, 1]).unwrap();
        let [p] = read(c, 0x1200).unwrap();
        assert_eq!(
            read(c, p),
            Ok([
                28f32.to_bits(),
                16f32.to_bits(),
                0.25f32.to_bits(),
                0.5f32.to_bits(),
                0xffff0000
            ])
        );
        call(c, dst, "Unlock", &[]).unwrap();
        for id in [src, dst, d, f] {
            call(c, id, "Release", &[]).unwrap();
        }
    })
}

#[test]
fn sample_budget_and_release_are_transactional() {
    fixture(false, |c, f, d| {
        let before = call(c, d, "GetAvailablePoolMem", &[1]).unwrap();
        let data = created(c, d, "CreateTexture", &[64, 64, 1, 0, 4, 1]);
        assert_eq!(call(c, d, "GetAvailablePoolMem", &[1]), Ok(before - 8192));
        call(c, data, "Release", &[]).unwrap();
        assert_eq!(call(c, d, "GetAvailablePoolMem", &[1]), Ok(before));
        assert_eq!(
            call(c, d, "CreateRenderTarget", &[2048, 2048, 4, 4, 0, 0x1100]),
            Err(OOM)
        );
        assert_eq!(read(c, 0x1100), Ok([0]));
        let color = created(c, d, "CreateRenderTarget", &[32, 32, 4, 4, 0]);
        let depth = created(c, d, "CreateDepthStencilSurface", &[32, 32, 23, 2]);
        call(c, color, "GetDesc", &[0x1200]).unwrap();
        assert_eq!(read(c, 0x1214), Ok([4]));
        assert_eq!(call(c, d, "SetRenderTarget", &[color, depth]), Err(INVALID));
        for id in [color, depth] {
            call(c, id, "Release", &[]).unwrap();
        }
        SESSION.with_borrow(|s| assert_eq!(s.targets.samples.bytes(), 0));
        for id in [d, f] {
            call(c, id, "Release", &[]).unwrap();
        }
    })
}

#[test]
fn managed_pool_mips_survive_reset_and_snapshot() {
    lod_chain(false);
}
#[test]
#[ignore = "host GL"]
fn managed_pool_preload_on_gpu() {
    lod_chain(true)
}
fn lod_chain(gpu: bool) {
    fixture(gpu, |c, f, d| {
        let t = created(c, d, "CreateTexture", &[8, 4, 0, 16, 16, 2]);
        assert_eq!(call(c, t, "SetLOD", &[99]), Ok(0));
        assert_eq!(call(c, t, "GetLOD", &[]), Ok(3));
        assert_eq!(call(c, t, "SetLOD", &[1]), Ok(3));
        write(c, 0x1200, &[2, 0, 8, 4]).unwrap();
        assert_eq!(
            call(c, t, "LockRect", &[0, 0x1100, 0x1200, 0]),
            Err(INVALID)
        );
        call(c, t, "LockRect", &[1, 0x1100, 0, 0]).unwrap();
        assert_eq!(read::<1>(c, 0x1100), Ok([8]));
        call(c, t, "UnlockRect", &[1]).unwrap();
        call(c, t, "PreLoad", &[]).unwrap();
        call(c, d, "SetTextureStageState", &[0, 14, 1.5f32.to_bits()]).unwrap();
        call(c, d, "SetTextureStageState", &[0, 15, 2]).unwrap();
        roundtrip(c);
        for (key, value) in [(14, 1.5f32.to_bits()), (15, 2)] {
            call(c, d, "GetTextureStageState", &[0, key, 0x1100]).unwrap();
            assert_eq!(read::<1>(c, 0x1100), Ok([value]));
        }
        assert_eq!(call(c, t, "GetLOD", &[]), Ok(1));
        call(c, d, "Reset", &[0x1000]).unwrap();
        assert_eq!(call(c, t, "GetLOD", &[]), Ok(1));
        for id in [t, d, f] {
            call(c, id, "Release", &[]).unwrap();
        }
    })
}

#[test]
fn image_budget_errors_escape_com_for_arguments_reads_and_writes() {
    fixture(false, |c, factory, device| {
        crate::guest_memory::map_unfunded_page(c.cpu, 0x6000);
        c.cpu.write_reg(ArmReg::R0, device).unwrap();
        c.cpu.write_reg(ArmReg::R1, 0x6000).unwrap();
        c.cpu.write_reg(ArmReg::Sp, 0x6000).unwrap();
        for method in ["SetViewport", "GetViewport", "DrawIndexedPrimitive"] {
            let result = invoke(&mut CallCtx {
                cpu: c.cpu,
                kernel: c.kernel,
                thunk: &thunk(method),
            });
            assert!(
                matches!(
                    result,
                    Err(KernelError::Cpu(pocket_cpu::CpuError::ImageOutOfMemory {
                        va: 0x6000
                    }))
                ),
                "{method}"
            );
        }
        assert_eq!(call(c, device, "SetViewport", &[0x8000]), Err(INVALID));
        call(c, factory, "Release", &[]).unwrap();
        call(c, device, "Release", &[]).unwrap();
    });
}
