//! Managed startup and service dispatch.

mod files;
mod objects;
use crate::metadata::d3dm::Member;
use crate::metadata::{aligned, dword, word, Assembly};
use crate::{forms, graphics, sensors, storage, system, vm};
#[path = "runtime_snapshot.rs"]
pub(crate) mod snapshot;

// Both source and destination dimensions are validated at creation (1..=2048).
pub(crate) fn copy_frame(
    target: &mut pocket_kernel::Framebuffer,
    (w, h): (u32, u32),
    pixels: &[u8],
) {
    let (width, height) = (target.width, target.height);
    if (w, h) == (width, height) {
        target.pixels.copy_from_slice(pixels);
        return;
    }
    // Integer downscales can sample packed pixels without per-pixel division.
    if w.is_multiple_of(width) && h.is_multiple_of(height) {
        let step = (w / width) as usize * 2;
        let stride = w as usize * 2 * (h / height) as usize;
        for (src, dst) in pixels
            .chunks_exact(stride)
            .zip(target.pixels.chunks_exact_mut(width as usize * 2))
        {
            for (pixel, out) in src.chunks_exact(step).zip(dst.chunks_exact_mut(2)) {
                out.copy_from_slice(&pixel[..2]);
            }
        }
        return;
    }
    for y in 0..height {
        let row = (y * h / height) * w;
        for x in 0..width {
            let src = (row + x * w / width) as usize * 2;
            let dst = (y * width + x) as usize * 2;
            target.pixels[dst..dst + 2].copy_from_slice(&pixels[src..src + 2]);
        }
    }
}
struct Startup<'a> {
    files: files::Files,
    dialog: Option<&'a dyn Fn(&str) -> bool>,
    assembly: Assembly<'a>,
    unresolved: Option<&'a str>,
    streams: Vec<Option<&'a [u8]>>,
    unresolved_type: Option<(&'a str, &'a str)>,
    system: system::Services,
    forms: forms::Forms,
    graphics: graphics::Graphics,
    d3dm: crate::d3dm::Graphics,
    sensors: sensors::Sensors,
    htc: crate::htc::Services,
    strings: Vec<std::rc::Rc<str>>,
    string_ids: std::collections::BTreeMap<std::rc::Rc<str>, usize>,
    string_bytes: usize,
    program_path: String,
    storage: storage::Storage,
    started: std::time::Instant,
    clock: crate::clock::Clock,
    tables: std::collections::BTreeMap<usize, std::collections::BTreeSet<u32>>,
    resource_types: std::collections::BTreeMap<usize, u32>,
    pen_widths: std::collections::BTreeMap<usize, u32>,
    drawing_colors: std::collections::BTreeMap<usize, u16>,
    audio: pocket_kernel::AudioEngine,
    fmod: crate::fmod::Fmod,
    assets: pocket_kernel::vfs::Vfs,
    data_slots: Vec<(String, vm::Value)>,
}

