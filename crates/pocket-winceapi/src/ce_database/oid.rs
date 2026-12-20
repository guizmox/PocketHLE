//! Legacy object information reads the existing CEDB stores without creating OIDs.
//! Layout reference for `CEOIDINFO` and `CEDBASEINFO`.
//! <https://learn.microsoft.com/previous-versions/ms913923(v=msdn.10)>
//! Host-backed files have no object-store OIDs. Database and record IDs remain real.
use super::*;
use crate::guest_memory::access;
use pocket_kernel::cedb::generic::{Database, Guid, Sort, Value};

pub(super) fn info(ctx: &mut CallCtx<'_>) -> Outcome {
    let (oid, output) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    info_in_volume(ctx, [0; 16], oid, output, false)
}

pub(super) fn info_ex(ctx: &mut CallCtx<'_>) -> Outcome {
    let (ptr, oid, output) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    let Some(volume) = generic::guid(ctx, ptr)? else {
        return fail(ctx, 87, 0);
    };
    info_in_volume(ctx, volume, oid, output, false)
}

pub(super) fn info_ex2(ctx: &mut CallCtx<'_>) -> Outcome {
    let (ptr, oid, out) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    let Some(volume) = generic::guid(ctx, ptr)? else {
        return fail(ctx, 87, 0);
    };
    if !access(ctx, out, 2, Prot::READ)? || word(&ctx.cpu.read_mem(out, 2)?, 0) != 1 {
        return fail(ctx, 87, 0);
    }
    info_in_volume(ctx, volume, oid, out, true)
}

fn info_in_volume(
    ctx: &mut CallCtx<'_>,
    volume: Guid,
    oid: u32,
    output: u32,
    extended: bool,
) -> Outcome {
    if oid == 0 {
        return fail(ctx, 87, 0);
    }
    let system = volume == [0; 16];
    let contacts = if system {
        match ctx.kernel.cedb.snapshot() {
            Ok(value) => Some(value),
            Err(_) => return fail(ctx, 13, 0),
        }
    } else {
        None
    };
    let typed = match ctx
        .kernel
        .cedb
        .generic
        .snapshot(&mut ctx.kernel.vfs, volume)
    {
        Ok(volume) => Some(volume),
        // No VFS mount means there cannot yet be a typed system volume.
        Err(2 | 3) if system && ctx.kernel.cedb.generic.cursors.is_empty() => None,
        Err(error) => return fail(ctx, error, 0),
    };
    let typed_db = typed.as_ref().and_then(|v| v.databases.get(&oid));
    let typed_record = typed.as_ref().and_then(|v| {
        v.databases
            .iter()
            .find(|(_, db)| db.records.contains_key(&oid))
            .map(|(parent, _)| *parent)
    });
    let contact = contacts
        .as_ref()
        .is_some_and(|store| oid == DATABASE_OID || store.records.contains_key(&oid));
    // The historical contacts and typed stores have independent allocators.
    // Do not claim a unique object identity when their namespaces overlap.
    if contact && (typed_db.is_some() || typed_record.is_some()) {
        return fail(ctx, 13, 0);
    }
    let mut bytes = [0u8; 544]; // WORD type/pad + CEFILEINFO-sized union, pack(4).
    if let Some(contacts) = contacts.filter(|_| oid == DATABASE_OID) {
        let db = Database {
            name: "Contacts Database".into(),
            kind: 0,
            flags: 0,
            modified: contacts.last_modified,
            sorts: if contacts.sort == 0 {
                Vec::new()
            } else {
                vec![Sort {
                    key_flags: 0,
                    properties: vec![(contacts.sort, 0)],
                }]
            },
            records: contacts
                .records
                .into_iter()
                .map(|(oid, props)| {
                    (
                        oid,
                        props
                            .into_iter()
                            .map(|(id, text)| (id, Value::Text(text)))
                            .collect(),
                    )
                })
                .collect(),
        };
        if let Err(error) = database(&mut bytes, &db, extended) {
            return fail(ctx, error, 0);
        }
    } else if let Some(db) = typed_db {
        if let Err(error) = database(&mut bytes, db, extended) {
            return fail(ctx, error, 0);
        }
    } else if let Some(parent) = typed_record.or_else(|| contact.then_some(DATABASE_OID)) {
        bytes[..2].copy_from_slice(&4u16.to_le_bytes());
        bytes[4..8].copy_from_slice(&parent.to_le_bytes());
    } else {
        return fail(ctx, 6, 0);
    }
    if extended {
        bytes.copy_within(0..2, 2);
        bytes[..2].copy_from_slice(&1u16.to_le_bytes());
    }
    if !access(ctx, output, bytes.len() as u32, Prot::WRITE)? {
        return fail(ctx, 87, 0);
    }
    ctx.cpu.write_mem(output, &bytes)?;
    ret(1)
}
fn database(bytes: &mut [u8; 544], db: &Database, extended: bool) -> Result<(), u32> {
    if extended {
        let info = generic::encode_info(db);
        bytes[..2].copy_from_slice(&3u16.to_le_bytes());
        bytes[4..4 + info.len()].copy_from_slice(&info);
        return Ok(());
    }
    let records = u16::try_from(db.records.len()).map_err(|_| 534u32)?;
    if db.sorts.len() > 4
        || db
            .sorts
            .iter()
            .any(|sort| sort.properties.len() > 1 || sort.key_flags != 0)
    {
        return Err(50);
    }
    let size = serde_json::to_vec(&db.records).map_err(|_| 13u32)?.len() as u32;
    bytes[..2].copy_from_slice(&3u16.to_le_bytes());
    let data = &mut bytes[4..124];
    data[..4].copy_from_slice(&(db.flags | 0x1f).to_le_bytes());
    for (index, unit) in db.name.encode_utf16().take(31).enumerate() {
        data[4 + 2 * index..6 + 2 * index].copy_from_slice(&unit.to_le_bytes());
    }
    data[68..72].copy_from_slice(&db.kind.to_le_bytes());
    data[72..74].copy_from_slice(&records.to_le_bytes());
    data[74..76].copy_from_slice(&(db.sorts.len() as u16).to_le_bytes());
    data[76..80].copy_from_slice(&size.to_le_bytes());
    data[80..88].copy_from_slice(&db.modified.to_le_bytes());
    for (index, sort) in db.sorts.iter().enumerate() {
        if let Some((id, flags)) = sort.properties.first() {
            let start = 88 + index * 8;
            data[start..start + 4].copy_from_slice(&id.to_le_bytes());
            data[start + 4..start + 8].copy_from_slice(&flags.to_le_bytes());
        }
    }
    Ok(())
}
