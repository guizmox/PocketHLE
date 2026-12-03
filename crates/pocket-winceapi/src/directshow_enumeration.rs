//! The shared FFmpeg graph is a single source/decoder/output filter. Enumerators
//! expose that actual pipeline, not invented native filters or another decoder.
use super::*;
const POINTER: u32 = 0x80004003;
const MEMORY: u32 = 0x8007000e;
const ENUM_IID: u32 = 0x56a86893;
const FILTER_IID: u32 = 0x56a86895;
pub(super) const MAX_OBJECTS: usize = 128;
fn key(object: u32) -> String {
    format!("enum:{object:08x}")
}
pub(super) fn saved_kind(key: &str, object: u32) -> bool {
    KINDS
        .iter()
        .any(|(known, _, _)| *known == key && *known != "enum")
        || key == self::key(object)
}
fn output(ctx: &mut CallCtx<'_>, pointer: u32, length: u32) -> bool {
    pointer != 0
        && ctx
            .cpu
            .check_guest_access(pointer, length, pocket_cpu::Prot::WRITE)
            .is_ok()
}
fn add_root(ctx: &mut CallCtx<'_>, id: u32) -> Result<(), KernelError> {
    let refs = ctx.cpu.read_u32_le(id + 4)?.saturating_add(1);
    ctx.cpu.write_mem(id + 4, &refs.to_le_bytes())?;
    Ok(())
}
fn decoder(ctx: &mut CallCtx<'_>, id: u32, m: &mut Movie) -> Result<u32, KernelError> {
    if m.path.is_none() {
        return Ok(0);
    }
    if let Some(pair) = m.objects.get("decoder") {
        return Ok(pair.0);
    }
    if m.objects.len() >= MAX_OBJECTS {
        return Ok(0);
    }
    let Some(pair) = allocate(ctx, id, "decoder")? else {
        return Ok(0);
    };
    m.objects.insert("decoder".into(), pair);
    Ok(pair.0)
}
fn create(
    ctx: &mut CallCtx<'_>,
    id: u32,
    m: &mut Movie,
    out: u32,
    cursor: u32,
) -> Result<u32, KernelError> {
    if !output(ctx, out, 4) {
        return Ok(POINTER);
    }
    ctx.cpu.write_mem(out, &[0; 4])?;
    let item = decoder(ctx, id, m)?;
    if m.path.is_some() && item == 0 || m.objects.len() >= MAX_OBJECTS {
        return Ok(MEMORY);
    }
    let Some(pair) = allocate(ctx, id, "enum")? else {
        return Ok(MEMORY);
    };
    ctx.cpu.write_mem(pair.0 + 12, &cursor.to_le_bytes())?;
    ctx.cpu.write_mem(pair.0 + 16, &item.to_le_bytes())?;
    m.objects.insert(key(pair.0), pair);
    add_root(ctx, id)?;
    ctx.cpu.write_mem(out, &pair.0.to_le_bytes())?;
    Ok(0)
}
pub(super) fn enum_key(object: u32) -> String {
    key(object)
}
pub(super) fn query(
    ctx: &mut CallCtx<'_>,
    id: u32,
    this: u32,
    k: &str,
) -> Result<Option<u32>, KernelError> {
    if k != "enum" && k != "decoder" {
        return Ok(None);
    }
    let iid = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    if !output(ctx, out, 4)
        || ctx
            .cpu
            .check_guest_access(iid, 16, pocket_cpu::Prot::READ)
            .is_err()
    {
        return Ok(Some(POINTER));
    }
    let bytes = ctx.cpu.read_mem(iid, 16)?;
    let code = u32::from_le_bytes(bytes[..4].try_into().unwrap());
    let own = bytes == UNKNOWN
        || (bytes[4..] == TAIL && code == if k == "enum" { ENUM_IID } else { FILTER_IID })
        || k == "decoder"
            && (bytes[4..] == TAIL && code == 0x56a86899
                || bytes == [0x0c, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    if !own {
        return Ok(Some(0x80004002));
    }
    add_root(ctx, id)?;
    if k == "enum" {
        let refs = ctx.cpu.read_u32_le(this + 4)?.saturating_add(1);
        ctx.cpu.write_mem(this + 4, &refs.to_le_bytes())?;
    }
    ctx.cpu.write_mem(out, &this.to_le_bytes())?;
    Ok(Some(0))
}
pub(super) fn method(
    ctx: &mut CallCtx<'_>,
    id: u32,
    m: &mut Movie,
    this: u32,
    k: &str,
    slot: usize,
) -> Result<Option<u32>, KernelError> {
    if (k == "graph" || k == "filtergraph") && slot == 5 {
        let out = ctx.arg_u32(1)?;
        return create(ctx, id, m, out, 0).map(Some);
    }
    if k == "decoder" {
        return match slot {
            12 => {
                let out = ctx.arg_u32(1)?;
                if !output(ctx, out, 260) {
                    return Ok(Some(POINTER));
                }
                let mut raw = [0u8; 260];
                for (i, c) in "PocketHLE FFmpeg pipeline".encode_utf16().enumerate() {
                    raw[i * 2..i * 2 + 2].copy_from_slice(&c.to_le_bytes());
                }
                raw[256..].copy_from_slice(&id.to_le_bytes());
                ctx.cpu.write_mem(out, &raw)?;
                add_root(ctx, id)?;
                Ok(Some(0))
            }
            // No external clock is installed: the existing audio/video clock owns timing.
            9 => {
                let out = ctx.arg_u32(1)?;
                if !output(ctx, out, 4) {
                    return Ok(Some(POINTER));
                }
                ctx.cpu.write_mem(out, &[0; 4])?;
                Ok(Some(0))
            }
            _ => Ok(None),
        };
    }
    if k != "enum" {
        return Ok(None);
    }
    if slot == 5 {
        let item = decoder(ctx, id, m)?;
        ctx.cpu.write_mem(this + 12, &[0; 4])?;
        ctx.cpu.write_mem(this + 16, &item.to_le_bytes())?;
        return Ok(Some(if m.path.is_some() && item == 0 {
            MEMORY
        } else {
            0
        }));
    }
    let item = ctx.cpu.read_u32_le(this + 16)?;
    let current = decoder(ctx, id, m)?;
    if item != current {
        return Ok(Some(0x80040203));
    }
    let cursor = ctx.cpu.read_u32_le(this + 12)?;
    if slot == 6 {
        let out = ctx.arg_u32(1)?;
        return create(ctx, id, m, out, cursor).map(Some);
    }
    let count = ctx.arg_u32(1)?;
    if count > 4096 {
        return Ok(Some(0x80070057));
    }
    let taken = u32::from(item != 0 && cursor == 0 && count != 0);
    if slot == 3 {
        let out = ctx.arg_u32(2)?;
        let fetched = ctx.arg_u32(3)?;
        if count != 0 && !output(ctx, out, count * 4)
            || fetched == 0 && count != 1
            || fetched != 0 && !output(ctx, fetched, 4)
        {
            return Ok(Some(POINTER));
        }
        if taken != 0 {
            ctx.cpu.write_mem(out, &item.to_le_bytes())?;
            add_root(ctx, id)?;
        }
        if fetched != 0 {
            ctx.cpu.write_mem(fetched, &taken.to_le_bytes())?;
        }
    } else if slot != 4 {
        return Ok(Some(0x80004001));
    }
    ctx.cpu
        .write_mem(this + 12, &cursor.saturating_add(taken).to_le_bytes())?;
    Ok(Some(u32::from(taken != count)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu, Prot};
    use pocket_kernel::KernelState;
    fn invoke(
        cpu: &mut StubCpu,
        k: &mut KernelState,
        d: &mut WinCeDispatcher,
        name: &str,
        args: &[u32],
    ) -> u32 {
        let DispatchOutcome::ReturnedR0(value) =
            crate::bluetooth::tests::call(cpu, k, d, "ole32.dll", name, args)
        else {
            panic!("unexpected callback");
        };
        value
    }
    #[test]
    fn independent_cursors_owned_interfaces_and_completed_pipeline_survive_cold_graph_restore() {
        let _gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let (mut cpu, mut k, mut d) = crate::bluetooth::tests::setup();
        cpu.map_region(0x50000000, 65536, Prot::READ | Prot::WRITE)
            .unwrap();
        let exports = k
            .dynamic_exports
            .entry(pocket_kernel::OLE32_MODULE_HANDLE)
            .or_default();
        let mut address = 0x70001000;
        for (name, _, slots) in KINDS {
            for slot in 0..slots {
                exports.insert(format!("ds_{name}_{slot}"), address);
                address += 16;
            }
        }
        let initial = k.heap.free_bytes();
        let mut iid = [0; 16];
        iid[..4].copy_from_slice(&0x56a868a9u32.to_le_bytes());
        iid[4..].copy_from_slice(&TAIL);
        cpu.write_mem(0x1400, &CLASS).unwrap();
        cpu.write_mem(0x1500, &iid).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                &mut d,
                "CoCreateInstance",
                &[0x1400, 0, 1, 0x1500, 0x1100]
            ),
            0
        );
        let root = cpu.read_u32_le(0x1100).unwrap();
        assert_eq!(
            invoke(&mut cpu, &mut k, &mut d, "ds_graph_5", &[root, 0x1100]),
            0
        );
        let empty = cpu.read_u32_le(0x1100).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                &mut d,
                "ds_enum_3",
                &[empty, 1, 0x1200, 0x1300]
            ),
            1
        );
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 0);
        let file =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/seeking.wmv");
        k.vfs.mount(r"\Media", file.parent().unwrap());
        MOVIES.with(|r| {
            let mut r = r.lock().unwrap();
            let m = r.get_mut(&root).unwrap();
            m.path = Some(file);
            m.guest_path = Some(r"\Media\seeking.wmv".into());
            m.ended = true;
            m.completed = true;
        });
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                &mut d,
                "ds_enum_3",
                &[empty, 1, 0x1200, 0x1300]
            ),
            0x80040203
        );
        assert_eq!(invoke(&mut cpu, &mut k, &mut d, "ds_enum_5", &[empty]), 0);
        assert_eq!(
            invoke(&mut cpu, &mut k, &mut d, "ds_enum_6", &[empty, 0x1100]),
            0
        );
        let cloned = cpu.read_u32_le(0x1100).unwrap();
        // Bad publication must not advance or AddRef the pipeline.
        let refs = cpu.read_u32_le(root + 4).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                &mut d,
                "ds_enum_3",
                &[empty, 2, 0xfffffff0, 0x1300]
            ),
            POINTER
        );
        assert_eq!(cpu.read_u32_le(root + 4).unwrap(), refs);
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                &mut d,
                "ds_enum_3",
                &[empty, 1, 0x1200, 0x1300]
            ),
            0
        );
        let filter = cpu.read_u32_le(0x1200).unwrap();
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 1);
        cpu.write_mem(0x1500, &UNKNOWN).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                &mut d,
                "ds_decoder_0",
                &[filter, 0x1500, 0x1100]
            ),
            0
        );
        assert_eq!(cpu.read_u32_le(0x1100).unwrap(), filter);
        invoke(&mut cpu, &mut k, &mut d, "ds_decoder_2", &[filter]);
        assert_eq!(
            invoke(&mut cpu, &mut k, &mut d, "ds_decoder_12", &[filter, 0x1700]),
            0
        );
        assert_eq!(cpu.read_u32_le(0x1800).unwrap(), root);
        invoke(&mut cpu, &mut k, &mut d, "ds_graph_2", &[root]); // QueryFilterInfo's reference
        let state = serde_json::to_vec(&capture_graphs(Instant::now()).unwrap()).unwrap();
        reset();
        restore_graphs(serde_json::from_slice(&state).unwrap(), &mut k).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                &mut d,
                "ds_enum_3",
                &[empty, 1, 0x1200, 0x1300]
            ),
            1
        );
        assert_eq!(
            invoke(
                &mut cpu,
                &mut k,
                &mut d,
                "ds_enum_3",
                &[cloned, 1, 0x1200, 0x1300]
            ),
            0
        );
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), filter);
        invoke(&mut cpu, &mut k, &mut d, "ds_decoder_2", &[filter]);
        invoke(&mut cpu, &mut k, &mut d, "ds_decoder_2", &[filter]);
        assert_eq!(invoke(&mut cpu, &mut k, &mut d, "ds_enum_2", &[empty]), 0);
        assert_eq!(invoke(&mut cpu, &mut k, &mut d, "ds_enum_2", &[cloned]), 0);
        assert_eq!(invoke(&mut cpu, &mut k, &mut d, "ds_graph_2", &[root]), 0);
        assert_eq!(k.heap.free_bytes(), initial);
        MOVIES.with(|r| assert!(r.lock().unwrap().is_empty()));
        cpu.write_reg(ArmReg::R0, 0).unwrap();
    }
}
