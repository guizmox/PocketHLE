//! Frozen full-session contract. See docs/SNAPSHOTS.md for cross-version checks.
use super::{tests::fixture, Emulator, ResumePoint, SessionSnapshot};
use pocket_cpu::regs::ArmReg;
use pocket_kernel::{controls::ControlClass, FrameAction, KernelState};

const OWNER: u32 = 0xdead_0001;
const PATH: &str = r"\RAM\checkpoint.txt";
const MESSAGES: [(u32, u32, u32, u32); 2] = [(OWNER, 0x401, 11, 12), (OWNER, 0x402, 21, 22)];

fn ram_guest() -> Emulator {
    use pocket_kernel::memory_division::MemoryDivision;
    let mut guest = fixture(3);
    assert!(guest.set_memory_division(Some(MemoryDivision::new(64 * 1024 * 1024, 4096).unwrap())));
    guest
}

fn capture() -> Vec<u8> {
    let mut source = ram_guest();
    source.cpu.write_reg(ArmReg::R0, 40).unwrap();
    let state = &mut source.process.as_mut().unwrap().state;
    state.activate_preserving_focus(OWNER);
    state.controls.focus = state.controls.create(
        OWNER,
        ControlClass::Edit,
        17,
        "draft".into(),
        0x50010004,
        1,
        1,
        100,
        20,
    );
    state.posted_messages.extend(MESSAGES);
    assert!(state.vfs.create_dir(r"\RAM"));
    let file = state.vfs.open_file(PATH, 3, 3, 2, false, 0).unwrap().handle;
    assert_eq!(state.vfs.write(file, b"saved"), Some(5));
    assert!(state.vfs.close(file));
    let mut bytes = Vec::new();
    SessionSnapshot::capture(
        source.cpu.as_mut(),
        source.process.as_mut().unwrap(),
        ResumePoint {
            main_entry: 0x11000,
            pc: 0x11004,
        },
    )
    .unwrap()
    .write(&mut bytes)
    .unwrap();
    bytes
}

fn assert_resume(bytes: &[u8]) {
    check_layout(bytes);
    let mut destination = ram_guest();
    let restored = destination
        .restore_snapshot(SessionSnapshot::read(bytes).unwrap())
        .unwrap();
    assert_eq!(restored.point.pc, 0x11004);
    assert_eq!(destination.cpu.read_reg(ArmReg::R0).unwrap(), 40);
    let state = &mut destination.process.as_mut().unwrap().state;
    assert_eq!(state.active_window(), OWNER);
    assert_ne!(state.controls.focus, OWNER);
    let child = state.controls.get(state.controls.focus).unwrap();
    assert_eq!(
        (child.parent, child.id, child.text.as_str()),
        (OWNER, 17, "draft")
    );
    assert_eq!(
        state.posted_messages.iter().copied().collect::<Vec<_>>(),
        MESSAGES
    );
    let file = state.vfs.open_file(PATH, 1, 3, 3, false, 0).unwrap().handle;
    let mut data = [0; 6];
    assert_eq!(state.vfs.read(file, &mut data), Some(5));
    assert_eq!(&data[..5], b"saved");
    assert!(state.vfs.close(file));
    // Replaying the entry MOV would return 5. Skipping the ADD would return 40.
    destination
        .run_restored(restored, &mut |_: &mut KernelState| FrameAction::Continue)
        .unwrap();
    assert_eq!(
        destination.process().unwrap().state.process_exit_code,
        Some(42)
    );
}

#[test]
fn current_session_resumes() {
    let bytes = capture();
    assert_resume(&bytes);
    if let Some(path) = std::env::var_os("POCKETHLE_EXPORT_TEST_SESSION") {
        use std::io::Write;
        std::fs::File::create_new(path)
            .unwrap()
            .write_all(&bytes)
            .unwrap();
    }
}

const FROZEN: &[u8] = include_bytes!("../tests/fixtures/session-v092.bin");

#[test]
fn frozen_session_resumes() {
    assert_resume(FROZEN);
}

// The session and WinCE record envelopes both use (u16, u16, u64).
// Keep expected wire IDs independent of the current writer's constants.
pub(super) fn check_layout(bytes: &[u8]) -> Vec<u16> {
    use pocket_snapshot::fields::visit;
    let mut ids = Vec::new();
    pocket_snapshot::read_stream(bytes, b"PHSECT01", |input| {
        visit(input, |section, body| {
            ids.push(section.id);
            match section.id {
                0x8003 => {
                    assert_eq!(section.version, 12);
                    let mut found = false;
                    visit(body, |record, data| {
                        if record.id == 0x881d {
                            assert_eq!((record.version, record.len), (1, 4));
                            found = true;
                        }
                        std::io::copy(data, &mut std::io::sink())?;
                        Ok(true)
                    })?;
                    assert!(found, "missing required active_window record");
                }
                0x8004 | 0x8006 => assert_eq!(section.version, 6),
                0x800c => assert_eq!(section.version, 3),
                _ => {}
            }
            std::io::copy(body, &mut std::io::sink())?;
            Ok(true)
        })
    })
    .unwrap();
    assert!(ids.contains(&0x8003) && ids.contains(&0x8004));
    ids
}

// Change a single header or prepend an unknown record. Recompress to exercise
// the complete reader, including the end of the zlib stream.
fn edited_archive(id: u16) -> Vec<u8> {
    let mut result = Vec::new();
    pocket_snapshot::read_stream(FROZEN, b"PHSECT01", |input| {
        let mut count = [0; 2];
        input.read_exact(&mut count)?;
        let count = u16::from_le_bytes(count);
        pocket_snapshot::write_stream(&mut result, b"PHSECT01", |out| {
            if id == 0x8004 {
                out.write_all(&count.to_le_bytes())?;
                for _ in 0..count {
                    let mut header = [0; 12];
                    input.read_exact(&mut header)?;
                    if header[..2] == id.to_le_bytes() {
                        header[2..4].copy_from_slice(&2u16.to_le_bytes());
                    }
                    out.write_all(&header)?;
                    let len = u64::from_le_bytes(header[4..].try_into().unwrap());
                    assert_eq!(
                        std::io::copy(&mut std::io::Read::take(&mut *input, len), out)?,
                        len
                    );
                }
            } else {
                out.write_all(&(count + 1).to_le_bytes())?;
                out.write_all(&id.to_le_bytes())?;
                out.write_all(&2u16.to_le_bytes())?;
                out.write_all(&3u64.to_le_bytes())?;
                out.write_all(b"abc")?;
                std::io::copy(input, out)?;
            }
            Ok(())
        })
    })
    .unwrap();
    result
}

#[test]
fn optional_section_preserves_the_continuation() {
    assert_resume(&edited_archive(35));
}

#[test]
fn invalid_archives_are_rejected_before_replacing_a_session() {
    let mut active = ram_guest();
    let restored = active
        .restore_snapshot(SessionSnapshot::read(FROZEN).unwrap())
        .unwrap();
    for (id, number) in [(0x8023, 35), (0x8004, 4)] {
        let bytes = edited_archive(id);
        let err = SessionSnapshot::read(bytes.as_slice()).err().unwrap();
        assert_eq!(
            err.to_string(),
            format!("unsupported required snapshot section {number} version 2")
        );
    }
    for end in [7, FROZEN.len() / 2, FROZEN.len() - 1] {
        assert!(SessionSnapshot::read(&FROZEN[..end]).is_err());
    }
    active
        .run_restored(restored, &mut |_: &mut KernelState| FrameAction::Continue)
        .unwrap();
    assert_eq!(active.process().unwrap().state.process_exit_code, Some(42));
}
