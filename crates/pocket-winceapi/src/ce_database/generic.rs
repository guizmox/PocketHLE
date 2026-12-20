//! CE6 typed CEDB operations required by the original Explorer recycle bin.
//! Volume files live in the guest VFS; ROM files and host registries stay untouched.
use super::*;
use crate::guest_memory::access;
use pocket_kernel::cedb::generic::{self as model, Database, Guid, Properties, Sort, Value};
use pocket_kernel::cedb::notifications::{Change, ExtendedRequest};
use std::cmp::Ordering;

#[cfg(test)]
mod tests;

pub(super) fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("CeMountDBVol", mount as Handler),
        ("CeUnmountDBVol", unmount),
        ("CeFindFirstDatabase", first::<false>),
        ("CeFindFirstDatabaseEx", first::<true>),
        ("CeFindNextDatabase", next::<false>),
        ("CeFindNextDatabaseEx", next::<true>),
        ("CeOidGetInfoEx2", super::oid::info_ex2),
        ("CeFlushDBVol", flush),
        ("CeCreateDatabase", create_legacy),
        ("CeCreateDatabaseEx", create_ex),
        ("CeCreateDatabaseEx2", create),
        ("CeOpenDatabase", open_legacy),
        ("CeOpenDatabaseEx", open_ex),
        ("CeFreeNotification", free_notification),
        ("CeSeekDatabase", super::seek_legacy),
        ("CeDeleteDatabaseEx", delete_database),
        ("CeReadRecordPropsEx", read_ex),
    ] {
        d.register_handler("coredll.dll", name, handler);
    }
}
pub(super) fn guid(ctx: &mut CallCtx<'_>, ptr: u32) -> Result<Option<Guid>, KernelError> {
    if !access(ctx, ptr, 16, Prot::READ)? {
        return Ok(None);
    }
    let value: Guid = ctx
        .cpu
        .read_mem(ptr, 16)?
        .try_into()
        .expect("fixed GUID length");
    Ok((value != [255; 16]).then_some(value))
}
pub(super) fn should_open(ctx: &mut CallCtx<'_>) -> Result<bool, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let oid = ctx.arg_u32(1)?;
    if guid(ctx, ptr)? != Some([0; 16]) || !access(ctx, oid, 4, Prot::READ)? {
        return Ok(true);
    }
    let oid = ctx.cpu.read_u32_le(oid)?;
    if oid != 0 {
        return Ok(oid != DATABASE_OID);
    }
    let name = ctx.arg_u32(2)?;
    Ok(!crate::ce_shortcut::text(ctx, name, 32)
        .is_ok_and(|name| name.eq_ignore_ascii_case("Contacts Database")))
}
pub(super) fn has_handle(ctx: &CallCtx<'_>, handle: u32) -> bool {
    ctx.kernel.cedb.generic.cursors.contains_key(&handle)
}
fn snapshot(ctx: &mut CallCtx<'_>, volume: Guid) -> Result<model::Volume, u32> {
    ctx.kernel
        .cedb
        .generic
        .snapshot(&mut ctx.kernel.vfs, volume)
}
fn sort(ctx: &mut CallCtx<'_>, ptr: u32) -> Result<Option<Sort>, KernelError> {
    if !access(ctx, ptr, 32, Prot::READ)? {
        return Ok(None);
    }
    let bytes = ctx.cpu.read_mem(ptr, 32)?;
    let count = usize::from(word(&bytes, 2));
    let key_flags = word(&bytes, 4);
    if word(&bytes, 0) != 1 || count == 0 || count > 3 || key_flags & !0x200 != 0 {
        return Ok(None);
    }
    let mut properties = Vec::new();
    for i in 0..count {
        let id = dword(&bytes, 8 + i * 4);
        let flags = dword(&bytes, 20 + i * 4);
        if !matches!(id & 0xffff, 2 | 18 | 3 | 19 | 64 | 31 | 65 | 11 | 5) || flags & !0x607 != 0 {
            return Ok(None);
        }
        properties.push((id, flags));
    }
    Ok(Some(Sort {
        key_flags,
        properties,
    }))
}
fn info(ctx: &mut CallCtx<'_>, ptr: u32) -> Result<Option<Database>, KernelError> {
    if !access(ctx, ptr, 220, Prot::READ)? {
        return Ok(None);
    }
    let bytes = ctx.cpu.read_mem(ptr, 220)?;
    if word(&bytes, 0) != 1 || word(&bytes, 2) > 4 {
        return Ok(None);
    }
    let flags = dword(&bytes, 4);
    if flags & !(0x1f | 0x30000) != 0 {
        return Ok(None);
    }
    let units: Vec<u16> = bytes[8..72]
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes(b.try_into().unwrap()))
        .take_while(|c| *c != 0)
        .collect();
    let name = String::from_utf16_lossy(&units);
    let mut sorts = Vec::new();
    if flags & 4 != 0 {
        for i in 0..u32::from(word(&bytes, 2)) {
            sorts.push(match sort(ctx, ptr + 92 + i * 32)? {
                Some(s) => s,
                None => return Ok(None),
            });
        }
    }
    Ok(Some(Database {
        name,
        kind: dword(&bytes, 72),
        flags: flags & 0x30000,
        sorts,
        modified: u64::from_le_bytes(bytes[84..92].try_into().unwrap()),
        records: Default::default(),
    }))
}
pub(super) fn encode_info(db: &Database) -> Vec<u8> {
    let mut bytes = vec![0; 220];
    bytes[..2].copy_from_slice(&1u16.to_le_bytes());
    bytes[2..4].copy_from_slice(&(db.sorts.len() as u16).to_le_bytes());
    bytes[4..8].copy_from_slice(&(db.flags | 0x1f).to_le_bytes());
    for (i, unit) in db.name.encode_utf16().take(31).enumerate() {
        bytes[8 + i * 2..10 + i * 2].copy_from_slice(&unit.to_le_bytes());
    }
    bytes[72..76].copy_from_slice(&db.kind.to_le_bytes());
    bytes[76..80].copy_from_slice(&(db.records.len() as u32).to_le_bytes());
    let size = serde_json::to_vec(&db.records).map_or(0, |b| b.len() as u32);
    bytes[80..84].copy_from_slice(&size.to_le_bytes());
    bytes[84..92].copy_from_slice(&db.modified.to_le_bytes());
    for (i, s) in db.sorts.iter().enumerate() {
        let start = 92 + i * 32;
        bytes[start..start + 2].copy_from_slice(&1u16.to_le_bytes());
        bytes[start + 2..start + 4].copy_from_slice(&(s.properties.len() as u16).to_le_bytes());
        bytes[start + 4..start + 6].copy_from_slice(&s.key_flags.to_le_bytes());
        for (j, (id, flags)) in s.properties.iter().enumerate() {
            bytes[start + 8 + j * 4..start + 12 + j * 4].copy_from_slice(&id.to_le_bytes());
            bytes[start + 20 + j * 4..start + 24 + j * 4].copy_from_slice(&flags.to_le_bytes());
        }
    }
    bytes
}
fn first<const EX: bool>(ctx: &mut CallCtx<'_>) -> Outcome {
    let arg = ctx.arg_u32(0)?;
    let (volume, kind) = if EX {
        if arg != 0 && !access(ctx, arg, 16, Prot::READ)? {
            return fail(ctx, 87, INVALID_HANDLE);
        }
        let volume = if arg == 0 { None } else { guid(ctx, arg)? };
        (volume, ctx.arg_u32(1)?)
    } else {
        (Some([0; 16]), arg)
    };
    match ctx
        .kernel
        .cedb
        .generic
        .enumerate(&mut ctx.kernel.vfs, volume, kind)
    {
        Ok(handle) => ret(handle),
        Err(error) => fail(ctx, error, INVALID_HANDLE),
    }
}

