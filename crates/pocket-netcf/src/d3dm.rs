//! Compact Framework bindings. Device state and geometry live in pocket-d3dm.
use crate::metadata::{d3dm::Member, Assembly};
use crate::vm::{Fault, Machine, Value};
use pocket_d3dm::{math, Cull, Device, Error, Vertex, VertexBuffer, MAX_VERTICES};
use std::collections::BTreeMap;

#[derive(Default)]
struct Parameters {
    windowed: bool,
    swap: i32,
}

struct Buffer {
    count: usize,
    data: Option<VertexBuffer>,
    locked: Option<Value>,
    created: Vec<Value>,
}

impl Buffer {
    fn lock(&mut self, machine: &mut Machine) -> Result<Value, Fault> {
        if self.locked.is_some() {
            return Err(Fault::InvalidD3dmCall);
        }
        let values = machine.service_array(self.count, Value::PositionColored([0; 4]))?;
        if let Some(data) = &self.data {
            for (dst, v) in machine
                .array_mut(values)
                .ok_or(Fault::Reference)?
                .iter_mut()
                .zip(data.vertices())
            {
                let [x, y, z] = v.position.map(f32::to_bits);
                *dst = Value::PositionColored([x, y, z, v.argb]);
            }
        }
        self.locked = Some(values);
        Ok(values)
    }

    fn unlock(&mut self, machine: &Machine) -> Result<(), Fault> {
        // Commit only a fully validated upload. Failed writes leave the lock intact.
        let array = machine
            .array(self.locked.ok_or(Fault::InvalidD3dmCall)?)
            .ok_or(Fault::Reference)?;
        let vertices = array.iter().map(|value| match *value {
            Value::PositionColored([x, y, z, argb]) => Ok(Vertex {
                position: [x, y, z].map(f32::from_bits),
                argb,
            }),
            _ => Err(Error::InvalidCall),
        });
        self.data = Some(VertexBuffer::upload(vertices).map_err(fault)?);
        self.locked = None;
        Ok(())
    }
}

// All references owned by the display share its lifetime.
struct Display {
    id: usize,
    control: usize,
    state: usize,
    transforms: usize,
    stream: Option<usize>,
    reset: Vec<Value>,
    device: Device,
}

#[derive(Default)]
pub(crate) struct Graphics {
    parameters: BTreeMap<usize, Parameters>,
    display: Option<Box<Display>>,
    buffers: BTreeMap<usize, Buffer>,
    // Immutable value copies use VM identities so the IL stack stays compact.
    matrices: BTreeMap<usize, math::Matrix>,
}

fn fault(error: Error) -> Fault {
    match error {
        Error::OutOfMemory => Fault::Budget,
        Error::InvalidCall => Fault::InvalidD3dmCall,
        Error::Unsupported => Fault::UnsupportedD3dmState,
        Error::Renderer => Fault::D3dmRenderer,
    }
}

fn subscribe(list: &mut Vec<Value>, handler: Value) -> Result<(), Fault> {
    if list.len() >= 1024 {
        return Err(Fault::Budget);
    }
    list.try_reserve(1).map_err(|_| Fault::Budget)?;
    list.push(handler);
    Ok(())
}

impl Graphics {
    #[cfg(test)]
    pub fn gpu_active(&self) -> bool {
        self.display.as_ref().is_some_and(|d| d.device.gpu_active())
    }
    pub fn has_device(&self) -> bool {
        self.display.is_some()
    }
    pub fn active(&self) -> bool {
        self.display.is_some() || !self.parameters.is_empty() || !self.matrices.is_empty()
    }
    pub fn frame(&self) -> Option<(u64, (u32, u32), &[u8])> {
        self.display.as_ref()?.device.frame()
    }
    pub fn trace(&self, id: usize, roots: &mut Vec<Value>) {
        let Some(d) = &self.display else { return };
        if id == d.id {
            roots.extend([d.control, d.state, d.transforms].map(Value::Reference));
            roots.extend(d.stream.map(Value::Reference));
            roots.extend(d.reset.iter().copied());
        }
        if id == d.state || id == d.transforms {
            roots.push(Value::Reference(d.id));
        }
        if let Some(b) = self.buffers.get(&id) {
            roots.push(Value::Reference(d.id));
            roots.extend(b.locked);
            roots.extend(b.created.iter().copied());
        }
    }

    pub fn sweep(&mut self, live: &[bool]) {
        self.parameters.retain(|&id, _| live[id]);
        self.buffers.retain(|&id, _| live[id]);
        self.matrices.retain(|&id, _| live[id]);
        if self.display.as_ref().is_some_and(|d| !live[d.id]) {
            self.display = None;
        }
    }

