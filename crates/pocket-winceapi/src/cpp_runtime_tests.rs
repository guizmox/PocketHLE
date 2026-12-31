use super::*;
use crate::bluetooth::tests::{call, setup};
use pocket_cpu::stub::StubCpu;
use pocket_kernel::Dispatcher;
use pocket_pe::ImportSymbol;

struct Guest {
    cpu: StubCpu,
    kernel: KernelState,
    dispatcher: WinCeDispatcher,
}
impl Guest {
    fn new() -> Self {
        let (mut cpu, mut kernel, dispatcher) = setup();
        cpu.map_region(0x5000_0000, 0x1_0000, Prot::READ | Prot::WRITE)
            .unwrap();
        let exports = dispatcher
            .dynamic_names(DLL)
            .into_iter()
            .enumerate()
            .map(|(i, name)| (name, 0x7001_0000 + i as u32 * 32))
            .collect();
        kernel.dynamic_exports.insert(1, exports);
        Self {
            cpu,
            kernel,
            dispatcher,
        }
    }
    fn outcome(&mut self, name: &str, args: &[u32]) -> DispatchOutcome {
        call(
            &mut self.cpu,
            &mut self.kernel,
            &mut self.dispatcher,
            DLL,
            name,
            args,
        )
    }
    fn call(&mut self, name: &str, args: &[u32]) -> u32 {
        let DispatchOutcome::ReturnedR0(value) = self.outcome(name, args) else {
            panic!("{name} did not return")
        };
        value
    }
    fn put(&mut self, address: u32, words: &[u32]) {
        let bytes: Vec<u8> = words.iter().copied().flat_map(u32::to_le_bytes).collect();
        self.cpu.write_mem(address, &bytes).unwrap();
    }
    fn word(&mut self, address: u32) -> u32 {
        self.cpu.read_u32_le(address).unwrap()
    }
    fn string(&mut self, address: u32) -> String {
        let bytes = self.cpu.read_mem(address, 32).unwrap();
        String::from_utf8(bytes.split(|&b| b == 0).next().unwrap().to_vec()).unwrap()
    }
    fn type_descriptor(&mut self, address: u32, name: &str) {
        self.put(address, &[0, 0]);
        self.cpu.write_mem(address + 8, name.as_bytes()).unwrap();
        self.cpu
            .write_mem(address + 8 + name.len() as u32, &[0])
            .unwrap();
    }
}

const LEFT: u32 = 0x1000;
const RIGHT: u32 = 0x1040;
const VIRTUAL: u32 = 0x1080;
const DERIVED: u32 = 0x10c0;
const OTHER: u32 = 0x1100;
const RIGHT_COPY: u32 = 0x1140;
const OBJECT: u32 = 0x2000;

/// `class Derived : Left, Right, virtual Virtual`. Right is at offset 8, the
/// virtual base table pointer at 12 and Virtual at 20.
fn classes(guest: &mut Guest) {
    for (address, name) in [
        (LEFT, ".?AVLeft@@"),
        (RIGHT, ".?AVRight@@"),
        (VIRTUAL, ".?AUVirtual@Space@@"),
        (DERIVED, ".?AVDerived@@"),
        (OTHER, ".?AVOther@@"),
        (RIGHT_COPY, ".?AVRight@@"),
    ] {
        guest.type_descriptor(address, name);
    }
    guest.put(0x1200, &[DERIVED, 3, 0, u32::MAX, 0, 0]);
    guest.put(0x1220, &[LEFT, 0, 0, u32::MAX, 0, 0]);
    guest.put(0x1240, &[RIGHT, 0, 8, u32::MAX, 0, 0]);
    guest.put(0x1260, &[VIRTUAL, 0, 0, 12, 4, 0]);
    guest.put(0x1280, &[0x1200, 0x1220, 0x1240, 0x1260]);
    guest.put(0x12a0, &[0, 3, 4, 0x1280]);
    // One locator per vtable of the object, each before its vtable.
    guest.put(0x12c0, &[0, 0, 0, DERIVED, 0x12a0]);
    guest.put(0x12e0, &[0, 8, 0, DERIVED, 0x12a0]);
    guest.put(0x1300, &[0, 20, 0, DERIVED, 0x12a0]);
    guest.put(0x1320, &[0x12c0, 0]);
    guest.put(0x1330, &[0x12e0, 0]);
    guest.put(0x1340, &[0x1300, 0]);
    guest.put(0x1350, &[0, 8]);
    guest.put(OBJECT, &[0x1324, 0, 0x1334, 0x1350, 0, 0x1344]);
}

