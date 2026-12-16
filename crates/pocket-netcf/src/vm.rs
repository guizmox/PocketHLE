//! Stack execution for the subset of IL used during managed startup.

mod arrays;
mod builder;
pub(crate) use arrays::ArrayOperation;
mod collections;
mod exceptions;
mod pump;
mod records;
use crate::il::{self, Instruction};
use exceptions::Exception;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Value {
    Int(i32),
    Float(u32),
    Double(u64),
    SizeF(u32, u32),
    Vector3([u32; 3]),
    Reference(usize),
    LocalAddress(usize, u8),
    ArgumentAddress(usize, u8),
    ArrayAddress(usize, usize),
    FieldAddress(usize, u32),
    Rectangle(i32, i32, i32, i32),
    StringToken(u32),
    Assembly,
    AssemblyName,
    HostString(usize),
    ResourceStream(usize),
    EventArgs,
    MouseEvent(i32, i32),
    Culture,
    DefaultEncoding,
    DataSlot(usize),
    DrawingSurface(usize),
    DateTime(u64),
    Font,
    Image(usize),
    Sensor,
    Acceleration([u32; 3]),
    Function(u32),
    MetadataToken(u32),
    ManagedType(u32),
    Delegate {
        target: Option<usize>,
        method: u32,
    },
    ControlCollection(usize),
    ItemCollection(usize),
    Point(i32, i32),
    Size(i32, i32),
    Null,
    ListEnumerator {
        list: usize,
        revision: u32,
        position: usize,
    },
    SensorVector([u64; 3]),
    KeyChar(u16),
    // Append serialized variants so earlier checkpoint discriminants remain stable.
    Long(i64),
    UnicodeEncoding,
    DateTimeTicks(i64),
    TimeSpan(i64),
    #[serde(skip)]
    Vertex(pocket_d3dm::Layout, [u32; 8]),
    #[serde(skip)]
    VertexFormat(pocket_d3dm::Layout),
    #[serde(skip)]
    VectorPair([u32; 2], [[u32; 3]; 2]),
    #[serde(skip)]
    StaticAddress(u32),
    #[serde(skip)]
    FontDescription(crate::d3dm::FontDescription),
    #[serde(skip)]
    ComparisonCaps,
    #[serde(skip)]
    VertexProcessingCaps,
    #[serde(skip)]
    DeviceCaps,
    #[serde(skip)]
    SurfaceCaps,
    #[serde(skip)]
    Material(Option<usize>),
    #[serde(skip)]
    AttributeRange([i32; 5]),
    #[serde(skip)]
    ColorValue([u32; 4]),
    #[serde(skip)]
    AdapterList,
    #[serde(skip)]
    Adapter,
    #[serde(skip)]
    AdapterDetails,
    #[serde(skip)]
    HardwareCaps,
    #[serde(skip)]
    Guid([u8; 16]),
    #[serde(skip)]
    TreeNodes(usize),
    #[serde(skip)]
    TreeSelection(usize),
    #[serde(skip)]
    DisplayModes,
    #[serde(skip)]
    DisplayMode,
    #[serde(skip)]
    DisplayFormat,
    #[serde(skip)]
    DriverVersion,
    #[serde(skip)]
    CapsType(crate::d3dm::caps::Group),
    #[serde(skip)]
    CapsProperty(usize),
    #[serde(skip)]
    Boolean(bool),
    #[serde(skip)]
    KeyCode(i32),
    #[serde(skip)]
    Record(Option<usize>),
    #[serde(skip)]
    NestedField(records::Owner, u32),
}

impl Value {
    fn is_reference(self) -> bool {
        matches!(
            self,
            Self::Reference(_)
                | Self::Null
                | Self::HostString(_)
                | Self::StringToken(_)
                | Self::ResourceStream(_)
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    HostStopped,
    Yield,
    UnsupportedSuspension,
    UnsupportedValueType(u32),
    Decode(il::DecodeError),
    Stack,
    Argument,
    Reference,
    ArrayLength,
    Budget,
    UnsupportedCall(u32),
    MissingMethod(u32),
    InvalidSignature,
    InvalidBranch,
    ManagedException,
    Thrown {
        id: usize,
        constructor: u32,
        base: u32,
    },
    TimeOverflow,
    ArgumentOutOfRange,
    InvalidOperation,
    StreamIo,
    InvalidRange,
    MissingFile,
    InvalidD3dmCall,
    UnsupportedD3dmState,
    D3dmRenderer,
}

#[derive(Clone, Copy)]
pub struct ExceptionClause {
    pub flags: u32,
    pub try_start: usize,
    pub try_end: usize,
    pub handler_start: usize,
    pub handler_end: usize,
    pub exception: u32,
}

pub struct Signature {
    pub parameters: usize,
    pub instance: bool,
    pub returns_value: bool,
}

/// Services outside the interpreter, including method resolution and the CF API.
pub trait Environment<'image> {
    fn takes_arguments(&self) -> bool {
        false
    }
    fn signature(&self, token: u32) -> Option<Signature>;
    fn body(&self, token: u32) -> Option<&'image [u8]>;
    fn exception_clauses(&self, _token: u32) -> Vec<ExceptionClause> {
        Vec::new()
    }
    fn catches(&self, _exception: u32, _fault: &Fault) -> bool {
        false
    }
    fn value_field(&self, _token: u32, _value: Value) -> Option<Value> {
        None
    }
    fn store_value_field(
        &mut self,
        _machine: &mut Machine,
        _token: u32,
        _object: Value,
        _value: Value,
    ) -> Result<Value, Fault> {
        Err(Fault::Reference)
    }
    fn record_constructor(&self, _target: u32) -> bool {
        false
    }
    fn virtual_target(&self, _ctor: u32, target: u32) -> u32 {
        target
    }
    fn is_instance(&self, _machine: &Machine, _ty: u32, _value: Value) -> Option<bool> {
        None
    }
    fn unbox_any(&self, _machine: &Machine, _method: u32, _ty: u32, _value: Value) -> bool {
        false
    }
    fn resolve_type(&self, _method: u32, token: u32) -> u32 {
        token
    }
    fn resolve_field(&self, token: u32) -> u32 {
        token
    }
    fn field_default(&self, _token: u32) -> Value {
        Value::Null
    }
    fn local_default(&self, _method: u32, _slot: u8) -> Option<Value> {
        None
    }
    fn initial_value(&self, _token: u32) -> Option<Value> {
        None
    }
    fn packed_uploads(&self) -> bool {
        false
    }
    fn byte_element(&self, _token: u32) -> bool {
        false
    }
    fn array_element_default(&self, _token: u32) -> Value {
        Value::Null
    }
    fn static_initializer(&self, _token: u32) -> Option<u32> {
        None
    }
    fn static_field(&mut self, token: u32) -> Result<Value, Fault>;
    fn construct_value(&self, _token: u32, _args: &[Value]) -> Option<Value> {
        None
    }
    fn constrained_type(&self, _token: u32, _target: u32, _value: Value) -> bool {
        false
    }
    fn call(
        &mut self,
        machine: &mut Machine,
        depth: usize,
        token: u32,
        args: &[Value],
    ) -> Result<Option<Value>, Fault>;
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Object {
    Instance {
        constructor: u32,
        fields: BTreeMap<u32, Value>,
    },
    Array(Vec<Value>),
    List {
        items: Vec<Value>,
        revision: u32,
    },
    ResourceReader {
        stream: usize,
        offset: usize,
    },
    ResourceStream {
        stream: usize,
        position: i64,
    },
    Bytes(Vec<u8>),
    Exception(Box<Exception>),
    ArrayListEnumerator {
        list: usize,
        revision: u32,
        position: usize,
    },
    // Append serialized variants so earlier object tags remain stable.
    StringBuilder(String),
    #[serde(skip)]
    DoubleArray {
        rows: usize,
        columns: usize,
        data: Vec<u64>,
    },
}

pub struct Machine {
    pump: pump::Pump,
    objects: Vec<Option<Object>>,
    free_objects: Vec<usize>,
    remaining: usize,
    sleep_ms: u32,
    array_budget: usize,
    builder_bytes: usize,
    bulk_setup: bool,
    statics: BTreeMap<u32, Value>,
    initialized: BTreeSet<u32>,
    locals: Vec<[Value; 256]>,
    arguments: Vec<Vec<Value>>,
    trace: bool,
}

impl Machine {
    // A tagged element always consumes one unit, regardless of the instruction allowance.
    const ARRAY_BUDGET: usize = 500_000;
    fn reset_budget(&mut self, instructions: usize) {
        self.remaining = instructions;
        self.sleep_ms = Self::SLEEP_BUDGET_MS;
        self.array_budget = Self::ARRAY_BUDGET;
        self.bulk_setup = instructions > Self::ARRAY_BUDGET;
    }

    #[cfg(test)]
    pub fn object_count(&self) -> usize {
        self.objects.len() - self.free_objects.len()
    }

    pub fn new(instruction_budget: usize) -> Self {
        Self {
            objects: Vec::new(),
            free_objects: Vec::new(),
            pump: Default::default(),
            remaining: instruction_budget,
            sleep_ms: Self::SLEEP_BUDGET_MS,
            array_budget: Self::ARRAY_BUDGET,
            builder_bytes: 0,
            bulk_setup: instruction_budget > Self::ARRAY_BUDGET,
            statics: BTreeMap::new(),
            initialized: BTreeSet::new(),
            locals: Vec::new(),
            arguments: Vec::new(),
            trace: std::env::var_os("POCKETHLE_NETCF_TRACE").is_some(),
        }
    }

    pub fn run<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        entry: u32,
    ) -> Result<Option<Value>, Fault> {
        if self.suspended() {
            return Err(Fault::InvalidOperation);
        }
        let args = if environment.takes_arguments() {
            Some(self.service_array(0, Value::Null)?)
        } else {
            None
        };
        self.pump.running = true;
        let result = self.invoke(environment, entry, args.as_slice(), 0);
        self.park(result)
    }

    const SLEEP_BUDGET_MS: u32 = 100;
    pub(crate) fn sleep(&mut self, ms: i32) -> Result<(), Fault> {
        let ms = u32::try_from(ms).map_err(|_| Fault::Budget)?;
        self.sleep_ms = self.sleep_ms.checked_sub(ms.max(1)).ok_or(Fault::Budget)?;
        if ms == 0 {
            std::thread::yield_now()
        } else {
            std::thread::sleep(std::time::Duration::from_millis(ms.into()))
        }
        Ok(())
    }
    /// Dispatch one multicast event under a shared callback budget.
    pub(crate) fn dispatch_pair<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        handlers: &[Value],
        args: [Value; 2],
        budget: usize,
    ) -> Result<(), Fault> {
        self.reset_budget(budget);
        for &handler in handlers {
            self.invoke_pair(environment, handler, args, 0)?;
        }
        Ok(())
    }

