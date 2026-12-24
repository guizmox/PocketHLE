//! Scalar DirectShow notifications share graph ownership and the guest window
//! queue. Pointer-owning event payloads are not advertised without a lifetime ABI.
use super::*;
use std::collections::{HashMap, VecDeque};
pub type MediaEventSnapshot = HashMap<u32, Vec<[u32; 3]>>;
const LIMIT: usize = 256;
fn scalar(event: &[u32; 3]) -> bool {
    let [code, _, second] = *event;
    // EC_COMPLETE can carry an owned renderer IUnknown. Until that release
    // protocol exists, accept only the graph-level scalar form.
    if matches!(code, 1..=3) && second != 0 {
        return false;
    }
    matches!(code, 1..=3 | 8 | 0x0d | 0x21 | 0x49 | 0x50) || code >= 0x8000
}
pub(super) fn notify(ctx: &mut CallCtx<'_>, m: &mut Movie) -> Result<u32, KernelError> {
    let event = [ctx.arg_u32(1)?, ctx.arg_u32(2)?, ctx.arg_u32(3)?];
    if !scalar(&event) {
        return Ok(0x80004001);
    }
    if m.events.len() >= LIMIT {
        return Ok(0x8007000e);
    }
    if matches!(event[0], 1..=3) {
        m.completed = true;
        m.completion_code = event[0];
    }
    m.events.push_back(event);
    if m.notify != 0 && m.notify_msg != 0 && m.notify_flags == 0 {
        ctx.kernel
            .posted_messages
            .push_back((m.notify, m.notify_msg, 0, m.notify_param));
    }
    Ok(0)
}
pub(super) fn get_event(
    ctx: &mut CallCtx<'_>,
    id: u32,
    m: &mut Movie,
) -> Result<DispatchOutcome, KernelError> {
    let outputs = [ctx.arg_u32(1)?, ctx.arg_u32(2)?, ctx.arg_u32(3)?];
    if outputs.iter().any(|&p| {
        p == 0
            || ctx
                .cpu
                .check_guest_access(p, 4, pocket_cpu::Prot::WRITE)
                .is_err()
    }) {
        return Ok(DispatchOutcome::ReturnedR0(0x80004003));
    }
    update(ctx, id, m)?;

    let delivered = deliver(m, |values| {
        for (p, value) in outputs.into_iter().zip(values) {
            ctx.cpu.write_mem(p, &value.to_le_bytes())?;
        }
        Ok::<_, KernelError>(())
    })?;
    Ok(DispatchOutcome::ReturnedR0(if delivered {
        0
    } else {
        0x80004004
    }))
}

// Explicit notifications precede synthesized events. Consume exactly one,
// and only after every guest write has succeeded.
fn deliver<E>(m: &mut Movie, write: impl FnOnce([u32; 3]) -> Result<(), E>) -> Result<bool, E> {
    if let Some(event) = m.events.front().copied() {
        write(event)?;
        m.events.pop_front();
        if matches!(event[0], 1..=3) {
            m.completed = false;
        }
    } else if m.frame_ready_pending {
        write([0x49, 0, 0])?;
        m.frame_ready_pending = false;
    } else if m.completed {
        let status = if m.completion_code == 3 {
            0x80004005
        } else {
            0
        };
        write([m.completion_code, status, 0])?;
        m.completed = false;
    } else {
        return Ok(false);
    }
    Ok(true)
}

