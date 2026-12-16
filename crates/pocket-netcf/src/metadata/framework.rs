//! Exact mscorlib overloads for managed time, collections and object services.
use super::{
    signature::{Type, INSTANCE, STATIC},
    Assembly,
};
use crate::vm::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClockMember {
    Now,
    Minute,
    Second,
    Ticks,
    Date,
    Subtract,
    FromTicks,
    FromComponents,
    Add,
    Greater,
    Milliseconds,
}

impl Assembly<'_> {
    pub(crate) fn framework_type(&self, token: u32) -> Option<(&str, &str)> {
        if token >> 24 != 1 {
            return None;
        }
        self.external((token & 0xffffff) as usize)
    }

    pub(crate) fn time_default(&self, token: u32) -> Option<Value> {
        match self.framework_type(token)? {
            ("System", "DateTime") => Some(Value::DateTimeTicks(0)),
            ("System", "TimeSpan") => Some(Value::TimeSpan(0)),
            _ => None,
        }
    }

    pub(crate) fn clock_member(&self, token: u32) -> Option<ClockMember> {
        use ClockMember::*;
        use Type::{Bool, Double, Int, Long, Void};
        const DATE: Type = Type::Value("System", "DateTime");
        const SPAN: Type = Type::Value("System", "TimeSpan");
        let ("System", owner) = self.owner(token)? else {
            return None;
        };
        let sig = self.external_signature(token)?;
        Some(
            match (
                owner,
                self.member_name(token)?,
                sig.flags,
                sig.ret,
                sig.args(),
            ) {
                ("DateTime", "get_Minute", INSTANCE, Int, []) => Minute,
                ("DateTime", "get_Second", INSTANCE, Int, []) => Second,
                ("DateTime", "get_Now", STATIC, DATE, []) => Now,
                ("DateTime", "get_Date", INSTANCE, DATE, []) => Date,
                ("DateTime", "get_Ticks", INSTANCE, Long, []) => Ticks,
                ("DateTime", "op_Subtraction", STATIC, SPAN, [DATE, DATE]) => Subtract,
                ("TimeSpan", ".ctor", INSTANCE, Void, [Long]) => FromTicks,
                ("TimeSpan", ".ctor", INSTANCE, Void, [Int, Int, Int]) => FromComponents,
                ("TimeSpan", "op_Addition", STATIC, SPAN, [SPAN, SPAN]) => Add,
                ("TimeSpan", "op_GreaterThan", STATIC, Bool, [SPAN, SPAN]) => Greater,
                ("TimeSpan", "get_TotalMilliseconds", INSTANCE, Double, []) => Milliseconds,
                _ => return None,
            },
        )
    }

    pub(crate) fn comparer_method(&self, owner: u32) -> Option<u32> {
        self.find_method(self.declaring_type(owner)?, "Compare", |token| {
            self.external_signature(token).is_some_and(|sig| {
                sig.flags == INSTANCE
                    && sig.ret == Type::Int
                    && sig.args() == [Type::Object, Type::Object]
            })
        })
    }

    pub(crate) fn collection_member(&self, token: u32) -> Option<(&str, &str)> {
        use Type::{Bool, Class, Int, Object, Void};
        let ("System.Collections", owner) = self.owner(token)? else {
            return None;
        };
        let name = self.member_name(token)?;
        let sig = self.external_signature(token)?;
        if sig.flags != INSTANCE {
            return None;
        }
        match (owner, name, sig.ret, sig.args()) {
            ("ArrayList", ".ctor", Void, [])
            | ("ArrayList", "get_Count", Int, [])
            | ("ArrayList", "Sort", Void, [Class("System.Collections", "IComparer")])
            | ("ArrayList", "Add", Int, [Object])
            | ("ArrayList", "RemoveAt", Void, [Int])
            | ("ArrayList", "get_Item", Object, [Int])
            | ("ArrayList", "set_Item", Void, [Int, Object])
            | ("ArrayList", "GetEnumerator", Class("System.Collections", "IEnumerator"), [])
            | ("IEnumerator", "get_Current", Object, [])
            | ("IEnumerator", "MoveNext", Bool, []) => Some((owner, name)),
            _ => None,
        }
    }
}

impl Assembly<'_> {
    pub(crate) fn click_override(&self, owner: u32) -> Option<u32> {
        let method = self.override_method(owner, "OnClick", 1)?;
        let flags = super::word(self.method_row(method)?, 6)?;
        let sig = self.external_signature(method)?;
        // Virtual, reusing an existing slot: ignore unrelated OnClick overloads.
        (flags & 0x0140 == 0x0040
            && sig.flags == INSTANCE
            && sig.ret == Type::Void
            && sig.args() == [Type::Class("System", "EventArgs")])
        .then_some(method)
    }
    pub(crate) fn empty_event_args(&self, token: u32) -> bool {
        self.owner(token) == Some(("System", "EventArgs"))
            && self.member_name(token) == Some("Empty")
            && self.external_signature(token).is_some_and(|sig| {
                sig.flags == super::signature::FIELD
                    && sig.ret == Type::Class("System", "EventArgs")
            })
    }
}