    pub fn event<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        sender: usize,
        handler: Value,
        budget: usize,
    ) -> Result<(), Fault> {
        self.event_with_args(environment, sender, handler, Value::EventArgs, budget)
    }

    pub fn event_with_args<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        sender: usize,
        handler: Value,
        event: Value,
        budget: usize,
    ) -> Result<(), Fault> {
        self.reset_budget(budget);
        self.invoke_event(environment, sender, handler, event, 0)
    }

    pub(crate) fn invoke_event<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        sender: usize,
        handler: Value,
        event: Value,
        depth: usize,
    ) -> Result<(), Fault> {
        self.invoke_pair(
            environment,
            handler,
            [Value::Reference(sender), event],
            depth,
        )
    }
    fn invoke_pair<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        handler: Value,
        [first, second]: [Value; 2],
        depth: usize,
    ) -> Result<(), Fault> {
        let Value::Delegate { target, method } = handler else {
            return Err(Fault::Reference);
        };
        let args = [target.map_or(Value::Null, Value::Reference), first, second];
        self.invoke(
            environment,
            method,
            &args[usize::from(target.is_none())..],
            depth,
        )?;
        Ok(())
    }

    pub fn constructor(&self, reference: Value) -> Option<u32> {
        let Value::Reference(id) = reference else {
            return None;
        };
        match self.objects.get(id)?.as_ref()? {
            Object::Instance { constructor, .. } => Some(*constructor),
            Object::Exception(e) => Some(e.constructor),
            _ => None,
        }
    }

    pub fn control_callback<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        form: usize,
        method: u32,
        budget: usize,
    ) -> Result<(), Fault> {
        self.control_callback_with_args(environment, form, method, Value::EventArgs, budget)
    }
    pub(crate) fn control_callback_with_args<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        form: usize,
        method: u32,
        event: Value,
        budget: usize,
    ) -> Result<(), Fault> {
        self.reset_budget(budget);
        self.invoke(environment, method, &[Value::Reference(form), event], 0)?;
        Ok(())
    }

    pub(crate) fn service_identity(&mut self) -> Result<usize, Fault> {
        match self.allocate(Object::Instance {
            constructor: 0,
            fields: BTreeMap::new(),
        })? {
            Value::Reference(id) => Ok(id),
            _ => Err(Fault::Reference),
        }
    }

    pub(crate) fn open_stream(&mut self, stream: usize) -> Result<Value, Fault> {
        self.allocate(Object::ResourceStream {
            stream,
            position: 0,
        })
    }
    pub(crate) fn stream(&self, value: Value) -> Option<(usize, i64)> {
        match value {
            // Legacy checkpoints only stored a resource slot, before seeking was supported.
            Value::ResourceStream(slot) => Some((slot, 0)),
            Value::Reference(id) => match self.objects.get(id)?.as_ref()? {
                Object::ResourceStream { stream, position } => Some((*stream, *position)),
                _ => None,
            },
            _ => None,
        }
    }
    pub(crate) fn set_position(&mut self, value: Value, offset: i64) -> Result<(), Fault> {
        let Value::Reference(id) = value else {
            return Err(Fault::Reference);
        };
        let Some(Some(Object::ResourceStream { position, .. })) = self.objects.get_mut(id) else {
            return Err(Fault::Reference);
        };
        if offset < 0 {
            return Err(Fault::StreamIo);
        }
        *position = offset;
        Ok(())
    }
    pub fn open_resource_reader(
        &mut self,
        id: usize,
        stream: usize,
        offset: usize,
    ) -> Result<(), Fault> {
        let object = self
            .objects
            .get_mut(id)
            .and_then(Option::as_mut)
            .ok_or(Fault::Reference)?;
        *object = Object::ResourceReader { stream, offset };
        Ok(())
    }

    pub fn resource_reader(&mut self, id: usize) -> Option<(usize, &mut usize)> {
        let Object::ResourceReader { stream, offset } = self.objects.get_mut(id)?.as_mut()? else {
            return None;
        };
        Some((*stream, offset))
    }

    pub fn close_resource_reader(&mut self, id: usize) {
        if self.resource_reader(id).is_some() {
            self.objects[id] = Some(Object::Instance {
                constructor: 0,
                fields: BTreeMap::new(),
            });
        }
    }

    pub fn read_address(&mut self, address: Value) -> Option<Value> {
        match address {
            Value::StaticAddress(field) => self.statics.get(&field).copied(),
            Value::ArgumentAddress(frame, index) => {
                self.arguments.get(frame)?.get(usize::from(index)).copied()
            }
            Value::LocalAddress(frame, index) => {
                self.locals.get(frame)?.get(usize::from(index)).copied()
            }
            Value::NestedField(owner, field) => {
                let record = self.read_address(owner.address())?;
                self.record_field(record, field)
            }
            Value::FieldAddress(object, field) => Some(
                self.fields(Value::Reference(object))
                    .ok()?
                    .get(&field)
                    .copied()
                    .unwrap_or(Value::Null),
            ),
            Value::ArrayAddress(array, index) => self.element(Value::Reference(array), index),
            _ => None,
        }
    }

    pub fn write_address(&mut self, address: Value, value: Value) -> Result<(), Fault> {
        match address {
            Value::StaticAddress(field) => {
                self.statics.insert(field, value);
            }
            Value::ArgumentAddress(frame, index) => {
                *self
                    .arguments
                    .get_mut(frame)
                    .and_then(|args| args.get_mut(usize::from(index)))
                    .ok_or(Fault::Argument)? = value;
            }
            Value::LocalAddress(frame, index) => {
                self.locals.get_mut(frame).ok_or(Fault::Reference)?[usize::from(index)] = value;
            }
            Value::NestedField(owner, field) => {
                let address = owner.address();
                let record = self.read_address(address).ok_or(Fault::Reference)?;
                let updated = self.with_field(record, field, value)?;
                self.write_address(address, updated)?;
            }
            Value::FieldAddress(object, field) => {
                self.fields(Value::Reference(object))?.insert(field, value);
            }
            Value::ArrayAddress(array, index) => {
                self.store_element(Value::Reference(array), index, value)?;
            }
            _ => return Err(Fault::Reference),
        }
        Ok(())
    }

    pub fn field(&mut self, object: Value, token: u32) -> Result<Option<Value>, Fault> {
        Ok(self.fields(object)?.get(&token).copied())
    }

    pub fn construct<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        token: u32,
        depth: usize,
    ) -> Result<Value, Fault> {
        let object = self.allocate(Object::Instance {
            constructor: token,
            fields: BTreeMap::new(),
        })?;
        self.invoke(environment, token, &[object], depth)?;
        Ok(object)
    }

    /// Collect between guest callbacks, when no interpreter frames are active.
    pub fn collect(
        &mut self,
        roots: impl IntoIterator<Item = Value>,
        mut trace: impl FnMut(Value, &mut Vec<Value>),
    ) -> Vec<bool> {
        debug_assert!(self.locals.is_empty() && self.arguments.is_empty());
        let mut pending: Vec<_> = roots
            .into_iter()
            .chain(self.statics.values().copied())
            .collect();
        self.pump.roots(&mut pending);
        let mut live = vec![false; self.objects.len()];
        while let Some(value) = pending.pop() {
            let id = match value {
                Value::Reference(id)
                | Value::Material(Some(id))
                | Value::DrawingSurface(id)
                | Value::FieldAddress(id, _)
                | Value::ArrayAddress(id, _)
                | Value::Record(Some(id))
                | Value::NestedField(
                    records::Owner::Field(id, _) | records::Owner::Array(id, _),
                    _,
                )
                | Value::TreeNodes(id)
                | Value::TreeSelection(id)
                | Value::ControlCollection(id)
                | Value::ItemCollection(id)
                | Value::ListEnumerator { list: id, .. }
                | Value::Delegate {
                    target: Some(id), ..
                } => id,
                _ => {
                    trace(value, &mut pending);
                    continue;
                }
            };
            let Some(mark) = live.get_mut(id) else {
                continue;
            };
            if std::mem::replace(mark, true) {
                continue;
            }
            trace(Value::Reference(id), &mut pending);
            match self.objects[id].as_ref() {
                Some(Object::ArrayListEnumerator { list, .. }) => {
                    pending.push(Value::Reference(*list))
                }
                Some(Object::Exception(e)) => {
                    pending.push(e.message);
                    pending.extend(e.fields.values().copied());
                }
                Some(Object::Instance { fields, .. }) => pending.extend(fields.values().copied()),
                Some(Object::Array(values) | Object::List { items: values, .. }) => {
                    pending.extend(values.iter().copied());
                }
                Some(
                    Object::ResourceReader { stream, .. } | Object::ResourceStream { stream, .. },
                ) => pending.push(Value::ResourceStream(*stream)),
                None
                | Some(Object::StringBuilder(_) | Object::Bytes(_) | Object::DoubleArray { .. }) => {
                }
            }
        }
        for (id, (object, &live)) in self.objects.iter_mut().zip(&live).enumerate() {
            if !live && object.is_some() {
                if let Some(Object::StringBuilder(text)) = object.take() {
                    self.builder_bytes -= text.len();
                }
                self.free_objects.push(id);
            }
        }
        live
    }

    fn allocate(&mut self, object: Object) -> Result<Value, Fault> {
        if let Some(index) = self.free_objects.pop() {
            self.objects[index] = Some(object);
            return Ok(Value::Reference(index));
        }
        self.objects.try_reserve(1).map_err(|_| Fault::Budget)?;
        let index = self.objects.len();
        self.objects.push(Some(object));
        Ok(Value::Reference(index))
    }

    fn fields(&mut self, value: Value) -> Result<&mut BTreeMap<u32, Value>, Fault> {
        let Value::Reference(index) = value else {
            return Err(Fault::Reference);
        };
        match self.objects.get_mut(index).and_then(Option::as_mut) {
            Some(Object::Instance { fields, .. }) => Ok(fields),
            Some(Object::Exception(e)) => Ok(&mut e.fields),
            _ => Err(Fault::Reference),
        }
    }

    fn invoke<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        token: u32,
        args: &[Value],
        depth: usize,
    ) -> Result<Option<Value>, Fault> {
        if depth >= 64 {
            return Err(Fault::Budget);
        }
        let signature = environment
            .signature(token)
            .ok_or(Fault::MissingMethod(token))?;
        if signature
            .parameters
            .checked_add(usize::from(signature.instance))
            != Some(args.len())
        {
            return Err(Fault::InvalidSignature);
        }
        let Some(body) = environment.body(token) else {
            let result = environment.call(self, depth, token, args)?;
            return if result.is_some() == signature.returns_value {
                Ok(result)
            } else {
                Err(Fault::InvalidSignature)
            };
        };
        let frame = self.locals.len();
        self.locals.push([Value::Null; 256]);
        self.arguments.push(args.to_vec());
        let result = self.execute(
            environment,
            body,
            depth,
            signature.returns_value,
            pump::Frame {
                token,
                stack: Vec::new(),
                offset: 0,
            },
        );
        if result != Err(Fault::Yield) {
            // An unsupported suspension can unwind several saved callees.
            self.locals.truncate(frame);
            self.arguments.truncate(frame);
        }
        result
    }
    fn execute<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        body: &[u8],
        depth: usize,
        returns_value: bool,
        state: pump::Frame,
    ) -> Result<Option<Value>, Fault> {
        let pump::Frame {
            token,
            mut stack,
            mut offset,
        } = state;
        let frame = self.locals.len() - 1;
        let clauses = environment.exception_clauses(token);
        let mut finally_resume: Option<usize> = None;
        loop {
            self.remaining = self.remaining.checked_sub(1).ok_or(Fault::Budget)?;
            let instruction_offset = offset;
            let (instruction, next) = il::decode(body, offset).map_err(Fault::Decode)?;
            offset = next;
            if self.trace {
                eprintln!("{token:08x}:{instruction_offset:04x} {instruction:?} {stack:?}");
            }
            match instruction {
                Instruction::Nop => {}
                Instruction::ConvertByte => {
                    let value = match stack.pop() {
                        Some(Value::Int(v)) => v as u8,
                        Some(Value::Float(v)) => f32::from_bits(v) as u8,
                        Some(Value::Double(v)) => f64::from_bits(v) as u8,
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(Value::Int(i32::from(value)));
                }
                Instruction::LoadLocal(index) => stack.push(self.locals[frame][usize::from(index)]),
                Instruction::StoreLocal(index) => {
                    self.locals[frame][usize::from(index)] = stack.pop().ok_or(Fault::Stack)?;
                }
                Instruction::LocalAddress(index) => stack.push(Value::LocalAddress(frame, index)),
                Instruction::Leave(delta) => {
                    stack.clear();
                    let destination = offset
                        .checked_add_signed(delta as isize)
                        .ok_or(Fault::InvalidBranch)?;
                    let finally = clauses.iter().find(|clause| {
                        clause.flags == 2
                            && instruction_offset >= clause.try_start
                            && instruction_offset < clause.try_end
                            && !(clause.try_start..clause.try_end).contains(&destination)
                    });
                    if let Some(clause) = finally {
                        finally_resume = Some(destination);
                        offset = clause.handler_start;
                    } else {
                        offset = destination;
                    }
                }
                Instruction::EndFinally => {
                    offset = finally_resume.take().ok_or(Fault::InvalidBranch)?;
                }
                Instruction::IsInstance(ty) => {
                    let value = stack.last_mut().ok_or(Fault::Stack)?;
                    if *value != Value::Null
                        && !environment
                            .is_instance(self, ty, *value)
                            .ok_or(Fault::UnsupportedValueType(ty))?
                    {
                        *value = Value::Null;
                    }
                }
                Instruction::CastClass(ty) => match stack.last() {
                    Some(value @ Value::Adapter)
                        if environment.is_instance(self, ty, *value) == Some(true) => {}
                    Some(Value::Reference(_) | Value::Image(_) | Value::Null) => {}
                    _ => return Err(Fault::ManagedException),
                },
                Instruction::Branch(delta) => {
                    offset = offset
                        .checked_add_signed(delta as isize)
                        .ok_or(Fault::InvalidBranch)?;
                }
                Instruction::Switch { table, count } => {
                    let Value::Int(index) = stack.pop().ok_or(Fault::Stack)? else {
                        return Err(Fault::Stack);
                    };
                    if (index as usize) < count {
                        let entry = table + index as usize * 4;
                        let delta = i32::from_le_bytes(body[entry..entry + 4].try_into().unwrap());
                        offset = offset
                            .checked_add_signed(delta as isize)
                            .ok_or(Fault::InvalidBranch)?;
                    }
                }
                Instruction::BranchIf(delta, expected) => {
                    let value = stack.pop().ok_or(Fault::Stack)?;
                    let truth = match value {
                        Value::Int(value) => value != 0,
                        Value::Long(value) => value != 0,
                        Value::Null => false,
                        Value::Reference(_)
                        | Value::ArrayAddress(..)
                        | Value::Sensor
                        | Value::HostString(_)
                        | Value::StringToken(_) => true,
                        _ => return Err(Fault::Stack),
                    };
                    if truth == expected {
                        offset = offset
                            .checked_add_signed(delta as isize)
                            .ok_or(Fault::InvalidBranch)?;
                    }
                }
                Instruction::Compare(op) => {
                    let right = stack.pop().ok_or(Fault::Stack)?;
                    let left = stack.pop().ok_or(Fault::Stack)?;
                    let float = |v| match v {
                        Value::Float(bits) => Some(f64::from(f32::from_bits(bits))),
                        Value::Double(bits) => Some(f64::from_bits(bits)),
                        _ => None,
                    };
                    let result = match (left, right) {
                        (Value::Long(a), Value::Long(b)) => match op {
                            1 => a == b,
                            2 => a > b,
                            3 => (a as u64) > (b as u64),
                            4 => a < b,
                            _ => (a as u64) < (b as u64),
                        },
                        (Value::Int(a), Value::Int(b)) => match op {
                            1 => a == b,
                            2 => a > b,
                            3 => (a as u32) > (b as u32),
                            4 => a < b,
                            _ => (a as u32) < (b as u32),
                        },
                        _ if float(left).zip(float(right)).is_some() => {
                            let (a, b) = float(left).zip(float(right)).unwrap();
                            match op {
                                1 => a == b,
                                2 => a > b,
                                3 => a > b || a.is_nan() || b.is_nan(),
                                4 => a < b,
                                _ => a < b || a.is_nan() || b.is_nan(),
                            }
                        }
                        _ if op == 1 => left == right,
                        _ if op == 3 && right == Value::Null => left != Value::Null,
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(Value::Int(i32::from(result)));
                }
                Instruction::BranchCompare(delta, operation) => {
                    let right = stack.pop().ok_or(Fault::Stack)?;
                    let left = stack.pop().ok_or(Fault::Stack)?;
                    let float = |value| match value {
                        Value::Float(bits) => Some(f64::from(f32::from_bits(bits))),
                        Value::Double(bits) => Some(f64::from_bits(bits)),
                        _ => None,
                    };
                    let jump = match (left, right) {
                        (Value::Int(a), Value::Int(b)) => {
                            integer_branch(operation, i64::from(a), i64::from(b))?
                        }
                        (Value::Long(a), Value::Long(b)) => integer_branch(operation, a, b)?,
                        _ => {
                            let (left, right) =
                                float(left).zip(float(right)).ok_or(Fault::Stack)?;
                            let unordered = left.is_nan() || right.is_nan();
                            match operation {
                                0 => left == right,
                                1 => left >= right,
                                2 => left > right,
                                3 => left <= right,
                                4 => left < right,
                                5 => left != right,
                                6 => unordered || left >= right,
                                7 => unordered || left > right,
                                8 => unordered || left <= right,
                                9 => unordered || left < right,
                                _ => return Err(Fault::InvalidBranch),
                            }
                        }
                    };
                    if jump {
                        offset = offset
                            .checked_add_signed(delta as isize)
                            .ok_or(Fault::InvalidBranch)?;
                    }
                }
                Instruction::ArrayLength => {
                    let array = stack.pop().ok_or(Fault::Stack)?;
                    let length = self.array_len(array).ok_or(Fault::Reference)?;
                    stack.push(Value::Int(
                        i32::try_from(length).map_err(|_| Fault::ArrayLength)?,
                    ));
                }
                Instruction::LoadElement => {
                    let Some(Value::Int(index)) = stack.pop() else {
                        return Err(Fault::Stack);
                    };
                    let array = stack.pop().ok_or(Fault::Stack)?;
                    stack.push(
                        self.element(array, index as usize)
                            .ok_or(Fault::ArrayLength)?,
                    );
                }
                Instruction::LoadElementAddress => {
                    let Some(Value::Int(index)) = stack.pop() else {
                        return Err(Fault::Stack);
                    };
                    let Some(Value::Reference(array)) = stack.pop() else {
                        return Err(Fault::Reference);
                    };
                    self.element(Value::Reference(array), index as usize)
                        .ok_or(Fault::ArrayLength)?;
                    stack.push(Value::ArrayAddress(array, index as usize));
                }
                Instruction::LoadIndirectRef => {
                    let address = stack.pop().ok_or(Fault::Stack)?;
                    let value = self.read_address(address).ok_or(Fault::Reference)?;
                    if !value.is_reference() {
                        return Err(Fault::Stack);
                    }
                    stack.push(value);
                }
                Instruction::StoreIndirectRef => {
                    let value = stack.pop().ok_or(Fault::Stack)?;
                    if !value.is_reference() {
                        return Err(Fault::Stack);
                    }
                    let address = stack.pop().ok_or(Fault::Stack)?;
                    self.write_address(address, value)?;
                }
                Instruction::LoadObject => {
                    let addr = stack.pop().ok_or(Fault::Stack)?;
                    stack.push(self.read_address(addr).ok_or(Fault::Reference)?);
                }
                Instruction::Throw => {
                    let fault = self.thrown(stack.pop().ok_or(Fault::Stack)?);
                    offset =
                        self.catch(environment, &clauses, instruction_offset, fault, &mut stack)?;
                }
                Instruction::FieldAddress(field) => {
                    let field = environment.resolve_field(field);
                    let address = match stack.pop() {
                        Some(Value::Reference(id)) => {
                            self.fields(Value::Reference(id))?
                                .entry(field)
                                .or_insert_with(|| environment.field_default(field));
                            Value::FieldAddress(id, field)
                        }
                        Some(parent) => {
                            let owner = records::Owner::from_address(parent)?;
                            let record = self.read_address(parent).ok_or(Fault::Reference)?;
                            if self.record_field(record, field).is_none() {
                                let updated = self.with_field(
                                    record,
                                    field,
                                    environment.field_default(field),
                                )?;
                                self.write_address(parent, updated)?;
                            }
                            Value::NestedField(owner, field)
                        }
                        _ => return Err(Fault::Reference),
                    };
                    stack.push(address);
                }
                Instruction::InitObject(ty) => {
                    let address = stack.pop().ok_or(Fault::Stack)?;
                    let ty = environment.resolve_type(token, ty);
                    let value = environment
                        .initial_value(ty)
                        .ok_or(Fault::UnsupportedValueType(ty))?;
                    self.write_address(address, value)?;
                }
                Instruction::StoreIndirectFloat | Instruction::StoreObject => {
                    let value = stack.pop().ok_or(Fault::Stack)?;
                    let address = stack.pop().ok_or(Fault::Stack)?;
                    if instruction == Instruction::StoreIndirectFloat
                        && !matches!(value, Value::Float(_))
                    {
                        return Err(Fault::Stack);
                    }
                    self.write_address(address, value)?;
                }
                Instruction::Negate => {
                    let value = match stack.pop().ok_or(Fault::Stack)? {
                        Value::Int(value) => Value::Int(value.wrapping_neg()),
                        Value::Float(value) => Value::Float(value ^ (1 << 31)),
                        Value::Double(value) => Value::Double(value ^ (1 << 63)),
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(value);
                }
                Instruction::ConvertUInt16 => {
                    let n = match stack.pop().ok_or(Fault::Stack)? {
                        Value::Int(v) => v as u16,
                        Value::Long(v) => v as u16,
                        Value::Float(v) => f32::from_bits(v) as u16,
                        Value::Double(v) => f64::from_bits(v) as u16,
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(Value::Int(i32::from(n)));
                }
                Instruction::ConvertUnsignedFloat => {
                    let n = match stack.pop().ok_or(Fault::Stack)? {
                        Value::Int(v) => f64::from(v as u32),
                        Value::Long(v) => v as u64 as f64,
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(Value::Double(n.to_bits()));
                }
                Instruction::ConvertDouble => {
                    let value = match stack.pop().ok_or(Fault::Stack)? {
                        Value::Int(value) => f64::from(value).to_bits(),
                        Value::Float(value) => f64::from(f32::from_bits(value)).to_bits(),
                        Value::Double(value) => value,
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(Value::Double(value));
                }
                Instruction::ConvertFloat => {
                    let value = match stack.pop().ok_or(Fault::Stack)? {
                        Value::Int(value) => (value as f32).to_bits(),
                        Value::Float(value) => value,
                        Value::Double(value) => (f64::from_bits(value) as f32).to_bits(),
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(Value::Float(value));
                }
                Instruction::Arithmetic(operation) => {
                    let right = stack.pop().ok_or(Fault::Stack)?;
                    let left = stack.pop().ok_or(Fault::Stack)?;
                    let result = match (left, right) {
                        (Value::Long(l), Value::Long(r)) => Value::Long(match operation {
                            0x58 => l.wrapping_add(r),
                            0x59 => l.wrapping_sub(r),
                            0x5a => l.wrapping_mul(r),
                            _ => return Err(Fault::Stack),
                        }),
                        (Value::Int(l), Value::Int(r)) => Value::Int(match operation {
                            0x62 => l.wrapping_shl(r as u32),
                            0x63 => l.wrapping_shr(r as u32),
                            0x64 => (l as u32).wrapping_shr(r as u32) as i32,
                            0x58 => l.wrapping_add(r),
                            0x59 => l.wrapping_sub(r),
                            0x5a => l.wrapping_mul(r),
                            0x5b => l.checked_div(r).ok_or(Fault::ManagedException)?,
                            0x5c => (l as u32)
                                .checked_div(r as u32)
                                .ok_or(Fault::ManagedException)?
                                as i32,
                            0x5d => l.checked_rem(r).ok_or(Fault::ManagedException)?,
                            0xd6 => l.checked_add(r).ok_or(Fault::ManagedException)?,
                            0xd8 => l.checked_mul(r).ok_or(Fault::ManagedException)?,
                            0xda => l.checked_sub(r).ok_or(Fault::ManagedException)?,
                            0x5f => l & r,
                            0x60 => l | r,
                            0x61 => l ^ r,
                            0x5e => (l as u32)
                                .checked_rem(r as u32)
                                .ok_or(Fault::ManagedException)?
                                as i32,
                            _ => return Err(Fault::Stack),
                        }),
                        (Value::Float(l), Value::Float(r)) => {
                            let (l, r) = (f32::from_bits(l), f32::from_bits(r));
                            Value::Float(
                                match operation {
                                    0x58 => l + r,
                                    0x59 => l - r,
                                    0x5a => l * r,
                                    0x5b => l / r,
                                    0x5d => l % r,
                                    _ => return Err(Fault::Stack),
                                }
                                .to_bits(),
                            )
                        }
                        (Value::Double(l), Value::Double(r)) => {
                            let (l, r) = (f64::from_bits(l), f64::from_bits(r));
                            Value::Double(
                                match operation {
                                    0x58 => l + r,
                                    0x59 => l - r,
                                    0x5a => l * r,
                                    0x5b => l / r,
                                    0x5d => l % r,
                                    _ => return Err(Fault::Stack),
                                }
                                .to_bits(),
                            )
                        }
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(result);
                }
                Instruction::ConvertLong => {
                    let n = match stack.pop().ok_or(Fault::Stack)? {
                        Value::Int(x) => i64::from(x),
                        Value::Long(x) => x,
                        Value::Float(x) => f32::from_bits(x) as i64,
                        Value::Double(x) => f64::from_bits(x) as i64,
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(Value::Long(n))
                }
                Instruction::ConvertShort | Instruction::ConvertInt => {
                    let value = match stack.pop().ok_or(Fault::Stack)? {
                        Value::Int(value) => value,
                        Value::Long(value) => value as i32,
                        Value::ArrayAddress(array, index) => {
                            stack.push(Value::ArrayAddress(array, index));
                            continue;
                        }
                        Value::Float(value) => f32::from_bits(value) as i32,
                        Value::Double(value) => {
                            // Use the signed minimum for unchecked overflow, including 2^31.
                            // Rust's saturating cast would instead return i32::MAX.
                            let n = f64::from_bits(value).trunc();
                            if n >= 2147483648. || !n.is_finite() {
                                i32::MIN
                            } else {
                                n as i32
                            }
                        }
                        _ => return Err(Fault::Stack),
                    };
                    stack.push(Value::Int(
                        if matches!(instruction, Instruction::ConvertShort) {
                            value as i16 as i32
                        } else {
                            value
                        },
                    ));
                }
                Instruction::LoadArgument(index) => {
                    stack.push(
                        *self.arguments[frame]
                            .get(usize::from(index))
                            .ok_or(Fault::Argument)?,
                    );
                }
                Instruction::StoreArgument(index) => {
                    let value = stack.pop().ok_or(Fault::Stack)?;
                    self.write_address(Value::ArgumentAddress(frame, index), value)?;
                }
                Instruction::ArgumentAddress(index) => {
                    self.arguments[frame]
                        .get(usize::from(index))
                        .ok_or(Fault::Argument)?;
                    stack.push(Value::ArgumentAddress(frame, index));
                }
                Instruction::LoadDouble(value) => stack.push(Value::Double(value)),
                Instruction::LoadFloat(value) => stack.push(Value::Float(value)),
                Instruction::LoadInt(value) => stack.push(Value::Int(value)),
                Instruction::LoadNull => stack.push(Value::Null),
                Instruction::LoadString(token) => stack.push(Value::StringToken(token)),
                Instruction::LoadFunction(token) => stack.push(Value::Function(token)),
                Instruction::LoadVirtualFunction(token) => {
                    if !matches!(stack.pop(), Some(Value::Reference(_))) {
                        return Err(Fault::Reference);
                    }
                    stack.push(Value::Function(token));
                }
                // The interpreter already represents boxed primitives as tagged values.
                Instruction::UnboxAny(ty) => {
                    let value = *stack.last().ok_or(Fault::Stack)?;
                    if !environment.unbox_any(self, token, ty, value) {
                        return Err(Fault::ManagedException);
                    }
                }
                Instruction::ConvertChecked(op) => {
                    let value = match stack.pop().ok_or(Fault::Stack)? {
                        Value::Long(value) if op == 0xd4 => value as f64,
                        Value::Int(value) if op == 0x86 => f64::from(value as u32),
                        Value::Int(value) => f64::from(value),
                        Value::Float(bits) => f64::from(f32::from_bits(bits)).trunc(),
                        Value::Double(bits) => f64::from_bits(bits).trunc(),
                        _ => return Err(Fault::Stack),
                    };
                    let (min, max) = match op {
                        0x86 | 0xb4 => (0.0, f64::from(u8::MAX)),
                        0xb5 => (f64::from(i16::MIN), f64::from(i16::MAX)),
                        0xb7 | 0xd4 => (f64::from(i32::MIN), f64::from(i32::MAX)),
                        _ => return Err(Fault::Stack),
                    };
                    if !(min..=max).contains(&value) {
                        return Err(Fault::ManagedException);
                    }
                    stack.push(Value::Int(value as i32));
                }
                Instruction::BoxValue => {
                    stack.last().ok_or(Fault::Stack)?;
                }
                Instruction::LoadToken(operand) => stack.push(Value::MetadataToken(
                    environment.resolve_type(token, operand),
                )),
                Instruction::LoadField(field) => {
                    let field = environment.resolve_field(field);
                    let object = stack.pop().ok_or(Fault::Stack)?;
                    let object = self.read_address(object).unwrap_or(object);
                    let value = if field >> 24 == 4 && matches!(object, Value::Record(_)) {
                        self.record_field(object, field)
                            .unwrap_or_else(|| environment.field_default(field))
                    } else if field >> 24 == 4 && matches!(object, Value::Reference(_)) {
                        self.fields(object)?
                            .get(&field)
                            .copied()
                            .unwrap_or_else(|| environment.field_default(field))
                    } else {
                        environment
                            .value_field(field, object)
                            .ok_or(Fault::Reference)?
                    };
                    stack.push(value);
                }
                Instruction::StaticAddress(field) | Instruction::LoadStaticField(field) => {
                    let field = environment.resolve_field(field);
                    if !self.statics.contains_key(&field) {
                        if let Some(initializer) = environment.static_initializer(field) {
                            if self.initialized.insert(initializer) {
                                match self.invoke(environment, initializer, &[], depth + 1) {
                                    Err(Fault::Yield) => return Err(Fault::UnsupportedSuspension),
                                    result => {
                                        result?;
                                    }
                                }
                            }
                        }
                    }
                    let value = match self.statics.get(&field) {
                        Some(value) => *value,
                        None if field >> 24 == 4 => environment.field_default(field),
                        None => environment.static_field(field)?,
                    };
                    if matches!(instruction, Instruction::StaticAddress(_)) {
                        if field >> 24 != 4 {
                            return Err(Fault::Reference);
                        }
                        self.statics.entry(field).or_insert(value);
                        stack.push(Value::StaticAddress(field));
                    } else {
                        stack.push(value);
                    }
                }
                Instruction::StoreStaticField(field) => {
                    let field = environment.resolve_field(field);
                    let value = stack.pop().ok_or(Fault::Stack)?;
                    self.statics.insert(field, value);
                }
                Instruction::StoreField(field) => {
                    let field = environment.resolve_field(field);
                    let value = stack.pop().ok_or(Fault::Stack)?;
                    let object = stack.pop().ok_or(Fault::Stack)?;
                    if field >> 24 == 4 && matches!(object, Value::Reference(_)) {
                        self.fields(object)?.insert(field, value);
                    } else {
                        let mut current = self.read_address(object).ok_or(Fault::Reference)?;
                        if let (Value::Null, Value::LocalAddress(owner, slot)) = (current, object) {
                            if owner == frame {
                                current = environment
                                    .local_default(token, slot)
                                    .ok_or(Fault::Reference)?;
                            }
                        }
                        let updated = if field >> 24 == 4 && matches!(current, Value::Record(_)) {
                            self.with_field(current, field, value)?
                        } else {
                            environment.store_value_field(self, field, current, value)?
                        };
                        self.write_address(object, updated)?;
                    }
                }
                Instruction::Duplicate => {
                    stack.push(*stack.last().ok_or(Fault::Stack)?);
                }
                Instruction::Pop => {
                    stack.pop().ok_or(Fault::Stack)?;
                }
                Instruction::StoreElement => {
                    let value = stack.pop().ok_or(Fault::Stack)?;
                    let Some(Value::Int(index)) = stack.pop() else {
                        return Err(Fault::Stack);
                    };
                    let Some(Value::Reference(array)) = stack.pop() else {
                        return Err(Fault::Reference);
                    };
                    self.store_element(Value::Reference(array), index as usize, value)?;
                }
                Instruction::NewArray(element_type) => {
                    let Some(Value::Int(length)) = stack.pop() else {
                        return Err(Fault::Stack);
                    };
                    let length = usize::try_from(length).map_err(|_| Fault::ArrayLength)?;
                    let ty = environment.resolve_type(token, element_type);
                    let array = if environment.byte_element(ty) {
                        self.new_bytes(length, environment.packed_uploads())?
                    } else {
                        self.service_array(length, environment.array_element_default(ty))?
                    };
                    stack.push(array);
                }
                Instruction::Call(target)
                | Instruction::CallVirtual(target)
                | Instruction::ConstrainedCall(_, target)
                | Instruction::NewObject(target) => {
                    let method = environment
                        .signature(target)
                        .ok_or(Fault::MissingMethod(target))?;
                    let constructor = matches!(instruction, Instruction::NewObject(_));
                    if constructor && (!method.instance || method.returns_value) {
                        return Err(Fault::InvalidSignature);
                    }
                    let count = method
                        .parameters
                        .checked_add(usize::from(method.instance && !constructor))
                        .ok_or(Fault::InvalidSignature)?;
                    let start = stack.len().checked_sub(count).ok_or(Fault::Stack)?;
                    let mut operands = stack.split_off(start);
                    if let Instruction::ConstrainedCall(ty, _) = instruction {
                        if !method.instance
                            || !operands
                                .first()
                                .and_then(|v| self.read_address(*v))
                                .is_some_and(|value| {
                                    environment.constrained_type(ty, target, value)
                                })
                        {
                            return Err(Fault::UnsupportedCall(target));
                        }
                    }
                    if constructor {
                        if let Some(value) = environment.construct_value(target, &operands) {
                            stack.push(value);
                            continue;
                        }
                    }
                    let object = if constructor {
                        let object = self.allocate(Object::Instance {
                            constructor: target,
                            fields: BTreeMap::new(),
                        })?;
                        operands.insert(0, object);
                        Some(object)
                    } else {
                        None
                    };
                    if matches!(
                        instruction,
                        Instruction::CallVirtual(_) | Instruction::ConstrainedCall(..)
                    ) && operands.first() == Some(&Value::Null)
                    {
                        return Err(Fault::Reference);
                    }
                    let target = if matches!(instruction, Instruction::CallVirtual(_))
                        && target >> 24 == 6
                    {
                        operands
                            .first()
                            .and_then(|v| self.constructor(*v))
                            .map_or(target, |ctor| environment.virtual_target(ctor, target))
                    } else {
                        target
                    };
                    let object = match object {
                        Some(Value::Reference(id))
                            if target >> 24 == 6 && environment.record_constructor(target) =>
                        {
                            Some(Value::Record(Some(id)))
                        }
                        other => other,
                    };
                    match self.invoke(environment, target, &operands, depth + 1) {
                        Err(Fault::Yield) => {
                            if !self.pump.running
                                || returns_value
                                || method.returns_value
                                || constructor
                                || finally_resume.is_some()
                                || !clauses.is_empty()
                                || depth != frame
                            {
                                return Err(Fault::UnsupportedSuspension);
                            }
                            self.pump.frames.push(pump::Frame {
                                token,
                                offset,
                                stack,
                            });
                            return Err(Fault::Yield);
                        }
                        Ok(result) => {
                            if let Some(value) = result.or(object) {
                                stack.push(value);
                            }
                        }
                        Err(error) => {
                            offset = self.catch(
                                environment,
                                &clauses,
                                instruction_offset,
                                error,
                                &mut stack,
                            )?;
                        }
                    }
                }
                Instruction::Return => {
                    if stack.len() != usize::from(returns_value) {
                        return Err(Fault::Stack);
                    }
                    return Ok(stack.pop());
                }
            }
        }
    }
}

#[cfg(test)]
mod collection_tests {
    use super::*;

    #[test]
    fn list_enumerators_copy_by_value_and_keep_their_list_alive() {
        let mut machine = Machine::new(100);
        let list = machine
            .allocate(Object::Instance {
                constructor: 1,
                fields: BTreeMap::new(),
            })
            .unwrap();
        machine.list(".ctor", &[list]).unwrap().unwrap();
        machine
            .list("Add", &[list, Value::Int(17)])
            .unwrap()
            .unwrap();
        machine
            .list("Add", &[list, Value::Int(29)])
            .unwrap()
            .unwrap();
        let enumerator = machine
            .list("GetEnumerator", &[list])
            .unwrap()
            .unwrap()
            .unwrap();
        machine.collect([enumerator], |_, _| {});
        machine.locals.push([Value::Null; 256]);
        let first = Value::LocalAddress(0, 0);
        let second = Value::LocalAddress(0, 1);
        machine.write_address(first, enumerator).unwrap();
        machine.write_address(second, enumerator).unwrap();
        assert_eq!(
            machine.list_enumerator("MoveNext", &[first]),
            Some(Ok(Some(Value::Int(1))))
        );
        assert_eq!(
            machine.list_enumerator("get_Current", &[first]),
            Some(Ok(Some(Value::Int(17))))
        );
        assert_eq!(
            machine.list_enumerator("get_Current", &[second]),
            Some(Err(Fault::ManagedException))
        );
        machine
            .list("Add", &[list, Value::Int(31)])
            .unwrap()
            .unwrap();
        assert_eq!(
            machine.list_enumerator("MoveNext", &[first]),
            Some(Err(Fault::ManagedException))
        );
    }

    #[test]
    fn collector_follows_host_edges_and_reuses_detached_slots() {
        let mut machine = Machine::new(100);
        let mut allocate = || machine.allocate(Object::Array(Vec::new())).unwrap();
        let root = allocate();
        let child = allocate();
        let detached = allocate();
        machine.collect([root], |value, pending| {
            if value == root {
                pending.push(child);
            }
        });
        assert!(machine.array(child).is_some());
        assert!(machine.array(detached).is_none());
        assert_eq!(
            machine.allocate(Object::Array(Vec::new())).unwrap(),
            detached
        );
        machine.collect([root], |_, _| {});
        assert!(machine.array(child).is_none());
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct MachineSnapshot {
    objects: Vec<Option<Object>>,
    free_objects: Vec<usize>,
    statics: BTreeMap<u32, Value>,
    initialized: BTreeSet<u32>,
}
impl Machine {
    pub(crate) fn checkpoint(&self) -> Result<MachineSnapshot, String> {
        if self.suspended() || !self.locals.is_empty() || !self.arguments.is_empty() {
            return Err("Managed checkpoint requires an event boundary".into());
        }
        if self
            .objects
            .iter()
            .flatten()
            .any(|o| matches!(o, Object::DoubleArray { .. }))
        {
            return Err("Managed multidimensional array checkpoints are not supported".into());
        }
        Ok(MachineSnapshot {
            objects: self.objects.clone(),
            free_objects: self.free_objects.clone(),
            statics: self.statics.clone(),
            initialized: self.initialized.clone(),
        })
    }
}
pub(crate) trait ObjectGraph {
    fn objects(&self) -> &[Option<Object>];
    fn statics(&self) -> &BTreeMap<u32, Value>;
    fn live_object(&self, id: usize) -> bool {
        self.objects().get(id).is_some_and(Option::is_some)
    }
    fn validate_value(&self, value: Value) -> bool {
        match value {
            Value::Reference(id)
            | Value::DrawingSurface(id)
            | Value::ControlCollection(id)
            | Value::ItemCollection(id)
            | Value::FieldAddress(id, _)
            | Value::Delegate {
                target: Some(id), ..
            } => self.live_object(id),
            Value::ArrayAddress(id, index) => {
                match self.objects().get(id).and_then(Option::as_ref) {
                    Some(Object::Array(a)) => index <= a.len(),
                    Some(Object::Bytes(b)) => index <= b.len(),
                    _ => false,
                }
            }
            Value::ListEnumerator {
                list,
                revision,
                position,
            } => {
                matches!(self.objects().get(list), Some(Some(Object::List { items,revision:current })) if revision!=*current || position<=items.len()+1)
            }
            Value::DateTimeTicks(ticks) => (0..=crate::clock::MAX_TICKS).contains(&ticks),
            Value::StaticAddress(..) | Value::LocalAddress(..) | Value::ArgumentAddress(..) => {
                false
            }
            _ => true,
        }
    }
    fn all_values(&self, mut test: impl FnMut(Value) -> bool) -> bool {
        if !self.statics().values().copied().all(&mut test) {
            return false;
        }
        for object in self.objects().iter().flatten() {
            let valid = match object {
                Object::Bytes(_) | Object::StringBuilder(_) => true,
                Object::DoubleArray { .. } => false,
                Object::ArrayListEnumerator {
                    list,
                    revision,
                    position,
                } => test(Value::ListEnumerator {
                    list: *list,
                    revision: *revision,
                    position: *position,
                }),
                Object::Exception(e) => {
                    matches!(e.message, Value::HostString(_) | Value::StringToken(_))
                        && test(e.message)
                        && e.fields.values().copied().all(&mut test)
                }
                Object::Instance { fields, .. } => fields.values().copied().all(&mut test),
                Object::Array(a) | Object::List { items: a, .. } => {
                    a.iter().copied().all(&mut test)
                }
                Object::ResourceStream { stream, position } => {
                    *position >= 0 && test(Value::ResourceStream(*stream))
                }
                Object::ResourceReader { stream, .. } => test(Value::ResourceStream(*stream)),
            };
            if !valid {
                return false;
            }
        }
        true
    }
}
impl ObjectGraph for Machine {
    fn objects(&self) -> &[Option<Object>] {
        &self.objects
    }
    fn statics(&self) -> &BTreeMap<u32, Value> {
        &self.statics
    }
}
impl ObjectGraph for MachineSnapshot {
    fn objects(&self) -> &[Option<Object>] {
        &self.objects
    }
    fn statics(&self) -> &BTreeMap<u32, Value> {
        &self.statics
    }
}
impl MachineSnapshot {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let free: BTreeSet<_> = self.free_objects.iter().copied().collect();
        let expected: BTreeSet<_> = self
            .objects
            .iter()
            .enumerate()
            .filter_map(|(i, v)| v.is_none().then_some(i))
            .collect();
        if free.len() != self.free_objects.len() || free != expected {
            return Err("Invalid managed free-object table".into());
        }
        builder::total_bytes(&self.objects)?;
        if !self.all_values(|v| self.validate_value(v)) {
            return Err("Invalid managed object reference".into());
        }
        Ok(())
    }
    pub(crate) fn restore(self) -> Result<Machine, String> {
        self.validate()?;
        let mut machine = Machine::new(0);
        machine.builder_bytes = builder::total_bytes(&self.objects)?;
        machine.objects = self.objects;
        machine.free_objects = self.free_objects;
        machine.statics = self.statics;
        machine.initialized = self.initialized;
        Ok(machine)
    }
}

#[cfg(test)]
impl Machine {
    pub(crate) fn invoke_test<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        token: u32,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        self.invoke(environment, token, args, 0)
    }
}

// Sign extension preserves the ordering of both signed and unsigned i32 pairs.
fn integer_branch(op: u8, a: i64, b: i64) -> Result<bool, Fault> {
    let order = if op >= 6 {
        (a as u64).cmp(&(b as u64))
    } else {
        a.cmp(&b)
    };
    Ok(match op {
        0 => order.is_eq(),
        1 | 6 => order.is_ge(),
        2 | 7 => order.is_gt(),
        3 | 8 => order.is_le(),
        4 | 9 => order.is_lt(),
        5 => order.is_ne(),
        _ => return Err(Fault::InvalidBranch),
    })
}

#[cfg(test)]
mod budget_and_branch_tests {
    use super::*;
    #[test]
    fn integer_branches_preserve_width_and_signedness() {
        for value in [i64::MIN, i64::from(i32::MIN), -1] {
            assert!(integer_branch(4, value, 0).unwrap());
            assert!(integer_branch(7, value, 0).unwrap());
            assert!(!integer_branch(6, 0, value).unwrap());
        }
        assert!(integer_branch(2, 1 << 32, 0).unwrap());
        assert!(integer_branch(1, i64::MAX, i64::MAX).unwrap());
        assert_eq!(integer_branch(10, 0, 0), Err(Fault::InvalidBranch));
    }
    #[test]
    fn sleeps_have_a_cumulative_callback_limit() {
        let mut m = Machine::new(500);
        assert_eq!(m.sleep(-1), Err(Fault::Budget));
        m.sleep(0).unwrap();
        assert_eq!(m.sleep(100), Err(Fault::Budget));
        m.reset_budget(500);
        assert_eq!(m.sleep_ms, Machine::SLEEP_BUDGET_MS);
    }
    #[test]
    fn packed_setup_arrays_share_the_tagged_allocation_limit() {
        let mut m = Machine::new(crate::host::GEOMETRY_BUDGET);
        assert_eq!(m.new_bytes(500_001, false), Err(Fault::Budget));
        m.reset_budget(crate::host::GEOMETRY_BUDGET);
        assert_eq!(m.new_bytes(2_000_001, true), Err(Fault::Budget));
        m.reset_budget(crate::host::GEOMETRY_BUDGET);
        assert!(m.new_bytes(1_999_995, true).is_ok());
        assert!(m.service_array(1, Value::Null).is_ok());
        assert_eq!(m.new_bytes(1, true), Err(Fault::Budget));
        m.reset_budget(500_000);
        assert_eq!(m.new_bytes(500_001, true), Err(Fault::Budget));
        m.reset_budget(crate::host::GEOMETRY_BUDGET);
        assert_eq!(m.service_array(500_001, Value::Null), Err(Fault::Budget));
    }
}
