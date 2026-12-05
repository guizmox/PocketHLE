mod bridge;
mod buffer;
mod device;

use super::{
    event_key, vfs_api_bool, vfs_probe_output, CallCtx, DispatchOutcome, KernelError, Prot,
};
use device::Ne2000;
use pocket_cpu::MmioDevice;
use pocket_kernel::{
    ce_runtime::{ProbeFramePump, ProbeInterrupt},
    shared_objects::SharedObjects,
    EventObject,
};
use std::sync::{Arc, Mutex};

pub(super) const IOCTL_HAL_DDK_CALL: u32 = 0x0101_0014;
pub(super) const IOCTL_HAL_REQUEST_SYSINTR: u32 = 0x0101_0098;
const ISA_IRQ: u32 = 3;
const SYSINTR: u32 = 35;
const DDK_TRANSLATE_BUS_ADDRESS: u32 = 5;
const ISA: u32 = 1;
const IO_SPACE: u32 = 1;
const ISA_PORT_BASE: u64 = 0x300;
const IO_WINDOW: u32 = 0x6f00_0000;

pub(super) fn translate_bus_address(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let source = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    let returned = ctx.arg_u32(5)?;
    if len != 40
        || ctx.arg_u32(3)? != 0
        || ctx.arg_u32(4)? != 0
        || (returned != 0 && !vfs_probe_output(ctx, returned, 4))
        || ctx
            .cpu
            .check_guest_access(source, 40, Prot::READ | Prot::WRITE)
            .is_err()
    {
        return vfs_api_bool(ctx, Err(87));
    }
    let bytes = ctx.cpu.read_mem(source, 40)?;
    let word = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let (function, interface, bus, space, address) = (
        word(0),
        word(8),
        word(12),
        word(16),
        u64::from(word(24)) | u64::from(word(28)) << 32,
    );
    log::info!("DDK function={function} bus={interface}:{bus} space={space} address=0x{address:x}");
    if (function, interface, bus, space, address)
        != (DDK_TRANSLATE_BUS_ADDRESS, ISA, 0, IO_SPACE, ISA_PORT_BASE)
    {
        return vfs_api_bool(ctx, Err(50));
    }
    if ctx.kernel.ce_runtime.ne2000_probe.is_none() {
        let interrupt: Line = Arc::default();
        let link = std::env::var("POCKETHLE_NE2000_FRAME_ENDPOINT")
            .ok()
            .map(|endpoint| bridge::Link::connect(&endpoint))
            .transpose()
            .map_err(|error| KernelError::Loader(format!("NE2000 frame link: {error}")))?;
        let hardware = Arc::new(Mutex::new(Hardware {
            device: Ne2000::new([2, 0x50, 0x4F, 0x43, 0x4B, 1]),
            events: ctx.kernel.events.clone(),
            interrupt: Arc::clone(&interrupt),
            link,
        }));
        let adapter = Adapter(hardware);
        ctx.cpu
            .map_mmio_region(IO_WINDOW, 4096, Box::new(adapter.clone()))?;
        ctx.kernel.ce_runtime.probe_frames = Some(Arc::new(adapter));
        ctx.kernel.ce_runtime.ne2000_probe = Some(interrupt);
    }
    ctx.cpu.write_mem(source + 4, &1u32.to_le_bytes())?;
    ctx.cpu.write_mem(source + 24, &IO_WINDOW.to_le_bytes())?;
    if returned != 0 {
        ctx.cpu.write_mem(returned, &0u32.to_le_bytes())?;
    }
    vfs_api_bool(ctx, Ok(()))
}

type Line = Arc<Mutex<ProbeInterrupt>>;
type Events = SharedObjects<EventObject>;

#[derive(Clone)]
struct Adapter(Arc<Mutex<Hardware>>);

struct Hardware {
    device: Ne2000,
    interrupt: Line,
    events: Events,
    link: Option<bridge::Link>,
}

impl Hardware {
    fn refresh_irq(&mut self) {
        if let Ok(mut line) = self.interrupt.lock() {
            line.asserted = self.device.irq_asserted();
            signal_if_pending(&mut line, &self.events);
        }
    }

    fn send(&self, frame: &[u8]) {
        log::info!("ne2000 transmitted {} bytes", frame.len());
        if let Some(link) = &self.link {
            if let Err(error) = link.send(frame) {
                log::debug!("NE2000 frame link dropped transmit: {error}");
            }
        }
    }

    fn drain_input(&mut self) {
        let Some(link) = &self.link else { return };
        // One extra byte detects truncated oversized datagrams.
        let mut frame = [0; 1519];
        for _ in 0..16 {
            match link.receive(&mut frame) {
                Ok(Some(size)) if self.device.receive(&frame[..size]) => {
                    log::info!("ne2000 received {size} bytes");
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) => {
                    log::debug!("NE2000 frame link read failed: {error}");
                    break;
                }
            }
        }
        self.refresh_irq();
    }
}

impl ProbeFramePump for Adapter {
    fn service_input(&self) {
        if let Ok(mut device) = self.0.lock() {
            device.drain_input();
        }
    }
}

fn signal_if_pending(line: &mut ProbeInterrupt, events: &Events) {
    if !line.asserted || line.masked || line.pending_ack {
        return;
    }
    if let Some(mut event) = line.event.and_then(|key| events.get_mut(&key)) {
        event.signalled = true;
        line.pending_ack = true;
    }
}

