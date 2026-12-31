use super::*;
use crate::coredll::tests::dummy_thunk;
use pocket_cpu::stub::StubCpu;
use pocket_cpu::Cpu;
use pocket_kernel::test_support::fresh_kernel;

const NAME: u32 = 0x1000;
const READ: u32 = 0x1100;
const WRITE: u32 = 0x1140;
const BUFFER: u32 = 0x1200;
const COUNT: u32 = 0x1300;
const FLAGS: u32 = 0x1304;
const INFO: u32 = 0x1400;
const STACK: u32 = 0x1800;

struct Guest {
    cpu: StubCpu,
    kernel: KernelState,
}

impl Guest {
    fn new(kernel: KernelState) -> Self {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_reg(ArmReg::Sp, STACK).unwrap();
        let name: Vec<u8> = "Sound\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(NAME, &name).unwrap();
        for (address, read) in [(READ, 1u32), (WRITE, 0)] {
            let options: Vec<u8> = [20, 0, 1, 8, read]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            cpu.write_mem(address, &options).unwrap();
        }
        cpu.write_mem(INFO, &28u32.to_le_bytes()).unwrap();
        Self { cpu, kernel }
    }

    /// Returns the result and the last error.
    fn call(&mut self, handler: crate::Handler, args: &[u32]) -> (u32, u32) {
        let (outcome, error) = self.dispatch(handler, args);
        let DispatchOutcome::ReturnedR0(result) = outcome else {
            panic!("the call blocked")
        };
        (result, error)
    }

    fn dispatch(&mut self, handler: crate::Handler, args: &[u32]) -> (DispatchOutcome, u32) {
        for (index, &value) in args.iter().enumerate() {
            match [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3].get(index) {
                Some(&register) => self.cpu.write_reg(register, value).unwrap(),
                None => self
                    .cpu
                    .write_mem(STACK + (index as u32 - 4) * 4, &value.to_le_bytes())
                    .unwrap(),
            }
        }
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut self.cpu,
            thunk: &thunk,
            kernel: &mut self.kernel,
        };
        set_thread_error(&mut ctx, 0);
        let result = handler(&mut ctx).unwrap();
        let DispatchOutcome::ReturnedR0(error) = get_last_error(&mut ctx).unwrap() else {
            unreachable!()
        };
        (result, error)
    }

    fn write(&mut self, queue: u32, bytes: &[u8], flags: u32) -> (u32, u32) {
        self.cpu.write_mem(BUFFER, bytes).unwrap();
        self.call(
            write_msg_queue,
            &[queue, BUFFER, bytes.len() as u32, 0, flags],
        )
    }

    fn read(&mut self, queue: u32, size: u32) -> (u32, u32) {
        self.call(read_msg_queue, &[queue, BUFFER, size, COUNT, 0, FLAGS])
    }
}

#[test]
fn a_named_queue_connects_a_parent_and_its_child_process() {
    let mut parent = Guest::new(fresh_kernel());
    let (reader, error) = parent.call(create_msg_queue, &[NAME, READ]);
    assert!(reader != 0 && error == 0);

    let (process, _) = parent.kernel.object_handles.new_child().unwrap();
    let context = parent.kernel.child_handle_context(process).unwrap();
    let mut child = Guest::new(fresh_kernel());
    child.kernel.attach_handle_context(context).unwrap();
    // The peer recognizes an existing queue by the last error.
    let (writer, error) = child.call(create_msg_queue, &[NAME, WRITE]);
    assert!(writer != 0);
    assert_eq!(error, 183);

    assert_eq!(parent.read(reader, 8), (0, 1460));
    assert_eq!(child.write(writer, &[0; 9], 0), (0, 122));
    assert_eq!(child.write(writer, b"play", 1), (1, 0));
    assert_eq!(child.write(writer, b"more", 0), (0, 1460));
    assert!(waitable_is_signalled(&parent.kernel, reader));
    assert!(!waitable_is_signalled(&child.kernel, writer));
    assert_eq!(parent.read(reader, 2), (0, 122));
    assert_eq!(parent.read(reader, 8), (1, 0));
    assert_eq!(parent.cpu.read_mem(BUFFER, 4).unwrap(), b"play");
    assert_eq!(parent.cpu.read_u32_le(COUNT).unwrap(), 4);
    assert_eq!(parent.cpu.read_u32_le(FLAGS).unwrap(), 1);

    // Each end works in one direction only.
    assert_eq!(parent.write(reader, b"x", 0), (0, 87));
    assert_eq!(child.read(writer, 8), (0, 87));

    drop(child);
    assert_eq!(parent.read(reader, 8), (0, 233));
}