fn next<const EX: bool>(ctx: &mut CallCtx<'_>) -> Outcome {
    let handle = ctx.arg_u32(0)?;
    let out = if EX { ctx.arg_u32(1)? } else { 0 };
    if out != 0 && !access(ctx, out, 16, Prot::WRITE)? {
        return fail(ctx, 87, 0);
    }
    match ctx
        .kernel
        .cedb
        .generic
        .next_database(&mut ctx.kernel.vfs, handle)
    {
        Ok((guid, oid)) => {
            if out != 0 {
                ctx.cpu.write_mem(out, &guid)?;
            }
            ret(oid)
        }
        Err(error) => fail(ctx, error, 0),
    }
}

fn mount(ctx: &mut CallCtx<'_>) -> Outcome {
    let out = ctx.arg_u32(0)?;
    let name = ctx.arg_u32(1)?;
    let flags = ctx.arg_u32(2)?;
    if !access(ctx, out, 16, Prot::WRITE)? {
        return fail(ctx, 87, 0);
    }
    let path = match crate::ce_shortcut::text(ctx, name, 260) {
        Ok(path) => path,
        Err(error) => return fail(ctx, error, 0),
    };
    if !path.starts_with(['\\', '/'])
        || path.contains(['\0', ':'])
        || path.split(['\\', '/']).any(|p| p == "." || p == "..")
    {
        return fail(ctx, 87, 0);
    }
    match ctx
        .kernel
        .cedb
        .generic
        .mount(&mut ctx.kernel.vfs, &path, flags)
    {
        Ok(value) => {
            ctx.cpu.write_mem(out, &value)?;
            ret(1)
        }
        Err(error) => fail(ctx, error, 0),
    }
}
fn unmount(ctx: &mut CallCtx<'_>) -> Outcome {
    let ptr = ctx.arg_u32(0)?;
    let Some(value) = guid(ctx, ptr)? else {
        return fail(ctx, 87, 0);
    };
    match ctx.kernel.cedb.generic.unmount(value) {
        Ok(()) => ret(1),
        Err(error) => fail(ctx, error, 0),
    }
}
fn flush(ctx: &mut CallCtx<'_>) -> Outcome {
    let ptr = ctx.arg_u32(0)?;
    let Some(value) = guid(ctx, ptr)? else {
        return fail(ctx, 87, 0);
    };
    match ctx.kernel.cedb.generic.flush(&mut ctx.kernel.vfs, value) {
        Ok(()) => ret(1),
        Err(error) => fail(ctx, error, 0),
    }
}
fn create(ctx: &mut CallCtx<'_>) -> Outcome {
    let ptr = ctx.arg_u32(0)?;
    let info_ptr = ctx.arg_u32(1)?;
    let Some(volume) = guid(ctx, ptr)? else {
        return fail(ctx, 87, 0);
    };
    let Some(database) = info(ctx, info_ptr)? else {
        return fail(ctx, 87, 0);
    };
    create_database(ctx, volume, database)
}