#[test]
fn dynamic_cast_reaches_bases_siblings_and_virtual_bases() {
    let mut guest = Guest::new();
    classes(&mut guest);
    for (from, source) in [(OBJECT, LEFT), (OBJECT + 8, RIGHT), (OBJECT + 20, VIRTUAL)] {
        for (target, expected) in [
            (DERIVED, OBJECT),
            (LEFT, OBJECT),
            (RIGHT, OBJECT + 8),
            // The same class described by another image.
            (RIGHT_COPY, OBJECT + 8),
            (VIRTUAL, OBJECT + 20),
            (OTHER, 0),
        ] {
            assert_eq!(
                guest.call("__RTDynamicCast", &[from, 0, source, target, 0]),
                expected
            );
        }
        assert_eq!(guest.call("__RTCastToVoid", &[from]), OBJECT);
        assert_eq!(guest.call("__RTtypeid", &[from]), DERIVED);
    }
    assert_eq!(guest.call("__RTDynamicCast", &[0, 0, LEFT, DERIVED, 1]), 0);
}

#[test]
fn a_failed_reference_cast_throws_a_catchable_bad_cast() {
    let mut guest = Guest::new();
    classes(&mut guest);
    let outcome = guest.outcome("__RTDynamicCast", &[OBJECT, 0, LEFT, OTHER, 1]);
    let throw = guest.kernel.dynamic_exports[&1][THROW];
    assert_eq!(outcome, DispatchOutcome::JumpTo(throw));
    let object = guest.cpu.read_reg(ArmReg::R0).unwrap();
    let info = guest.cpu.read_reg(ArmReg::R1).unwrap();
    let message = guest.call(WHAT, &[object]);
    assert_eq!(guest.string(message), "Bad dynamic_cast!");
    let list = guest.word(info + 12);
    let names: Vec<_> = (0..guest.word(list))
        .map(|i| {
            let catchable = guest.word(list + 4 + i * 4);
            let descriptor = guest.word(catchable + 4);
            guest.string(descriptor + 8)
        })
        .collect();
    assert_eq!(names, [".?AVbad_cast@std@@", ".?AVexception@std@@"]);
    guest.outcome("__RTtypeid", &[0]);
    let info = guest.cpu.read_reg(ArmReg::R1).unwrap();
    let list = guest.word(info + 12);
    let first = guest.word(list + 4);
    let descriptor = guest.word(first + 4);
    assert_eq!(guest.string(descriptor + 8), ".?AVbad_typeid@std@@");
}

#[test]
fn exceptions_own_their_message_through_copies() {
    let mut guest = Guest::new();
    guest.cpu.write_mem(0x3000, b"disk full\0").unwrap();
    let (first, second) = (0x2100, 0x2120);
    guest.call("??0exception@std@@QAA@PBD@Z", &[first, 0x3000]);
    let free = guest.kernel.heap.free_bytes();
    guest.call(EXCEPTION_COPY, &[second, first]);
    guest.call(EXCEPTION_DTOR, &[first]);
    let message = guest.call(WHAT, &[second]);
    assert_eq!(guest.string(message), "disk full");
    assert_eq!(guest.kernel.heap.free_bytes(), free);

    // Guest code calls both through the vtable: destructor, then what().
    let vtable = guest.word(second);
    let exports = &guest.kernel.dynamic_exports[&1];
    let expected = [exports[DELETE_EXCEPTION], exports[WHAT]];
    assert_eq!([guest.word(vtable), guest.word(vtable + 4)], expected);

    guest.call("??0exception@std@@QAA@XZ", &[first]);
    guest.call("??4exception@std@@QAAAAV01@ABV01@@Z", &[second, first]);
    let message = guest.call(WHAT, &[second]);
    assert_eq!(guest.string(message), "Unknown exception");
}