impl Assembly<'_> {
    pub(crate) fn thread_sleep(&self, token: u32) -> bool {
        self.owner(token) == Some(("System.Threading", "Thread"))
            && self.member_name(token) == Some("Sleep")
            && self.method_signature_blob(token) == Some(&[STATIC, 1, 1, 8])
    }
    pub(crate) fn single_is_nan(&self, token: u32) -> bool {
        self.owner(token) == Some(("System", "Single"))
            && self.member_name(token) == Some("IsNaN")
            && self.method_signature_blob(token) == Some(&[STATIC, 1, 2, 12])
    }
    pub(crate) fn single_max(&self, token: u32) -> bool {
        self.owner(token) == Some(("System", "Math"))
            && self.member_name(token) == Some("Max")
            && self.method_signature_blob(token) == Some(&[STATIC, 2, 12, 12, 12])
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ObjectMember {
    AppendText,
    AppendObject,
    BuilderText,
    GetType,
    Properties,
    Name,
    Read,
    EndsWith,
    Format,
    FormatPair,
    Concat,
    ToString,
}

impl Assembly<'_> {
    pub(crate) fn string_builder_constructor(&self, token: u32) -> bool {
        self.owner(token) == Some(("System.Text", "StringBuilder"))
            && self.member_name(token) == Some(".ctor")
            && self.method_signature_blob(token) == Some(&[INSTANCE, 0, 1])
    }
    pub(crate) fn object_member(&self, token: u32) -> Option<ObjectMember> {
        use ObjectMember::*;
        use Type::{Bool, Class, ClassArray, Object, ObjectArray, Text};
        let sig = self.external_signature(token)?;
        const BUILDER: Type = Class("System.Text", "StringBuilder");
        const REFLECTION: &str = "System.Reflection";
        Some(
            match (
                self.owner(token)?,
                self.member_name(token)?,
                sig.flags,
                sig.ret,
                sig.args(),
            ) {
                (("System.Text", "StringBuilder"), "Append", INSTANCE, BUILDER, [Text]) => {
                    AppendText
                }
                (("System.Text", "StringBuilder"), "Append", INSTANCE, BUILDER, [Object]) => {
                    AppendObject
                }
                (("System.Text", "StringBuilder"), "ToString", INSTANCE, Text, []) => BuilderText,
                (("System", "Object"), "GetType", INSTANCE, Class("System", "Type"), []) => GetType,
                (("System", "Object"), "ToString", INSTANCE, Text, []) => ToString,
                (
                    ("System", "Type"),
                    "GetProperties",
                    INSTANCE,
                    ClassArray(REFLECTION, "PropertyInfo"),
                    [],
                ) => Properties,
                ((REFLECTION, "MemberInfo"), "get_Name", INSTANCE, Text, []) => Name,
                (
                    (REFLECTION, "PropertyInfo"),
                    "GetValue",
                    INSTANCE,
                    Object,
                    [Object, ObjectArray],
                ) => Read,
                (("System", "String"), "EndsWith", INSTANCE, Bool, [Text]) => EndsWith,
                (("System", "String"), "Format", STATIC, Text, [Text, Object, Object]) => {
                    FormatPair
                }
                (("System", "String"), "Format", STATIC, Text, [Text, ObjectArray]) => Format,
                (
                    ("System", "String"),
                    "Concat",
                    STATIC,
                    Text,
                    [Object, Object] | [Object, Object, Object],
                ) => Concat,
                _ => return None,
            },
        )
    }
}

impl Assembly<'_> {
    pub(crate) fn debug_write_line(&self, token: u32) -> bool {
        self.owner(token) == Some(("System.Diagnostics", "Debug"))
            && self.member_name(token) == Some("WriteLine")
            && self.external_signature(token).is_some_and(|s| {
                s.flags == STATIC && s.ret == Type::Void && s.args() == [Type::Text]
            })
    }
    pub(crate) fn is_event_pump(&self, token: u32) -> bool {
        self.owner(token) == Some(("System.Windows.Forms", "Application"))
            && self.member_name(token) == Some("DoEvents")
            && self
                .external_signature(token)
                .is_some_and(|s| s.flags == STATIC && s.ret == Type::Void && s.args().is_empty())
    }
}