#[test]
fn an_unnamed_queue_opens_by_handle_and_reports_its_layout() {
    let mut guest = Guest::new(fresh_kernel());
    let (writer, _) = guest.call(create_msg_queue, &[0, WRITE]);
    assert_eq!(guest.write(writer, b"x", 0), (0, 233));
    let process = pocket_kernel::CE_CURRENT_PROCESS_HANDLE;
    let (reader, _) = guest.call(open_msg_queue, &[process, writer, READ]);
    assert!(reader != 0);
    assert_eq!(guest.call(open_msg_queue, &[process, 77, READ]), (0, 6));
    assert_eq!(guest.write(writer, b"x", 0), (1, 0));
    assert_eq!(guest.call(get_msg_queue_info, &[reader, INFO]), (1, 0));
    let info = guest.cpu.read_mem(INFO, 28).unwrap();
    let expected: Vec<u8> = [28u32, 0, 1, 8, 1, 1, 0x0001_0001]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    assert_eq!(info, expected);
    assert_eq!(guest.read(reader, 8), (1, 0));
    assert_eq!(guest.call(close_msg_queue, &[writer]), (1, 0));
    assert_eq!(guest.call(close_msg_queue, &[writer]), (0, 6));
    assert_eq!(guest.read(reader, 8), (0, 233));
}

#[test]
fn invalid_options_and_names_leave_the_namespace_untouched() {
    let mut guest = Guest::new(fresh_kernel());
    let process = pocket_kernel::CE_CURRENT_PROCESS_HANDLE;
    let (writer, _) = guest.call(create_msg_queue, &[0, WRITE]);
    guest.cpu.write_mem(0x1ffc, &20u32.to_le_bytes()).unwrap();
    for ptr in [0, 0x1ffc, 0x2000, u32::MAX - 3] {
        assert_eq!(guest.call(create_msg_queue, &[NAME, ptr]), (0, 87));
        assert_eq!(guest.call(open_msg_queue, &[process, writer, ptr]), (0, 87));
    }
    for size in [0u32, 16, 24] {
        guest.cpu.write_mem(READ, &size.to_le_bytes()).unwrap();
        assert_eq!(guest.call(create_msg_queue, &[NAME, READ]), (0, 87));
        assert_eq!(
            guest.call(open_msg_queue, &[process, writer, READ]),
            (0, 87)
        );
    }
    guest.cpu.write_mem(READ, &20u32.to_le_bytes()).unwrap();
    guest.cpu.write_mem(NAME, &0xd800u16.to_le_bytes()).unwrap();
    for ptr in [NAME, 0x2000, u32::MAX] {
        assert_eq!(guest.call(create_msg_queue, &[ptr, READ]), (0, 87));
    }
    assert_eq!(guest.call(open_msg_queue, &[process, 77, READ]), (0, 6));
    guest.cpu.write_mem(READ + 12, &[0; 4]).unwrap();
    assert_eq!(guest.call(create_msg_queue, &[0, READ]), (0, 87));
    // Open uses the original capacity and only takes the new access direction.
    assert_eq!(
        guest.call(open_msg_queue, &[process, writer, READ]),
        (writer + 1, 0)
    );
    assert_eq!(guest.kernel.msg_queues.len(), 2);
}