#[test]
fn type_info_compares_and_names_types() {
    let mut guest = Guest::new();
    classes(&mut guest);
    assert_eq!(
        guest.call("??8type_info@@QBAHABV0@@Z", &[RIGHT, RIGHT_COPY]),
        1
    );
    assert_eq!(guest.call("??9type_info@@QBAHABV0@@Z", &[RIGHT, LEFT]), 1);
    assert_eq!(
        guest.call("?before@type_info@@QBAHABV1@@Z", &[LEFT, RIGHT]),
        1
    );
    assert_eq!(
        guest.call("?before@type_info@@QBAHABV1@@Z", &[RIGHT, LEFT]),
        0
    );
    let name = guest.call("?name@type_info@@QBAPBDXZ", &[VIRTUAL]);
    assert_eq!(guest.string(name), "struct Space::Virtual");
    assert_eq!(guest.call("?name@type_info@@QBAPBDXZ", &[VIRTUAL]), name);
    let raw = guest.call("?raw_name@type_info@@QBAPBDXZ", &[VIRTUAL]);
    assert_eq!(guest.string(raw), ".?AUVirtual@Space@@");
    assert_eq!(readable_name(".H").as_deref(), Some("int"));
    assert_eq!(readable_name(".?AV?$list@H@@"), None);
}

#[test]
fn vtable_imports_receive_data_not_function_stubs() {
    let mut guest = Guest::new();
    for (slot, ordinal) in [(0x3000, 1579), (0x3004, 1580)] {
        guest.kernel.image_imports.push(ImportSymbol {
            dll: "COREDLL.dll".into(),
            binding: ImportBinding::Ordinal(ordinal),
            iat_va: slot,
        });
    }
    bind_data_imports(&guest.dispatcher, &mut guest.cpu, &mut guest.kernel).unwrap();
    let exports = guest.kernel.dynamic_exports[&1].clone();
    let (exception, type_info) = (guest.word(0x3000), guest.word(0x3004));
    assert_eq!(guest.word(exception + 4), exports[WHAT]);
    assert_eq!(guest.word(type_info), exports[DELETE_TYPE_INFO]);
    guest.put(0x3010, &[exception, 0, 0]);
    let descriptor = guest.call("__RTtypeid", &[0x3010]);
    assert_eq!(guest.string(descriptor + 8), ".?AVexception@std@@");
    assert_eq!(guest.word(descriptor), type_info);
    let meta = guest.call("__RTtypeid", &[descriptor]);
    assert_eq!(guest.string(meta + 8), ".?AVtype_info@@");
    assert_eq!(guest.call("__RTtypeid", &[meta]), meta);
}

#[test]
fn windows_mobile_ordinals_reach_their_handlers() {
    let dispatcher = WinCeDispatcher::new();
    for (ordinal, name) in [
        (1561, "__RTDynamicCast"),
        (1575, WHAT),
        (1825, "SetStretchBltMode"),
        (1868, "StringCchCopyNExW"),
    ] {
        assert_eq!(crate::ordinals::lookup(DLL, ordinal).as_deref(), Some(name));
        assert!(dispatcher
            .by_name
            .contains_key(&(DLL.to_string(), name.to_string())));
    }
}

#[test]
fn private_type_info_copies_are_not_advertised() {
    let dispatcher = WinCeDispatcher::new();
    for ordinal in [1568, 1569] {
        assert!(!dispatcher.supports_import(DLL, &ImportBinding::Ordinal(ordinal)));
    }
}

#[test]
fn source_type_address_and_vf_delta_must_agree() {
    let mut guest = Guest::new();
    classes(&mut guest);
    for (delta, source, expected) in [
        (0, LEFT, 0),
        (8, LEFT, OBJECT),
        (0, RIGHT_COPY, OBJECT),
        (8, RIGHT, 0),
    ] {
        assert_eq!(
            guest.call("__RTDynamicCast", &[OBJECT + 8, delta, source, DERIVED, 0]),
            expected
        );
    }
}