impl<'image> vm::Environment<'image> for Startup<'image> {
    fn takes_arguments(&self) -> bool {
        self.assembly.takes_arguments()
    }
    fn constrained_type(&self, token: u32, target: u32, value: vm::Value) -> bool {
        if self.assembly.framework_type(token) == Some(("System", "Guid")) {
            return matches!(value, vm::Value::Guid(_))
                && self.assembly.object_member(target)
                    == Some(crate::metadata::framework::ObjectMember::ToString);
        }
        self.assembly
            .external_generic_type(token)
            .is_some_and(|(_, name)| name == "Enumerator")
    }
    fn signature(&self, token: u32) -> Option<vm::Signature> {
        self.assembly.signature(token)
    }

    fn body(&self, token: u32) -> Option<&'image [u8]> {
        let token = self.assembly.local_method(token).unwrap_or(token);
        if self.htc.method(token).is_some() {
            return None;
        }
        self.assembly.method(token).map(|method| method.il)
    }

    fn exception_clauses(&self, token: u32) -> Vec<vm::ExceptionClause> {
        let token = self.assembly.local_method(token).unwrap_or(token);
        let Some(method) = self.assembly.method(token) else {
            return Vec::new();
        };
        let mut sections = method.extra_sections;
        let mut clauses = Vec::new();
        while let Some(&kind) = sections.first() {
            if kind & 0x3f != 1 {
                break;
            }
            let fat = kind & 0x40 != 0;
            let size = if fat {
                dword(sections, 0).unwrap_or(0) as usize >> 8
            } else {
                sections.get(1).copied().unwrap_or(0) as usize
            };
            let Some(records) = sections.get(4..size) else {
                break;
            };
            for row in records.chunks_exact(if fat { 24 } else { 12 }) {
                let (flags, try_start, try_len, handler_start, handler_len, exception) = if fat {
                    (
                        dword(row, 0).unwrap(),
                        dword(row, 4).unwrap(),
                        dword(row, 8).unwrap(),
                        dword(row, 12).unwrap(),
                        dword(row, 16).unwrap(),
                        dword(row, 20).unwrap(),
                    )
                } else {
                    (
                        u32::from(word(row, 0).unwrap()),
                        u32::from(word(row, 2).unwrap()),
                        u32::from(row[4]),
                        u32::from(word(row, 5).unwrap()),
                        u32::from(row[7]),
                        dword(row, 8).unwrap(),
                    )
                };
                if let (Some(try_end), Some(handler_end)) = (
                    try_start.checked_add(try_len),
                    handler_start.checked_add(handler_len),
                ) {
                    if (try_end as usize) <= method.il.len()
                        && (handler_end as usize) <= method.il.len()
                    {
                        clauses.push(vm::ExceptionClause {
                            flags,
                            try_start: try_start as usize,
                            try_end: try_end as usize,
                            handler_start: handler_start as usize,
                            handler_end: handler_end as usize,
                            exception,
                        });
                    }
                }
            }
            if kind & 0x80 == 0 {
                break;
            }
            let Some(next) = aligned(size).and_then(|size| sections.get(size..)) else {
                break;
            };
            sections = next;
        }
        clauses
    }

    fn catches(&self, exception: u32, fault: &vm::Fault) -> bool {
        if matches!(
            fault,
            vm::Fault::TimeOverflow | vm::Fault::ArgumentOutOfRange | vm::Fault::InvalidOperation
        ) {
            let Some(("System", kind)) = self.assembly.framework_type(exception) else {
                return false;
            };
            return matches!(kind, "Object" | "Exception" | "SystemException")
                || matches!(
                    (fault, kind),
                    (
                        vm::Fault::TimeOverflow,
                        "ArithmeticException" | "OverflowException"
                    ) | (
                        vm::Fault::ArgumentOutOfRange,
                        "ArgumentException" | "ArgumentOutOfRangeException"
                    ) | (vm::Fault::InvalidOperation, "InvalidOperationException")
                );
        }
        if let vm::Fault::Thrown {
            constructor, base, ..
        } = fault
        {
            return self.assembly.catches_thrown(exception, *constructor, *base);
        }
        if exception >> 24 == 1 && matches!(fault, vm::Fault::StreamIo | vm::Fault::InvalidRange) {
            let kind = self.assembly.type_ref((exception & 0xffffff) as usize);
            return matches!(
                kind,
                Some(("System", "Object" | "Exception" | "SystemException"))
            ) || matches!(
                (fault, kind),
                (vm::Fault::StreamIo, Some(("System.IO", "IOException")))
                    | (
                        vm::Fault::InvalidRange,
                        Some(("System", "ArgumentException"))
                    )
            );
        }
        if *fault == vm::Fault::InvalidD3dmCall && exception >> 24 == 1 {
            return matches!(
                self.assembly.type_ref((exception & 0xffffff) as usize),
                Some(
                    ("System", "Object" | "Exception")
                        | ("Microsoft.WindowsMobile.DirectX", "DirectXException")
                        | (
                            "Microsoft.WindowsMobile.DirectX.Direct3D",
                            "InvalidCallException"
                        )
                )
            );
        }
        if exception >> 24 != 1
            || !matches!(fault, vm::Fault::MissingFile | vm::Fault::ManagedException)
        {
            return false;
        }
        matches!(
            self.assembly.type_ref((exception & 0xffffff) as usize),
            Some(
                ("System", "Object" | "Exception" | "SystemException")
                    | ("System.IO", "IOException" | "FileNotFoundException")
            )
        )
    }

    fn value_field(&self, token: u32, value: vm::Value) -> Option<vm::Value> {
        if let vm::Value::VectorPair(keys, vectors) = value {
            return Some(vm::Value::Vector3(
                vectors[keys.iter().position(|&k| k == token)?],
            ));
        }
        if let vm::Value::Vertex(layout, fields) = value {
            return match self.assembly.d3dm_member(token)? {
                Member::VertexFloat(expected, i) if layout == expected => {
                    Some(vm::Value::Float(*fields.get(i)?))
                }
                Member::Color(expected, i) if layout == expected => {
                    Some(vm::Value::Int(fields[i] as i32))
                }
                _ => None,
            };
        }
        let vm::Value::Vector3(values) = value else {
            return None;
        };
        Some(vm::Value::Float(values[self.assembly.vector_axis(token)?]))
    }

    fn store_value_field(
        &mut self,
        machine: &mut vm::Machine,
        token: u32,
        object: vm::Value,
        value: vm::Value,
    ) -> Result<vm::Value, vm::Fault> {
        if let (vm::Value::Reference(key), vm::Value::Float(bits)) = (object, value) {
            if let Some(Member::MatrixElement(i)) = self.assembly.d3dm_member(token) {
                return self
                    .d3dm
                    .with_element(machine, key, i, f32::from_bits(bits));
            }
        }
        self.updated_value(token, object, value)
            .ok_or(vm::Fault::Reference)
    }

    fn virtual_target(&self, ctor: u32, target: u32) -> u32 {
        self.assembly.virtual_target(ctor, target).unwrap_or(target)
    }
    fn record_constructor(&self, target: u32) -> bool {
        self.assembly.record_constructor(target)
    }
    fn is_instance(&self, machine: &vm::Machine, ty: u32, value: vm::Value) -> Option<bool> {
        if ty >> 24 == 2 {
            return self.assembly.instance_of(machine.constructor(value)?, ty);
        }
        match self.assembly.framework_type(ty)? {
            ("System", "Object") => Some(true),
            (crate::metadata::d3dm::D3D, "AdapterInformation") => Some(value == vm::Value::Adapter),
            ("System", "IDisposable") if machine.array_list_cursor(value).is_some() => Some(false),
            ("System.Collections", "IEnumerator") if machine.array_list_cursor(value).is_some() => {
                Some(true)
            }
            _ => None,
        }
    }

    fn unbox_any(&self, machine: &vm::Machine, method: u32, ty: u32, value: vm::Value) -> bool {
        use vm::Value;
        let ty = self.resolve_type(method, ty);
        match ty >> 24 {
            2 => {
                value == Value::Null
                    || machine
                        .constructor(value)
                        .is_some_and(|ctor| self.assembly.type_owns_method(ty, ctor))
            }
            1 => match self.assembly.type_ref((ty & 0xffffff) as usize) {
                Some(("System", "Object")) => true,
                Some((crate::metadata::d3dm::D3D, "DisplayMode")) => {
                    self.assembly.framework_type(ty).is_some() && value == Value::DisplayMode
                }
                Some(("System", "TimeSpan")) => {
                    self.assembly.framework_type(ty).is_some()
                        && matches!(value, Value::TimeSpan(_))
                }
                Some(("System", "DateTime")) => {
                    self.assembly.framework_type(ty).is_some()
                        && matches!(value, Value::DateTimeTicks(_) | Value::DateTime(_))
                }
                Some(("System", "Single")) => matches!(value, Value::Float(_)),
                Some(("System", "Double")) => matches!(value, Value::Double(_)),
                Some(("System", "Int32")) => matches!(value, Value::Int(_)),
                Some(("System", "String")) => matches!(
                    value,
                    Value::Null | Value::StringToken(_) | Value::HostString(_)
                ),
                _ => false,
            },
            _ => false,
        }
    }

    fn resolve_type(&self, method: u32, token: u32) -> u32 {
        self.assembly
            .generic_context(method)
            .and_then(|(method, args)| self.assembly.generic_type(token, args, method))
            .unwrap_or(token)
    }

    fn resolve_field(&self, token: u32) -> u32 {
        self.assembly.local_field(token).unwrap_or(token)
    }

    fn field_default(&self, token: u32) -> vm::Value {
        self.assembly.field_default(token)
    }

    fn local_default(&self, method: u32, slot: u8) -> Option<vm::Value> {
        self.initial_value(self.assembly.local_value_type(method, slot)?)
    }
    fn initial_value(&self, token: u32) -> Option<vm::Value> {
        if self.assembly.record_type(token) {
            return Some(vm::Value::Record(None));
        }
        if self.assembly.framework_type(token) == Some(("System.Drawing", "Rectangle")) {
            return Some(vm::Value::Rectangle(0, 0, 0, 0));
        }
        self.assembly
            .d3dm_default(token)
            .or_else(|| self.assembly.time_default(token))
    }
    fn packed_uploads(&self) -> bool {
        self.d3dm.has_device()
    }
    fn byte_element(&self, token: u32) -> bool {
        self.assembly.byte_element(token)
    }
    fn array_element_default(&self, token: u32) -> vm::Value {
        self.initial_value(token)
            .unwrap_or_else(|| self.assembly.array_element_default(token))
    }

    fn static_initializer(&self, token: u32) -> Option<u32> {
        self.assembly.static_initializer(token)
    }

    fn static_field(&mut self, token: u32) -> Result<vm::Value, vm::Fault> {
        if self.assembly.empty_event_args(token) {
            return Ok(vm::Value::EventArgs);
        }
        if let Some(Member::Format(layout)) = self.assembly.d3dm_member(token) {
            return Ok(vm::Value::VertexFormat(layout));
        }
        self.unresolved = self.assembly.member_name(token);
        self.unresolved_type = self.assembly.member_type(token);
        if matches!(
            (self.unresolved_type, self.unresolved),
            (Some(("OpenGLES", "EGLNativeDisplayType")), Some("Default"))
                | (Some(("OpenGLES", "EGLContext")), Some("None"))
        ) {
            self.unresolved = None;
            self.unresolved_type = None;
            return Ok(vm::Value::Int(0));
        }
        Err(vm::Fault::UnsupportedCall(token))
    }

    fn construct_value(&self, token: u32, args: &[vm::Value]) -> Option<vm::Value> {
        use crate::metadata::htc::Method;
        use vm::Value::{Delegate, Float, Function, Int, Null, Point, Reference, Size, SizeF};
        match (self.htc.method(token), args) {
            (Some(Method::Vector), _) => return sensors::Sensors::construct_vector(args),
            (Some(Method::Handler), [receiver, Function(method)]) => {
                let target = match receiver {
                    Reference(id) => Some(*id),
                    Null => None,
                    _ => return None,
                };
                return self
                    .assembly
                    .rotation_callback(*method, target.is_some())
                    .then_some(Delegate {
                        target,
                        method: *method,
                    });
            }
            _ => {}
        }
        if self.assembly.member_name(token)? != ".ctor" {
            return None;
        }
        if self.assembly.member_type(token) == Some(("System", "TimeSpan")) {
            return crate::clock::construct(self.assembly.clock_member(token)?, args).ok();
        }
        if let [Int(r), Int(g), Int(b), Int(a)] = args {
            if self.assembly.d3dm_member(token) == Some(Member::PaletteEntry) {
                return Some(Int(i32::from_le_bytes([
                    *r as u8, *g as u8, *b as u8, *a as u8,
                ])));
            }
        }
        if let [Float(r), Float(g), Float(b), Float(a)] = args {
            if self.assembly.d3dm_member(token) == Some(Member::ColorValue) {
                return Some(vm::Value::ColorValue([*r, *g, *b, *a]));
            }
        }
        if let [Float(x), Float(y), Float(z)] = args {
            if self.assembly.d3dm_member(token) == Some(Member::Vector) {
                return Some(vm::Value::Vector3([*x, *y, *z]));
            }
        }
        match (self.assembly.member_type(token)?, args) {
            (
                ("System", "EventHandler")
                | ("System.ComponentModel", "CancelEventHandler")
                | (
                    "System.Windows.Forms",
                    "MouseEventHandler" | "TreeViewEventHandler" | "KeyEventHandler",
                ),
                [target, Function(method)],
            ) => {
                let target = match target {
                    Reference(id) => Some(*id),
                    Null => None,
                    _ => return None,
                };
                Some(Delegate {
                    target,
                    method: *method,
                })
            }
            (("OpenGLES", "Vector3f"), [Float(x), Float(y), Float(z)]) => {
                Some(vm::Value::Vector3([*x, *y, *z]))
            }
            (("Sensors", "GVector"), values) => sensors::Sensors::construct_vector(values),
            // Guest controls belong to the session's single EGL display.
            (("OpenGLES", "EGLNativeDisplayType"), [Reference(id)])
                if self.forms.contains_control(*id) =>
            {
                Some(Int(0))
            }
            (("System.Drawing", "Rectangle"), [Int(x), Int(y), Int(w), Int(h)]) => {
                Some(vm::Value::Rectangle(*x, *y, *w, *h))
            }
            (("System.Drawing", "Point"), [Int(x), Int(y)]) => Some(Point(*x, *y)),
            (("System.Drawing", "SizeF"), [Float(w), Float(h)]) => Some(SizeF(*w, *h)),
            (("System.Drawing", "Size"), [Int(w), Int(h)]) => Some(Size(*w, *h)),
            _ => None,
        }
    }

    fn call(
        &mut self,
        machine: &mut vm::Machine,
        depth: usize,
        token: u32,
        args: &[vm::Value],
    ) -> Result<Option<vm::Value>, vm::Fault> {
        if let [address @ (vm::Value::LocalAddress(..)
        | vm::Value::FieldAddress(..)
        | vm::Value::ArgumentAddress(..)
        | vm::Value::StaticAddress(..)
        | vm::Value::ArrayAddress(..)), values @ ..] = args
        {
            if let Some(value) = self.construct_value(token, values) {
                machine.write_address(*address, value)?;
                return Ok(None);
            }
        }
        if let Some(method) = self
            .htc
            .method(self.assembly.local_method(token).unwrap_or(token))
        {
            return self
                .htc
                .call(method, args, machine, &self.forms, &self.sensors);
        }
        if let Some((module, name)) = self.assembly.pinvoke(token) {
            if module.eq_ignore_ascii_case("fmodce.dll") || module.eq_ignore_ascii_case("fmodce") {
                use vm::Value::{Int, Reference};
                let value = match (name, args) {
                    ("FSOUND_Init", [Int(rate), Int(channels), Int(0)]) => {
                        Some(i32::from(self.fmod.init(&self.audio, *rate, *channels)))
                    }
                    (
                        "FSOUND_Sample_Load",
                        [Int(-1), Reference(array), Int(64), Int(0), Int(0)],
                    ) => {
                        let path = crate::binary::nul_terminated_utf8(machine, Reference(*array));
                        let sample = path
                            .as_deref()
                            .filter(|path| path.to_ascii_lowercase().ends_with(".wav"))
                            .and_then(|path| {
                                storage::read_bounded(&mut self.assets, path, 4 * 1024 * 1024)
                            })
                            .and_then(|bytes| self.fmod.load(&bytes));
                        Some(sample.unwrap_or(0))
                    }
                    ("FSOUND_PlaySound", [Int(channel), Int(sample)]) => {
                        Some(self.fmod.play(&self.audio, *channel, *sample).unwrap_or(-1))
                    }
                    ("FSOUND_Sample_Free", [Int(sample)]) => {
                        Some(i32::from(self.fmod.free(*sample)))
                    }
                    _ => None,
                };
                if let Some(value) = value {
                    return Ok(self
                        .assembly
                        .signature(token)
                        .filter(|signature| signature.returns_value)
                        .map(|_| Int(value)));
                }
            }
        }
        let member = self.assembly.member_name(token);
        let kind = self.assembly.member_type(token);
        match (member, args) {
            (Some("Sleep"), [vm::Value::Int(ms)]) if self.assembly.thread_sleep(token) => {
                machine.sleep(*ms)?;
                return Ok(None);
            }
            (Some("IsNaN"), [vm::Value::Float(bits)]) if self.assembly.single_is_nan(token) => {
                return Ok(Some(vm::Value::Int(i32::from(
                    f32::from_bits(*bits).is_nan(),
                ))))
            }
            (Some("Max"), [vm::Value::Float(a), vm::Value::Float(b)])
                if self.assembly.single_max(token) =>
            {
                let x = f32::from_bits(*a);
                return Ok(Some(vm::Value::Float(
                    if x.is_nan() || x > f32::from_bits(*b) {
                        *a
                    } else {
                        *b
                    },
                )));
            }
            _ => {}
        }
        if kind.is_none() {
            if let Some(operation) = self.assembly.double_array_member(token) {
                return machine.double_array(operation, args);
            }
        }
        if matches!(kind, Some(("System", "TimeSpan" | "DateTime"))) {
            if let Some(binding) = self.assembly.clock_member(token) {
                return self.clock.call(machine, binding, args).map(Some);
            }
        }
        if matches!(
            kind,
            Some(("System.Collections", "ArrayList" | "IEnumerator"))
        ) {
            match self.assembly.collection_member(token) {
                Some(("ArrayList", "Sort")) => {
                    let [vm::Value::Reference(list), comparer] = args else {
                        return Err(vm::Fault::InvalidSignature);
                    };
                    let method = machine
                        .constructor(*comparer)
                        .and_then(|owner| self.assembly.comparer_method(owner))
                        .ok_or(vm::Fault::InvalidSignature)?;
                    machine.sort_list(self, depth, *list, *comparer, method)?;
                    return Ok(None);
                }
                Some(("ArrayList", name)) => return machine.array_list(name, args),
                Some(("IEnumerator", name)) => {
                    if let Some(result) = machine.list_enumerator(name, args) {
                        return result;
                    }
                }
                _ => {}
            }
        }
        if matches!(
            kind,
            Some(
                (
                    "System.IO",
                    "Stream" | "BinaryReader" | "MemoryStream" | "File"
                ) | ("System", "BitConverter")
                    | ("System.Text", "Encoding")
            )
        ) {
            if let Some(binding) = self.assembly.binary_member(token) {
                if binding == crate::metadata::binary::Member::Write {
                    let [vm::Value::Reference(stream), array, vm::Value::Int(offset), vm::Value::Int(count)] =
                        args
                    else {
                        return Err(vm::Fault::InvalidSignature);
                    };
                    self.d3dm
                        .write_stream(machine, *stream, *array, *offset, *count)?;
                    return Ok(None);
                }
                if binding == crate::metadata::binary::Member::GetString {
                    let [vm::Value::UnicodeEncoding, array, vm::Value::Int(offset), vm::Value::Int(count)] =
                        args
                    else {
                        return Err(vm::Fault::InvalidSignature);
                    };
                    return self
                        .intern(crate::binary::decode_unicode(
                            machine, *array, *offset, *count,
                        )?)
                        .map(Some);
                }
                return self.file_call(machine, binding, args);
            }
        }
        if let Some(binding) = kind
            .filter(|(ns, _)| crate::metadata::d3dm::is_namespace(ns))
            .and_then(|_| self.assembly.d3dm_member(token))
        {
            let normalized;
            let (binding, args) = if let (
                Member::DeviceHandle,
                [id, adapter, ty, vm::Value::Int(handle), flags, params],
            ) = (binding, args)
            {
                let index = usize::try_from(*handle)
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .ok_or(vm::Fault::InvalidD3dmCall)?;
                normalized = [
                    *id,
                    *adapter,
                    *ty,
                    vm::Value::Reference(index),
                    *flags,
                    *params,
                ];
                (Member::Device, normalized.as_slice())
            } else {
                (binding, args)
            };
            if let (Member::Device, [_, _, _, vm::Value::Reference(control), _, _]) =
                (binding, args)
            {
                if self.graphics.has_context() {
                    return Err(vm::Fault::UnsupportedD3dmState);
                }
                if !self.forms.contains_control(*control) {
                    return Err(vm::Fault::InvalidD3dmCall);
                }
            }
            if let (Member::Description | Member::DriverName, [address]) = (binding, args) {
                if machine.read_address(*address) != Some(vm::Value::AdapterDetails) {
                    return Err(vm::Fault::InvalidD3dmCall);
                }
                let name = if binding == Member::Description {
                    self.d3dm.renderer_info(&self.graphics).name.as_str()
                } else {
                    "pocket-d3dm"
                };
                let name = name.to_owned();
                return self.intern(name).map(Some);
            }
            if let Member::FontProperty(property) = binding {
                use crate::metadata::d3dm::FontProperty;
                use vm::Value::{FontDescription, HostString};
                let [address, value] = args else {
                    return Err(vm::Fault::InvalidD3dmCall);
                };
                let Some(FontDescription(mut description)) = machine.read_address(*address) else {
                    return Err(vm::Fault::InvalidD3dmCall);
                };
                if property == FontProperty::FaceName {
                    let name = self
                        .resolve_string(*value)
                        .ok_or(vm::Fault::InvalidD3dmCall)?;
                    if name.encode_utf16().count() >= 32 || name.contains('\0') {
                        return Err(vm::Fault::InvalidD3dmCall);
                    }
                    let HostString(index) = self.intern(name)? else {
                        return Err(vm::Fault::InvalidD3dmCall);
                    };
                    description.face = Some(index);
                } else {
                    description.set(property, *value)?;
                }
                machine.write_address(*address, FontDescription(description))?;
                return Ok(None);
            }
            if matches!(binding, Member::DrawText | Member::Measure) {
                let [_, _, text, ..] = args else {
                    return Err(vm::Fault::InvalidD3dmCall);
                };
                let string = self
                    .resolve_string(*text)
                    .ok_or(vm::Fault::InvalidD3dmCall)?;
                machine.charge(string.len())?;
                if binding == Member::Measure {
                    return self.d3dm.measure(machine, args, &string).map(Some);
                }
                return self.d3dm.draw_text(args, &string).map(Some);
            }
            if binding == Member::Font {
                let [vm::Value::Reference(id), vm::Value::Reference(device), font] = args else {
                    return Err(vm::Fault::InvalidD3dmCall);
                };
                let source = match font {
                    vm::Value::Reference(id) => self
                        .forms
                        .render_font(*id)
                        .ok_or(vm::Fault::InvalidD3dmCall)?,
                    vm::Value::FontDescription(desc) => {
                        let face = match desc.face {
                            Some(i) => self
                                .strings
                                .get(i)
                                .ok_or(vm::Fault::InvalidD3dmCall)?
                                .as_ref(),
                            None => "",
                        };
                        desc.font(face)
                    }
                    _ => return Err(vm::Fault::InvalidD3dmCall),
                };
                self.d3dm.create_font(*id, *device, source)?;
                return Ok(None);
            }
            if binding == Member::FromStream {
                let [vm::Value::Reference(device), stream] = args else {
                    return Err(vm::Fault::InvalidD3dmCall);
                };
                let (_, _, data) = self
                    .resource_tail(machine, *stream)
                    .ok_or(vm::Fault::InvalidD3dmCall)?;
                return self.d3dm.load_texture(machine, *device, data).map(Some);
            }
            let result = self
                .d3dm
                .call(machine, &self.assembly, binding, args, &self.graphics)?;
            if binding == Member::Reset {
                let [Value::Reference(id), _] = args else {
                    return Err(vm::Fault::InvalidD3dmCall);
                };
                for handler in self.d3dm.reset_handlers() {
                    machine.invoke_event(self, *id, handler, Value::Null, depth + 1)?;
                }
            }
            return Ok(result);
        }
        if let (Some(("System.Drawing", "Color")), Some("get_A"), [addr]) = (kind, member, args) {
            if let Some(vm::Value::Int(argb)) = machine.read_address(*addr) {
                return Ok(Some(vm::Value::Int((argb as u32 >> 24) as i32)));
            }
        }
        if let (Some(("System.Drawing", "Color")), Some("ToArgb"), [addr]) = (kind, member, args) {
            if let Some(color @ vm::Value::Int(_)) = machine.read_address(*addr) {
                return Ok(Some(color));
            }
        }
        if let (Some(("System.Windows.Forms", "Application")), Some("DoEvents"), []) =
            (kind, member, args)
        {
            if self.forms.running() && self.assembly.is_event_pump(token) {
                return Err(vm::Fault::Yield);
            }
        }
        if let (
            Some(("System.Windows.Forms", "KeyEventArgs")),
            Some("get_KeyCode"),
            [vm::Value::KeyCode(key)],
        ) = (kind, member, args)
        {
            return Ok(Some(vm::Value::Int(*key)));
        }
        if let (
            Some(("System.Windows.Forms", "KeyPressEventArgs")),
            Some("get_KeyChar"),
            [vm::Value::KeyChar(ch)],
        ) = (kind, member, args)
        {
            return Ok(Some(vm::Value::Int(i32::from(*ch))));
        }
        if kind == Some(("System", "Environment"))
            && member == Some("get_TickCount")
            && args.is_empty()
        {
            return Ok(Some(vm::Value::Int(self.clock.tick_count(self.started))));
        }
        use vm::Value;
        if let (Some(("System.Collections.Generic", "List`1")), Some(name)) = (kind, member) {
            if let ("Remove", [list, value]) = (name, args) {
                let removed = machine.list_remove(
                    *list,
                    *value,
                    |field| self.assembly.field_default(field),
                    |s| self.resolve_string(s),
                )?;
                return Ok(Some(Value::Int(i32::from(removed))));
            }
            if let Some(result) = machine.list(name, args) {
                return result;
            }
        }
        if let (Some((_, "Enumerator") | ("System", "IDisposable")), Some(name)) = (kind, member) {
            if let Some(result) = machine.list_enumerator(name, args) {
                return result;
            }
        }
        if let (
            Some(("System.Windows.Forms", "Control" | "Form")),
            Some(name @ ("OnPaint" | "OnClosing" | "OnKeyPress")),
            [Value::Reference(id), args],
        ) = (kind, member, args)
        {
            let event = name.strip_prefix("On").ok_or(vm::Fault::InvalidSignature)?;
            let handlers = self
                .forms
                .event_handlers(*id, event)
                .ok_or(vm::Fault::Reference)?;
            for handler in handlers {
                machine.invoke_event(self, *id, handler, *args, depth + 1)?;
            }
            return Ok(None);
        }
        if let Some((target, _)) = self.assembly.method_spec(token) {
            if self.assembly.member_type(target)
                == Some(("Microsoft.VisualBasic.CompilerServices", "Conversions"))
                && self.assembly.member_name(target) == Some("ToGenericParameter")
            {
                if let [value @ (Value::Null | Value::Reference(_))] = args {
                    return Ok(Some(*value));
                }
            }
        }
        if matches!(
            kind,
            Some(
                ("System", "Type" | "Object" | "String")
                    | ("System.Reflection", _)
                    | ("System.Text", "StringBuilder")
            )
        ) {
            if let (Some(".ctor"), [owner]) = (member, args) {
                if self.assembly.string_builder_constructor(token) {
                    machine.new_builder(*owner)?;
                    return Ok(None);
                }
            }
            if let Some(binding) = self.assembly.object_member(token) {
                return self.object_call(machine, binding, args).map(Some);
            }
        }
        if let (
            Some((
                "System.Windows.Forms",
                class @ ("TreeNode" | "TreeNodeCollection" | "TreeViewEventArgs" | "TreeView"),
            )),
            Some(name),
        ) = (kind, member)
        {
            if class != "TreeView" || name == "get_Nodes" {
                let text = args.last().and_then(|v| self.resolve_string(*v));
                return self.forms.tree_call(machine, class, name, args, text);
            }
        }
        let string = |value| self.resolve_string(value);
        let text = match (kind, member, args) {
            (Some(("System", _)), Some(".ctor"), [object, message])
                if self.assembly.exception_constructor(token) =>
            {
                machine.initialize_exception(*object, token, *message)?;
                return Ok(None);
            }
            (Some(("System", "Exception")), Some("get_Message"), [object])
                if self.assembly.exception_message(token) =>
            {
                return machine.exception_message(*object).map(Some);
            }
            (Some(("System.Windows.Forms", "MessageBox")), Some("Show"), [value])
                if self.assembly.message_box_show(token).is_some() =>
            {
                let message = string(*value).ok_or(vm::Fault::InvalidSignature)?;
                if message.len() > 4096 {
                    return Err(vm::Fault::Budget);
                }
                let show = self.dialog.ok_or(vm::Fault::UnsupportedCall(token))?;
                if !show(&message) {
                    return Err(vm::Fault::HostStopped);
                }
                return Ok(Some(Value::Int(1))); // DialogResult.OK
            }
            (Some(("System", "Int32" | "Boolean")), Some("ToString"), [address])
                if self.assembly.primitive_to_string(token) =>
            {
                let Some(Value::Int(n)) = machine.read_address(*address) else {
                    return Err(vm::Fault::InvalidSignature);
                };
                Some(match kind {
                    Some((_, "Boolean")) => if n == 0 { "False" } else { "True" }.to_owned(),
                    _ => n.to_string(),
                })
            }
            (Some(("System", "String")), Some("Concat"), [array])
                if self.assembly.object_concat(token) =>
            {
                let items = machine.array(*array).ok_or(vm::Fault::Reference)?;
                Some(self.concat_objects(items)?)
            }
            (Some(("System.Text", "Encoding")), Some("get_Default"), []) => {
                return Ok(Some(Value::DefaultEncoding))
            }
            (
                Some(("System.Text", "Encoding")),
                Some("GetBytes"),
                [Value::DefaultEncoding, text],
            ) => {
                let text = string(*text).ok_or(vm::Fault::Reference)?;
                return machine.byte_array(text.as_bytes()).map(Some);
            }

            (
                Some(("System.Windows.Forms", "MouseEventArgs")),
                Some("get_X" | "get_Y"),
                [Value::MouseEvent(x, y)],
            ) => {
                return Ok(Some(Value::Int(if member == Some("get_X") {
                    *x
                } else {
                    *y
                })));
            }
            (Some(("System.Windows.Forms", "Application")), Some("Exit"), []) => {
                self.forms.request_close();
                return Ok(None);
            }
            (Some(("Microsoft.VisualBasic", "Conversion")), Some("Hex"), [Value::Float(bits)]) => {
                Some(format!(
                    "{:X}",
                    f32::from_bits(*bits).round_ties_even() as i32
                ))
            }
            (
                Some(("Microsoft.VisualBasic.CompilerServices", "Conversions")),
                Some("ToString"),
                [value],
            ) => match value {
                Value::Int(n) => Some(n.to_string()),
                Value::Float(n) => Some(f32::from_bits(*n).to_string()),
                Value::Double(n) => Some(f64::from_bits(*n).to_string()),
                Value::DateTime(_) | Value::DateTimeTicks(_) => {
                    crate::clock::unix_seconds(*value).map(system::date_text)
                }
                _ => None,
            },
            (Some(("Microsoft.VisualBasic", "DateAndTime")), Some("get_Now"), []) => {
                let seconds = self
                    .clock
                    .now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                return Ok(Some(Value::DateTime(seconds)));
            }
            (
                Some(("Microsoft.VisualBasic", "Strings")),
                Some("Format"),
                [date @ (Value::DateTime(_) | Value::DateTimeTicks(_)), pattern],
            ) if string(*pattern).as_deref() == Some("HH:mm:ss") => {
                crate::clock::unix_seconds(*date).map(|seconds| {
                    format!(
                        "{:02}:{:02}:{:02}",
                        seconds / 3600 % 24,
                        seconds / 60 % 60,
                        seconds % 60
                    )
                })
            }
            (
                Some(("System.Windows.Forms", "Control")),
                Some("get_Font"),
                [Value::Reference(_)],
            ) => return Ok(Some(Value::Font)),
            (Some(("System.Drawing", "Font")), Some("get_Name"), [Value::Font]) => {
                Some("Tahoma".into())
            }
            (Some(("System.Drawing", "Font")), Some("get_Name"), [Value::Reference(id)]) => {
                return Ok(Some(
                    self.forms.font_family(*id).ok_or(vm::Fault::Reference)?,
                ));
            }
            (
                Some(("System.Drawing", "Graphics")),
                Some("DrawString"),
                [Value::DrawingSurface(target), text, Value::Reference(font), Value::Reference(brush), Value::Float(x), Value::Float(y)],
            ) => {
                let text: Vec<_> = string(*text)
                    .ok_or(vm::Fault::Reference)?
                    .encode_utf16()
                    .collect();
                let color = *self.drawing_colors.get(brush).ok_or(vm::Fault::Reference)?;
                let font = self.forms.render_font(*font).ok_or(vm::Fault::Reference)?;
                let bitmap = self.forms.bitmap_mut(*target).ok_or(vm::Fault::Reference)?;
                let bounds = [0, 0, bitmap.width as i32, bitmap.height as i32];
                pocket_kernel::text::layout(Some(&font), &text).draw(
                    &mut pocket_kernel::gdi::Surface::Screen(bitmap),
                    f32::from_bits(*x) as i32,
                    f32::from_bits(*y) as i32,
                    color,
                    bounds,
                );
                return Ok(None);
            }
            (
                Some(("System.Drawing", "Graphics")),
                Some("DrawPolygon"),
                [Value::DrawingSurface(target), Value::Reference(pen), array],
            ) => {
                let color = *self.drawing_colors.get(pen).ok_or(vm::Fault::Reference)?;
                let points = machine.array(*array).ok_or(vm::Fault::Reference)?;
                let bitmap = self.forms.bitmap_mut(*target).ok_or(vm::Fault::Reference)?;
                if let Some(last) = points.last() {
                    let mut surface = pocket_kernel::gdi::Surface::Screen(bitmap);
                    for (from, to) in std::iter::once(last).chain(points).zip(points) {
                        let (Value::Point(x, y), Value::Point(u, v)) = (*from, *to) else {
                            return Err(vm::Fault::InvalidSignature);
                        };
                        surface.line(
                            (x, y),
                            (u, v),
                            color,
                            self.pen_widths.get(pen).copied().unwrap_or(1),
                        );
                    }
                }
                return Ok(None);
            }
            (
                Some(("System.Drawing", "Graphics")),
                Some("DrawImage"),
                [Value::DrawingSurface(target), Value::Image(image), Value::Int(x), Value::Int(y)],
            ) => {
                self.forms
                    .draw_resource(*target, *image, *x, *y)
                    .ok_or(vm::Fault::Reference)?;
                return Ok(None);
            }
            (
                Some(("System.Drawing", "SolidBrush" | "Pen")),
                Some(".ctor"),
                [Value::Reference(id), Value::Int(color), width @ ..],
            ) if width.is_empty()
                || (kind == Some(("System.Drawing", "Pen"))
                    && matches!(width, [Value::Float(_)])) =>
            {
                if let [Value::Float(bits)] = width {
                    let width = f32::from_bits(*bits);
                    if !width.is_finite() || width < 0.0 {
                        return Err(vm::Fault::ManagedException);
                    }
                    self.pen_widths
                        .insert(*id, width.round().clamp(1.0, 2048.0) as u32);
                }
                let color = pocket_kernel::framebuffer::pack_rgb565(
                    (*color >> 16) as u8,
                    (*color >> 8) as u8,
                    *color as u8,
                );
                self.drawing_colors.insert(*id, color);
                return Ok(None);
            }
            (
                Some(("System.Drawing", "Graphics")),
                Some("FillEllipse" | "FillRectangle"),
                [Value::DrawingSurface(target), Value::Reference(brush), Value::Int(x), Value::Int(y), Value::Int(w), Value::Int(h)],
            ) => {
                let color = *self.drawing_colors.get(brush).ok_or(vm::Fault::Reference)?;
                let bitmap = self.forms.bitmap_mut(*target).ok_or(vm::Fault::Reference)?;
                if member == Some("FillEllipse") {
                    pocket_kernel::gdi::Surface::Screen(bitmap).ellipse(
                        [*x, *y, x.saturating_add(*w), y.saturating_add(*h)],
                        Some(color),
                        None,
                    );
                } else {
                    bitmap.fill_rect(*x, *y, *w, *h, color);
                }
                return Ok(None);
            }
            (Some(("Microsoft.VisualBasic", "Conversion")), Some("Int"), [Value::Double(bits)]) => {
                return Ok(Some(Value::Double(f64::from_bits(*bits).floor().to_bits())))
            }
            (Some(("Microsoft.VisualBasic", "Conversion")), Some("Int"), [Value::Float(bits)]) => {
                return Ok(Some(Value::Float(f32::from_bits(*bits).floor().to_bits())))
            }
            (
                Some(("System.Drawing", "Bitmap")),
                Some(".ctor"),
                [Value::Reference(id), Value::Int(w), Value::Int(h)],
            ) => {
                if !(1..=2048).contains(w) || !(1..=2048).contains(h) {
                    return Err(vm::Fault::InvalidSignature);
                }
                self.forms.set_bitmap(*id, *w as u32, *h as u32);
                return Ok(None);
            }
            (Some(("System.Drawing", "Graphics")), Some("FromImage"), [Value::Reference(id)]) => {
                return Ok(Some(Value::DrawingSurface(*id)));
            }
            (
                Some(("CompassHTC", "HTCCompass")),
                Some(".ctor" | "Start" | "Stop"),
                [Value::Reference(_)],
            ) => return Ok(None),
            (Some(("CompassHTC", "HTCCompass")), Some("get_Angle"), [Value::Reference(_)]) => {
                return Ok(Some(Value::Double(self.sensors.tilt_heading().to_bits())))
            }
            (
                Some(("System.ComponentModel", "ComponentResourceManager")),
                Some(".ctor"),
                [Value::Reference(id), Value::ManagedType(ty)],
            ) => {
                self.resource_types.insert(*id, *ty);
                return Ok(None);
            }
            (
                Some(("System.Resources", "ResourceManager")),
                Some("GetObject"),
                [Value::Reference(id), key],
            ) => {
                let key = string(*key).ok_or(vm::Fault::Reference)?;
                let ty = *self.resource_types.get(id).ok_or(vm::Fault::Reference)?;
                let name = self
                    .assembly
                    .resource_type_name(ty)
                    .ok_or(vm::Fault::InvalidSignature)?;
                let Some(image) = self
                    .assembly
                    .resource(&name)
                    .and_then(|bytes| crate::resources::image(bytes, &key))
                else {
                    return Ok(Some(Value::Null));
                };
                return Ok(Some(Value::Image(self.forms.add_image(image))));
            }
            (Some(("System.Collections", "Hashtable")), Some(".ctor"), [Value::Reference(id)]) => {
                self.tables.insert(*id, Default::default());
                return Ok(None);
            }
            (
                Some(("System.Collections", "Hashtable")),
                Some("ContainsKey"),
                [Value::Reference(id), Value::ManagedType(ty)],
            ) => {
                return Ok(Some(Value::Int(i32::from(
                    self.tables
                        .get(id)
                        .ok_or(vm::Fault::Reference)?
                        .contains(ty),
                ))));
            }
            (
                Some(("System.Collections", "Hashtable")),
                Some("Add"),
                [Value::Reference(id), Value::ManagedType(ty), Value::Null],
            ) => {
                if !self
                    .tables
                    .get_mut(id)
                    .ok_or(vm::Fault::Reference)?
                    .insert(*ty)
                {
                    return Err(vm::Fault::ManagedException);
                }
                return Ok(None);
            }
            (
                Some(("System.Collections", "Hashtable")),
                Some("Remove"),
                [Value::Reference(id), Value::ManagedType(ty)],
            ) => {
                self.tables
                    .get_mut(id)
                    .ok_or(vm::Fault::Reference)?
                    .remove(ty);
                return Ok(None);
            }
            (Some(("System", "Activator")), Some("CreateInstance"), [Value::ManagedType(ty)]) => {
                let ctor = self
                    .assembly
                    .constructor(*ty)
                    .ok_or(vm::Fault::InvalidSignature)?;
                return machine.construct(self, ctor, depth + 1).map(Some);
            }
            (
                Some(("System.Runtime.CompilerServices", "RuntimeHelpers")),
                Some("GetObjectValue"),
                [value],
            ) => return Ok(Some(*value)),
            (Some(("System.Globalization", "CultureInfo")), Some("get_CurrentCulture"), []) => {
                return Ok(Some(Value::Culture));
            }
            (
                Some(("System.Globalization", "CultureInfo")),
                Some("CreateSpecificCulture"),
                [name],
            ) if string(*name)
                .is_some_and(|name| name.is_empty() || name.eq_ignore_ascii_case("en-US")) =>
            {
                return Ok(Some(Value::Culture));
            }
            (Some(("System", "Single")), Some("Parse"), [text, Value::Culture]) => {
                let value: f32 = string(*text)
                    .ok_or(vm::Fault::Reference)?
                    .trim()
                    .parse()
                    .map_err(|_| vm::Fault::ManagedException)?;
                return Ok(Some(Value::Float(value.to_bits())));
            }
            (Some(("System", "Int32")), Some("Parse"), [text]) => {
                let value = string(*text)
                    .ok_or(vm::Fault::Reference)?
                    .trim()
                    .parse()
                    .map_err(|_| vm::Fault::ManagedException)?;
                return Ok(Some(Value::Int(value)));
            }
            (Some(("System", "String")), Some("get_Length"), [value]) => {
                let text = string(*value).ok_or(vm::Fault::Reference)?;
                return Ok(Some(Value::Int(text.encode_utf16().count() as i32)));
            }
            (Some(("System", "String")), Some("StartsWith"), [value, prefix]) => {
                let value = string(*value).ok_or(vm::Fault::Reference)?;
                let prefix = string(*prefix).ok_or(vm::Fault::Reference)?;
                return Ok(Some(Value::Int(i32::from(value.starts_with(&prefix)))));
            }
            (
                Some(("System", "String")),
                Some("IndexOf"),
                [value, Value::Int(unit), start @ ..],
            ) if matches!(start, [] | [Value::Int(_)]) => {
                let value = string(*value).ok_or(vm::Fault::Reference)?;
                let start = match start {
                    [Value::Int(start)] => {
                        usize::try_from(*start).map_err(|_| vm::Fault::ManagedException)?
                    }
                    _ => 0,
                };
                let mut units = value.encode_utf16().enumerate();
                for _ in 0..start {
                    units.next().ok_or(vm::Fault::ManagedException)?;
                }
                let index = units
                    .find(|&(_, c)| c == *unit as u16)
                    .map_or(-1, |(index, _)| index as i32);
                return Ok(Some(Value::Int(index)));
            }
            (
                Some(("System", "String")),
                Some("Substring"),
                [value, Value::Int(start), Value::Int(length)],
            ) => {
                let text = string(*value).ok_or(vm::Fault::Reference)?;
                let start = usize::try_from(*start).map_err(|_| vm::Fault::ManagedException)?;
                let length = usize::try_from(*length).map_err(|_| vm::Fault::ManagedException)?;
                let units: Vec<_> = text.encode_utf16().collect();
                let end = start
                    .checked_add(length)
                    .ok_or(vm::Fault::ManagedException)?;
                Some(
                    String::from_utf16(units.get(start..end).ok_or(vm::Fault::ManagedException)?)
                        .map_err(|_| vm::Fault::ManagedException)?,
                )
            }
            (Some(("System", "String")), Some("Format"), [Value::Culture, format, array]) => {
                let format = string(*format).ok_or(vm::Fault::Reference)?;
                let items = machine.array(*array).ok_or(vm::Fault::Reference)?;
                if let [Value::Int(value)] = items {
                    Some(format.replace("{0}", &value.to_string()))
                } else {
                    return Err(vm::Fault::InvalidSignature);
                }
            }
            (Some(("System.Threading", "Thread")), Some("GetNamedDataSlot"), [name]) => {
                let name = string(*name).ok_or(vm::Fault::Reference)?;
                let id = self
                    .data_slots
                    .iter()
                    .position(|(key, _)| key == &name)
                    .unwrap_or_else(|| {
                        self.data_slots.push((name, Value::Null));
                        self.data_slots.len() - 1
                    });
                return Ok(Some(Value::DataSlot(id)));
            }
            (Some(("System.Threading", "Thread")), Some("GetData"), [Value::DataSlot(id)]) => {
                return Ok(Some(
                    self.data_slots.get(*id).ok_or(vm::Fault::Reference)?.1,
                ));
            }
            (
                Some(("System.Threading", "Thread")),
                Some("SetData"),
                [Value::DataSlot(id), value],
            ) => {
                self.data_slots.get_mut(*id).ok_or(vm::Fault::Reference)?.1 = *value;
                return Ok(None);
            }
            (Some(("System.Reflection", "Assembly")), Some("GetName"), [Value::Assembly]) => {
                return Ok(Some(Value::AssemblyName));
            }
            (
                Some(("System.Reflection", "AssemblyName")),
                Some("get_CodeBase"),
                [Value::AssemblyName],
            ) => Some(self.program_path.clone()),
            (Some(("System.IO", "Path")), Some("GetDirectoryName"), [path]) => string(*path)
                .and_then(|path| path.rsplit_once(['\\', '/']).map(|(dir, _)| dir.to_owned())),
            (Some(("System", "String")), Some("Concat"), [first, second, third]) => Some(
                [first, second, third]
                    .into_iter()
                    .map(|value| string(*value))
                    .collect::<Option<Vec<_>>>()
                    .ok_or(vm::Fault::InvalidSignature)?
                    .concat(),
            ),
            (Some(("System", "String")), Some("Concat"), [left, right]) => string(*left)
                .zip(string(*right))
                .map(|(left, right)| left + &right),
            (
                Some(("System.IO", "StreamReader")),
                Some(".ctor"),
                [Value::Reference(id), handle],
            ) if machine.stream(*handle).is_some() => {
                let (stream, position, bytes) = self
                    .resource_tail(machine, *handle)
                    .ok_or(vm::Fault::Reference)?;
                let start = if bytes.starts_with(b"\xef\xbb\xbf") {
                    3
                } else {
                    0
                };
                machine.open_resource_reader(*id, stream, position + start)?;
                return Ok(None);
            }
            (
                Some(("System.IO", "TextReader" | "StreamReader")),
                Some("ReadLine"),
                [Value::Reference(id)],
            ) => {
                let (stream, offset) = machine.resource_reader(*id).ok_or(vm::Fault::Reference)?;
                let bytes = self
                    .streams
                    .get(stream)
                    .and_then(|stream| *stream)
                    .and_then(|data| data.get(*offset..))
                    .ok_or(vm::Fault::Reference)?;
                if bytes.is_empty() {
                    return Ok(Some(Value::Null));
                }
                let length = bytes
                    .iter()
                    .position(|&b| matches!(b, b'\r' | b'\n'))
                    .unwrap_or(bytes.len());
                let terminator = match bytes.get(length..) {
                    Some([b'\r', b'\n', ..]) => 2,
                    Some([_, ..]) => 1,
                    _ => 0,
                };
                *offset += length + terminator;
                Some(String::from_utf8_lossy(&bytes[..length]).into_owned())
            }
            (Some(("System.IO", "StreamReader")), Some(".ctor"), [Value::Reference(id), path]) => {
                let path = string(*path).ok_or(vm::Fault::InvalidSignature)?;
                self.storage.open_reader(*id, &path)?;
                return Ok(None);
            }
            (
                Some(("System.IO", "StreamWriter")),
                Some(".ctor"),
                [Value::Reference(id), path, Value::Int(0)],
            ) => {
                let path = string(*path).ok_or(vm::Fault::InvalidSignature)?;
                self.storage.open_writer(*id, &path)?;
                return Ok(None);
            }
            _ => None,
        };
        match (kind, member, args) {
            (Some(("System", "Type")), Some("GetTypeFromHandle"), [Value::MetadataToken(ty)]) => {
                return Ok(Some(Value::ManagedType(*ty)));
            }
            (
                Some(("System.Xml.Serialization", "XmlSerializer")),
                Some(".ctor"),
                [Value::Reference(serializer), Value::ManagedType(ty)],
            ) => {
                self.storage.serializer(*serializer, *ty);
                return Ok(None);
            }
            (
                Some(("System.Xml.Serialization", "XmlSerializer")),
                Some("Serialize"),
                [Value::Reference(serializer), Value::Reference(writer), object],
            ) => {
                self.storage
                    .serialize(&self.assembly, machine, *serializer, *writer, *object)?;
                return Ok(None);
            }
            (
                Some(("System.Xml.Serialization", "XmlSerializer")),
                Some("Deserialize"),
                [Value::Reference(serializer), Value::Reference(reader)],
            ) => {
                let (constructor, fields) =
                    self.storage
                        .deserialize_plan(&self.assembly, *serializer, *reader)?;
                let object = machine.construct(self, constructor, depth + 1)?;
                let Value::Reference(id) = object else {
                    return Err(vm::Fault::Reference);
                };
                for (token, value) in fields {
                    machine.write_address(Value::FieldAddress(id, token), value)?;
                }
                return Ok(Some(object));
            }
            (
                Some(("System.IO", "TextReader" | "TextWriter" | "StreamReader")),
                Some("Close"),
                [Value::Reference(id)],
            ) => {
                self.storage.close(*id);
                machine.close_resource_reader(*id);
                return Ok(None);
            }
            _ => {}
        }
        if let Some(text) = text {
            return self.intern(text).map(Some);
        }
        if let (Some(("System.Diagnostics", "Debug")), Some("WriteLine"), [value]) =
            (kind, member, args)
        {
            if self.assembly.debug_write_line(token) {
                let message = self
                    .resolve_string(*value)
                    .ok_or(vm::Fault::InvalidSignature)?;
                if std::env::var_os("POCKETHLE_NETCF_TRACE").is_some() {
                    eprintln!("Guest debug {message:?}");
                }
                return Ok(None);
            }
        }
        if let (Some(("System.Windows.Forms", "Application")), Some("Run"), [form])
        | (Some(("System.Windows.Forms", "Control")), Some("Show"), [form]) =
            (kind, member, args)
        {
            let owner = machine.constructor(*form).ok_or(vm::Fault::Reference)?;
            let paint = self.assembly.override_method(owner, "OnPaint", 1);
            self.forms.run(*form, paint).ok_or(vm::Fault::Reference)?;
            return Ok(None);
        }
        if kind == Some(("System", "Math")) {
            let float = |value: vm::Value| match value {
                vm::Value::Float(bits) => Some(f64::from(f32::from_bits(bits))),
                vm::Value::Double(bits) => Some(f64::from_bits(bits)),
                _ => None,
            };
            let result = match (member, args) {
                (Some("Pow"), [Value::Double(x), Value::Double(y)])
                    if self.assembly.is_double_power(token) =>
                {
                    Some(f64::from_bits(*x).powf(f64::from_bits(*y)))
                }
                (Some("Atan"), [v]) => float(*v).map(f64::atan),
                (Some("Atan2"), [y, x]) => float(*y).zip(float(*x)).map(|(y, x)| y.atan2(x)),
                (Some("Abs"), [value]) => float(*value).map(f64::abs),
                (Some("Sin"), [value]) => float(*value).map(f64::sin),
                (Some("Cos"), [value]) => float(*value).map(f64::cos),
                (Some("Tan"), [value]) => float(*value).map(f64::tan),
                (Some("Sqrt"), [value]) => float(*value).map(f64::sqrt),
                (Some("Round"), [value]) => float(*value).map(f64::round_ties_even),
                _ => None,
            };
            if let Some(value) = result {
                let single = member == Some("Abs") && matches!(args, [vm::Value::Float(_)]);
                return Ok(Some(if single {
                    vm::Value::Float((value as f32).to_bits())
                } else {
                    vm::Value::Double(value.to_bits())
                }));
            }
        }
        if let (Some(("System", "IntPtr")), Some("op_Explicit"), [pointer]) = (kind, member, args) {
            if matches!(pointer, vm::Value::ArrayAddress(..) | vm::Value::Int(_)) {
                return Ok(Some(*pointer));
            }
        }
        if let (Some(("OpenGLES", "Texture")), Some(property), [vm::Value::Int(name)]) =
            (kind, member, args)
        {
            let value = match property {
                "get_Name" => Some(*name),
                "get_Width" => self
                    .graphics
                    .texture_size(*name as u32)
                    .map(|(w, _)| w as i32),
                "get_Height" => self
                    .graphics
                    .texture_size(*name as u32)
                    .map(|(_, h)| h as i32),
                _ => None,
            };
            if let Some(value) = value {
                return Ok(Some(vm::Value::Int(value)));
            }
        }
        match (kind, member, args) {
            (Some(("System", "Object")), Some(".ctor"), [Value::Reference(_)]) => {
                return Ok(None);
            }
            (Some(("System.Reflection", "Assembly")), Some("GetExecutingAssembly"), []) => {
                return Ok(Some(vm::Value::Assembly));
            }
            (
                Some(("System.Reflection", "Assembly")),
                Some("GetManifestResourceStream"),
                [vm::Value::Assembly, name],
            ) => {
                if let Some(data) = string(*name).and_then(|name| self.assembly.resource(&name)) {
                    let id = if let Some(id) = self.streams.iter().position(Option::is_none) {
                        self.streams[id] = Some(data);
                        id
                    } else {
                        self.streams.try_reserve(1).map_err(|_| vm::Fault::Budget)?;
                        self.streams.push(Some(data));
                        self.streams.len() - 1
                    };
                    return machine.open_stream(id).map(Some);
                }
                return Ok(Some(vm::Value::Null));
            }
            (
                Some(("OpenGLES", "Texture")),
                Some("LoadStream"),
                [handle, vm::Value::Int(filter)],
            ) => {
                if let Some(texture) = self
                    .resource_tail(machine, *handle)
                    .and_then(|(_, _, data)| self.graphics.texture(data, *filter != 0))
                {
                    return Ok(Some(vm::Value::Int(texture as i32)));
                }
            }
            _ => {}
        }
        if kind == Some(("System", "IDisposable")) && member == Some("Dispose") {
            if let [vm::Value::Reference(id)] = args {
                if self.files.close(*id) {
                    return Ok(None);
                }
            }
            if let Some(value) = self.sensors.call("IDisposable", "Dispose", args) {
                return Ok(value);
            }
        }
        if let (Some(("Sensors", class)), Some(name)) = (kind, member) {
            let sample = match args {
                [address] => machine.read_address(*address),
                _ => None,
            };
            let sample_args = sample.map(|sample| [sample]);
            let args = sample_args
                .as_ref()
                .map_or(args, |values| values.as_slice());
            if let Some(value) = self.sensors.call(class, name, args) {
                return Ok(value);
            }
        }
        if let (Some(("OpenGLES", "egl")), Some(name)) = (kind, member) {
            if name == "CreateContext" && self.d3dm.has_device() {
                return Err(vm::Fault::UnsupportedD3dmState);
            }
            if let Some(result) = self.graphics.egl(machine, name, args) {
                return result;
            }
        }
        if kind == Some(("OpenGLES", "Vector3f")) {
            use vm::Value::{Float, Vector3};
            let value = match (member, args) {
                (Some("op_Multiply"), [Vector3(vector), Float(scale)]) => Some(
                    vector.map(|bits| (f32::from_bits(bits) * f32::from_bits(*scale)).to_bits()),
                ),
                (Some("op_Addition" | "op_Subtraction"), [Vector3(left), Vector3(right)]) => {
                    Some(std::array::from_fn(|i| {
                        let (left, right) = (f32::from_bits(left[i]), f32::from_bits(right[i]));
                        if member == Some("op_Addition") {
                            left + right
                        } else {
                            left - right
                        }
                        .to_bits()
                    }))
                }
                _ => None,
            };
            if let Some(value) = value {
                return Ok(Some(Vector3(value)));
            }
        }
        if let (Some(("OpenGLES", "gl")), Some(name)) = (kind, member) {
            if let Some(result) = self.graphics.gl(machine, name, args) {
                return Ok(result);
            }
        }
        if kind == Some(("System.Runtime.CompilerServices", "RuntimeHelpers"))
            && member == Some("InitializeArray")
        {
            if let [array, vm::Value::MetadataToken(field)] = args {
                if let Some(bytes) = machine.bytes_mut(*array) {
                    let data = self
                        .assembly
                        .field_data(*field, bytes.len())
                        .ok_or(vm::Fault::Reference)?;
                    bytes.copy_from_slice(data);
                    return Ok(None);
                }
                if let Some(elements) = machine.array_mut(*array) {
                    let length = elements.len().checked_mul(4).ok_or(vm::Fault::Budget)?;
                    if let Some(data) = self.assembly.field_data(*field, length) {
                        for (element, bytes) in elements.iter_mut().zip(data.chunks_exact(4)) {
                            let word = u32::from_le_bytes(bytes.try_into().unwrap());
                            *element = if matches!(element, Value::Float(_)) {
                                Value::Float(word)
                            } else {
                                Value::Int(word as i32)
                            };
                        }
                        return Ok(None);
                    }
                }
            }
        }
        if let (Some(("Microsoft.VisualBasic", "VBMath")), Some(name)) = (kind, member) {
            if let Some(result) = self.system.vb_random(name, args) {
                return Ok(result);
            }
        }
        if let (Some(("System", "Random")), Some(name)) = (kind, member) {
            if let Some(result) = self.system.random(name, args) {
                return result;
            }
        }
        if let (
            Some((
                "System.Windows.Forms",
                class @ ("Form" | "ScrollableControl" | "Panel" | "Label" | "Button" | "CheckBox"
                | "ComboBox" | "Timer" | "MenuItem" | "MainMenu" | "Control" | "Menu"
                | "TreeView" | "Splitter" | "ContextMenu" | "ContainerControl"
                | "ListControl" | "PictureBox"),
            )),
            Some(name),
        ) = (kind, member)
        {
            if let Some(result) = self.forms.call(machine, class, name, args) {
                return Ok(result);
            }
        }
        if let (
            Some(("", class @ ("ControlCollection" | "ObjectCollection" | "MenuItemCollection"))),
            Some(name),
        ) = (kind, member)
        {
            if let Some(result) = self.forms.call(machine, class, name, args) {
                return Ok(result);
            }
        }
        if kind == Some(("System.Drawing", "Point")) {
            use vm::Value::{Int, Null, Point};
            match (member, args) {
                (Some("set_X" | "set_Y"), [address, Int(value)]) => {
                    let (x, y) = match machine.read_address(*address) {
                        Some(Point(x, y)) => (x, y),
                        Some(Null) => (0, 0),
                        _ => return Err(vm::Fault::Reference),
                    };
                    let value = if member == Some("set_X") {
                        Point(*value, y)
                    } else {
                        Point(x, *value)
                    };
                    machine.write_address(*address, value)?;
                    return Ok(None);
                }
                (Some("get_X" | "get_Y"), [address]) => {
                    if let Some(Point(x, y)) = machine.read_address(*address) {
                        return Ok(Some(Int(if member == Some("get_X") { x } else { y })));
                    }
                }
                _ => {}
            }
        }
        if let (Some(("System.Drawing", "Rectangle")), Some(member), [address]) =
            (kind, member, args)
        {
            if let Some(vm::Value::Rectangle(x, y, w, h)) = machine.read_address(*address) {
                let value = match member {
                    "get_X" | "get_Left" => Some(x),
                    "get_Y" | "get_Top" => Some(y),
                    "get_Width" => Some(w),
                    "get_Height" => Some(h),
                    _ => None,
                };
                if let Some(value) = value {
                    return Ok(Some(vm::Value::Int(value)));
                }
            }
        }
        if let (
            Some(("System.Drawing", "Size")),
            Some(member @ ("get_Width" | "get_Height")),
            [address],
        ) = (kind, member, args)
        {
            if let Some(vm::Value::Size(w, h)) = machine.read_address(*address) {
                return Ok(Some(vm::Value::Int(if member == "get_Width" {
                    w
                } else {
                    h
                })));
            }
        }
        if kind == Some(("System.Drawing", "Font"))
            && member == Some(".ctor")
            && self.forms.font(args).is_some()
        {
            return Ok(None);
        }
        if kind == Some(("System.Drawing", "Color")) && args.is_empty() {
            if let Some(color) = match member {
                Some("get_DarkTurquoise") => Some(0xff00ced1u32),
                Some("get_DarkGray") => Some(0xffa9a9a9u32),
                Some("get_DarkGreen") => Some(0xff006400u32),
                Some("get_Green") => Some(0xff008000u32),
                Some("get_MediumBlue") => Some(0xff0000cdu32),
                Some("get_Purple") => Some(0xff800080u32),
                Some("get_SkyBlue") => Some(0xff87ceebu32),
                Some("get_Red") => Some(0xffff0000u32),
                Some("get_Gray") => Some(0xff808080u32),
                Some("get_Blue") => Some(0xff0000ffu32),
                Some("get_DarkGoldenrod") => Some(0xffb8860bu32),
                Some("get_MediumOrchid") => Some(0xffba55d3u32),
                Some("get_CornflowerBlue") => Some(0xff6495edu32),
                Some("get_Cornsilk") => Some(0xfffff8dcu32),
                Some("get_Gold") => Some(0xffff_d700u32),
                Some("get_Wheat") => Some(0xfff5deb3u32),
                Some("get_White") => Some(0xffff_ffffu32),
                Some("get_Black") => Some(0xff00_0000u32),
                _ => None,
            } {
                return Ok(Some(vm::Value::Int(color as i32)));
            }
        }
        if let (Some(("System.Drawing", "Color")), Some("FromArgb")) = (kind, member) {
            use vm::Value::Int;
            let component = |value: i32| (0..=255).contains(&value);
            match args {
                [Int(argb)] => return Ok(Some(Int(*argb))),
                [Int(red), Int(green), Int(blue)]
                    if [*red, *green, *blue].into_iter().all(component) =>
                {
                    return Ok(Some(Int((-1 << 24) | (red << 16) | (green << 8) | blue)));
                }
                [Int(alpha), Int(red), Int(green), Int(blue)]
                    if [*alpha, *red, *green, *blue].into_iter().all(component) =>
                {
                    return Ok(Some(Int((alpha << 24) | (red << 16) | (green << 8) | blue)));
                }
                _ => {}
            }
        }
        self.unresolved = member;
        self.unresolved_type = kind;
        Err(vm::Fault::UnsupportedCall(token))
    }
}

