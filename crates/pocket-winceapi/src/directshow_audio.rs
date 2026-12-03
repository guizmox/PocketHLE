//! DirectShow logarithmic controls use the existing per-stream stereo mixer.
//! PCM remains unscaled, so changes also affect samples already queued.
use super::*;

pub type MediaBalanceSnapshot = HashMap<u32, i32>;

fn channel_gain(attenuation: i32) -> u32 {
    if attenuation <= -10000 {
        0
    } else {
        (10f64.powf(f64::from(attenuation) / 2000.) * 65535.).round() as u32
    }
}
pub(super) fn apply(engine: &pocket_kernel::audio::AudioEngine, id: u32, m: &Movie) {
    let left = channel_gain(m.volume - m.balance.max(0));
    let right = channel_gain(m.volume + m.balance.min(0));
    engine.set_mas_volume(id, left | (right << 16));
}
pub(super) fn control(
    ctx: &mut CallCtx<'_>,
    id: u32,
    m: &mut Movie,
    slot: usize,
) -> Result<u32, KernelError> {
    if matches!(slot, 7 | 9) {
        let value = ctx.arg_u32(1)? as i32;
        let limit = if slot == 7 { 0 } else { 10000 };
        if !(-10000..=limit).contains(&value) {
            return Ok(0x80070057);
        }
        if slot == 7 {
            m.volume = value;
        } else {
            m.balance = value;
        }
        apply(&ctx.kernel.audio, id, m);
    } else {
        let out = ctx.arg_u32(1)?;
        if !crate::guest_memory::access(ctx, out, 4, pocket_cpu::Prot::WRITE)? {
            return Ok(0x80004003);
        }
        let value = if slot == 8 { m.volume } else { m.balance };
        ctx.cpu.write_mem(out, &value.to_le_bytes())?;
    }
    Ok(0)
}