#[test]
fn repeated_inaccessible_and_shared_bases_have_distinct_results() {
    let mut guest = Guest::new();
    classes(&mut guest);
    let args = [OBJECT, 0, LEFT, RIGHT, 0];
    for flags in [1, 2, 4, 8] {
        guest.put(0x1240 + 20, &[flags]);
        assert_eq!(guest.call("__RTDynamicCast", &args), 0);
    }
    guest.put(0x1240 + 20, &[0]);
    guest.put(0x1260, &[RIGHT_COPY]);
    assert_eq!(guest.call("__RTDynamicCast", &args), 0);
    let throw = guest.kernel.dynamic_exports[&1][THROW];
    assert_eq!(
        guest.outcome("__RTDynamicCast", &[OBJECT, 0, LEFT, RIGHT, 1]),
        DispatchOutcome::JumpTo(throw)
    );
    // Both branches now reach the same virtual Right subobject.
    guest.put(0x1240, &[RIGHT, 0, 0, 12, 4, 0]);
    assert_eq!(guest.call("__RTDynamicCast", &args), OBJECT + 20);
}

impl Guest {
    fn dispatch_at(&mut self, name: &str, address: u32) -> Result<DispatchOutcome, KernelError> {
        let thunk = pocket_kernel::Thunk {
            thunk_va: address,
            iat_va: 0,
            dll: DLL.into(),
            binding: ImportBinding::Name(name.into()),
            friendly_name: Some(name.into()),
        };
        self.dispatcher
            .dispatch(&mut self.cpu, &thunk, &mut self.kernel)
    }
}

#[test]
fn unreadable_metadata_never_supplies_a_zero_displacement() {
    let mut guest = Guest::new();
    classes(&mut guest);
    for (index, value) in [OBJECT, 0, LEFT, VIRTUAL].into_iter().enumerate() {
        guest.cpu.write_arg(index as u8, value).unwrap();
    }
    guest.put(0x4000, &[0]);
    for (address, value) in [
        (OBJECT + 12, 0),
        (OBJECT + 12, 0xffff_fffc),
        (0x12a8, MAX_BASES + 1),
    ] {
        guest.put(address, &[value]);
        assert!(guest.dispatch_at("__RTDynamicCast", 0x70000000).is_err());
        classes(&mut guest);
    }
    guest.put(0x12c8, &[OBJECT + 4]);
    assert!(matches!(
        guest.outcome("__RTCastToVoid", &[OBJECT]),
        DispatchOutcome::JumpTo(_)
    ));
}

#[test]
fn image_ordinals_replace_the_bundled_vtable_slots() {
    let mut guest = Guest::new();
    guest
        .dispatcher
        .set_system_ordinals(std::sync::Arc::new(std::collections::HashMap::from([(
            DLL.to_owned(),
            std::collections::HashMap::from([
                (1579, "GetTickCount".to_owned()),
                (9999, "??_7type_info@@6B@".to_owned()),
            ]),
        )])));
    guest.put(0x3000, &[12, 34, 56]);
    for (iat_va, ordinal) in [(0x3000, 1579), (0x3004, 1580), (0x3008, 9999)] {
        guest.kernel.image_imports.push(ImportSymbol {
            dll: DLL.into(),
            binding: ImportBinding::Ordinal(ordinal),
            iat_va,
        });
    }
    bind_data_imports(&guest.dispatcher, &mut guest.cpu, &mut guest.kernel).unwrap();
    assert_eq!(guest.word(0x3000), 12);
    assert_eq!(guest.word(0x3004), 34);
    let table = guest.word(0x3008);
    assert_eq!(
        guest.word(table),
        guest.kernel.dynamic_exports[&1][DELETE_TYPE_INFO]
    );
    guest.kernel.dynamic_exports.clear();
    assert!(bind_data_imports(&guest.dispatcher, &mut guest.cpu, &mut guest.kernel).is_err());
}