#[derive(Debug)]
pub enum StartupError<'a> {
    Assembly,
    InvalidScreen,
    Execution {
        fault: vm::Fault,
        unresolved_member: Option<&'a str>,
        unresolved_type: Option<(&'a str, &'a str)>,
    },
}

pub struct Session<'a> {
    startup: Startup<'a>,
    forms_frame: Option<(u64, pocket_kernel::Framebuffer)>,
    forms_canvas: Option<pocket_kernel::Framebuffer>,
    next_collection: u64,
    machine: vm::Machine,
}

impl<'a> Session<'a> {
    pub fn start(
        bytes: &'a [u8],
        size: (u32, u32),
        budget: usize,
    ) -> Result<Self, StartupError<'a>> {
        Self::start_in(bytes, size, budget, None, None, (false, 1), None)
    }

    pub(crate) fn start_in(
        bytes: &'a [u8],
        size: (u32, u32),
        budget: usize,
        save_root: Option<std::path::PathBuf>,
        guest_path: Option<String>,
        gpu: (bool, u8),
        asset_root: Option<std::path::PathBuf>,
    ) -> Result<Self, StartupError<'a>> {
        let mut session =
            Self::prepare(bytes, size, budget, save_root, guest_path, gpu, asset_root)?;
        session.initialize(budget)?;
        Ok(session)
    }
    pub(crate) fn prepare(
        bytes: &'a [u8],
        size: (u32, u32),
        budget: usize,
        save_root: Option<std::path::PathBuf>,
        guest_path: Option<String>,
        gpu: (bool, u8),
        asset_root: Option<std::path::PathBuf>,
    ) -> Result<Self, StartupError<'a>> {
        if !(1..=2048).contains(&size.0) || !(1..=2048).contains(&size.1) {
            return Err(StartupError::InvalidScreen);
        }
        let assembly = Assembly::read(bytes).ok_or(StartupError::Assembly)?;

        let program_path =
            guest_path.unwrap_or_else(|| r"\Program Files\Application\application.exe".into());
        let mut assets = pocket_kernel::vfs::Vfs::new();
        if let Some((root, (directory, _))) = asset_root.zip(program_path.rsplit_once(['\\', '/']))
        {
            assets.mount_read_only(directory, root);
        }
        let mut startup = Startup {
            dialog: None,
            htc: crate::htc::Services::new(&assembly),
            assembly,
            unresolved: None,
            files: Default::default(),
            streams: Vec::new(),
            unresolved_type: None,
            system: system::Services::default(),
            forms: forms::Forms::default(),
            d3dm: Default::default(),
            graphics: graphics::Graphics::new(size, gpu),
            sensors: sensors::Sensors::default(),
            strings: Vec::new(),
            string_ids: Default::default(),
            string_bytes: 0,
            started: std::time::Instant::now(),
            clock: Default::default(),
            audio: pocket_kernel::AudioEngine::new(),
            fmod: Default::default(),
            assets,
            data_slots: Vec::new(),
            drawing_colors: Default::default(),
            pen_widths: Default::default(),
            resource_types: Default::default(),
            tables: Default::default(),
            program_path,
            storage: storage::Storage::default(),
        };
        startup.storage.root = save_root;
        startup.forms.set_display_size(size);
        Ok(Self {
            startup,
            machine: vm::Machine::new(budget),
            forms_frame: None,
            forms_canvas: None,
            next_collection: 1000,
        })
    }
    pub(crate) fn set_dialog(&mut self, dialog: &'a dyn Fn(&str) -> bool) {
        self.startup.dialog = Some(dialog);
    }
    pub(crate) fn initialize(&mut self, budget: usize) -> Result<(), StartupError<'a>> {
        let startup = &mut self.startup;
        let machine = &mut self.machine;
        let entry = startup
            .assembly
            .entry_point()
            .ok_or(StartupError::Assembly)?
            .token;
        machine
            .run(startup, entry)
            .map_err(|fault| startup.error(fault))?;

        for (sender, handler) in startup.forms.initial_events() {
            machine
                .event(startup, sender, handler, budget)
                .map_err(|fault| startup.error(fault))?;
        }
        if startup.forms.take_invalidated() {
            if let Some((form, paint)) = startup.forms.paint_callback() {
                machine
                    .control_callback(startup, form, paint, budget)
                    .map_err(|fault| startup.error(fault))?;
            }
        }
        self.refresh_forms_frame();
        Ok(())
    }

    pub(crate) fn audio(&mut self) -> &mut pocket_kernel::AudioEngine {
        &mut self.startup.audio
    }

    pub(crate) fn copy_vsync(&self) -> bool {
        self.startup.d3dm.copy_vsync()
    }

    pub fn set_acceleration(&mut self, value: [f32; 3]) {
        self.startup.sensors.set_acceleration(value);
    }

    fn rendered_frame(&self) -> Option<(u64, (u32, u32), &[u8])> {
        self.startup
            .d3dm
            .frame()
            .or_else(|| self.startup.graphics.frame())
    }

    fn form_coordinates(&self, x: u16, y: u16) -> (u16, u16) {
        if self.rendered_frame().is_none() {
            let (width, height) = self.startup.forms.display_size();
            let (w, h) = self.startup.forms.canvas_size();
            (
                (u32::from(x) * w / width).min(w - 1) as u16,
                (u32::from(y) * h / height).min(h - 1) as u16,
            )
        } else {
            (x, y)
        }
    }

    pub fn pointer_down(&mut self, x: u16, y: u16, budget: usize) -> Result<(), StartupError<'a>> {
        let (x, y) = self.form_coordinates(x, y);
        self.startup.forms.set_pointer(x, y);
        for (sender, handler, event) in self.startup.forms.pointer_down_events(x, y) {
            self.machine
                .event_with_args(&mut self.startup, sender, handler, event, budget)
                .map_err(|fault| self.startup.error(fault))?;
        }
        self.finish_close(budget)
    }

    pub fn click(&mut self, x: u16, y: u16, budget: usize) -> Result<(), StartupError<'a>> {
        let (x, y) = self.form_coordinates(x, y);
        self.startup.forms.set_pointer(x, y);
        let (x, y) = (i32::from(x), i32::from(y));
        if self.startup.forms.release_splitter(x, y) {
            self.refresh_forms_frame();
            return self.finish_close(budget);
        }
        let Some((target, (left, top))) = self.startup.forms.hit_test(x, y) else {
            return self.finish_close(budget);
        };
        let method = self
            .machine
            .constructor(vm::Value::Reference(target))
            .and_then(|owner| self.startup.assembly.click_override(owner));
        let mouse = vm::Value::MouseEvent(x.saturating_sub(left), y.saturating_sub(top));
        let events = self
            .startup
            .forms
            .click_events(target, mouse, method.is_some());
        if let Some(method) = method {
            self.machine
                .control_callback(&mut self.startup, target, method, budget)
                .map_err(|fault| self.startup.error(fault))?;
        }
        for (sender, handler, event) in events {
            self.machine
                .event_with_args(&mut self.startup, sender, handler, event, budget)
                .map_err(|fault| self.startup.error(fault))?;
        }
        self.refresh_forms_frame();
        self.finish_close(budget)
    }

    pub(crate) fn navigation_wheel(
        &mut self,
        delta: i16,
        budget: usize,
    ) -> Result<(), StartupError<'a>> {
        let Some(form) = self.startup.forms.main_form() else {
            return Ok(());
        };
        let Some((handlers, args)) =
            self.startup
                .htc
                .wheel(form, delta, self.startup.started.elapsed())
        else {
            return Ok(());
        };
        self.machine
            .dispatch_pair(&mut self.startup, &handlers, args, budget)
            .map_err(|fault| self.startup.error(fault))?;
        self.finish_close(budget)
    }

    pub(crate) fn key_event(
        &mut self,
        key: i32,
        down: bool,
        budget: usize,
    ) -> Result<(), StartupError<'a>> {
        let Some(form) = self.startup.forms.main_form() else {
            return Ok(());
        };
        let event = if down { "KeyDown" } else { "KeyUp" };
        let handlers = self
            .startup
            .forms
            .event_handlers(form, event)
            .unwrap_or_default();
        if !handlers.is_empty() {
            self.machine
                .dispatch_pair(
                    &mut self.startup,
                    &handlers,
                    [vm::Value::Reference(form), vm::Value::KeyCode(key)],
                    budget,
                )
                .map_err(|fault| self.startup.error(fault))?;
        }
        self.finish_close(budget)
    }
    pub fn key_press(&mut self, ch: u16, budget: usize) -> Result<(), StartupError<'a>> {
        let Some(form) = self.startup.forms.main_form() else {
            return Ok(());
        };
        if let Some(method) = self
            .machine
            .constructor(vm::Value::Reference(form))
            .and_then(|owner| {
                self.startup
                    .assembly
                    .override_method(owner, "OnKeyPress", 1)
            })
        {
            self.machine
                .control_callback_with_args(
                    &mut self.startup,
                    form,
                    method,
                    vm::Value::KeyChar(ch),
                    budget,
                )
                .map_err(|fault| self.startup.error(fault))?;
        }
        self.finish_close(budget)
    }

    pub fn close(&mut self, budget: usize) -> Result<(), StartupError<'a>> {
        self.startup.forms.request_close();
        self.finish_close(budget)
    }

    fn finish_close(&mut self, budget: usize) -> Result<(), StartupError<'a>> {
        let Some(form) = self.startup.forms.take_closed_form() else {
            return Ok(());
        };
        self.machine.stop_pump();
        if let Some(closing) = self
            .machine
            .constructor(vm::Value::Reference(form))
            .and_then(|owner| self.startup.assembly.override_method(owner, "OnClosing", 1))
        {
            self.machine
                .control_callback(&mut self.startup, form, closing, budget)
                .map_err(|fault| self.startup.error(fault))?;
        } else if let Some(handlers) = self.startup.forms.event_handlers(form, "Closing") {
            for handler in handlers {
                self.machine
                    .event(&mut self.startup, form, handler, budget)
                    .map_err(|fault| self.startup.error(fault))?;
            }
        }
        Ok(())
    }

    pub(crate) fn paint_controls(&self, frame: &mut pocket_kernel::Framebuffer) {
        if self.rendered_frame().is_some() {
            self.startup
                .forms
                .paint_controls(frame, |token| self.startup.assembly.user_string(token));
        }
    }

    fn refresh_forms_frame(&mut self) {
        if self.rendered_frame().is_some() || !self.startup.forms.running() {
            return;
        }
        self.startup.forms.dock_controls();
        let (width, height) = self.startup.forms.display_size();
        let (generation, framebuffer) = self
            .forms_frame
            .get_or_insert_with(|| (0, pocket_kernel::Framebuffer::new(width, height)));
        let (w, h) = self.startup.forms.canvas_size();
        let draw = |target: &mut pocket_kernel::Framebuffer| {
            target.fill(0);
            self.startup
                .forms
                .paint_controls(target, |token| self.startup.assembly.user_string(token));
        };
        if (w, h) == (width, height) {
            draw(framebuffer);
        } else {
            if self
                .forms_canvas
                .as_ref()
                .is_none_or(|canvas| (canvas.width, canvas.height) != (w, h))
            {
                self.forms_canvas = Some(pocket_kernel::Framebuffer::new(w, h));
            }
            let canvas = self.forms_canvas.as_mut().unwrap();
            draw(canvas);
            copy_frame(framebuffer, (w, h), &canvas.pixels);
        }
        *generation = generation.wrapping_add(1);
    }

    pub fn frame(&self) -> Option<(u64, (u32, u32), &[u8])> {
        self.rendered_frame().or_else(|| {
            let (generation, frame) = self.forms_frame.as_ref()?;
            Some((
                *generation,
                (frame.width, frame.height),
                frame.pixels.as_slice(),
            ))
        })
    }

    pub fn running(&self) -> bool {
        self.startup.forms.running()
    }

    fn collect_objects(&mut self) {
        let mut roots = Vec::new();
        self.startup.forms.roots(&mut roots);
        self.startup.graphics.roots(&mut roots);
        roots.extend(self.startup.data_slots.iter().map(|(_, value)| *value));
        let mut images = std::collections::BTreeSet::new();
        let mut streams = std::collections::BTreeSet::new();
        let mut keep_strings = 0;
        let live = self.machine.collect(roots, |value, pending| match value {
            vm::Value::Reference(id) => {
                self.startup.files.trace(id, pending);
                self.startup.htc.trace(id, pending);
                self.startup.forms.trace_control(id, pending);
                self.startup.d3dm.trace(id, pending);
            }
            vm::Value::HostString(id) => keep_strings = keep_strings.max(id + 1),
            vm::Value::FontDescription(desc) => {
                if let Some(id) = desc.face {
                    keep_strings = keep_strings.max(id + 1)
                }
            }
            vm::Value::Image(id) => {
                images.insert(id);
            }
            vm::Value::ResourceStream(id) => {
                streams.insert(id);
            }
            _ => {}
        });
        // Reclaim transient frame text without renumbering any live string IDs.
        if self.machine.suspended() {
            for text in self.startup.strings.drain(keep_strings..) {
                self.startup.string_bytes -= text.len();
                self.startup.string_ids.remove(&text);
            }
        }
        self.startup.forms.sweep(&live, &images);
        self.startup.files.sweep(&live);
        self.startup.htc.sweep(&live);
        self.startup.d3dm.sweep(&live);
        for (id, stream) in self.startup.streams.iter_mut().enumerate() {
            if !streams.contains(&id) {
                *stream = None;
            }
        }
        self.startup.storage.sweep(&live);
        self.startup.system.sweep(&live);
        self.startup.tables.retain(|&id, _| live[id]);
        self.startup.resource_types.retain(|&id, _| live[id]);
        self.startup.pen_widths.retain(|&id, _| live[id]);
        self.startup.drawing_colors.retain(|&id, _| live[id]);
    }

    pub fn tick(&mut self, now_ms: u64, budget: usize) -> Result<(), StartupError<'a>> {
        if self.machine.suspended() {
            self.machine
                .resume(&mut self.startup, budget)
                .map_err(|fault| self.startup.error(fault))?;
            self.finish_close(budget)?;
        }
        let events = self.startup.forms.timer_events(now_ms);
        let changed = !events.is_empty();
        for (sender, handler) in events {
            self.machine
                .event(&mut self.startup, sender, handler, budget)
                .map_err(|fault| self.startup.error(fault))?;
        }
        let invalidated = self.startup.forms.take_invalidated();
        if invalidated {
            if let Some((form, paint)) = self.startup.forms.paint_callback() {
                self.machine
                    .control_callback(&mut self.startup, form, paint, budget)
                    .map_err(|fault| self.startup.error(fault))?;
            }
        }
        if changed || invalidated {
            self.refresh_forms_frame();
        }
        if now_ms >= self.next_collection {
            self.collect_objects();
            self.next_collection = now_ms.saturating_add(1000);
        }
        Ok(())
    }
}

