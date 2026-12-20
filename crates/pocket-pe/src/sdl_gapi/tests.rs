use super::*;

fn put(data: &mut [u8], at: usize, words: &[u32]) {
    for (dst, value) in data[at..].chunks_exact_mut(4).zip(words) {
        dst.copy_from_slice(&value.to_le_bytes());
    }
}

// Synthetic ARM library. Its driver order, registers and data layout are
// independent of any game binary.
fn library(base: u32, reg: u32) -> LoadedImage {
    let mut image = crate::tests::arm_image();
    image.image_base = base;
    image.size_of_image = 0x4000;
    for (name, rva) in [
        ("SDL_Linked_Version", 0x1000),
        ("SDL_VideoInit", 0x1020),
        ("SDL_RegisterApp", 0x1040),
    ] {
        image.exports.insert(name.into(), rva);
    }
    let code = base + 0x1000;
    let data = base + 0x2000;
    let mut text = vec![0; 0x200];
    let mut globals = vec![0; 0x100];
    let mut pdata = vec![0; 7 * 8];
    for (index, (start, len)) in [
        (0, 2),
        (0x20, 2),
        (0x40, 2),
        (0x60, 10),
        (0xa0, 4),
        (0xc0, 2),
        (0xe0, 1),
    ]
    .into_iter()
    .enumerate()
    {
        put(
            &mut pdata,
            index * 8,
            &[code + start, 0x4000_0000 | len << 8],
        );
    }
    let ret = 0xe12f_ff1e;
    put(&mut text, 0, &[0xe59f0000, ret, data]);
    put(&mut text, 0x20, &[0xe59f6000, ret, data + 0x10]);
    put(&mut text, 0x40, &[0xe59f5000, ret, code + 0x60]);
    put(
        &mut text,
        0x60,
        &[
            0xe3a00000,
            0xe3a01006,
            0xeb00001c,
            0xe59f0014 | reg << 12,
            0xe5840004,
            0xe1a02004,
            0xe1a00005,
            0xe1a01006,
            0xe1a0e00f,
            0xe590f000 | reg << 16,
            data + 0x80,
        ],
    );
    put(
        &mut text,
        0xa0,
        &[
            0xe59f2008,
            0xe59f1008,
            0xe5821000,
            ret,
            data + 0x80,
            code + 0xe0,
        ],
    );
    put(&mut text, 0xc0, &[0xe3a00000, ret]);
    put(&mut text, 0xe0, &[ret]);
    globals[..3].copy_from_slice(&[1, 2, 13]);
    put(&mut globals, 0x10, &[data + 0x30, data + 0x40, 0]);
    put(
        &mut globals,
        0x30,
        &[data + 0x60, 0, code + 0xe0, code + 0xa0],
    );
    put(
        &mut globals,
        0x40,
        &[data + 0x70, 0, code + 0xe0, code + 0xc0],
    );
    globals[0x60..0x67].copy_from_slice(b"windib\0");
    globals[0x70..0x75].copy_from_slice(b"gapi\0");
    for (name, virtual_address, characteristics, data) in [
        (".text", 0x1000, 0x60000020, text),
        (".data", 0x2000, 0xc0000040, globals),
        (".pdata", 0x3000, 0x40000040, pdata),
    ] {
        image.sections.push(LoadedSection {
            name: name.into(),
            virtual_address,
            virtual_size: data.len() as u32,
            characteristics,
            data,
        });
    }
    image
}

fn assert_sections(actual: &LoadedImage, expected: &LoadedImage) {
    for (a, b) in actual.sections.iter().zip(&expected.sections) {
        assert_eq!(a.data, b.data, "{}", a.name);
    }
}

#[test]
fn binds_only_the_missing_slot_once_across_bases_and_registers() {
    for (base, reg) in [(0x10000, 4), (0x30000000, 10)] {
        let mut image = library(base, reg);
        let mut expected = image.clone();
        put(&mut expected.sections[1].data, 0x80, &[0x40000400]);
        image.bind_sdl_gapi_activation(0x40000400);
        image.bind_sdl_gapi_activation(0x50000000);
        assert_sections(&image, &expected);
    }
}

#[test]
fn rejects_partial_ambiguous_and_already_bound_libraries() {
    let changes: &[fn(&mut LoadedImage)] = &[
        |i| i.exports.clear(),
        |i| i.machine = crate::machine::ARMNT,
        |i| i.sections[1].data[2] = 15,
        |i| i.sections[1].data[0x80] = 1,
        |i| i.sections[1].characteristics = 0x40000040,
        |i| i.sections[1].virtual_size = 0x83,
        |i| put(&mut i.sections[1].data, 0x18, &[0x12040]),
        |i| put(&mut i.sections[0].data, 0x28, &[0xffff_fffc]),
        |i| put(&mut i.sections[0].data, 0x74, &[0xe3a04000]),
        |i| put(&mut i.sections[0].data, 0x84, &[0xe590f000]),
        |i| put(&mut i.sections[0].data, 0xa8, &[0xe5821004]),
        |i| put(&mut i.sections[0].data, 0xb4, &[0x12080]),
        |i| {
            put(
                &mut i.sections[0].data,
                0xc0,
                &[0xe59f0000, 0xe12fff1e, 0x12080],
            )
        },
    ];
    for change in changes {
        let mut image = library(0x10000, 4);
        change(&mut image);
        let original = image.clone();
        image.bind_sdl_gapi_activation(0x40000400);
        assert_sections(&image, &original);
    }
}