#[test]
fn nested_throws_keep_independent_objects_until_cleanup() {
    let mut guest = Guest::new();
    classes(&mut guest);
    guest.call("??0exception@std@@QAA@XZ", &[0x2100]);
    let free = guest.kernel.heap.free_bytes();
    guest.outcome("__RTDynamicCast", &[OBJECT, 0, LEFT, OTHER, 1]);
    let outer = guest.cpu.read_reg(ArmReg::R0).unwrap();
    let info = guest.cpu.read_reg(ArmReg::R1).unwrap();
    assert_eq!(
        guest.word(info + 4),
        guest.kernel.dynamic_exports[&1][DESTROY_THROWN]
    );
    let message = guest.call(WHAT, &[outer]);
    guest.outcome("__RTtypeid", &[0]);
    let inner = guest.cpu.read_reg(ArmReg::R0).unwrap();
    assert_ne!(outer, inner);
    guest.call(DESTROY_THROWN, &[inner]);
    assert_eq!(guest.call(WHAT, &[outer]), message);
    assert_eq!(guest.string(message), "Bad dynamic_cast!");
    guest.call(DESTROY_THROWN, &[outer]);
    assert_eq!(guest.kernel.heap.free_bytes(), free);
}

/// Drive the actual CE language handler through its guest continuations.
/// The synthetic function has one cleanup and a typed catch.
#[test]
fn unwind_cleanup_precedes_the_catch_and_final_destruction() {
    for by_reference in [false, true] {
        for catch_base in [false, true] {
            check_catch(by_reference, catch_base);
        }
    }
}

fn check_catch(by_reference: bool, catch_base: bool) {
    use crate::guest_callbacks::WINCE;
    let mut guest = Guest::new();
    classes(&mut guest);
    guest.cpu.map_region(0x6000, 0x1000, Prot::ALL).unwrap();
    guest
        .cpu
        .map_region(0x70010000, 0x100000, Prot::ALL)
        .unwrap();
    guest.call("??0exception@std@@QAA@XZ", &[0x2100]);
    let free = guest.kernel.heap.free_bytes();
    guest.outcome("__RTDynamicCast", &[OBJECT, 0, LEFT, OTHER, 1]);
    let object = guest.cpu.read_reg(ArmReg::R0).unwrap();
    let info = guest.cpu.read_reg(ArmReg::R1).unwrap();
    let derived = ".?AVbad_cast@std@@";
    let base = ".?AVexception@std@@";
    guest.type_descriptor(0x2200, if catch_base { base } else { derived });
    // Exception record, dispatcher context, runtime function, FuncInfo.
    guest.put(
        0x2300,
        &[0xe06d7363, 0x22, 0, 0, 3, 0x19930520, object, info],
    );
    guest.put(0x2400, &[0x6000, 0x2420, 0, 0]);
    guest.put(0x2420, &[0, 0, 0, 0x2440, 0]);
    guest.put(0x2440, &[0x19930520, 1, 0x2460, 1, 0x2480, 1, 0x24a0]);
    guest.put(0x2460, &[u32::MAX, 0x6010]);
    guest.put(0x2480, &[0, 0, 1, 1, 0x24c0]);
    guest.put(0x24a0, &[0x6000, 0]);
    guest.put(
        0x24c0,
        &[if by_reference { 8 } else { 0 }, 0x2200, 4, 0, 0x6020],
    );
    let handler = "__CxxFrameHandler";
    let continuation = guest.kernel.dynamic_exports[&1][WINCE.continue_name];
    let resume = |guest: &mut Guest| {
        assert_eq!(
            guest
                .dispatch_at(WINCE.continue_name, continuation)
                .unwrap(),
            DispatchOutcome::JumpTo(0x70000000)
        );
        guest.dispatch_at(handler, 0x70000000).unwrap()
    };
    assert_eq!(
        guest.outcome(handler, &[0x2300, 0x2500, 0x2600, 0x2400]),
        DispatchOutcome::JumpTo(0x6010)
    );
    assert_eq!(guest.call("uncaught_exception", &[]), 1);
    guest.kernel.current_thread = 1;
    assert_eq!(guest.call("uncaught_exception", &[]), 0);
    guest.kernel.current_thread = 0;
    if !by_reference {
        let copy = guest.kernel.dynamic_exports[&1][EXCEPTION_COPY];
        assert_eq!(resume(&mut guest), DispatchOutcome::JumpTo(copy));
        assert_eq!(guest.cpu.read_reg(ArmReg::R0).unwrap(), 0x2504);
        assert_eq!(guest.cpu.read_reg(ArmReg::R1).unwrap(), object);
        guest.dispatch_at(EXCEPTION_COPY, copy).unwrap();
    }
    assert_eq!(resume(&mut guest), DispatchOutcome::JumpTo(0x6020));
    assert_eq!(guest.call("uncaught_exception", &[]), 0);
    let caught = if by_reference {
        assert_eq!(guest.word(0x2504), object);
        object
    } else {
        assert_ne!(guest.word(0x2508), guest.word(object + 4));
        0x2504
    };
    let descriptor = guest.call("__RTtypeid", &[caught]);
    let expected = if catch_base && !by_reference {
        base
    } else {
        derived
    };
    assert_eq!(guest.string(descriptor + 8), expected);
    assert_eq!(guest.call("__RTCastToVoid", &[caught]), caught);
    if !by_reference {
        guest.call(EXCEPTION_DTOR, &[caught]);
    }
    guest.cpu.write_reg(ArmReg::R0, 0x6030).unwrap();
    let destroy = guest.kernel.dynamic_exports[&1][DESTROY_THROWN];
    assert_eq!(resume(&mut guest), DispatchOutcome::JumpTo(destroy));
    assert_eq!(guest.cpu.read_reg(ArmReg::R0).unwrap(), object);
    guest.dispatch_at(DESTROY_THROWN, destroy).unwrap();
    assert!(matches!(resume(&mut guest), DispatchOutcome::ReturnedR0(_)));
    assert_eq!(guest.word(0x2640), 0x6030);
    assert_eq!(guest.kernel.heap.free_bytes(), free);
}