impl<'a> Startup<'a> {
    fn resource_tail(
        &self,
        machine: &vm::Machine,
        handle: vm::Value,
    ) -> Option<(usize, usize, &'a [u8])> {
        let (slot, position) = machine.stream(handle)?;
        let start = usize::try_from(position).ok()?;
        let bytes = self.streams.get(slot)?.as_ref()?.get(start..)?;
        Some((slot, start, bytes))
    }
    fn updated_value(&self, token: u32, object: vm::Value, value: vm::Value) -> Option<vm::Value> {
        if let (vm::Value::VectorPair(keys, mut vectors), vm::Value::Vector3(v)) = (object, value) {
            vectors[keys.iter().position(|&k| k == token)?] = v;
            return Some(vm::Value::VectorPair(keys, vectors));
        }
        if let vm::Value::Vertex(layout, mut fields) = object {
            match (self.assembly.d3dm_member(token)?, value) {
                (Member::VertexFloat(expected, i), vm::Value::Float(v)) if layout == expected => {
                    *fields.get_mut(i)? = v
                }
                (Member::Color(expected, i), vm::Value::Int(v)) if layout == expected => {
                    fields[i] = v as u32
                }
                _ => return None,
            }
            return Some(vm::Value::Vertex(layout, fields));
        }
        let (vm::Value::Vector3(mut values), vm::Value::Float(value)) = (object, value) else {
            return None;
        };
        values[self.assembly.vector_axis(token)?] = value;
        Some(vm::Value::Vector3(values))
    }