pub(super) fn request_sysintr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let source = ctx.arg_u32(1)?;
    let target = ctx.arg_u32(3)?;
    let returned = ctx.arg_u32(5)?;
    if ctx.arg_u32(2)? != 4
        || ctx.arg_u32(4)? < 4
        || ctx.cpu.check_guest_access(source, 4, Prot::READ).is_err()
        || !vfs_probe_output(ctx, target, 4)
        || (returned != 0 && !vfs_probe_output(ctx, returned, 4))
    {
        return vfs_api_bool(ctx, Err(87));
    }
    let irq = ctx.cpu.read_u32_le(source)?;
    log::info!("SYSINTR requested for IRQ {irq}");
    if irq != ISA_IRQ {
        return vfs_api_bool(ctx, Err(50));
    }
    let Some(interrupt) = ctx.kernel.ce_runtime.ne2000_probe.clone() else {
        return vfs_api_bool(ctx, Err(50));
    };
    let Ok(mut line) = interrupt.lock() else {
        return vfs_api_bool(ctx, Err(31));
    };
    ctx.cpu.write_mem(target, &SYSINTR.to_le_bytes())?;
    if returned != 0 {
        ctx.cpu.write_mem(returned, &4u32.to_le_bytes())?;
    }
    line.claimed = true;
    vfs_api_bool(ctx, Ok(()))
}

pub(super) fn register(dispatch: &mut crate::WinCeDispatcher) {
    buffer::register(dispatch);
    dispatch.register_handler("coredll.dll", "InterruptInitialize", initialize);
    dispatch.register_handler("coredll.dll", "InterruptDone", done);
    dispatch.register_handler("coredll.dll", "InterruptDisable", disable);
    dispatch.register_handler("coredll.dll", "InterruptMask", mask);
    dispatch.register_handler("coredll.dll", "ResourceRequest", reserve);
    dispatch.register_handler("coredll.dll", "ResourceRelease", release);
}

fn update(
    ctx: &mut CallCtx<'_>,
    change: impl FnOnce(&mut ProbeInterrupt, &Events) -> Result<(), u32>,
) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(0)? != SYSINTR {
        return vfs_api_bool(ctx, Err(87));
    }
    let Some(interrupt) = ctx.kernel.ce_runtime.ne2000_probe.clone() else {
        return vfs_api_bool(ctx, Err(50));
    };
    let Ok(mut line) = interrupt.lock() else {
        return vfs_api_bool(ctx, Err(31));
    };
    if !line.claimed {
        return vfs_api_bool(ctx, Err(87));
    }
    vfs_api_bool(ctx, change(&mut line, &ctx.kernel.events))
}

fn reserve(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    resource_request(ctx, true)
}

fn release(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    resource_request(ctx, false)
}

fn resource_request(ctx: &mut CallCtx<'_>, reserve: bool) -> Result<DispatchOutcome, KernelError> {
    const RESMGR_IRQ: u32 = 1;
    if (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?) != (RESMGR_IRQ, ISA_IRQ, 1) {
        return vfs_api_bool(ctx, Err(50));
    }
    let Some(interrupt) = ctx.kernel.ce_runtime.ne2000_probe.clone() else {
        return vfs_api_bool(ctx, Err(50));
    };
    let Ok(mut line) = interrupt.lock() else {
        return vfs_api_bool(ctx, Err(31));
    };
    if !line.claimed || line.reserved == reserve || (!reserve && line.event.is_some()) {
        return vfs_api_bool(ctx, Err(87));
    }
    line.reserved = reserve;
    log::info!("IRQ {ISA_IRQ} reserve={reserve}");
    vfs_api_bool(ctx, Ok(()))
}

fn initialize(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(1)?;
    let key = event_key(ctx.kernel, handle);
    log::info!("IRQ event {handle:#x} initialized");
    update(ctx, |line, events| {
        if !line.reserved || !events.contains_key(&key) || line.event.is_some() {
            return Err(87);
        }
        line.event = Some(key);
        signal_if_pending(line, events);
        Ok(())
    })
}

fn done(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    update(ctx, |line, events| {
        line.pending_ack = false;
        signal_if_pending(line, events);
        Ok(())
    })
}

fn disable(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    update(ctx, |line, _| {
        line.event = None;
        line.pending_ack = false;
        Ok(())
    })
}

fn mask(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let masked = ctx.arg_u32(1)? != 0;
    update(ctx, |line, events| {
        line.masked = masked;
        signal_if_pending(line, events);
        Ok(())
    })
}

impl MmioDevice for Adapter {
    fn read(&mut self, offset: u32, width: usize) -> u64 {
        let Ok(mut device) = self.0.lock() else {
            return u64::MAX;
        };
        let value = match (offset, width) {
            (0..=0x1f, 1) => u64::from(device.device.read8(offset as u8)),
            (0x10, 2) => u64::from(device.device.read16_data()),
            _ => u64::MAX,
        };
        log::trace!("ne2000 read {width} {offset:#x}: {value:#x}");
        device.refresh_irq();
        value
    }

    fn write(&mut self, offset: u32, width: usize, value: u64) {
        let Ok(mut device) = self.0.lock() else {
            return;
        };
        log::trace!("ne2000 write {width} {offset:#x}: {value:#x}");
        match (offset, width) {
            (0..=0x1f, 1) => {
                if let Some(frame) = device.device.write8(offset as u8, value as u8) {
                    device.send(&frame);
                }
            }
            (0x10, 2) => device.device.write16_data(value as u16),
            _ => {}
        }
        device.refresh_irq();
    }
}