pub fn capture_snapshot_media_balance() -> Result<MediaBalanceSnapshot, String> {
    MOVIES.with(|r| {
        let r = r.lock().map_err(|_| "DirectShow registry lock poisoned")?;
        Ok(r.iter()
            .filter(|(_, m)| m.balance != 0)
            .map(|(&id, m)| (id, m.balance))
            .collect())
    })
}
pub(crate) fn validate(
    saved: &MediaBalanceSnapshot,
    contains: impl Fn(&u32) -> bool,
) -> Result<(), String> {
    if saved.len() > 256
        || saved
            .iter()
            .any(|(id, balance)| !contains(id) || !(-10000..=10000).contains(balance))
    {
        return Err("invalid DirectShow balance checkpoint".into());
    }
    Ok(())
}
pub fn restore_snapshot_media_balance(
    saved: MediaBalanceSnapshot,
    kernel: &mut pocket_kernel::KernelState,
) -> Result<(), String> {
    MOVIES.with(|r| {
        let mut r = r.lock().map_err(|_| "DirectShow registry lock poisoned")?;
        validate(&saved, |id| r.contains_key(id))?;
        for (&id, m) in r.iter_mut() {
            m.balance = saved.get(&id).copied().unwrap_or_default();
            apply(&kernel.audio, id, m);
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
    use pocket_kernel::{Dispatcher, KernelState, Thunk};

    fn thunk(slot: usize) -> Thunk {
        let name = format!("ds_audio_{slot}");
        Thunk {
            thunk_va: 0x70000000,
            iat_va: 0,
            dll: "ole32.dll".into(),
            binding: pocket_pe::ImportBinding::Name(name.clone()),
            friendly_name: Some(name),
        }
    }
    fn setup() -> (StubCpu, KernelState, u32, u32, u32) {
        reset();
        let (mut cpu, mut k, d) = crate::mfc::tests::framework_setup();
        k.dynamic_exports.insert(
            pocket_kernel::OLE32_MODULE_HANDLE,
            d.dynamic_names("ole32.dll")
                .into_iter()
                .enumerate()
                .map(|(i, n)| (n, 0x70010000 + i as u32 * 0x20))
                .collect(),
        );
        let free = k.heap.free_bytes();
        let mut iid = 0x56a868b3u32.to_le_bytes().to_vec();
        iid.extend(TAIL);
        assert_eq!(
            create(
                &mut CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut k,
                    thunk: &thunk(7)
                },
                &iid,
                0x1100,
            )
            .unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        let object = cpu.read_u32_le(0x1100).unwrap();
        let root = cpu.read_u32_le(object + 8).unwrap();
        (cpu, k, object, root, free)
    }
    fn invoke(cpu: &mut StubCpu, k: &mut KernelState, object: u32, slot: usize, arg: u32) -> u32 {
        cpu.write_reg(ArmReg::R0, object).unwrap();
        cpu.write_reg(ArmReg::R1, arg).unwrap();
        let result = method(&mut CallCtx {
            cpu,
            kernel: k,
            thunk: &thunk(slot),
        })
        .unwrap();
        let DispatchOutcome::ReturnedR0(code) = result else {
            panic!("unexpected callback")
        };
        code
    }
    #[test]
    fn stereo_controls_change_queued_pcm_and_release_drops_transport_and_allocations() {
        let _gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let (mut cpu, mut k, object, root, free) = setup();
        let tap = k.audio.tap();
        tap.drain_into(&mut []);
        k.audio.queue_mas_samples(
            root,
            GuestFormat {
                sample_rate: 44100,
                channels: 2,
                bits_per_sample: 16,
            },
            &[12000; 16],
        );
        assert_eq!(invoke(&mut cpu, &mut k, object, 7, (-602i32) as u32), 0);
        let mut out = [0; 2];
        tap.drain_into(&mut out);
        assert!((5998..=6002).contains(&out[0]));
        assert_eq!(out[0], out[1]);
        assert_eq!(invoke(&mut cpu, &mut k, object, 9, 10000), 0);
        tap.drain_into(&mut out);
        assert_eq!(out[0], 0);
        assert!((5998..=6002).contains(&out[1]));
        assert_eq!(invoke(&mut cpu, &mut k, object, 9, (-10000i32) as u32), 0);
        tap.drain_into(&mut out);
        assert!((5998..=6002).contains(&out[0]));
        assert_eq!(out[1], 0);
        assert_eq!(invoke(&mut cpu, &mut k, object, 7, (-10000i32) as u32), 0);
        tap.drain_into(&mut out);
        assert_eq!(out, [0, 0]);
        assert_eq!(invoke(&mut cpu, &mut k, object, 2, 0), 0);
        assert_eq!(k.heap.free_bytes(), free);
        assert!(capture_snapshot_media_balance().unwrap().is_empty());
        // A new transport at a recycled address must not inherit the mute state.
        k.audio.queue_mas_samples(
            root,
            GuestFormat {
                sample_rate: 44100,
                channels: 2,
                bits_per_sample: 16,
            },
            &[12000; 2],
        );
        tap.drain_into(&mut out);
        assert_eq!(out, [12000, 12000]);
        k.audio.detach_mas_stream(root);
        reset();
    }
    #[test]
    fn control_errors_preserve_values_and_balance_restores_independently_of_graph_schema() {
        let _gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let (mut cpu, mut k, object, root, _) = setup();
        assert_eq!(invoke(&mut cpu, &mut k, object, 7, (-300i32) as u32), 0);
        assert_eq!(invoke(&mut cpu, &mut k, object, 9, 5000), 0);
        for (slot, value) in [(7, 1i32), (7, -10001), (9, -10001), (9, 10001)] {
            assert_eq!(
                invoke(&mut cpu, &mut k, object, slot, value as u32),
                0x80070057
            );
        }
        for (slot, value) in [(8, -300), (10, 5000)] {
            assert_eq!(invoke(&mut cpu, &mut k, object, slot, 0), 0x80004003);
            assert_eq!(invoke(&mut cpu, &mut k, object, slot, 0x1200), 0);
            assert_eq!(cpu.read_u32_le(0x1200).unwrap() as i32, value);
        }
        let graph = capture_graphs(Instant::now()).unwrap();
        let graph: HashMap<u32, GraphSnapshot> =
            serde_json::from_slice(&serde_json::to_vec(&graph).unwrap()).unwrap();
        let saved = capture_snapshot_media_balance().unwrap();
        assert_eq!(saved.get(&root), Some(&5000));
        let saved: MediaBalanceSnapshot =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        reset();
        restore_graphs(graph, &mut k).unwrap();
        restore_snapshot_media_balance(saved, &mut k).unwrap();
        assert_eq!(invoke(&mut cpu, &mut k, object, 10, 0x1200), 0);
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 5000);
        for invalid in [
            HashMap::from([(root, 10001)]),
            HashMap::from([(root + 1, 0)]),
        ] {
            assert!(restore_snapshot_media_balance(invalid, &mut k).is_err());
            assert_eq!(
                capture_snapshot_media_balance().unwrap().get(&root),
                Some(&5000)
            );
        }
        restore_snapshot_media_balance(HashMap::new(), &mut k).unwrap();
        assert!(capture_snapshot_media_balance().unwrap().is_empty());
        assert_eq!(invoke(&mut cpu, &mut k, object, 8, 0x1200), 0);
        assert_eq!(cpu.read_u32_le(0x1200).unwrap() as i32, -300);
        assert_eq!(invoke(&mut cpu, &mut k, object, 2, 0), 0);
        reset();
    }
}