    fn resolve_string(&self, value: vm::Value) -> Option<String> {
        match value {
            vm::Value::StringToken(token) => self.assembly.user_string(token),
            vm::Value::HostString(index) => self.strings.get(index).map(|text| text.to_string()),
            _ => None,
        }
    }

    fn intern(&mut self, text: String) -> Result<vm::Value, vm::Fault> {
        if let Some(&index) = self.string_ids.get(text.as_str()) {
            return Ok(vm::Value::HostString(index));
        }
        let bytes = self
            .string_bytes
            .checked_add(text.len())
            .ok_or(vm::Fault::Budget)?;
        if bytes > 16 * 1024 * 1024 || self.strings.len() >= 262_144 {
            return Err(vm::Fault::Budget);
        }
        let index = self.strings.len();
        let text: std::rc::Rc<str> = text.into();
        self.string_ids.insert(text.clone(), index);
        self.strings.push(text);
        self.string_bytes = bytes;
        Ok(vm::Value::HostString(index))
    }
    fn error(&self, fault: vm::Fault) -> StartupError<'a> {
        StartupError::Execution {
            fault,
            unresolved_member: self.unresolved,
            unresolved_type: self.unresolved_type,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Session;
    #[test]
    #[ignore = "requires POCKETHLE_DETECTOR_VELES_EXE"]
    fn detector_veles_displays_and_runs_its_forms_timers() {
        let exe = std::env::var_os("POCKETHLE_DETECTOR_VELES_EXE").unwrap();
        let bytes = std::fs::read(exe).unwrap();
        assert!(crate::references_accelerometer(&bytes));
        let assets =
            std::env::var_os("POCKETHLE_DETECTOR_VELES_ASSETS").map(std::path::PathBuf::from);
        let verify_audio = assets.is_some();
        let mut session =
            Session::start_in(&bytes, (480, 640), 500_000, None, None, (false, 1), assets).unwrap();
        let tap = session.audio().tap();
        if verify_audio {
            let bytes = super::storage::read_bounded(
                &mut session.startup.assets,
                r"\Program Files\Application\anomaly.wav",
                4 * 1024 * 1024,
            )
            .unwrap();
            let sample = session.startup.fmod.load(&bytes).unwrap();
            assert!(session
                .startup
                .fmod
                .play(&session.startup.audio, -1, sample)
                .is_some());
            assert!(session.startup.fmod.free(sample));
        }
        let mut pcm = [0i16; 4096];
        let mut heard = false;
        session.set_acceleration([4.9, 8.487, 0.0]);
        assert!((session.startup.sensors.tilt_heading() - 30.0).abs() < 0.1);
        let initial = session.frame().unwrap().2.to_vec();
        assert!(initial.iter().any(|byte| *byte != 0));
        for now in (0..120_000).step_by(40) {
            session
                .tick(now, 500_000)
                .unwrap_or_else(|error| panic!("timer at {now}: {error:?}"));
            let samples = tap.drain_into(&mut pcm);
            heard |= pcm[..samples].iter().any(|&sample| sample != 0);
        }
        assert_ne!(initial, session.frame().unwrap().2);
        session.click(270, 360, 500_000).unwrap();
        for now in (120_000..123_000).step_by(40) {
            session
                .tick(now, 500_000)
                .unwrap_or_else(|error| panic!("after click at {now}: {error:?}"));
        }
        assert!(session.running());
        eprintln!(
            "Veles at 33s: {} objects, {} host strings",
            session.machine.object_count(),
            session.startup.strings.len()
        );
        assert!(session.machine.object_count() < 512);
        if verify_audio {
            assert!(heard, "Detector Veles produced no mixed PCM");
        }
    }

    /// Check the liquid itself, independently of moving bubbles and UI controls.
    #[test]
    #[ignore = "requires POCKETHLE_DIAMOND_BEER_EXE"]
    fn diamond_beer_renders_duvel_and_moves_the_liquid() {
        let exe = std::env::var_os("POCKETHLE_DIAMOND_BEER_EXE").unwrap();
        let bytes = std::fs::read(exe).unwrap();
        const BUDGET: usize = 500_000;
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let render = |acceleration, show_logo| {
            let save = tempfile::tempdir().unwrap();
            let mut session = Session::start_in(
                &bytes,
                (240, 320),
                BUDGET,
                Some(save.path().to_path_buf()),
                None,
                (gpu, 1),
                None,
            )
            .unwrap();
            if show_logo {
                for (x, y) in [
                    (3, 310),
                    (110, 73),
                    (110, 73),
                    (110, 73),
                    (95, 100),
                    (65, 188),
                ] {
                    session.click(x, y, BUDGET).unwrap();
                }
            }
            session.set_acceleration(acceleration);
            for now in (0..400).step_by(40) {
                session.tick(now, BUDGET).unwrap();
            }
            assert_eq!(session.startup.graphics.gpu_active(), gpu);
            let frame = session.frame().unwrap().2.to_vec();
            session.close(BUDGET).unwrap();
            assert!(save.path().join("Settings.xml").is_file());
            frame
        };
        let upright = render([0.0, 9.8, 0.0], false);
        let right = render([4.9, 8.487, 0.0], true);
        let left = render([-4.9, 8.487, 0.0], true);
        let pixel = |frame: &[u8], x: usize, y: usize| {
            let offset = (y * 240 + x) * 2;
            u16::from_le_bytes([frame[offset], frame[offset + 1]])
        };
        let red_logo_pixels = (45..175)
            .flat_map(|y| (30..210).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let p = pixel(&right, x, y);
                (p >> 11) > 16 && ((p >> 5) & 63) < 25 && (p & 31) < 16
            })
            .count();
        assert!(
            red_logo_pixels > 100,
            "Duvel logo missing: {red_logo_pixels}"
        );
        let bright = |frame: &[u8], x| {
            (5..100)
                .filter(|&y| {
                    let p = pixel(frame, x, y);
                    p >> 11 > 23 && (p >> 5) & 63 > 44
                })
                .count() as i32
        };
        assert!(pixel(&upright, 120, 160) > 0x8000, "liquid missing at rest");
        let left_edge = bright(&left, 55) - bright(&right, 55);
        let right_edge = bright(&left, 185) - bright(&right, 185);
        assert!(
            left_edge.abs() > 15
                && right_edge.abs() > 15
                && left_edge.signum() != right_edge.signum(),
            "the liquid surface did not reverse slope: {left_edge}, {right_edge}"
        );
    }
}

