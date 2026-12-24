use pocket_core::kernel::framebuffer::deferred::{CpuPixelSource, MaterializedPixels};
use std::sync::atomic::{AtomicUsize, Ordering};
#[derive(Debug)]
struct Image {
    reads: AtomicUsize,
    fail: AtomicBool,
}
impl CpuPixelSource for Image {
    fn logical_size(&self) -> (u32, u32) {
        (3, 2)
    }
    fn native_size(&self) -> (u32, u32) {
        (3, 2)
    }
    fn materialize(&self) -> Result<MaterializedPixels, String> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        if self.fail.load(Ordering::Relaxed) {
            return Err("test read failure".into());
        }
        Ok(MaterializedPixels {
            logical_size: (3, 2),
            native_size: (3, 2),
            rgb565: vec![0, 0xf8, 0, 0xf8, 0, 0xf8, 0, 0xf8, 0, 0xf8, 0, 0xf8],
            native_rgba: None,
        })
    }
}
fn process() -> pocket_core::kernel::Process {
    use pocket_core::{
        cpu::stub::StubCpu,
        pe::{LoadedImage, LoadedSection},
    };
    let mut cpu = StubCpu::new();
    let image = LoadedImage {
        source_path: "hook-test".into(),
        machine: pocket_core::pe::machine::ARM,
        subsystem: pocket_core::pe::subsystem::WINDOWS_CE_GUI,
        subsystem_version: (4, 0),
        ce_entry_thumb: None,
        image_base: 0x10000,
        stack_reserve: 0x10000,
        size_of_image: 0x2000,
        entry_point: 0x1000,
        sections: vec![LoadedSection {
            name: ".text".into(),
            virtual_address: 0x1000,
            virtual_size: 0x1000,
            characteristics: 0x60000020,
            data: vec![0; 0x1000],
        }],
        imports: vec![],
        exports: Default::default(),
        resources: vec![],
        managed_runtime: None,
    };
    pocket_core::kernel::Process::map_into(
        image,
        &mut cpu,
        &|_, _| None,
        &pocket_core::kernel::NullDispatcher,
    )
    .unwrap()
}

fn check_readback(hook: &mut TestHook) {
    let mut process = process();
    let kernel = &mut process.state;
    kernel.framebuffer.resize(3, 2);
    let source = Arc::new(Image {
        reads: AtomicUsize::new(0),
        fail: AtomicBool::new(true),
    });
    kernel.framebuffer.publish_gpu(source.clone()).unwrap();
    hook.frames.last_emit_at = Some(Instant::now() + Duration::from_secs(60));
    assert!(matches!(hook.on_frame(kernel), FrameAction::Continue));
    assert_eq!(source.reads.load(Ordering::Relaxed), 0);
    assert!(!kernel.framebuffer.cpu_resident());
    hook.frames.last_emit_at = None;
    assert!(matches!(hook.on_frame(kernel), FrameAction::Stop));
    assert!(kernel.should_stop);
    assert_eq!(source.reads.load(Ordering::Relaxed), 1);
    assert!(!kernel.framebuffer.cpu_resident());
    kernel.should_stop = false;
    source.fail.store(false, Ordering::Relaxed);
    assert!(matches!(hook.on_frame(kernel), FrameAction::Continue));
    assert_eq!(source.reads.load(Ordering::Relaxed), 2);
    assert!(kernel.framebuffer.cpu_resident());
}