    fn display(&mut self, id: usize) -> Result<&mut Display, Fault> {
        self.display
            .as_deref_mut()
            .filter(|d| d.id == id)
            .ok_or(Fault::InvalidD3dmCall)
    }

    fn render_state(&mut self, id: usize) -> Result<&mut Device, Fault> {
        self.display
            .as_mut()
            .filter(|d| d.state == id)
            .map(|d| &mut d.device)
            .ok_or(Fault::InvalidD3dmCall)
    }

    fn matrix(&mut self, machine: &mut Machine, m: math::Matrix) -> Result<Value, Fault> {
        if !m.iter().all(|v| v.is_finite()) {
            return Err(Fault::InvalidD3dmCall);
        }
        if self.matrices.len() >= 16384 {
            return Err(Fault::Budget);
        }
        let id = machine.service_identity()?;
        self.matrices.insert(id, m);
        Ok(Value::Reference(id))
    }

    pub fn call(
        &mut self,
        machine: &mut Machine,
        assembly: &Assembly<'_>,
        member: Member,
        args: &[Value],
        size: (u32, u32),
        gpu: (bool, u8),
    ) -> Result<Option<Value>, Fault> {
        use Value::{Delegate, Float, Int, Reference as Ref, Vector3};
        let invalid = Fault::InvalidD3dmCall;
        match (member, args) {
            (Member::Parameters, [Ref(id)]) => {
                if self.parameters.len() >= 1024 {
                    return Err(Fault::Budget);
                }
                self.parameters.insert(*id, Parameters::default());
            }
            (Member::Windowed, [Ref(id), Int(v)]) => {
                self.parameters.get_mut(id).ok_or(invalid)?.windowed = *v != 0
            }
            (Member::SwapEffect, [Ref(id), Int(v)]) => {
                self.parameters.get_mut(id).ok_or(invalid)?.swap = *v
            }
            (Member::Device, [Ref(id), Int(0), Int(0), Ref(control), Int(0), Ref(p)]) => {
                let p = self.parameters.get(p).ok_or(invalid)?;
                if self.display.is_some() || !p.windowed || p.swap != 1 {
                    return Err(Fault::UnsupportedD3dmState);
                }
                self.display = Some(Box::new(Display {
                    id: *id,
                    control: *control,
                    state: machine.service_identity()?,
                    transforms: machine.service_identity()?,
                    stream: None,
                    reset: Vec::new(),
                    device: Device::new(size, gpu.0, gpu.1).map_err(fault)?,
                }));
            }
            (Member::ResetHandler, [Ref(id), handler @ Delegate { .. }]) => {
                subscribe(&mut self.display(*id)?.reset, *handler)?
            }
            (Member::Caps, [Ref(id)]) => {
                self.display(*id)?;
                return Ok(Some(Value::DeviceCaps));
            }
            (Member::SurfaceCaps, [addr])
                if machine.read_address(*addr) == Some(Value::DeviceCaps) =>
            {
                return Ok(Some(Value::SurfaceCaps))
            }
            // This implementation always backs managed vertex buffers with system memory.
            (Member::VideoBuffer, [addr])
                if machine.read_address(*addr) == Some(Value::SurfaceCaps) =>
            {
                return Ok(Some(Int(0)))
            }
            (
                Member::Buffer,
                [Ref(id), Value::ManagedType(ty), Int(count), Ref(device), Int(0), Value::PositionColoredFormat, Int(1)],
            ) => {
                self.display(*device)?;
                if !assembly.position_colored(*ty) {
                    return Err(Fault::UnsupportedD3dmState);
                }
                let count = usize::try_from(*count).map_err(|_| Fault::InvalidD3dmCall)?;
                if !(1..=MAX_VERTICES).contains(&count) {
                    return Err(invalid);
                }
                if self.buffers.len() >= 256
                    || self.buffers.values().map(|b| b.count).sum::<usize>() + count
                        > 4 * MAX_VERTICES
                {
                    return Err(Fault::Budget);
                }
                self.buffers.insert(
                    *id,
                    Buffer {
                        count,
                        data: None,
                        locked: None,
                        created: Vec::new(),
                    },
                );
            }
            (Member::CreatedHandler, [Ref(id), handler @ Delegate { .. }]) => subscribe(
                &mut self.buffers.get_mut(id).ok_or(invalid)?.created,
                *handler,
            )?,
            (Member::Lock, [Ref(id), Int(0), Int(0)]) => {
                return self
                    .buffers
                    .get_mut(id)
                    .ok_or(invalid)?
                    .lock(machine)
                    .map(Some)
            }
            (Member::Unlock, [Ref(id)]) => {
                self.buffers.get_mut(id).ok_or(invalid)?.unlock(machine)?
            }
            (Member::RenderState | Member::Transform, [Ref(id)]) => {
                let display = self.display(*id)?;
                return Ok(Some(Ref(if member == Member::RenderState {
                    display.state
                } else {
                    display.transforms
                })));
            }
            (Member::Cull, [Ref(id), Int(mode)]) => {
                self.render_state(*id)?.cull = match mode {
                    1 => Cull::None,
                    2 => Cull::Clockwise,
                    3 => Cull::CounterClockwise,
                    _ => return Err(invalid),
                }
            }
            (Member::Lighting, [Ref(id), Int(v)]) => self.render_state(*id)?.lighting = *v != 0,
            (Member::Clear, [Ref(id), Int(1), Int(argb), Float(_), Int(_)]) => self
                .display(*id)?
                .device
                .clear_target(*argb as u32)
                .map_err(fault)?,
            (Member::Begin, [Ref(id)]) => self.display(*id)?.device.begin_scene().map_err(fault)?,
            (Member::Stream, [Ref(id), Int(0), Ref(buffer), Int(0)]) => {
                if !self.buffers.contains_key(buffer) {
                    return Err(invalid);
                }
                self.display(*id)?.stream = Some(*buffer);
            }
            (Member::Draw, [Ref(id), Int(4), Int(first), Int(count)]) => {
                let d = self
                    .display
                    .as_mut()
                    .filter(|d| d.id == *id)
                    .ok_or(Fault::InvalidD3dmCall)?;
                let b = d
                    .stream
                    .and_then(|i| self.buffers.get(&i))
                    .filter(|b| b.locked.is_none())
                    .and_then(|b| b.data.as_ref())
                    .ok_or(invalid)?;
                d.device
                    .draw_triangles(b, *first as u32, *count as u32)
                    .map_err(fault)?;
            }
            (Member::End, [Ref(id)]) => self.display(*id)?.device.end_scene().map_err(fault)?,
            (Member::Present, [Ref(id)]) => self.display(*id)?.device.present().map_err(fault)?,
            (Member::RotationY, [Float(a)]) => {
                return self
                    .matrix(machine, math::rotation_y(f32::from_bits(*a)))
                    .map(Some)
            }
            (Member::LookAt, [Vector3(eye), Vector3(target), Vector3(up)]) => {
                let m = math::look_at_lh(
                    eye.map(f32::from_bits),
                    target.map(f32::from_bits),
                    up.map(f32::from_bits),
                )
                .map_err(fault)?;
                return self.matrix(machine, m).map(Some);
            }
            (Member::Perspective, [Float(f), Float(a), Float(n), Float(z)]) => {
                let [f, a, n, z] = [*f, *a, *n, *z].map(f32::from_bits);
                return self
                    .matrix(
                        machine,
                        math::perspective_fov_lh(f, a, n, z).map_err(fault)?,
                    )
                    .map(Some);
            }
            (Member::World | Member::View | Member::Projection, [Ref(id), Ref(matrix)]) => {
                let m = *self.matrices.get(matrix).ok_or(Fault::Reference)?;
                let device = &mut self
                    .display
                    .as_mut()
                    .filter(|d| d.transforms == *id)
                    .ok_or(invalid)?
                    .device;
                match member {
                    Member::World => device.world = m,
                    Member::View => device.view = m,
                    _ => device.projection = m,
                }
            }
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lock_rejects_reentry_and_preserves_committed_data() {
        let mut machine = Machine::new(32);
        let mut buffer = Buffer {
            count: 1,
            data: None,
            locked: None,
            created: Vec::new(),
        };
        assert_eq!(buffer.unlock(&machine), Err(Fault::InvalidD3dmCall));
        let array = buffer.lock(&mut machine).unwrap();
        assert_eq!(buffer.lock(&mut machine), Err(Fault::InvalidD3dmCall));
        let vertex = Value::PositionColored([1f32.to_bits(), 0, 0, 0x78123456]);
        machine.array_mut(array).unwrap()[0] = vertex;
        buffer.unlock(&machine).unwrap();
        machine.array_mut(array).unwrap()[0] = Value::Null;
        let next = buffer.lock(&mut machine).unwrap();
        assert_eq!(machine.array(next).unwrap(), &[vertex]);
        machine.array_mut(next).unwrap()[0] = Value::Null;
        assert_eq!(buffer.unlock(&machine), Err(Fault::InvalidD3dmCall));
        assert_eq!(buffer.locked, Some(next));
        assert_eq!(
            buffer.data.unwrap().vertices().next().unwrap().argb,
            0x78123456
        );
    }
}