#[test]
fn queue_info_validates_size_before_writing_and_preserves_guards() {
    let mut guest = Guest::new(fresh_kernel());
    let (reader, _) = guest.call(create_msg_queue, &[0, READ]);
    guest.cpu.write_mem(INFO - 4, &[0xa5; 36]).unwrap();
    for size in [0u32, 24, 32] {
        guest.cpu.write_mem(INFO, &size.to_le_bytes()).unwrap();
        let before = guest.cpu.read_mem(INFO - 4, 36).unwrap();
        assert_eq!(guest.call(get_msg_queue_info, &[reader, INFO]), (0, 87));
        assert_eq!(guest.cpu.read_mem(INFO - 4, 36).unwrap(), before);
    }
    guest.cpu.write_mem(0x1ffc, &28u32.to_le_bytes()).unwrap();
    assert_eq!(guest.call(get_msg_queue_info, &[reader, 0x1ffc]), (0, 87));
    guest.cpu.write_mem(INFO, &28u32.to_le_bytes()).unwrap();
    assert_eq!(guest.call(get_msg_queue_info, &[reader, INFO]), (1, 0));
    for ptr in [INFO - 4, INFO + 28] {
        assert_eq!(guest.cpu.read_mem(ptr, 4).unwrap(), [0xa5; 4]);
    }
}

#[test]
fn retired_process_handles_cannot_reopen_a_live_queue() {
    let mut parent = Guest::new(fresh_kernel());
    let (process, _) = parent.kernel.object_handles.new_child().unwrap();
    parent.kernel.object_handles.bind(
        process,
        pocket_kernel::handles::HandleObject::ChildProcess(process),
    );
    let context = parent.kernel.child_handle_context(process).unwrap();
    let mut child = Guest::new(fresh_kernel());
    child.kernel.attach_handle_context(context).unwrap();
    let (writer, _) = child.call(create_msg_queue, &[0, WRITE]);
    let (reader, _) = parent.call(open_msg_queue, &[process, writer, READ]);
    assert_ne!(reader, 0);
    assert_eq!(child.write(writer, b"last", 0), (1, 0));
    child.kernel.record_process_exit(0);
    assert_eq!(
        parent.call(open_msg_queue, &[process, writer, READ]),
        (0, 6)
    );
    assert_eq!(parent.read(reader, 8), (1, 0));
    assert_eq!(parent.cpu.read_mem(BUFFER, 4).unwrap(), b"last");
    assert_eq!(parent.read(reader, 8), (0, 233));
    drop(child);
    assert_eq!(
        parent.call(open_msg_queue, &[process, writer, READ]),
        (0, 6)
    );
}

#[test]
fn retry_preserves_the_original_deadline_and_cleans_up_on_completion() {
    let mut guest = Guest::new(fresh_kernel());
    let (reader, _) = guest.call(create_msg_queue, &[NAME, READ]);
    let (writer, _) = guest.call(create_msg_queue, &[NAME, WRITE]);
    let key = (0, dummy_thunk().thunk_va, STACK);
    let mut args = [reader, BUFFER, 8, COUNT, 60000, FLAGS];
    let retry = DispatchOutcome::JumpTo(key.1);
    assert_eq!(guest.dispatch(read_msg_queue, &args).0, retry);
    let deadline = guest.kernel.wait_deadlines[&key];
    assert_eq!(guest.dispatch(read_msg_queue, &args).0, retry);
    assert_eq!(guest.kernel.wait_deadlines[&key], deadline);
    // Force expiry without sleeping or depending on host scheduling.
    guest.kernel.wait_deadlines.insert(key, 0);
    assert_eq!(guest.call(read_msg_queue, &args), (0, ERROR_TIMEOUT));
    assert!(guest.kernel.wait_deadlines.is_empty());

    assert_eq!(guest.dispatch(read_msg_queue, &args).0, retry);
    guest.kernel.msg_queues[&writer]
        .push(vec![42], false)
        .unwrap();
    assert_eq!(guest.call(read_msg_queue, &args), (1, 0));
    assert!(guest.kernel.wait_deadlines.is_empty());

    args[4] = u32::MAX;
    assert_eq!(guest.dispatch(read_msg_queue, &args).0, retry);
    assert!(guest.kernel.wait_deadlines.is_empty());
    assert!(guest.kernel.close_message_queue(writer));
    assert_eq!(
        guest.call(read_msg_queue, &args),
        (0, ERROR_PIPE_NOT_CONNECTED)
    );
    assert_eq!(
        guest
            .dispatch(read_msg_queue, &[reader, BUFFER, 8, COUNT, 0, FLAGS])
            .1,
        ERROR_PIPE_NOT_CONNECTED
    );
}
