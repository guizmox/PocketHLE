//! Managed calls distinguish a handled void method from a lookup miss.
//! Only a miss can advance to the next service. Faults propagate immediately.
use super::*;
use vm::Value;
mod drawing;
mod framework;
mod mobile;
mod services;
mod text;

#[derive(Clone, Copy)]
struct Call<'args, 'image> {
    token: u32,
    depth: usize,
    kind: Option<(&'image str, &'image str)>,
    member: Option<&'image str>,
    args: &'args [Value],
}

enum Resolution {
    Miss,
    Handled(Option<Value>),
}
use Resolution::{Handled, Miss};
type Dispatch = Result<Resolution, vm::Fault>;

impl<'image> Startup<'image> {
    fn intern_result(&mut self, text: Option<String>) -> Dispatch {
        match text {
            Some(text) => Ok(Handled(Some(self.intern(text)?))),
            None => Ok(Miss),
        }
    }
    pub(super) fn dispatch_member(
        &mut self,
        machine: &mut vm::Machine,
        depth: usize,
        token: u32,
        args: &[Value],
    ) -> Result<Option<Value>, vm::Fault> {
        let member = self.assembly.member_name(token);
        let kind = self.assembly.member_type(token);
        let call = Call {
            token,
            depth,
            kind,
            member,
            args,
        };
        // Signature-specific bindings precede name-based services, then fallbacks.
        for service in [
            Self::framework_call,
            Self::binary_call,
            Self::mobile_graphics,
            Self::application_call,
            Self::object_services,
            Self::primitive_text,
            Self::visual_basic,
            Self::drawing_call,
            Self::resources_call,
            Self::collection_call,
            Self::culture_call,
            Self::thread_data,
            Self::paths_and_strings,
            Self::stream_call,
            Self::serialization_call,
            Self::debug_and_windows,
            Self::math_call,
            Self::assembly_resources,
            Self::device_services,
            Self::initialization_call,
            Self::forms_call,
            Self::drawing_values,
        ] {
            match service(self, machine, &call)? {
                Miss => continue,
                Handled(value) => return Ok(value),
            }
        }
        self.unresolved = member;
        self.unresolved_type = kind;
        Err(vm::Fault::UnsupportedCall(token))
    }
}
