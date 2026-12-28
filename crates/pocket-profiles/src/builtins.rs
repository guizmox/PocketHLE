//! Built-in IDs and their embedded TOML files. Each bundled CPU has a
//! matching device with the same ID. GPU pairings add device-only IDs.
use crate::Id;

pub const UNICORN: Id = Id::new("unicorn");

macro_rules! profiles {
    (
        cpu { $($cpu:ident = $c:literal),* $(,)? }
        gpu { $($gpu:ident = $g:literal),* $(,)? }
        devices { $($device:ident = $d:literal),* $(,)? }
    ) => {
        $(pub const $cpu: Id = Id::new($c);)*
        $(pub const $gpu: Id = Id::new($g);)*
        $(pub const $device: Id = Id::new($d);)*

        pub(crate) const CPUS: &[(Id, &str)] = &[
            $(($cpu, include_str!(concat!("../../../profiles/cpu/", $c, ".toml"))),)*
        ];
        pub(crate) const GPUS: &[(Id, &str)] = &[
            $(($gpu, include_str!(concat!("../../../profiles/gpu/", $g, ".toml"))),)*
        ];
        pub(crate) const DEVICES: &[(Id, &str)] = &[
            $(($cpu, include_str!(concat!("../../../profiles/devices/", $c, ".toml"))),)*
            $(($device, include_str!(concat!("../../../profiles/devices/", $d, ".toml"))),)*
        ];
    };
}

profiles! {
    cpu {
        SA1110 = "sa1110",
        S3C2440 = "s3c2440",
        GIZMONDO = "gizmondo",
        PXA255 = "pxa255",
        PXA270_520 = "pxa270_520",
        PXA270_624 = "pxa270_624",
    }
    gpu {
        INTEL2700G = "intel2700g",
        GOFORCE5500 = "goforce5500",
        GOFORCE4500 = "goforce4500",
    }
    devices {
        XDA_FLAME = "pxa270_520_goforce5500",
        AXIM = "pxa270_624_intel2700g",
    }
}