#[cfg(test)]
mod managed_d3dm_tests {
    #[test]
    #[ignore = "requires POCKETHLE_MESHES_EXE"]
    fn indexed_mesh_animates_after_collection() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_MESHES_EXE").unwrap()).unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut session =
            super::Session::start_in(&bytes, (240, 320), 500_000, None, None, (gpu, 1), None)
                .unwrap();
        assert_eq!(session.startup.d3dm.gpu_active(), gpu);
        let mut live = None;
        let mut generation = 0;
        // Front and side views have different silhouettes. Allow for edge rasterization
        // and a small tick interval between setting the clock and reading it in IL.
        for (ms, coverage) in [
            (0, 6900..=8200),
            (750, 13500..=14900),
            (1500, 12900..=14200),
            (3000, 6000..=7300),
        ] {
            session.collect_objects();
            let count = session.machine.object_count();
            assert_eq!(*live.get_or_insert(count), count);
            session.startup.started =
                std::time::Instant::now() - std::time::Duration::from_millis(ms + 1);
            session.tick(ms, 500_000).unwrap();
            let (next, _, pixels) = session.frame().unwrap();
            assert!(next > generation);
            generation = next;
            assert_eq!(&pixels[..2], &31u16.to_le_bytes());
            let mut colors = std::collections::BTreeSet::new();
            let mut covered = 0;
            for pixel in pixels.chunks_exact(2) {
                let rgb = u16::from_le_bytes([pixel[0], pixel[1]]);
                if rgb != 31 {
                    covered += 1;
                    colors.insert(rgb);
                }
            }
            assert!(
                coverage.contains(&covered),
                "{ms} ms covers {covered} pixels"
            );
            assert!(colors.len() > 100, "missing texture detail");
        }
        session.key_press(27, 500_000).unwrap();
        assert!(!session.running());
        session.collect_objects();
        assert!(!session.startup.d3dm.active());
    }

    #[test]
    #[ignore = "requires POCKETHLE_MATRICES_EXE"]
    fn animated_triangle_survives_collection_and_relaunch() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_MATRICES_EXE").unwrap()).unwrap();
        assert_eq!(crate::graphics_api(&bytes), Some("Direct3D Mobile"));
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        for pass in 0..2 {
            let mut session =
                super::Session::start_in(&bytes, (240, 320), 500_000, None, None, (gpu, 1), None)
                    .unwrap();
            assert_eq!(session.startup.d3dm.gpu_active(), gpu);
            assert!(session.checkpoint(0, Default::default()).is_err());
            // Anchor the guest time before each paint instead of sleeping between frames.
            let mut previous = 0;
            let mut live = None;
            for (ms, wide) in [(0, true), (250, false), (500, true), (1000, true)] {
                session.collect_objects();
                let count = session.machine.object_count();
                assert_eq!(*live.get_or_insert(count), count);
                session.startup.started =
                    std::time::Instant::now() - std::time::Duration::from_millis(ms);
                session.tick(ms, 500_000).unwrap();
                let (generation, _, pixels) = session.frame().unwrap();
                assert!(generation > previous);
                previous = generation;
                assert_eq!(&pixels[..2], &31u16.to_le_bytes());
                let covered = pixels
                    .chunks_exact(2)
                    .filter(|p| *p != 31u16.to_le_bytes())
                    .count();
                assert!(
                    if wide {
                        (4900..=5600).contains(&covered)
                    } else {
                        covered < 700
                    },
                    "{ms} ms covers {covered} pixels"
                );
            }
            session.key_press(65, 500_000).unwrap();
            assert!(session.running());
            if pass == 0 {
                session.key_press(27, 500_000).unwrap()
            } else {
                session.close(500_000).unwrap()
            }
            assert!(!session.running());
            session.collect_objects();
            assert!(!session.startup.d3dm.active());
        }
    }

    #[test]
    #[ignore = "requires POCKETHLE_LIGHTS_EXE"]
    fn directional_lighting_survives_collection_and_shutdown() {
        check_directional_lighting("POCKETHLE_LIGHTS_EXE", 4);
    }

    #[test]
    #[ignore = "requires POCKETHLE_LIGHTS_SILENT_EXE"]
    fn directional_lighting_without_startup_dialogs() {
        check_directional_lighting("POCKETHLE_LIGHTS_SILENT_EXE", 0);
    }

    fn check_directional_lighting(variable: &str, expected_prompts: usize) {
        let bytes = std::fs::read(std::env::var_os(variable).unwrap()).unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let prompts = std::cell::RefCell::new(Vec::new());
        let accept = |text: &str| {
            prompts.borrow_mut().push(text.to_owned());
            true
        };
        let mut session =
            super::Session::prepare(&bytes, (240, 320), 500_000, None, None, (gpu, 1), None)
                .unwrap();
        session.set_dialog(&accept);
        session.initialize(500_000).unwrap();
        assert_eq!(session.startup.d3dm.gpu_active(), gpu);
        assert_eq!(prompts.borrow().len(), expected_prompts);
        if expected_prompts != 0 {
            assert!(prompts.borrow()[0].contains("pocket-d3dm"));
        }
        let mut count = None;
        let mut previous = None;
        let mut changed = false;
        for ms in [0, 500, 1300, 2600] {
            session.collect_objects();
            let live = session.machine.object_count();
            assert_eq!(*count.get_or_insert(live), live);
            session.tick(ms, 500_000).unwrap();
            let (_, _, pixels) = session.frame().unwrap();
            if let Some(first) = &previous {
                changed |= first != pixels;
            } else {
                previous = Some(pixels.to_vec());
            }
        }
        assert!(changed);
        session.close(500_000).unwrap();
        session.collect_objects();
        assert!(!session.startup.d3dm.active());
    }

    #[test]
    #[ignore = "requires POCKETHLE_TEXTURE_EXE"]
    fn textured_strip_animates_after_collection() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_TEXTURE_EXE").unwrap()).unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut session =
            super::Session::start_in(&bytes, (240, 320), 500_000, None, None, (gpu, 1), None)
                .unwrap();
        assert_eq!(session.startup.d3dm.gpu_active(), gpu);
        let mut first = Vec::new();
        let mut live = None;
        for ms in [0, 800, 1800] {
            session.collect_objects();
            let count = session.machine.object_count();
            assert_eq!(*live.get_or_insert(count), count);
            session.startup.started =
                std::time::Instant::now() - std::time::Duration::from_millis(ms + 1);
            session.tick(ms, 500_000).unwrap();
            let (_, _, pixels) = session.frame().unwrap();
            assert_eq!(pixels[..2], 31u16.to_le_bytes());
            assert!(
                pixels
                    .chunks_exact(2)
                    .filter(|p| *p != 31u16.to_le_bytes())
                    .count()
                    > 3000
            );
            assert!(
                pixels
                    .chunks_exact(2)
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    > 40
            );
            if first.is_empty() {
                first = pixels.to_vec()
            } else {
                assert!(first != pixels)
            }
        }
        session.key_press(27, 500_000).unwrap();
        assert!(!session.running());
        session.collect_objects();
        assert!(!session.startup.d3dm.active());
    }
}

