//! Exact CLI signatures for external services. Reject unsupported encodings and trailing bytes.
use super::{compressed, Assembly};
pub(super) const FIELD: u8 = 0x06;
pub(super) const INSTANCE: u8 = 0x20;
pub(super) const STATIC: u8 = 0;
#[derive(PartialEq, Debug, Clone, Copy)]
pub(super) enum Type<'a> {
    Void,
    Bool,
    Byte,
    Int,
    Long,
    NativeInt,
    RefInt,
    RefValue(&'a str, &'a str),
    Bytes,
    IntArray,
    ObjectArray,
    ClassArray(&'a str, &'a str),
    ValueArray(&'a str, &'a str),
    Float,
    Double,
    Object,
    Text,
    Class(&'a str, &'a str),
    Value(&'a str, &'a str),
}

pub(super) struct Signature<'a> {
    pub flags: u8,
    pub ret: Type<'a>,
    params: [Type<'a>; 7],
    count: usize,
}
impl<'a> Signature<'a> {
    pub fn args(&self) -> &[Type<'a>] {
        &self.params[..self.count]
    }
}
impl<'a> Assembly<'a> {
    fn component(&self, bytes: &mut &'a [u8]) -> Option<Type<'a>> {
        let (&tag, rest) = bytes.split_first()?;
        *bytes = rest;
        Some(match tag {
            1 => Type::Void,
            2 => Type::Bool,
            5 => Type::Byte,
            8 => Type::Int,
            10 => Type::Long,
            29 if rest.first() == Some(&5) => {
                *bytes = &rest[1..];
                Type::Bytes
            }
            29 if rest.first() == Some(&8) => {
                *bytes = &rest[1..];
                Type::IntArray
            }
            29 if rest.first() == Some(&28) => {
                *bytes = &rest[1..];
                Type::ObjectArray
            }
            29 if rest.first() == Some(&18) => {
                let Type::Class(ns, name) = self.component(bytes)? else {
                    return None;
                };
                Type::ClassArray(ns, name)
            }
            29 if rest.first() == Some(&17) => {
                let Type::Value(ns, name) = self.component(bytes)? else {
                    return None;
                };
                Type::ValueArray(ns, name)
            }
            12 => Type::Float,
            13 => Type::Double,
            24 => Type::NativeInt,
            16 if rest.first() == Some(&8) => {
                *bytes = &rest[1..];
                Type::RefInt
            }
            16 if rest.first() == Some(&17) => {
                let Type::Value(ns, name) = self.component(bytes)? else {
                    return None;
                };
                Type::RefValue(ns, name)
            }
            28 => Type::Object,
            14 => Type::Text,
            17 | 18 => {
                let (coded, tail) = compressed(rest)?;
                if coded & 3 != 1 {
                    return None;
                }
                *bytes = tail;
                let (ns, name) = self.external(coded >> 2)?;
                if tag == 17 {
                    Type::Value(ns, name)
                } else {
                    Type::Class(ns, name)
                }
            }
            _ => return None,
        })
    }

    pub(super) fn external_signature(&self, token: u32) -> Option<Signature<'_>> {
        let (&flags, mut bytes) = self.method_signature_blob(token)?.split_first()?;
        let count = if flags == FIELD {
            0
        } else {
            let (n, tail) = compressed(bytes)?;
            bytes = tail;
            n
        };
        let ret = self.component(&mut bytes)?;
        let mut params = [Type::Void; 7];
        let args = params.get_mut(..count)?;
        for arg in args.iter_mut() {
            *arg = self.component(&mut bytes)?;
        }
        if !bytes.is_empty() {
            return None;
        }
        Some(Signature {
            flags,
            ret,
            params,
            count,
        })
    }
}
