use super::*;
use crate::{test_support::fresh_kernel, KernelSnapshot};
use pocket_snapshot::fields::{FieldSet, Plan};

const READ: QueueOptions = QueueOptions {
    flags: 0,
    max_messages: 2,
    max_message_size: 4,
    read_access: true,
};

#[test]
fn restore_checks_entry_and_payload_limits() {
    let mut saved = SavedEnd::from(&MsgQueue::new(None, READ));
    saved.messages = VecDeque::from([vec![0; 5]]);
    assert!(MsgQueue::try_from(saved).is_err());
    let mut saved = SavedEnd::from(&MsgQueue::new(None, READ));
    saved.messages = VecDeque::from([vec![], vec![], vec![]]);
    assert!(MsgQueue::try_from(saved).is_err());
}

#[test]
fn restored_queue_handles_cannot_wrap_or_publish_a_failed_open() {
    let mut source = fresh_kernel();
    source.next_msg_queue_handle = u32::MAX - 1;
    assert_eq!(
        source.open_message_queue(1, 0, true),
        Err(QueueHandleError::InvalidSource)
    );
    let (reader, _) = source.create_message_queue(None, READ).unwrap();
    assert_eq!(reader, u32::MAX - 1);
    let mut restored = fresh_kernel();
    source
        .capture_snapshot()
        .unwrap()
        .restore(&mut restored)
        .unwrap();
    assert_eq!(
        restored.open_message_queue(1, reader, false),
        Err(QueueHandleError::Exhausted)
    );
    assert_eq!(
        restored.create_message_queue(None, READ),
        Err(QueueHandleError::Exhausted)
    );
    assert_eq!(restored.next_msg_queue_handle, u32::MAX);
    assert_eq!(restored.msg_queues.len(), 1);
    assert_eq!(restored.msg_queues[&reader].info().writers, 0);
}

#[test]
fn legacy_kernel_archive_keeps_equal_names_independent() {
    let mut source = fresh_kernel();
    let (a, _) = source.create_message_queue(None, READ).unwrap();
    let (b, _) = source.create_message_queue(None, READ).unwrap();
    for handle in [a, b] {
        source
            .msg_queues
            .insert(handle, MsgQueue::new(Some("same".into()), READ));
        source.msg_queues[&handle].push(vec![1], false).unwrap();
    }
    let snapshot = source.capture_snapshot().unwrap();
    let mut archive = Vec::new();
    Plan::new(&snapshot).unwrap().write(&mut archive).unwrap();
    // Strip the optional record from a real kernel archive, retaining all
    // other fields, including the original 0x0905 payload and version.
    let layout = snapshot.layout().unwrap();
    let index = layout.iter().position(|h| h.id == 0x090d).unwrap();
    let start = 2 + layout[..index]
        .iter()
        .map(|h| 12 + h.len as usize)
        .sum::<usize>();
    archive.drain(start..start + 12 + layout[index].len as usize);
    archive[..2].copy_from_slice(&((layout.len() - 1) as u16).to_le_bytes());
    let saved = KernelSnapshot::read_archive(&mut archive.as_slice()).unwrap();
    let mut restored = fresh_kernel();
    saved.restore(&mut restored).unwrap();
    assert_eq!(restored.msg_queues[&a].pop(), Some((vec![1], false)));
    assert_eq!(restored.msg_queues[&b].len(), 1);
    let writer = restored.open_message_queue(1, a, false).unwrap();
    restored.msg_queues[&writer].push(vec![2], true).unwrap();
    let mut bytes = Vec::new();
    Plan::new(&restored.capture_snapshot().unwrap())
        .unwrap()
        .write(&mut bytes)
        .unwrap();
    let mut again = fresh_kernel();
    KernelSnapshot::read_archive(&mut bytes.as_slice())
        .unwrap()
        .restore(&mut again)
        .unwrap();
    assert_eq!(again.msg_queues[&a].info().writers, 1);
    assert_eq!(again.msg_queues[&a].pop(), Some((vec![2], true)));
    assert_eq!(again.msg_queues[&b].pop(), Some((vec![1], false)));
}

#[test]
fn malformed_links_and_handle_collisions_are_rejected() {
    let writer = MsgQueue::create(
        (1, 7),
        None,
        QueueOptions {
            read_access: false,
            ..READ
        },
    );
    writer.push(vec![1], true).unwrap();
    let ends = HashMap::from([(7, writer)]);
    let valid = QueueLinks::capture(&ends);
    let link = valid.links[&7];
    for invalid in [
        SavedLink {
            identity: (0, 7),
            ..link
        },
        SavedLink {
            identity: (1, 0),
            ..link
        },
        SavedLink { peak: 0, ..link },
        SavedLink { peak: 3, ..link },
        SavedLink { alerts: 2, ..link },
        SavedLink {
            writer_seen: false,
            ..link
        },
    ] {
        let mut bad = QueueLinks::capture(&ends);
        bad.links.insert(7, invalid);
        assert!(bad.prepare(1, &mut ends.clone(), 8).is_err());
    }
    let mut bad = QueueLinks::capture(&ends);
    bad.links.clear();
    assert!(bad.prepare(1, &mut ends.clone(), 8).is_err());
    bad.links.insert(9, link);
    assert!(bad.prepare(1, &mut ends.clone(), 8).is_err());
    assert!(valid.prepare(1, &mut ends.clone(), 7).is_err());
    assert!(valid.prepare(1, &mut ends.clone(), 8).is_ok());
}

#[test]
fn inconsistent_peer_rejects_the_whole_process_before_publication() {
    let mut directory = Directory::default();
    let (reader, _) = directory.create((1, 7), None, READ);
    reader.push(vec![1], false).unwrap();
    let other = MsgQueue::create((2, 8), None, READ);
    let peer = reader.clone();
    peer.pop();
    peer.push(vec![2], false).unwrap();
    let mut incoming = HashMap::from([(7, peer), (8, other)]);
    assert!(directory.relink(2, &mut incoming).is_err());
    assert_eq!(reader.info().readers, 1);
    for h in [7, 8] {
        assert!(directory.open((3, 9), (2, h), false).is_none());
    }
    assert_eq!(reader.pop(), Some((vec![1], false)));
}

#[test]
fn duplicate_handles_in_both_binary_records_fail_decoding() {
    // The legacy binary codec writes the map length followed by key/value pairs.
    fn duplicate<T: Serialize>(value: T) -> Vec<u8> {
        let mut bytes = Vec::new();
        pocket_snapshot::write_value(&mut bytes, &BTreeMap::from([(7u32, value)])).unwrap();
        bytes[..8].copy_from_slice(&2u64.to_le_bytes());
        bytes.extend_from_within(8..);
        bytes
    }
    let bytes = duplicate(MsgQueue::new(None, READ));
    let header = Header {
        id: 0x0905,
        version: 1,
        len: bytes.len() as u64,
    };
    assert!(read_queues(header, &mut bytes.as_slice())
        .unwrap_err()
        .to_string()
        .contains("duplicate message queue handle"));
    let bytes = duplicate(SavedLink::default());
    assert!(
        pocket_snapshot::read_value::<QueueLinks>(bytes.as_slice(), bytes.len() as u64)
            .err()
            .unwrap()
            .to_string()
            .contains("duplicate message queue handle")
    );
}