#[cfg(test)]
mod mesh_tests {
    use super::*;

    #[test]
    #[ignore = "requires POCKETHLE_MESHES_EXE"]
    fn embedded_mesh_loader_reads_materials_and_geometry() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_MESHES_EXE").unwrap()).unwrap();
        let mut session =
            Session::prepare(&bytes, (240, 320), 500_000, None, None, (false, 1), None).unwrap();
        session.initialize(500_000).unwrap();
        use vm::{Object, ObjectGraph, Value};
        let resource = session
            .startup
            .assembly
            .resource("Meshes.Content.tiger.md3dm")
            .unwrap();
        let mut buffers = Vec::new();
        let mut ranges = Vec::new();
        let mut materials = Vec::new();
        for object in session.machine.objects().iter().flatten() {
            match object {
                Object::Bytes(bytes) => buffers.push(bytes.as_slice()),
                Object::Array(values) => {
                    for value in values {
                        if let Value::Material(key) = value {
                            materials.push(session.startup.d3dm.material(*key).unwrap());
                        }
                        if let Value::AttributeRange(range) = value {
                            ranges.push(*range)
                        }
                    }
                }
                _ => {}
            }
        }
        // Independently measured section boundaries in the supplied sample.
        assert!(buffers.contains(&&resource[52..6112]), "vertex bytes");
        assert!(buffers.contains(&&resource[6112..9724]), "index bytes");
        assert_eq!(ranges, [[0, 0, 602, 0, 303]]);
        assert_eq!(materials.len(), 1);
        assert_eq!(materials[0].diffuse[0].to_bits(), 0x3f31b1b8);
        assert_eq!(materials[0].sharpness, 50.);

        assert!(session.startup.strings.iter().any(|s| &**s == "tiger.bmp"));
    }
}

#[cfg(test)]
mod timer_tests {
    use super::*;
    use vm::Value::{FieldAddress, Float, Int, Reference};

    #[test]
    #[ignore = "requires original Lighting, Fractal and Billboard samples"]
    fn guest_frame_timers_rotate_fifty_samples_and_compute_average() {
        // MethodDef, FieldDef and MemberRef tokens belong to the original fixtures.
        // Exercise the guest timer methods independently of font and device creation.
        for (path, start, first, ctor) in [
            ("POCKETHLE_LIGHTING_EXE", 0x0600000b, 0x0400000f, 0x0a000057),
            ("POCKETHLE_FRACTAL_EXE", 0x06000018, 0x0400001b, 0x0a000062),
            (
                "POCKETHLE_BILLBOARD_EXE",
                0x06000029,
                0x0400001f,
                0x0a000003,
            ),
        ] {
            let bytes = std::fs::read(std::env::var_os(path).unwrap()).unwrap();
            let mut s = Session::prepare(&bytes, (240, 320), 500_000, None, None, (false, 1), None)
                .unwrap();
            let timer = s.machine.service_identity().unwrap();
            let list = Reference(s.machine.service_identity().unwrap());
            s.machine
                .invoke_test(&mut s.startup, ctor, &[list])
                .unwrap();
            for (field, value) in [(first, Int(50)), (first + 5, list)] {
                s.machine
                    .write_address(FieldAddress(timer, field), value)
                    .unwrap();
            }
            let run = |s: &mut Session<'_>, method| {
                s.machine
                    .invoke_test(&mut s.startup, method, &[Reference(timer)])
                    .unwrap()
            };
            let average = start + 3;
            assert_eq!(run(&mut s, average), Some(Float(0)));
            for _ in 0..50 {
                run(&mut s, start);
                run(&mut s, start + 1);
            }
            assert_eq!(
                s.machine.array_list("get_Count", &[list]),
                Ok(Some(Int(50)))
            );
            // Replace measured durations with 10 and 30 ms, for a 20 ms mean.
            for i in 0..50 {
                let ticks = if i % 2 == 0 { 100_000 } else { 300_000 };
                s.machine
                    .array_list("set_Item", &[list, Int(i), vm::Value::TimeSpan(ticks)])
                    .unwrap();
            }
            assert_eq!(run(&mut s, average), Some(Float(50f32.to_bits())));
            run(&mut s, start);
            run(&mut s, start + 1);
            assert_eq!(
                s.machine.array_list("get_Count", &[list]),
                Ok(Some(Int(50)))
            );
            assert_eq!(
                s.machine.array_list("get_Item", &[list, Int(0)]),
                Ok(Some(vm::Value::TimeSpan(300_000)))
            );
        }
    }
}

#[cfg(test)]
mod lighting_tests {
    use super::vm::Value::{FieldAddress, Float, Int, Reference};

    // Evaluate the sample's two diffuse terms at interior pixels away from the marker.
    fn check_room(pixels: &[u8], time: f32) {
        let moving = [2., 2.246, 2.64].map(|rate| (time * rate).sin());
        let length = moving.iter().map(|x| x * x).sum::<f32>().sqrt();
        // World positions where the sample's camera rays hit the room planes.
        // Eye (-10,10,-10), target origin, 45 degree vertical field of view.
        for (x, y, fixed, axis, point) in [
            (60, 90, 0.2, 2, [0.699, 1.501, 5.]),
            (180, 90, 0.3, 0, [5., 1.522, 0.637]),
            (120, 240, 0.5, 1, [-0.103, -5., -0.140]),
        ] {
            let base = 128. + 64. * fixed / 0.38_f32.sqrt();
            let intensity = if time % 20. < 10. {
                // Lambert cosine times linear attenuation 1 / (0.4 * distance).
                let delta = std::array::from_fn::<_, 3, _>(|i| 4.5 * moving[i] - point[i]);
                let squared = delta.iter().map(|d| d * d).sum::<f32>();
                delta[axis].abs() / (0.4 * squared)
            } else {
                let dynamic = if axis == 1 {
                    -moving[axis]
                } else {
                    moving[axis]
                };
                dynamic.max(0.) / length
            };
            let expected =
                moving.map(|c| (base + ((1. + c) * 127.5).trunc() * intensity).min(255.) as i32);
            let offset = 2 * (y * 240 + x);
            let pixel = u16::from_le_bytes([pixels[offset], pixels[offset + 1]]);
            let actual = [pixel >> 11, (pixel >> 5) & 63, pixel & 31];
            for ((value, max), want) in actual.into_iter().zip([31, 63, 31]).zip(expected) {
                let got = i32::from(value) * 255 / max;
                assert!(
                    (got - want).abs() <= 1 + 255 / max,
                    "at {time}s ({x},{y}) got {got}, expected {want}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires POCKETHLE_LIGHTING_EXE"]
    fn animated_lighting_uses_the_device_capabilities() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_LIGHTING_EXE").unwrap()).unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut session =
            super::Session::start_in(&bytes, (240, 320), 500_000, None, None, (gpu, 1), None)
                .unwrap();
        assert_eq!(session.startup.d3dm.gpu_active(), gpu);
        // Fix the sample's TickCount origin after renderer initialization.
        let form = session.startup.forms.main_form().unwrap();
        session
            .machine
            .write_address(FieldAddress(form, 0x0400000c), Int(1))
            .unwrap();
        let mut live = None;
        for ms in [250, 1500, 6500, 10500, 15000, 19500, 21000] {
            session.collect_objects();
            session.startup.started =
                std::time::Instant::now() - std::time::Duration::from_millis(ms + 1);
            session.tick(ms, 500_000).unwrap();
            let Some(Float(time)) = session.machine.field(Reference(form), 0x0400000d).unwrap()
            else {
                panic!("missing animation time");
            };
            let (_, _, pixels) = session.frame().unwrap();
            check_room(pixels, f32::from_bits(time));
            session.collect_objects();
            let count = session.machine.object_count();
            assert_eq!(count, *live.get_or_insert(count));
        }
        session.close(500_000).unwrap();
        session.collect_objects();
        assert!(!session.startup.d3dm.active());
    }
}

#[cfg(test)]
mod terrain_tests {
    #[test]
    #[ignore = "requires POCKETHLE_FRACTAL_EXE"]
    fn indexed_terrain_responds_to_clicks() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_FRACTAL_EXE").unwrap()).unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        use std::time::{Duration, UNIX_EPOCH};
        // The guest seeds Random with DateTime.Now.Ticks and rotates the
        // camera using TickCount. Change the terrain without moving the camera.
        let mut session = super::Session::prepare(
            &bytes,
            (240, 320),
            crate::host::GEOMETRY_BUDGET,
            None,
            None,
            (gpu, 1),
            None,
        )
        .unwrap();
        session.startup.clock.fixed = Some((UNIX_EPOCH, 1000));
        session.initialize(500_000).unwrap();
        assert_eq!(session.startup.d3dm.gpu_active(), gpu);
        let form = session.startup.forms.main_form().unwrap();
        let grid = |s: &mut super::Session<'_>| {
            let Some(super::vm::Value::Reference(id)) = s
                .machine
                .field(super::vm::Value::Reference(form), 0x04000015)
                .unwrap()
            else {
                panic!("missing height array")
            };
            id
        };
        let first = grid(&mut session);
        session.collect_objects();
        let before = session.machine.object_count();
        session.tick(100, 500_000).unwrap();
        let (generation, _, pixels) = session.frame().unwrap();
        let initial = pixels.to_vec();
        session.startup.clock.fixed = Some((UNIX_EPOCH + Duration::from_secs(1), 1000));
        session
            .click(120, 160, crate::host::GEOMETRY_BUDGET)
            .unwrap();
        assert_ne!(grid(&mut session), first);
        session.tick(200, 500_000).unwrap();
        let (next, _, pixels) = session.frame().unwrap();
        assert!(next > generation);
        assert!(initial[80 * 240 * 2..] != pixels[80 * 240 * 2..]);
        assert!(pixels.chunks_exact(2).filter(|p| *p != [0, 0]).count() > 10000);
        session.collect_objects();
        assert_eq!(before, session.machine.object_count());
        session.close(500_000).unwrap();
        session.collect_objects();
        assert!(!session.startup.d3dm.active());
    }
}

#[cfg(test)]
mod billboard_tests {
    #[test]
    #[ignore = "requires POCKETHLE_BILLBOARD_EXE"]
    fn sorted_billboards_animate_and_release_their_resources() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_BILLBOARD_EXE").unwrap()).unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut s = super::Session::start_in(
            &bytes,
            (240, 320),
            crate::host::GEOMETRY_BUDGET,
            None,
            None,
            (gpu, 1),
            None,
        )
        .unwrap();
        assert_eq!(s.startup.d3dm.gpu_active(), gpu);
        use super::vm::Value::*;
        let form = s.startup.forms.main_form().unwrap();
        // Keep the sample's animation time independent of renderer startup.
        s.machine
            .write_address(FieldAddress(form, 0x04000011), Int(1))
            .unwrap();
        let trees = s
            .machine
            .field(Reference(form), 0x0400000d)
            .unwrap()
            .unwrap();
        assert_eq!(
            s.machine.array_list("get_Count", &[trees]).unwrap(),
            Some(Int(75))
        );
        let mut previous = Vec::new();
        let mut live = None;
        for ms in [250, 2000, 5300, 15000] {
            s.startup.started =
                std::time::Instant::now() - std::time::Duration::from_millis(ms + 1);
            s.tick(ms, 500_000).unwrap();
            // The trees are random. Verify the guest comparator's projected
            // distances against the current camera instead of a fixed image.
            let Some(Vector3(view)) = s.machine.read_address(StaticAddress(0x04000006)) else {
                panic!("missing view direction")
            };
            let [vx, _, vz] = view.map(f32::from_bits);
            let mut last = f32::INFINITY;
            let mut seen = std::collections::HashSet::new();
            for index in 0..75 {
                let tree = s
                    .machine
                    .array_list("get_Item", &[trees, Int(index)])
                    .unwrap()
                    .unwrap();
                let Reference(id) = tree else {
                    panic!("missing tree")
                };
                assert!(seen.insert(id));
                let Some(Vector3(position)) = s.machine.field(tree, 0x04000002).unwrap() else {
                    panic!("missing tree position")
                };
                let [x, _, z] = position.map(f32::from_bits);
                let distance = x * vx + z * vz;
                assert!(distance <= last);
                last = distance;
            }
            let (_, _, pixels) = s.frame().unwrap();
            assert!(pixels.chunks_exact(2).filter(|p| *p != [0, 0]).count() > 64000);
            assert!(previous != pixels);
            previous = pixels.to_vec();
            s.collect_objects();
            let count = s.machine.object_count();
            assert_eq!(count, *live.get_or_insert(count));
        }
        s.close(500_000).unwrap();
        s.collect_objects();
        assert!(!s.startup.d3dm.active());
    }
}