fn create_legacy(ctx: &mut CallCtx<'_>) -> Outcome {
    let name_ptr = ctx.arg_u32(0)?;
    let kind = ctx.arg_u32(1)?;
    let count = u32::from(ctx.arg_u32(2)? as u16);
    let specs = ctx.arg_u32(3)?;
    if count > 4 || (count != 0 && !access(ctx, specs, count * 8, Prot::READ)?) {
        return fail(ctx, 87, 0);
    }
    let Some((mut name, _)) = crate::guest_memory::wide_prefix(ctx, name_ptr, 31)? else {
        return fail(ctx, 87, 0);
    };
    // A name truncated in the middle of a surrogate pair must still be valid.
    if name
        .last()
        .is_some_and(|unit| (0xd800..=0xdbff).contains(unit))
    {
        name.pop();
    }
    let Ok(name) = String::from_utf16(&name) else {
        return fail(ctx, 87, 0);
    };
    let sorts = if count == 0 {
        Vec::new()
    } else {
        let Some(sorts) = legacy_sorts(&ctx.cpu.read_mem(specs, count * 8)?) else {
            return fail(ctx, 87, 0);
        };
        sorts
    };
    create_database(
        ctx,
        [0; 16],
        Database {
            name,
            kind,
            sorts,
            ..Default::default()
        },
    )
}

fn legacy_sorts(bytes: &[u8]) -> Option<Vec<Sort>> {
    bytes
        .chunks_exact(8)
        .map(|spec| {
            let id = dword(spec, 0);
            let flags = dword(spec, 4);
            (matches!(id & 0xffff, 2 | 18 | 3 | 19 | 64 | 31 | 11 | 5) && flags & !7 == 0).then(
                || Sort {
                    key_flags: 0,
                    properties: vec![(id, flags)],
                },
            )
        })
        .collect()
}

fn create_ex(ctx: &mut CallCtx<'_>) -> Outcome {
    let guid_ptr = ctx.arg_u32(0)?;
    let ptr = ctx.arg_u32(1)?;
    let Some(volume) = guid(ctx, guid_ptr)? else {
        return fail(ctx, 87, 0);
    };
    if !access(ctx, ptr, 120, Prot::READ)? {
        return fail(ctx, 87, 0);
    }
    let data = ctx.cpu.read_mem(ptr, 120)?;
    let flags = dword(&data, 0);
    let count = usize::from(word(&data, 74));
    if flags & !(0x1f | 0x30000) != 0 || count > 4 {
        return fail(ctx, 87, 0);
    }
    let units: Vec<_> = data[4..68]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    let Ok(name) = String::from_utf16(&units) else {
        return fail(ctx, 87, 0);
    };
    let sort_end = if flags & 4 != 0 { 88 + count * 8 } else { 88 };
    let Some(sorts) = legacy_sorts(&data[88..sort_end]) else {
        return fail(ctx, 87, 0);
    };
    create_database(
        ctx,
        volume,
        Database {
            name,
            kind: dword(&data, 68),
            flags: flags & 0x30000,
            sorts,
            ..Default::default()
        },
    )
}

