//! Exercise the public readers with intact CFDATA checksums. A checksum
//! failure would hide defects in the DEFLATE decoder under test.
use super::{block_checksum, dword};
use crate::{extract_all, extract_for_install};
use std::fs;
use std::io::{Cursor, Write};

const FRAME: usize = 32768;

// Have the CAB writer lay out a single member, then replace its data blocks
// so we can control the end marker independently of the declared file size.
fn cabinet(blocks: &[(&[u8], usize)]) -> Vec<u8> {
    let size: usize = blocks.iter().map(|(_, size)| size).sum();
    let mut builder = cab::CabinetBuilder::new();
    builder
        .add_folder(cab::CompressionType::MsZip)
        .add_file("asset.dat");
    let mut writer = builder.build(Cursor::new(Vec::new())).unwrap();
    writer
        .next_file()
        .unwrap()
        .unwrap()
        .write_all(&vec![0; size])
        .unwrap();
    let mut bytes = writer.finish().unwrap().into_inner();
    bytes.truncate(dword(&bytes, 36).unwrap() as usize);
    bytes[40..42].copy_from_slice(&(blocks.len() as u16).to_le_bytes());
    for &(data, decoded) in blocks {
        let start = bytes.len();
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&(data.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&(decoded as u16).to_le_bytes());
        bytes.extend_from_slice(data);
        let checksum = block_checksum(&bytes[start + 4..]);
        assert_ne!(checksum, 0);
        bytes[start..start + 4].copy_from_slice(&checksum.to_le_bytes());
    }
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    bytes
}

fn full_frame() -> Vec<u8> {
    let mut frame = b"CK\x01\x00\x80\xff\x7f".to_vec();
    frame.resize(7 + FRAME - 16, 0x41);
    frame.extend_from_slice(b"0123456789abcdef");
    frame
}

fn reject(blocks: &[(&[u8], usize)]) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("broken.cab");
    let bytes = cabinet(blocks);
    fs::write(&path, &bytes).unwrap();
    let dest = root.path().join("existing");
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("asset.dat"), b"original").unwrap();
    for error in [
        extract_all(&path, &dest).unwrap_err(),
        extract_for_install(&path, &dest).unwrap_err(),
    ] {
        assert!(error.to_string().contains("MSZIP"), "{error}");
    }
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(fs::read(dest.join("asset.dat")).unwrap(), b"original");
    assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
}

#[test]
fn clipped_frames_are_never_padded() {
    reject(&[(&full_frame()[..FRAME], FRAME)]);
    // An input of exactly 32 KiB can contain just one decoded byte.
    let mut clipped = b"CK".to_vec();
    for _ in 0..6552 {
        clipped.extend_from_slice(&[0, 0, 0, 255, 255]);
    }
    clipped.extend_from_slice(&[1, 0, 128, 255, 127, 65]);
    assert_eq!(clipped.len(), FRAME);
    reject(&[(&clipped, FRAME)]);
}

#[test]
fn length_alone_does_not_prove_a_complete_frame() {
    let mut unfinished = full_frame();
    unfinished[2] = 0; // Stored block with BFINAL clear and no successor.
    reject(&[(&unfinished, FRAME)]);
    reject(&[(&full_frame(), FRAME - 1)]);
    reject(&[(b"CK\x01\x01\x00\xfe\xff!extra", 1)]);
    reject(&[(b"CK\x01\x01\x00\xfe\xff!\0\0\0\0", 1)]);
    reject(&[(&full_frame(), FRAME), (&unfinished, FRAME)]);
}

#[test]
fn next_frame_references_the_previous_dictionary() {
    // Raw DEFLATE length 12, distance 12. There are no literal bytes.
    let reference = b"CK\x43\x66\x03\x00";
    reject(&[(reference, 12)]);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("valid.cab");
    let frame = full_frame();
    fs::write(&path, cabinet(&[(&frame, FRAME), (reference, 12)])).unwrap();
    let (files, _) = extract_for_install(&path, root.path().join("out")).unwrap();
    let actual = fs::read(&files[0].extracted_path).unwrap();
    assert_eq!(&actual[..FRAME], &frame[7..]);
    assert_eq!(&actual[FRAME..], b"456789abcdef");
}