#[test]
fn thrown_rtti_matches_catch_descriptors_and_public_base() {
    let mut guest = Guest::new();
    classes(&mut guest);
    for (cast, name) in [
        (true, ".?AVbad_cast@std@@"),
        (false, ".?AVbad_typeid@std@@"),
    ] {
        if cast {
            guest.outcome("__RTDynamicCast", &[OBJECT, 0, LEFT, OTHER, 1]);
        } else {
            guest.outcome("__RTtypeid", &[0]);
        }
        let object = guest.cpu.read_reg(ArmReg::R0).unwrap();
        let info = guest.cpu.read_reg(ArmReg::R1).unwrap();
        let list = guest.word(info + 12);
        let exact = guest.word(list + 4);
        let base = guest.word(list + 8);
        let derived = guest.word(exact + 4);
        let exception = guest.word(base + 4);
        assert_eq!(guest.call("__RTtypeid", &[object]), derived);
        assert_eq!(guest.string(derived + 8), name);
        assert_eq!(guest.call("__RTCastToVoid", &[object]), object);
        for (from, to, result) in [
            (derived, exception, object),
            (exception, derived, object),
            (exception, OTHER, 0),
        ] {
            assert_eq!(
                guest.call("__RTDynamicCast", &[object, 0, from, to, 0]),
                result
            );
        }
        let copy = 0x3000;
        guest.call(EXCEPTION_COPY, &[copy, object]);
        assert_eq!(guest.call("__RTtypeid", &[copy]), exception);
        assert_eq!(
            guest.call("__RTDynamicCast", &[copy, 0, exception, derived, 0]),
            0
        );
        guest.call(EXCEPTION_DTOR, &[copy]);
        guest.call(DESTROY_THROWN, &[object]);
    }
}

#[test]
fn legacy_runtime_blocks_stay_untouched_when_new_throws_need_rtti() {
    let mut guest = Guest::new();
    let old = 0x2800;
    guest.put(old, &[0x1234, 0x5678]);
    guest
        .kernel
        .dynamic_exports
        .get_mut(&1)
        .unwrap()
        .insert("__PocketHLE_WinCE_CppRuntimeData".into(), old);
    guest.outcome("__RTtypeid", &[0]);
    let object = guest.cpu.read_reg(ArmReg::R0).unwrap();
    let descriptor = guest.call("__RTtypeid", &[object]);
    assert_eq!(guest.string(descriptor + 8), ".?AVbad_typeid@std@@");
    assert_eq!([guest.word(old), guest.word(old + 4)], [0x1234, 0x5678]);
    guest.call(DESTROY_THROWN, &[object]);
}