fn create_database(ctx: &mut CallCtx<'_>, volume: Guid, mut database: Database) -> Outcome {
    if database.name.is_empty() || database.name.encode_utf16().count() >= 32 {
        return fail(ctx, 87, 0);
    }
    database.modified = model::modified_now();
    match ctx
        .kernel
        .cedb
        .generic
        .update(&mut ctx.kernel.vfs, volume, |v| {
            if v.databases
                .values()
                .any(|db| db.name.eq_ignore_ascii_case(&database.name))
            {
                return Err(183);
            }
            if v.databases.len() >= 4096 {
                return Err(8);
            }
            let oid = v.alloc_oid().ok_or(8u32)?;
            v.databases.insert(oid, database);
            Ok(oid)
        }) {
        Ok(oid) => ret(oid),
        Err(error) => fail(ctx, error, 0),
    }
}
pub(super) fn open(ctx: &mut CallCtx<'_>) -> Outcome {
    let ptr = ctx.arg_u32(0)?;
    let oid_ptr = ctx.arg_u32(1)?;
    let name_ptr = ctx.arg_u32(2)?;
    let sort_ptr = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    let notify = ctx.arg_u32(5)?;
    let Some(volume) = guid(ctx, ptr)? else {
        return fail(ctx, 87, INVALID_HANDLE);
    };
    open_database(
        ctx,
        volume,
        oid_ptr,
        name_ptr,
        OpenSort::Extended(sort_ptr),
        flags,
        OpenNotification::legacy(notify),
    )
}

fn open_legacy(ctx: &mut CallCtx<'_>) -> Outcome {
    let oid_ptr = ctx.arg_u32(0)?;
    let name = ctx.arg_u32(1)?;
    let propid = ctx.arg_u32(2)?;
    let flags = ctx.arg_u32(3)?;
    let notify = ctx.arg_u32(4)?;
    open_database(
        ctx,
        [0; 16],
        oid_ptr,
        name,
        OpenSort::Property(propid),
        flags,
        OpenNotification::legacy(notify),
    )
}

fn open_ex(ctx: &mut CallCtx<'_>) -> Outcome {
    let ptr = ctx.arg_u32(0)?;
    let oid = ctx.arg_u32(1)?;
    let name = ctx.arg_u32(2)?;
    let propid = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    let request = ctx.arg_u32(5)?;
    let Some(volume) = guid(ctx, ptr)? else {
        return fail(ctx, 87, INVALID_HANDLE);
    };
    let notify = match OpenNotification::read(ctx, request)? {
        Some(notify) => notify,
        None => return fail(ctx, 87, INVALID_HANDLE),
    };
    open_database(
        ctx,
        volume,
        oid,
        name,
        OpenSort::Property(propid),
        flags,
        notify,
    )
}

#[derive(Default)]
struct OpenNotification {
    window: u32,
    extended: Option<ExtendedRequest>,
}

impl OpenNotification {
    fn legacy(window: u32) -> Self {
        Self {
            window,
            extended: None,
        }
    }

    fn read(ctx: &mut CallCtx<'_>, request: u32) -> Result<Option<Self>, KernelError> {
        const SIZE: u32 = 20;
        const CEDB_EXNOTIFICATION: u32 = 1;
        if request == 0 {
            return Ok(Some(Self::default()));
        }
        if !access(ctx, request, SIZE, Prot::READ)? {
            return Ok(None);
        }
        let data = ctx.cpu.read_mem(request, SIZE)?;
        if dword(&data, 0) != SIZE {
            return Ok(None);
        }
        let window = dword(&data, 4);
        let heap = dword(&data, 12);
        let extended = match dword(&data, 8) {
            0 => None,
            CEDB_EXNOTIFICATION if heap == 0 || heap == crate::coredll::FAKE_PROCESS_HEAP => {
                Some(ExtendedRequest {
                    heap: crate::coredll::FAKE_PROCESS_HEAP,
                    param: dword(&data, 16),
                })
            }
            _ => return Ok(None),
        };
        Ok(Some(Self { window, extended }))
    }
}

fn free_notification(ctx: &mut CallCtx<'_>) -> Outcome {
    let request = ctx.arg_u32(0)?;
    let pointer = ctx.arg_u32(1)?;
    let Some(ExtendedRequest { heap, .. }) =
        OpenNotification::read(ctx, request)?.and_then(|notify| notify.extended)
    else {
        return fail(ctx, 87, 0);
    };
    if !ctx
        .kernel
        .object_handles
        .release_cedb_allocation(pointer, heap)
    {
        return fail(ctx, 87, 0);
    }
    ctx.kernel.heap.free(pointer);
    ret(1)
}

enum OpenSort {
    Extended(u32),
    Property(u32),
}

impl OpenSort {
    fn resolve(self, ctx: &mut CallCtx<'_>, db: &Database) -> Result<Option<Sort>, KernelError> {
        Ok(match self {
            Self::Extended(0) => Some(Sort::default()),
            Self::Extended(ptr) => sort(ctx, ptr)?.filter(|order| db.sorts.contains(order)),
            Self::Property(0) => Some(db.sorts.first().cloned().unwrap_or_default()),
            Self::Property(id) => db
                .sorts
                .iter()
                .find(|order| matches!(order.properties.as_slice(), [(key, _)] if *key == id))
                .cloned(),
        })
    }
}

