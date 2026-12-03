//! The CRT and CE type-library reader share the same reversible system ANSI codec.
pub(crate) use pocket_pe::ansi::{decode, encode};