pub fn capture_snapshot_media_events() -> Result<MediaEventSnapshot, String> {
    MOVIES.with(|r| {
        let r = r.lock().map_err(|_| "DirectShow registry lock poisoned")?;
        Ok(r.iter()
            .filter(|(_, m)| !m.events.is_empty())
            .map(|(&id, m)| (id, m.events.iter().copied().collect()))
            .collect())
    })
}
pub(crate) fn validate(
    saved: &MediaEventSnapshot,
    contains: impl Fn(&u32) -> bool,
) -> Result<(), String> {
    if saved.len() > 256
        || saved.iter().any(|(id, events)| {
            !contains(id) || events.len() > LIMIT || events.iter().any(|e| !scalar(e))
        })
    {
        return Err("invalid DirectShow event checkpoint".into());
    }
    Ok(())
}
pub fn restore_snapshot_media_events(saved: MediaEventSnapshot) -> Result<(), String> {
    MOVIES.with(|r| {
        let mut r = r.lock().map_err(|_| "DirectShow registry lock poisoned")?;
        validate(&saved, |id| r.contains_key(id))?;
        for (id, m) in r.iter_mut() {
            m.events = VecDeque::from(saved.get(id).cloned().unwrap_or_default());
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::regs::ArmReg;

    #[test]
    fn failed_writes_preserve_event_order_and_completion_status() {
        let mut m = Movie::new();
        m.events.push_back([0x21, 17, 0]);
        m.frame_ready_pending = true;
        m.completed = true;
        m.completion_code = 3;
        for expected in [[0x21, 17, 0], [0x49, 0, 0], [3, 0x80004005, 0]] {
            assert_eq!(
                deliver(&mut m, |event| {
                    assert_eq!(event, expected);
                    Err(())
                }),
                Err(())
            );
            assert_eq!(
                deliver(&mut m, |event| {
                    assert_eq!(event, expected);
                    Ok::<_, ()>(())
                }),
                Ok(true)
            );
        }
        assert_eq!(
            deliver::<()>(&mut m, |_| panic!("duplicate event")),
            Ok(false)
        );
        m.events.push_back([1, 0, 0]);
        m.completed = true;
        assert_eq!(deliver(&mut m, |_| Ok::<_, ()>(())), Ok(true));
        assert!(!m.completed);
    }

    #[test]
    fn notifications_are_fifo_bounded_and_checkpointed_without_changing_the_graph_schema() {
        let _gate = TEST_GRAPH_GATE.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let (mut cpu, mut k, _) = crate::bluetooth::tests::setup();
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0x70001000,
            iat_va: 0,
            dll: "ole32.dll".into(),
            binding: pocket_pe::ImportBinding::Name("ds_sink_3".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut k,
            thunk: &thunk,
        };
        MOVIES.with(|r| {
            let mut r = r.lock().unwrap();
            let m = r.entry(1).or_insert_with(Movie::new);
            m.notify = 0xdead0001;
            m.notify_msg = 0x500;
            m.notify_param = 77;
            for i in 0..LIMIT {
                ctx.cpu.write_reg(ArmReg::R1, 0x21).unwrap();
                ctx.cpu.write_reg(ArmReg::R2, i as u32).unwrap();
                ctx.cpu.write_reg(ArmReg::R3, 0).unwrap();
                assert_eq!(notify(&mut ctx, m).unwrap(), 0);
            }
            assert_eq!(notify(&mut ctx, m).unwrap(), 0x8007000e);
            ctx.cpu.write_reg(ArmReg::R1, 0x18).unwrap();
            assert_eq!(notify(&mut ctx, m).unwrap(), 0x80004001); // Pointer-owning EC_OLE_EVENT.
            ctx.cpu.write_reg(ArmReg::R1, 1).unwrap();
            ctx.cpu.write_reg(ArmReg::R3, 0x1234).unwrap();
            assert_eq!(notify(&mut ctx, m).unwrap(), 0x80004001);
        });
        assert_eq!(ctx.kernel.posted_messages.len(), LIMIT);
        assert_eq!(ctx.kernel.posted_messages[0], (0xdead0001, 0x500, 0, 77));
        let saved = serde_json::to_vec(&capture_snapshot_media_events().unwrap()).unwrap();
        MOVIES.with(|r| r.lock().unwrap().get_mut(&1).unwrap().events.clear());
        restore_snapshot_media_events(serde_json::from_slice(&saved).unwrap()).unwrap();
        let invalid = HashMap::from([(2, vec![[0x21, 0, 0]])]);
        assert!(restore_snapshot_media_events(invalid).is_err());
        let invalid = HashMap::from([(1, vec![[1, 0, 0x1234]])]);
        assert!(validate(&invalid, |id| *id == 1).is_err());
        assert!(restore_snapshot_media_events(invalid).is_err());
        MOVIES.with(|r| {
            let mut r = r.lock().unwrap();
            let m = r.get_mut(&1).unwrap();
            for i in 0..LIMIT {
                ctx.cpu.write_reg(ArmReg::R1, 0x1100).unwrap();
                ctx.cpu.write_reg(ArmReg::R2, 0x1200).unwrap();
                ctx.cpu.write_reg(ArmReg::R3, 0x1300).unwrap();
                assert!(matches!(
                    get_event(&mut ctx, 1, m).unwrap(),
                    DispatchOutcome::ReturnedR0(0)
                ));
                assert_eq!(ctx.cpu.read_u32_le(0x1100).unwrap(), 0x21);
                assert_eq!(ctx.cpu.read_u32_le(0x1200).unwrap(), i as u32);
            }
            assert!(matches!(
                get_event(&mut ctx, 1, m).unwrap(),
                DispatchOutcome::ReturnedR0(0x80004004)
            ));
        });
        reset();
    }
}
