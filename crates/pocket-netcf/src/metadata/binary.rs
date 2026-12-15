//! Only bind the framework overloads implemented by the binary stream service.
use super::{
    signature::{Type::*, INSTANCE, STATIC},
    Assembly,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Member {
    Exists,
    Open,
    Reader,
    ReadInt,
    ReadFloat,
    Memory,
    Close,
    Seek,
    Read,
    Write,
    Length,
    Position,
    ToInt32,
    ToSingle,
    Unicode,
    GetString,
}

impl Assembly<'_> {
    pub(crate) fn binary_member(&self, token: u32) -> Option<Member> {
        use Member::*;
        let (ns, owner) = self.owner(token)?;
        let sig = self.external_signature(token)?;
        Some(
            match (
                ns,
                owner,
                self.member_name(token)?,
                sig.flags,
                sig.ret,
                sig.args(),
            ) {
                (
                    "System.IO",
                    "Stream",
                    "Seek",
                    INSTANCE,
                    Long,
                    [Long, Value("System.IO", "SeekOrigin")],
                ) => Seek,
                ("System.IO", "File", "Exists", STATIC, Bool, [Text]) => Exists,
                (
                    "System.IO",
                    "File",
                    "OpenRead",
                    STATIC,
                    Class("System.IO", "FileStream"),
                    [Text],
                ) => Open,
                (
                    "System.IO",
                    "BinaryReader",
                    ".ctor",
                    INSTANCE,
                    Void,
                    [Class("System.IO", "Stream")],
                ) => Reader,
                ("System.IO", "BinaryReader", "ReadInt32", INSTANCE, Int, []) => ReadInt,
                ("System.IO", "BinaryReader", "ReadSingle", INSTANCE, Float, []) => ReadFloat,
                ("System.IO", "MemoryStream", ".ctor", INSTANCE, Void, [Bytes]) => Memory,
                ("System.IO", "Stream", "Close", INSTANCE, Void, []) => Close,
                ("System.IO", "Stream", "Write", INSTANCE, Void, [Bytes, Int, Int]) => Write,
                ("System.IO", "Stream", "Read", INSTANCE, Int, [Bytes, Int, Int]) => Read,
                ("System.IO", "Stream", "get_Length", INSTANCE, Long, []) => Length,
                ("System.IO", "Stream", "get_Position", INSTANCE, Long, []) => Position,
                ("System", "BitConverter", "ToInt32", STATIC, Int, [Bytes, Int]) => ToInt32,
                ("System", "BitConverter", "ToSingle", STATIC, Float, [Bytes, Int]) => ToSingle,
                (
                    "System.Text",
                    "Encoding",
                    "get_Unicode",
                    STATIC,
                    Class("System.Text", "Encoding"),
                    [],
                ) => Unicode,
                ("System.Text", "Encoding", "GetString", INSTANCE, Text, [Bytes, Int, Int]) => {
                    GetString
                }
                _ => return None,
            },
        )
    }
}