fn open_database(
    ctx: &mut CallCtx<'_>,
    volume: Guid,
    oid_ptr: u32,
    name_ptr: u32,
    ordering: OpenSort,
    flags: u32,
    notify: OpenNotification,
) -> Outcome {
    let legacy = matches!(ordering, OpenSort::Property(_));
    if !access(ctx, oid_ptr, 4, Prot::READ | Prot::WRITE)?
        || flags & !1 != 0
        || !legacy && notify.window != 0
    {
        return fail(ctx, 87, INVALID_HANDLE);
    }
    let oid = ctx.cpu.read_u32_le(oid_ptr)?;
    let name = if oid == 0 {
        match crate::ce_shortcut::text(ctx, name_ptr, 32) {
            Ok(name) => name,
            Err(error) => return fail(ctx, error, INVALID_HANDLE),
        }
    } else {
        String::new()
    };
    let v = match snapshot(ctx, volume) {
        Ok(v) => v,
        Err(error) => return fail(ctx, error, INVALID_HANDLE),
    };
    let selected = if oid == 0 {
        v.databases
            .iter()
            .find(|(_, db)| db.name.eq_ignore_ascii_case(&name))
    } else {
        v.databases.get_key_value(&oid)
    };
    let Some((&found_oid, database)) = selected else {
        return fail(ctx, if legacy && oid != 0 { 87 } else { 2 }, INVALID_HANDLE);
    };
    let Some(ordering) = ordering.resolve(ctx, database)? else {
        return fail(ctx, 87, INVALID_HANDLE);
    };
    if notify.window != 0 && !ctx.kernel.window_procs.contains_key(&notify.window) {
        return fail(ctx, 1400, INVALID_HANDLE);
    }
    let cursor = model::Cursor {
        volume,
        database: found_oid,
        record: None,
        autoincrement: flags & 1 != 0,
        sort: ordering,
    };
    match ctx.kernel.cedb.generic.open(cursor) {
        Ok(handle) => {
            if let Err(error) = ctx.cpu.write_mem(oid_ptr, &found_oid.to_le_bytes()) {
                ctx.kernel.cedb.generic.cursors.remove(&handle);
                return Err(error.into());
            }
            if notify.window != 0 {
                ctx.kernel.object_handles.subscribe_cedb(
                    handle,
                    notify.window,
                    volume,
                    found_oid,
                    notify.extended,
                );
            }
            ret(handle)
        }
        Err(error) => fail(ctx, error, INVALID_HANDLE),
    }
}
fn delete_database(ctx: &mut CallCtx<'_>) -> Outcome {
    let ptr = ctx.arg_u32(0)?;
    let oid = ctx.arg_u32(1)?;
    let Some(volume) = guid(ctx, ptr)? else {
        return fail(ctx, 87, 0);
    };
    if ctx
        .kernel
        .cedb
        .generic
        .cursors
        .values()
        .any(|c| c.volume == volume && c.database == oid)
    {
        return fail(ctx, 32, 0);
    }
    match ctx
        .kernel
        .cedb
        .generic
        .update(&mut ctx.kernel.vfs, volume, |v| {
            v.databases.remove(&oid).map(|_| ()).ok_or(2u32)
        }) {
        Ok(()) => ret(1),
        Err(error) => fail(ctx, error, 0),
    }
}
pub(super) fn set_info(ctx: &mut CallCtx<'_>) -> Outcome {
    let ptr = ctx.arg_u32(0)?;
    let oid = ctx.arg_u32(1)?;
    let info_ptr = ctx.arg_u32(2)?;
    let Some(volume) = guid(ctx, ptr)? else {
        return fail(ctx, 87, 0);
    };
    let Some(data) = info(ctx, info_ptr)? else {
        return fail(ctx, 87, 0);
    };
    let flags = ctx.cpu.read_u32_le(info_ptr + 4)?;
    match ctx
        .kernel
        .cedb
        .generic
        .update(&mut ctx.kernel.vfs, volume, |v| {
            if flags & 1 != 0
                && (data.name.is_empty()
                    || v.databases.iter().any(|(other, db)| {
                        *other != oid && db.name.eq_ignore_ascii_case(&data.name)
                    }))
            {
                return Err(183);
            }
            let db = v.databases.get_mut(&oid).ok_or(2u32)?;
            if flags & 1 != 0 {
                db.name = data.name;
            }
            if flags & 2 != 0 {
                db.kind = data.kind;
            }
            if flags & 4 != 0 {
                db.sorts = data.sorts;
            }
            if flags & 0x10 != 0 {
                db.flags = data.flags;
            }
            db.modified = if flags & 8 != 0 {
                data.modified
            } else {
                model::modified_now()
            };
            Ok(())
        }) {
        Ok(()) => ret(1),
        Err(error) => fail(ctx, error, 0),
    }
}
pub(super) fn get_info(ctx: &mut CallCtx<'_>) -> Outcome {
    let handle = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    let Some(cursor) = ctx.kernel.cedb.generic.cursors.get(&handle).cloned() else {
        return fail(ctx, 6, 0);
    };
    if !access(ctx, out, 244, Prot::READ | Prot::WRITE)? || word(&ctx.cpu.read_mem(out, 2)?, 0) != 1
    {
        return fail(ctx, 87, 0);
    }
    let volume = match snapshot(ctx, cursor.volume) {
        Ok(v) => v,
        Err(error) => return fail(ctx, error, 0),
    };
    let Some(db) = volume.databases.get(&cursor.database) else {
        return fail(ctx, 2, 0);
    };
    let mut bytes = vec![0; 24];
    bytes[..2].copy_from_slice(&1u16.to_le_bytes());
    bytes[4..20].copy_from_slice(&cursor.volume);
    bytes[20..24].copy_from_slice(&cursor.database.to_le_bytes());
    bytes.extend(encode_info(db));
    ctx.cpu.write_mem(out, &bytes)?;
    ret(1)
}
fn property(ctx: &mut CallCtx<'_>, ptr: u32) -> Result<Option<(u32, Option<Value>)>, KernelError> {
    if !access(ctx, ptr, 16, Prot::READ)? {
        return Ok(None);
    }
    let bytes = ctx.cpu.read_mem(ptr, 16)?;
    let id = dword(&bytes, 0);
    if word(&bytes, 6) & !0x200 != 0 {
        return Ok(None);
    }
    if word(&bytes, 6) & 0x200 != 0 {
        return Ok(Some((id, None)));
    }
    let low = dword(&bytes, 8);
    let high = dword(&bytes, 12);
    let value = match id & 0xffff {
        2 => Value::I16(low as i16),
        18 => Value::U16(low as u16),
        3 => Value::I32(low as i32),
        19 => Value::U32(low),
        64 => Value::FileTime(u64::from(low) | (u64::from(high) << 32)),
        11 => Value::Bool(low),
        5 => Value::Double(u64::from(low) | (u64::from(high) << 32)),
        31 => {
            let Some(text) = crate::guest_memory::wide(ctx, low, 32735)? else {
                return Ok(None);
            };
            if text.len() >= 32735 || !access(ctx, low, (text.len() as u32 + 1) * 2, Prot::READ)? {
                return Ok(None);
            }
            Value::Text(text)
        }
        65 => {
            if low > 65471 || (low != 0 && !access(ctx, high, low, Prot::READ)?) {
                return Ok(None);
            }
            Value::Blob(if low == 0 {
                Vec::new()
            } else {
                ctx.cpu.read_mem(high, low)?
            })
        }
        _ => return Ok(None),
    };
    Ok(Some((id, Some(value))))
}
pub(super) fn write(ctx: &mut CallCtx<'_>) -> Outcome {
    let handle = ctx.arg_u32(0)?;
    let oid = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    let ptr = ctx.arg_u32(3)?;
    let Some(cursor) = ctx.kernel.cedb.generic.cursors.get(&handle).cloned() else {
        return fail(ctx, 6, 0);
    };
    if count == 0 || count > 1024 || !access(ctx, ptr, count * 16, Prot::READ)? {
        return fail(ctx, 87, 0);
    }
    let mut props = Vec::new();
    for i in 0..count {
        let Some(p) = property(ctx, ptr + i * 16)? else {
            return fail(ctx, 87, 0);
        };
        props.push(p);
    }
    match ctx
        .kernel
        .cedb
        .generic
        .update(&mut ctx.kernel.vfs, cursor.volume, |v| {
            let id = if oid == 0 {
                v.alloc_oid().ok_or(8u32)?
            } else {
                oid
            };
            let db = v.databases.get_mut(&cursor.database).ok_or(2u32)?;
            let mut record = if oid == 0 {
                if db.records.len() >= 65535 {
                    return Err(8);
                }
                Properties::new()
            } else {
                db.records.get(&id).cloned().ok_or(2u32)?
            };
            for (id, value) in props {
                if let Some(value) = value {
                    record.insert(id, value);
                } else {
                    record.remove(&id);
                }
            }
            let record_size = record.values().fold(record.len() * 16, |size, value| {
                size + match value {
                    Value::Text(text) => (text.len() + 1) * 2 + 3,
                    Value::Blob(bytes) => bytes.len() + 3,
                    _ => 0,
                }
            });
            if record_size > 128 * 1024 {
                return Err(87);
            }
            for ordering in &db.sorts {
                if ordering
                    .properties
                    .iter()
                    .any(|(id, flags)| flags & 0x400 != 0 && !record.contains_key(id))
                {
                    return Err(5);
                }
                if ordering.key_flags & 0x200 != 0
                    && db.records.iter().any(|(other, r)| {
                        *other != id && ordering.compare(r, &record) == Ordering::Equal
                    })
                {
                    return Err(183);
                }
            }
            db.records.insert(id, record);
            db.modified = model::modified_now();
            Ok(id)
        }) {
        Ok(record) => {
            let change = if oid == 0 {
                Change::Created
            } else {
                Change::Modified
            };
            ctx.kernel.object_handles.publish_cedb(
                Some(handle),
                cursor.volume,
                cursor.database,
                record,
                change,
            );
            ret(record)
        }
        Err(error) => fail(ctx, error, 0),
    }
}
pub(super) fn delete(ctx: &mut CallCtx<'_>) -> Outcome {
    let handle = ctx.arg_u32(0)?;
    let oid = ctx.arg_u32(1)?;
    let Some(cursor) = ctx.kernel.cedb.generic.cursors.get(&handle).cloned() else {
        return fail(ctx, 6, 0);
    };
    match ctx
        .kernel
        .cedb
        .generic
        .update(&mut ctx.kernel.vfs, cursor.volume, |v| {
            let db = v.databases.get_mut(&cursor.database).ok_or(2u32)?;
            db.records.remove(&oid).ok_or(2u32)?;
            db.modified = model::modified_now();
            Ok(())
        }) {
        Ok(()) => {
            ctx.kernel.object_handles.publish_cedb(
                Some(handle),
                cursor.volume,
                cursor.database,
                oid,
                Change::Deleted,
            );
            for c in ctx.kernel.cedb.generic.cursors.values_mut() {
                if c.volume == cursor.volume
                    && c.database == cursor.database
                    && c.record == Some(oid)
                {
                    c.record = Some(0);
                }
            }
            ret(1)
        }
        Err(error) => fail(ctx, error, 0),
    }
}
pub(super) fn seek(
    ctx: &mut CallCtx<'_>,
    handle: u32,
    kind: u32,
    value: u32,
    count: u32,
    out: u32,
) -> Outcome {
    let Some(cursor) = ctx.kernel.cedb.generic.cursors.get(&handle).cloned() else {
        return fail(ctx, 6, 0);
    };
    if out != 0 && !access(ctx, out, 4, Prot::WRITE)? {
        return fail(ctx, 87, 0);
    }
    let v = match snapshot(ctx, cursor.volume) {
        Ok(v) => v,
        Err(error) => return fail(ctx, error, 0),
    };
    let Some(db) = v.databases.get(&cursor.database) else {
        return fail(ctx, 2, 0);
    };
    let ids = db.ordered(&cursor.sort);
    let current = cursor
        .record
        .and_then(|id| ids.iter().position(|oid| *oid == id));
    let index = match kind {
        1 => ids.iter().position(|id| *id == value),
        2 => Some(value as usize),
        4 => ids
            .len()
            .checked_sub(1)
            .and_then(|i| i.checked_sub(value as usize)),
        8 => current.and_then(|i| i.checked_add_signed(value as i32 as isize)),
        0x10 | 0x20 | 0x40 | 0x80 => {
            if count == 0 || count > 3 || !access(ctx, value, count * 16, Prot::READ)? {
                return fail(ctx, 87, 0);
            }
            let mut wanted = Properties::new();
            for i in 0..count {
                let Some((id, Some(p))) = property(ctx, value + i * 16)? else {
                    return fail(ctx, 87, 0);
                };
                wanted.insert(id, p);
            }
            let mut order = cursor.sort.clone();
            order.properties.truncate(count as usize);
            if order.properties.len() != count as usize
                || !order
                    .properties
                    .iter()
                    .all(|(id, _)| wanted.contains_key(id))
            {
                return fail(ctx, 87, 0);
            }
            let first = if kind == 0x80 {
                current.map_or(ids.len(), |i| i + 1)
            } else {
                0
            };
            let mut found = None;
            for (i, id) in ids.iter().enumerate().skip(first) {
                let ordering = order.compare(&db.records[id], &wanted);
                if (kind == 0x10 && ordering == Ordering::Less)
                    || (matches!(kind, 0x20 | 0x80) && ordering == Ordering::Equal)
                    || (kind == 0x40 && ordering == Ordering::Greater)
                {
                    found = Some(i);
                    if kind != 0x10 {
                        break;
                    }
                }
            }
            found
        }
        _ => return fail(ctx, 87, 0),
    };
    let Some((index, id)) = index.and_then(|i| ids.get(i).map(|id| (i, *id))) else {
        ctx.kernel
            .cedb
            .generic
            .cursors
            .get_mut(&handle)
            .unwrap()
            .record = Some(0);
        return fail(ctx, 259, 0);
    };
    if out != 0 {
        ctx.cpu.write_mem(out, &(index as u32).to_le_bytes())?;
    }
    ctx.kernel
        .cedb
        .generic
        .cursors
        .get_mut(&handle)
        .unwrap()
        .record = Some(id);
    ret(id)
}
fn read_ex(ctx: &mut CallCtx<'_>) -> Outcome {
    let heap = ctx.arg_u32(6)?;
    super::read_with_heap(ctx, heap)
}
pub(super) fn read(ctx: &mut CallCtx<'_>, heap: u32) -> Outcome {
    let handle = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    let count_ptr = ctx.arg_u32(2)?;
    let ids_ptr = ctx.arg_u32(3)?;
    let buffer_ptr = ctx.arg_u32(4)?;
    let size_ptr = ctx.arg_u32(5)?;
    let Some(cursor) = ctx.kernel.cedb.generic.cursors.get(&handle).cloned() else {
        return fail(ctx, 6, 0);
    };
    if flags & !1 != 0
        || !access(ctx, count_ptr, 2, Prot::READ | Prot::WRITE)?
        || !access(ctx, buffer_ptr, 4, Prot::READ | Prot::WRITE)?
        || !access(ctx, size_ptr, 4, Prot::READ | Prot::WRITE)?
    {
        return fail(ctx, 87, 0);
    }
    // With no property array the count is output-only, including on the
    // next read when it still contains the previous record's count.
    let count = if ids_ptr == 0 {
        0
    } else {
        u32::from(word(&ctx.cpu.read_mem(count_ptr, 2)?, 0))
    };
    if count > 1024 || count != 0 && !access(ctx, ids_ptr, count * 4, Prot::READ)? {
        return fail(ctx, 87, 0);
    }
    let v = match snapshot(ctx, cursor.volume) {
        Ok(v) => v,
        Err(error) => return fail(ctx, error, 0),
    };
    let Some(db) = v.databases.get(&cursor.database) else {
        return fail(ctx, 2, 0);
    };
    let ordered = db.ordered(&cursor.sort);
    let Some(oid) = cursor
        .record
        .or_else(|| ordered.first().copied())
        .filter(|id| *id != 0)
    else {
        return fail(ctx, 259, 0);
    };
    let Some(record) = db.records.get(&oid) else {
        return fail(ctx, 259, 0);
    };
    let ids: Vec<u32> = if count == 0 {
        record.keys().copied().collect()
    } else {
        let mut ids = Vec::new();
        for i in 0..count {
            ids.push(ctx.cpu.read_u32_le(ids_ptr + i * 4)?);
        }
        ids
    };
    let mut data = vec![0; ids.len() * 16];
    let mut fixups = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let p = i * 16;
        data[p..p + 4].copy_from_slice(&id.to_le_bytes());
        let Some(value) = record.get(id) else {
            data[p + 6..p + 8].copy_from_slice(&0x100u16.to_le_bytes());
            continue;
        };
        let (low, high) = match value {
            Value::I16(v) => (*v as u16 as u32, 0),
            Value::U16(v) => (u32::from(*v), 0),
            Value::I32(v) => (*v as u32, 0),
            Value::U32(v) | Value::Bool(v) => (*v, 0),
            Value::FileTime(v) | Value::Double(v) => (*v as u32, (*v >> 32) as u32),
            Value::Text(text) => {
                while !data.len().is_multiple_of(4) {
                    data.push(0);
                }
                let offset = data.len() as u32;
                let bytes: Vec<_> = text
                    .iter()
                    .copied()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes)
                    .collect();
                data[p + 4..p + 6].copy_from_slice(&(bytes.len().min(65535) as u16).to_le_bytes());
                data.extend(bytes);
                fixups.push((p + 8, offset));
                (0, 0)
            }
            Value::Blob(bytes) => {
                while !data.len().is_multiple_of(4) {
                    data.push(0);
                }
                let offset = data.len() as u32;
                data[p + 4..p + 6].copy_from_slice(&(bytes.len().min(65535) as u16).to_le_bytes());
                data.extend(bytes);
                fixups.push((p + 12, offset));
                (bytes.len() as u32, 0)
            }
        };
        let fixed_size: u16 = match value {
            Value::I16(_) | Value::U16(_) => 2,
            Value::I32(_) | Value::U32(_) | Value::Bool(_) => 4,
            Value::FileTime(_) | Value::Double(_) => 8,
            Value::Text(_) | Value::Blob(_) => 0,
        };
        if fixed_size != 0 {
            data[p + 4..p + 6].copy_from_slice(&fixed_size.to_le_bytes());
        }
        data[p + 8..p + 12].copy_from_slice(&low.to_le_bytes());
        data[p + 12..p + 16].copy_from_slice(&high.to_le_bytes());
    }
    let output = RecordOutput {
        heap,
        flags,
        count_ptr,
        buffer_ptr,
        size_ptr,
    };
    if let Some(error) = output.publish(ctx, ids.len() as u16, data, fixups)? {
        return fail(ctx, error, 0);
    }
    if cursor.autoincrement {
        ctx.kernel
            .cedb
            .generic
            .cursors
            .get_mut(&handle)
            .unwrap()
            .record = Some(
            ordered
                .iter()
                .position(|id| *id == oid)
                .and_then(|i| ordered.get(i + 1).copied())
                .unwrap_or(0),
        );
    }
    ret(oid)
}