#[cfg(test)]
mod text3d_tests {
    #[test]
    #[ignore = "requires POCKETHLE_TEXT3D_EXE"]
    fn formatted_text_reflows_and_releases_resources() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_TEXT3D_EXE").unwrap()).unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut paragraph_bottoms = Vec::new();
        for size in [(240, 320), (320, 240)] {
            let mut session =
                super::Session::start_in(&bytes, size, 500_000, None, None, (gpu, 1), None)
                    .unwrap();
            assert_eq!(session.startup.d3dm.gpu_active(), gpu);
            let mut last = None;
            let mut live = None;
            for ms in [250, 1250, 2500] {
                session.startup.started =
                    std::time::Instant::now() - std::time::Duration::from_millis(ms);
                session.tick(ms, 500_000).unwrap();
                let (serial, dimensions, pixels) = session.frame().unwrap();
                assert_eq!(dimensions, size);
                // The sample invalidates continuously but leaves its FPS counter off.
                if let Some((previous, image)) = &last {
                    assert!(serial > *previous);
                    assert!(pixels == image);
                }
                last = Some((serial, pixels.to_vec()));
                session.collect_objects();
                let count = session.machine.object_count();
                assert_eq!(count, *live.get_or_insert(count));
            }
            let (_, pixels) = last.unwrap();
            let (w, h) = (size.0 as usize, size.1 as usize);
            let rows = |start: usize, end: usize, color: u16| {
                pixels
                    .chunks_exact(2 * w)
                    .enumerate()
                    .take(end)
                    .skip(start)
                    .filter_map(|(y, row)| {
                        row.chunks_exact(2)
                            .any(|p| p == color.to_le_bytes())
                            .then_some(y)
                    })
                    .collect::<Vec<_>>()
            };
            let blue = pocket_kernel::framebuffer::pack_rgb565(100, 149, 237);
            paragraph_bottoms.push(*rows(35, 150, blue).last().unwrap());
            assert!(!rows(150, 165, 0xf800).is_empty());
            for y in (h - 90..h).step_by(15) {
                assert!(!rows(y, y + 15, 0xffff).is_empty());
            }
            session.close(500_000).unwrap();
            session.collect_objects();
            assert!(!session.startup.d3dm.active());
        }
        assert!(paragraph_bottoms[0] > paragraph_bottoms[1]);
    }
}

#[cfg(test)]
fn diagnostic_renderer() -> (bool, pocket_gles::RendererInfo) {
    let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
    let mut context = pocket_gles::context::Context::new_rgb565(16, 16);
    if gpu {
        context.enable_gpu().unwrap();
        assert!(context.gpu_active());
    }
    let name = context.renderer_name();
    assert!(!name.is_empty());
    eprintln!("Expected adapter description: {name}");
    (gpu, context.renderer_info().clone())
}

#[cfg(test)]
mod viewer_tests {
    use super::*;
    #[test]
    #[ignore = "requires POCKETHLE_DOCTOR_EXE"]
    fn adapter_diagnostics() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_DOCTOR_EXE").unwrap()).unwrap();
        const BUDGET: usize = 500_000;
        let (gpu, expected) = diagnostic_renderer();
        let renderer = expected.name;
        let flag = |enabled| if enabled { "True" } else { "False" };
        for (w, h) in [(240, 320), (320, 240)] {
            let mut s =
                Session::start_in(&bytes, (w, h), BUDGET, None, None, (gpu, 1), None).unwrap();
            let portrait = w < h;
            let (cx, cy) = if portrait { (0, 110) } else { (164, 0) };
            let menu = (40, h as u16 - 10);
            assert!(!s.startup.d3dm.active());
            assert!(s.checkpoint(0, Default::default()).is_err());
            for _ in 0..3 {
                s.click(menu.0, menu.1, BUDGET).unwrap();
                s.collect_objects();
                assert_eq!(s.startup.forms.tree_labels(5, 5), [renderer.as_str()]);
                assert!(s.startup.forms.tree_labels(cx + 5, cy + 5).is_empty());
                for (x, y) in [(55, 9), (9, 9)] {
                    s.click(x, y, BUDGET).unwrap();
                }
                s.collect_objects();
                let info = s.startup.forms.tree_labels(5, 5);
                assert_eq!(info.len(), 9);
                assert_eq!(info[1], "DriverName: pocket-d3dm");
                assert_eq!(
                    info[2],
                    format!("DriverVersion: {}", env!("CARGO_PKG_VERSION"))
                );
                assert_eq!(
                    info[4],
                    "DeviceIdentifier: 9edf17c6-1913-4c65-b1b0-249b7998d822"
                );
                assert_eq!(
                    info[7],
                    format!("current DisplayMode: {w}x{h}xR5G6B5 @ 0 Hz")
                );
                for row in (1..=4).rev() {
                    s.click((cx + 9) as u16, (cy + row * 18 + 9) as u16, BUDGET)
                        .unwrap();
                }
                s.collect_objects();
                let caps = s.startup.forms.tree_labels(cx + 5, cy + 5);
                assert_eq!(caps.len(), 20);
                assert_eq!(caps[0], "AdapterOrdinal: 0");
                assert_eq!(
                    caps[2],
                    format!(
                        "SupportsHardwareTransformAndLight: {}",
                        flag(expected.acceleration.transform_and_light)
                    )
                );
                assert_eq!(
                    caps[3],
                    format!(
                        "SupportsHardwareRasterization: {}",
                        flag(expected.acceleration.rasterization)
                    )
                );
                assert_eq!(
                    caps[7],
                    format!(
                        "SupportsVidVertexBuffer: {}",
                        flag(expected.acceleration.rasterization)
                    )
                );
                assert_eq!(
                    caps[8],
                    format!(
                        "SupportsVidIndexBuffer: {}",
                        flag(expected.acceleration.rasterization)
                    )
                );
                assert_eq!(caps[5], "SupportsPositionalLights: True");
                assert_eq!(
                    &caps[10..],
                    [
                        "SupportsNever: True",
                        "SupportsLess: True",
                        "SupportsEqual: True",
                        "SupportsLessEqual: True",
                        "SupportsGreater: True",
                        "SupportsNotEqual: True",
                        "SupportsGreaterEqual: True",
                        "SupportsAlways: True",
                        "MaxTextureBlendStages: 4",
                        "MaxSimultaneousTextures: 4",
                    ]
                );
                let before = s.frame().unwrap().2.to_vec();
                let (tw, th) = if portrait { (240, 106) } else { (160, 216) };
                s.click(tw * 3 / 8, th - 8, BUDGET).unwrap();
                assert_ne!(before, s.frame().unwrap().2);
                s.click(8, th - 8, BUDGET).unwrap();
                assert_eq!(before, s.frame().unwrap().2);
                if portrait {
                    for _ in 0..5 {
                        s.click(tw - 8, th - 8, BUDGET).unwrap();
                    }
                    s.click(27, 63, BUDGET).unwrap();
                    for _ in 0..5 {
                        s.click(tw * 5 / 8, th - 8, BUDGET).unwrap();
                    }
                } else {
                    s.click(27, 153, BUDGET).unwrap();
                }
                assert_eq!(
                    s.startup.forms.tree_labels(5, 5)[9],
                    format!("{w}x{h}xR5G6B5 @ 0 Hz")
                );
                s.click(55, 27, BUDGET).unwrap();
                assert!(s.startup.forms.tree_labels(cx + 5, cy + 5).is_empty());
            }
            let (x, y) = if portrait { (20, 108) } else { (162, 20) };
            let before = s.startup.forms.hit_test(x, y).unwrap().0;
            s.pointer_down(x as u16, y as u16, BUDGET).unwrap();
            s.click(x as u16 + 20, y as u16 + 20, BUDGET).unwrap();
            assert_ne!(s.startup.forms.hit_test(x, y).unwrap().0, before);
            s.close(BUDGET).unwrap();
            s.collect_objects();
            assert!(!s.startup.forms.has_trees());
        }
    }
    #[test]
    #[ignore = "requires POCKETHLE_VIEWER_EXE"]
    fn sensor_viewer_moves_and_closes() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_VIEWER_EXE").unwrap()).unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut session = Session::start_in(
            &bytes,
            (240, 320),
            crate::host::GEOMETRY_BUDGET,
            None,
            None,
            (gpu, 1),
            None,
        )
        .unwrap();
        assert_eq!(session.startup.d3dm.gpu_active(), gpu);
        assert!(session.copy_vsync());
        let background = pocket_kernel::framebuffer::pack_rgb565(245, 222, 179).to_le_bytes();
        let mut live = None;
        let mut serial = 0;
        let mut paint = |s: &mut Session<'_>, sample, delta| {
            s.set_acceleration(sample);
            s.navigation_wheel(delta, 500_000).unwrap();
            // The guest averages three successive gravity measurements.
            for _ in 0..3 {
                s.tick(serial * 50, 500_000).unwrap();
                let next = s.frame().unwrap().0;
                assert!(next > serial);
                serial = next;
            }
            s.collect_objects();
            let count = s.machine.object_count();
            assert_eq!(count, *live.get_or_insert(count));
            let (_, size, pixels) = s.frame().unwrap();
            assert_eq!(size, (240, 320));
            let covered = pixels.chunks_exact(2).filter(|p| *p != background).count();
            assert!((5000..50000).contains(&covered));
            let colors = pixels
                .chunks_exact(2)
                .collect::<std::collections::HashSet<_>>();
            assert!(colors.len() > 100);
            (pixels.to_vec(), covered)
        };
        let flat = [0., 0., 9.8];
        let (front, count) = paint(&mut session, flat, 0);
        let (side, _) = paint(&mut session, [5., 2., 8.], 0);
        assert!(side != front);
        let (restored, _) = paint(&mut session, flat, 0);
        assert!(restored == front);
        let (zoomed, larger) = paint(&mut session, flat, 120);
        assert!(zoomed != front && larger > count);
        let (restored, _) = paint(&mut session, flat, -120);
        assert!(restored == front);
        session.key_press(27, 500_000).unwrap();
        assert!(!session.running());
        session.collect_objects();
        assert!(!session.startup.d3dm.active());
        assert!(!session.startup.htc.active());
    }
}

#[cfg(test)]
mod driving_tests {
    use super::*;
    #[test]
    #[ignore = "requires POCKETHLE_DRIVING_EXE and its adjacent data directory"]
    fn driving_session() {
        let path = std::path::PathBuf::from(std::env::var_os("POCKETHLE_DRIVING_EXE").unwrap());
        let bytes = std::fs::read(&path).unwrap();
        let gpu = std::env::var_os("POCKETHLE_NETCF_TEST_GPU").is_some();
        let mut session = Session::start_in(
            &bytes,
            (240, 320),
            crate::host::GEOMETRY_BUDGET,
            None,
            None,
            (gpu, 1),
            Some(path.parent().unwrap().into()),
        )
        .unwrap();
        assert_eq!(session.startup.d3dm.gpu_active(), gpu);
        assert!(session.machine.suspended());
        assert!(session.checkpoint(0, Default::default()).is_err());
        for frame in 1..=16 {
            match frame {
                2 => session.key_event(37, true, 500_000).unwrap(),
                5 => {
                    session.key_event(37, false, 500_000).unwrap();
                    session.key_event(39, true, 500_000).unwrap();
                }
                11 => session.key_event(39, false, 500_000).unwrap(),
                _ => (),
            }
            session.tick(frame * 20, 500_000).unwrap();
            let (generation, size, pixels) = session.frame().unwrap();
            assert_eq!(size, (480, 640));
            assert_eq!(generation, frame);
            // Isolate the light roof from road markings and the randomized traffic.
            if matches!(frame, 1 | 4 | 10 | 16) {
                let mut sum = 0;
                let mut count = 0;
                for y in 292..355 {
                    for x in 170..310 {
                        let i = (y * 480 + x) * 2;
                        let p = u16::from_le_bytes([pixels[i], pixels[i + 1]]);
                        if p >> 11 >= 24 && (p >> 5) & 63 >= 48 && p & 31 >= 24 {
                            count += 1;
                            sum += x;
                        }
                    }
                }
                assert!(count > 200);
                let center = sum / count;
                assert!(match frame {
                    1 => (230..250).contains(&center),
                    4 => center < 220,
                    _ => center > 260,
                });
                let mut screen = pocket_kernel::Framebuffer::new(240, 320);
                copy_frame(&mut screen, size, pixels);
                assert!(
                    screen
                        .pixels
                        .chunks_exact(2)
                        .take(240 * 24)
                        .filter(|p| **p == 0xf800u16.to_le_bytes())
                        .count()
                        > 20
                );
            }
            session.collect_objects();
            assert!(session.machine.object_count() < 150);
        }
        session.close(500_000).unwrap();
        assert!(!session.machine.suspended());
        assert!(!session.running());
    }
}

#[cfg(test)]
mod adapter_tests {
    use super::*;
    #[test]
    #[ignore = "requires POCKETHLE_DRIVERS_EXE"]
    fn driver_information_dialog_uses_the_virtual_adapter() {
        let bytes = std::fs::read(std::env::var_os("POCKETHLE_DRIVERS_EXE").unwrap()).unwrap();
        assert_eq!(crate::graphics_api(&bytes), Some("Direct3D Mobile"));
        let (gpu, info) = diagnostic_renderer();
        let renderer = info.name;
        for size in [(240, 320), (320, 240)] {
            let messages = std::cell::RefCell::new(Vec::new());
            let dialog = |message: &str| {
                messages.borrow_mut().push(message.to_owned());
                true
            };
            let mut session =
                Session::prepare(&bytes, size, 500_000, None, None, (gpu, 1), None).unwrap();
            session.set_dialog(&dialog);
            session.initialize(500_000).unwrap();
            let version = env!("CARGO_PKG_VERSION");
            let expected = format!(
                "Driver info\n Ordinal: 0\n Name: pocket-d3dm\n Description: {renderer}\n Version: {version}"
            );
            assert_eq!(messages.borrow().as_slice(), [expected]);
            assert!(!session.running());
            assert!(!session.startup.d3dm.active());
            session.collect_objects();
            assert_eq!(session.machine.object_count(), 0);
        }
    }
}

#[cfg(test)]
mod presentation_tests {
    use super::*;
    #[test]
    fn scaling_samples_the_same_source_pixel_at_all_ratios() {
        for (w, h) in [(12, 8), (13, 9), (1, 1)] {
            let pixels = (0..w * h)
                .flat_map(|i| (i as u16).to_le_bytes())
                .collect::<Vec<_>>();
            for (width, height) in [(6, 4), (12, 4), (4, 8), (12, 8), (7, 5), (21, 15), (1, 1)] {
                let mut frame = pocket_kernel::Framebuffer::new(width, height);
                copy_frame(&mut frame, (w, h), &pixels);
                for (i, pixel) in frame.pixels.chunks_exact(2).enumerate() {
                    let x = i as u32 % width;
                    let y = i as u32 / width;
                    assert_eq!(
                        pixel,
                        ((y * h / height * w + x * w / width) as u16).to_le_bytes()
                    );
                }
            }
        }
    }
}
