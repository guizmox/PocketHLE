//! Resolve external D3DM members by assembly, declaring type and complete CLI signature.
use super::{
    signature::{Type, FIELD, INSTANCE, STATIC},
    Assembly,
};
use pocket_d3dm::Layout;
pub(super) const DX: &str = "Microsoft.WindowsMobile.DirectX";
pub(crate) const D3D: &str = "Microsoft.WindowsMobile.DirectX.Direct3D";

// Indexed in D3D comparison order, from Never to Always.
pub(crate) const ALPHA_COMPARISONS: [&str; 8] = [
    "SupportsNever",
    "SupportsLess",
    "SupportsEqual",
    "SupportsLessEqual",
    "SupportsGreater",
    "SupportsNotEqual",
    "SupportsGreaterEqual",
    "SupportsAlways",
];

pub(crate) fn is_namespace(ns: &str) -> bool {
    matches!(ns, DX | D3D)
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum MaterialProperty {
    DiffuseColor,
    AmbientColor,
    SpecularColor,
    Sharpness,
    Diffuse,
    Ambient,
    Specular,
}
#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum LightColor {
    Ambient,
    Diffuse,
    Specular,
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum LightMember {
    GetType,
    SetType,
    GetEnabled,
    SetEnabled,
    GetRange,
    SetRange,
    GetPosition,
    SetPosition,
    GetDirection,
    SetDirection,
    GetAttenuation(usize),
    SetAttenuation(usize),
    GetColor(LightColor),
    GetColorValue(LightColor),
    SetColor(LightColor),
    Update,
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum FontProperty {
    FaceName,
    Height,
    Width,
    Weight,
    CharSet,
    OutputPrecision,
    PitchAndFamily,
    Quality,
}
#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum FogProperty {
    Enabled,
    Range,
    Color,
    Vertex,
    Table,
    Start,
    End,
    Density,
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum StageProperty {
    ColorOperation,
    AlphaOperation,
    ColorArgument1,
    ColorArgument2,
    AlphaArgument1,
    AlphaArgument2,
    MinFilter,
    MagFilter,
    MipFilter,
    AddressU,
    AddressV,
    TextureCoordinateIndex,
}

fn stage_member(name: &str, ret: Type, args: &[Type]) -> Option<Member> {
    use StageProperty::*;
    let (access, name) = name.split_once('_')?;
    let (property, ty) = match name {
        "ColorOperation" => (ColorOperation, Type::Value(D3D, "TextureOperation")),
        "AlphaOperation" => (AlphaOperation, Type::Value(D3D, "TextureOperation")),
        "ColorArgument1" => (ColorArgument1, Type::Value(D3D, "TextureArgument")),
        "ColorArgument2" => (ColorArgument2, Type::Value(D3D, "TextureArgument")),
        "AlphaArgument1" => (AlphaArgument1, Type::Value(D3D, "TextureArgument")),
        "AlphaArgument2" => (AlphaArgument2, Type::Value(D3D, "TextureArgument")),
        "MinFilter" => (MinFilter, Type::Value(D3D, "TextureFilter")),
        "MagFilter" => (MagFilter, Type::Value(D3D, "TextureFilter")),
        "MipFilter" => (MipFilter, Type::Value(D3D, "TextureFilter")),
        "AddressU" => (AddressU, Type::Value(D3D, "TextureAddress")),
        "AddressV" => (AddressV, Type::Value(D3D, "TextureAddress")),
        "TextureCoordinateIndex" => (TextureCoordinateIndex, Type::Int),
        _ => return None,
    };
    match (access, ret, args) {
        ("get", result, []) if result == ty => Some(Member::GetStage(property)),
        ("set", Type::Void, [value]) if *value == ty => Some(Member::SetStage(property)),
        _ => None,
    }
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum Member {
    GetFog(FogProperty),
    SetFog(FogProperty),
    FontProperty(FontProperty),
    FontReset,
    Sprite,
    SpriteReset,
    SpriteBegin,
    SpriteEnd,
    Font,
    VectorAxis(usize),
    GetParameters,
    Width,
    Height,
    TransformSlot,
    Identity,
    Multiply,
    Invert,
    Translation,
    RotationX,
    RotationZ,
    Dither,
    Specular,
    GetSpecular,
    LocalViewer,
    GetLocalViewer,
    VertexCaps,
    PositionalLights,
    Light(LightMember),
    Parameters,
    DeviceHandle,
    SetWidth,
    SetHeight,
    BackCount,
    BackFormat,
    Interval,
    MultiSample,
    PresentFlag,
    RawBuffer,
    RawSize,
    VertexStreamLock,
    PaletteEntry,
    SetPalette,
    GetPalette,
    SetCurrentPalette,
    GetCurrentPalette,
    GetBackBuffer,
    CreateColor,
    CreateDepth,
    SetTarget,
    GetTarget,
    GetDepth,
    GetSurfaceLevel,
    GetBias,
    SetBias,
    GetMaxMip,
    SetMaxMip,
    SetStencil(usize),
    GetStencil(usize),
    TextureLOD,
    SetTextureLOD,
    LevelCount,
    PreLoad,
    RawTexture,
    TextureLock,
    TextureUnlock,
    NegateVector,
    TranslateVector,
    Measure,
    Windowed,
    SwapEffect,
    Device,
    Reset,
    ResetHandler,
    Caps,
    SurfaceCaps,
    VideoVertexBuffer,
    VideoIndexBuffer,
    Format(Layout),
    VertexFloat(Layout, usize),
    Adapters,
    AdapterEnumerator,
    ModeEnumerator,
    CurrentMode,
    SupportedModes,
    ModeWidth,
    ModeHeight,
    ModeFormat,
    ModeRefresh,
    DriverVersion,
    Revision,
    SubSystemId,
    QueryCaps,
    AdapterOrdinal,
    MaxTextureBlendStages,
    MaxSimultaneousTextures,
    AdapterItem,
    AdapterIndex,
    AdapterInformation,
    Description,
    DeviceId,
    VendorId,
    Identifier,
    DriverName,
    HardwareCaps,
    HardwareRasterization,
    HardwareLighting,
    FormatSize,
    RangeField(usize),
    ColorValue,
    MaterialField(MaterialProperty),
    Diffuse,
    SetMaterial,
    Mesh(MeshMember),
    Lights,
    LightItem,
    Ambient,

    AutoDepth,
    DepthFormat,
    DepthTest,
    TexturePerspective,
    FromStream,
    SetTexture,
    TextureState,
    TextureStage,
    GetStage(StageProperty),
    SetStage(StageProperty),
    GetTexture,
    BlendEnable,
    SourceBlend,
    DestinationBlend,
    AlphaTest,
    ReferenceAlpha,
    AlphaFunction,
    DepthWrite,
    ComparisonCaps,
    AlphaComparison(usize),
    Subtract,
    GetView,
    MatrixElement(usize),
    RotationAxis,
    VertexData,
    Disposed,
    Buffer,
    CreatedHandler,
    RenderState,
    Cull,
    Lighting,
    Lock,
    Color(Layout, usize),
    Unlock,
    Clear,
    Begin,
    Stream,
    Draw,
    DrawIndexed,
    IndexBuffer,
    IndexCreated,
    IndexData,
    Indices,
    FillMode,
    DrawText,
    End,
    Present,
    Transform,
    RotationY,
    World,
    Vector,
    LookAt,
    View,
    Perspective,
    Projection,
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum MeshMember {
    Sphere,
    Cylinder,
    Optimize,
    Adjacency,
    VertexArray,
    IndexArray,
    New,
    VertexCount,
    VertexFormat,
    VertexBuffer,
    IndexBuffer,
    LockVertices,
    LockIndices,
    UnlockIndices,
    LockAttributes,
    UnlockAttributes,
    SetTable,
    DrawSubset,
    Dispose,
}

fn vertex_layout(name: &str) -> Option<Layout> {
    match name {
        "CustomVertex.PositionTextured" => Some(Layout::PositionTextured),
        "CustomVertex.PositionColoredTextured" => Some(Layout::PositionColoredTextured),
        "CustomVertex.PositionColored" => Some(Layout::PositionColored),
        "CustomVertex.PositionNormalColored" => Some(Layout::PositionNormalColored),
        "CustomVertex.PositionNormal" => Some(Layout::PositionNormal),
        "CustomVertex.PositionNormalTextured" => Some(Layout::PositionNormalTextured),
        _ => None,
    }
}
impl<'a> Assembly<'a> {
    pub(crate) fn d3dm_default(&self, token: u32) -> Option<crate::vm::Value> {
        use crate::vm::Value;
        if token >> 24 != 1 {
            return None;
        }
        match self.external((token & 0xffffff) as usize)? {
            (DX, "Vector3") => Some(Value::Vector3([0; 3])),
            (D3D, name) if vertex_layout(name).is_some() => {
                Some(Value::Vertex(vertex_layout(name)?, [0; 8]))
            }
            (D3D, "FontDescription") => Some(Value::FontDescription(Default::default())),
            (D3D, "VertexFormats") => Some(Value::Int(0)),
            (D3D, "Material") => Some(Value::Material(None)),
            (D3D, "PaletteEntry") => Some(Value::Int(0)),
            (D3D, "AttributeRange") => Some(Value::AttributeRange([0; 5])),
            (D3D, "ColorValue") => Some(Value::ColorValue([0; 4])),
            _ => None,
        }
    }
    pub(crate) fn vertex_layout(&self, token: u32) -> Option<Layout> {
        if token >> 24 != 1 {
            return None;
        }
        let (ns, name) = self.external((token & 0xffffff) as usize)?;
        if ns != D3D {
            return None;
        }
        vertex_layout(name)
    }
    pub(super) fn d3dm_reference(&self, token: u32) -> bool {
        matches!(self.member_type(token), Some((D3D, _)))
            && matches!(self.owner(token), Some((D3D, _)))
    }
    pub(crate) fn d3dm_member(&self, token: u32) -> Option<Member> {
        let (ns, owner) = self.owner(token)?;
        if !is_namespace(ns) {
            return None;
        }
        let name = self.member_name(token)?;
        let signature = self.external_signature(token)?;
        let (flags, ret, args) = (signature.flags, signature.ret, signature.args());
        members::resolve((ns, owner, name, flags, ret, args))
    }
}
mod members;

impl Assembly<'_> {
    // Sequential local structs with exactly two Vector3 fields have the XYZ/NORMAL ABI.
    pub(crate) fn vector_pair(&self, ty: u32) -> Option<[u32; 2]> {
        use super::{coded_width, compressed, dword, range, read_index, word};
        if ty >> 24 != 2 {
            return None;
        }
        let index = ((ty & 0xffffff) as usize).checked_sub(1)?;
        let row = self.type_row(index)?;
        let base = read_index(
            row,
            4 + 2 * self.string_size,
            coded_width(&self.rows, 2, &[2, 1, 27]),
        )?;
        if dword(row, 0)? & 0x18 != 8
            || base & 3 != 1
            || self.external(base >> 2)? != ("System", "ValueType")
        {
            return None;
        }
        let mut keys = [0; 2];
        let mut count = 0;
        let size = 2 + self.string_size + self.blob_size;
        for i in self.type_field_list(index)?..self.type_field_list(index + 1)? {
            let field = range(
                self.tables,
                self.fields
                    .checked_add(i.checked_sub(1)?.checked_mul(size)?)?,
                size,
            )?;
            if word(field, 0)? & 0x10 != 0 {
                continue;
            }
            let start = read_index(field, 2 + self.string_size, self.blob_size)?;
            let (len, data) = compressed(self.blobs.get(start..)?)?;
            let (coded, tail) = compressed(data.get(..len)?.strip_prefix(&[FIELD, 17])?)?;
            if !tail.is_empty() || coded & 3 != 1 || self.external(coded >> 2)? != (DX, "Vector3") {
                return None;
            }
            *keys.get_mut(count)? = 0x04000000 | i as u32;
            count += 1;
        }
        (count == 2).then_some(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // One TypeRef, MemberRef and AssemblyRef with two-byte indices.
    fn fixture<'a>(tables: &'a [u8], strings: &'a [u8], blobs: &'a [u8]) -> Assembly<'a> {
        let mut rows = [0; 64];
        rows[1] = 1;
        rows[10] = 1;
        rows[35] = 1;
        Assembly {
            tables,
            strings,
            blobs,
            rows,
            type_refs: 0,
            members: 6,
            string_size: 2,
            blob_size: 2,
            bytes: &[],
            sections: &[],
            runtime_version: "",
            entry: 0,
            user_strings: &[],
            resources: &[],
            methods: 0,
            type_defs: 0,
            type_def_size: 0,
            fields: 0,
        }
    }

    #[test]
    fn member_identity_requires_external_scope_and_exact_signature() {
        const TOKEN: u32 = 0x0a000001;
        let mut strings = b"\0Device\0Present\0".to_vec();
        let namespace = strings.len() as u8;
        strings.extend_from_slice(D3D.as_bytes());
        strings.push(0);
        let assembly = strings.len() as u8;
        strings.extend_from_slice(DX.as_bytes());
        strings.push(0);
        let mut tables = [0; 32];
        tables[..12].copy_from_slice(&[6, 0, 1, 0, namespace, 0, 9, 0, 8, 0, 1, 0]);
        tables[26] = assembly;
        let valid = &[0, 3, 32, 0, 1];
        let a = fixture(&tables, &strings, valid);
        assert!(a.d3dm_reference(TOKEN));
        assert_eq!(a.d3dm_member(TOKEN), Some(Member::Present));
        for blob in [
            &[0, 3, 0, 0, 1][..],
            &[0, 4, 32, 1, 1, 8],
            &[0, 3, 32, 0, 8],
            &[0, 4, 32, 0, 1],
            &[0, 4, 32, 0, 1, 0],
        ] {
            assert_eq!(fixture(&tables, &strings, blob).d3dm_member(TOKEN), None);
        }
        strings[assembly as usize] = b'X';
        let other = fixture(&tables, &strings, valid);
        assert!(!other.d3dm_reference(TOKEN));
        assert_eq!(other.d3dm_member(TOKEN), None);
    }

    #[test]
    fn texture_properties_require_exact_types() {
        let op = Type::Value(D3D, "TextureOperation");
        assert_eq!(
            stage_member("get_ColorOperation", op, &[]),
            Some(Member::GetStage(StageProperty::ColorOperation))
        );
        assert_eq!(
            stage_member(
                "set_AlphaArgument2",
                Type::Void,
                &[Type::Value(D3D, "TextureArgument")]
            ),
            Some(Member::SetStage(StageProperty::AlphaArgument2))
        );
        assert_eq!(stage_member("set_AlphaArgument2", Type::Void, &[op]), None);
        assert_eq!(stage_member("get_ColorOperation", Type::Int, &[]), None);
        assert_eq!(
            stage_member(
                "set_TextureCoordinateIndex",
                Type::Void,
                &[Type::Int, Type::Int]
            ),
            None
        );
    }

    #[test]
    fn reset_keeps_managed_levels_and_rejects_an_open_scene() {
        use crate::{
            d3dm::Graphics,
            vm::{
                Machine,
                Value::{Int, Reference as Ref},
            },
        };
        let a = fixture(&[], &[], &[]);
        let mut m = Machine::new(100000);
        let mut g = Graphics::default();
        let host = crate::graphics::Graphics::new((8, 8), (false, 1));
        let p = Ref(m.service_identity().unwrap());
        let d = Ref(m.service_identity().unwrap());
        let c = Ref(m.service_identity().unwrap());
        let t = Ref(m.service_identity().unwrap());
        let mut call = |member, args: &[_]| g.call(&mut m, &a, member, args, &host);
        call(Member::Parameters, &[p]).unwrap();
        call(Member::Windowed, &[p, Int(1)]).unwrap();
        call(Member::SwapEffect, &[p, Int(1)]).unwrap();
        call(Member::Device, &[d, Int(0), Int(0), c, Int(0), p]).unwrap();
        call(
            Member::RawTexture,
            &[t, d, Int(4), Int(4), Int(0), Int(16), Int(7), Int(2)],
        )
        .unwrap();
        call(Member::SetTextureLOD, &[t, Int(1)]).unwrap();
        call(Member::Begin, &[d]).unwrap();
        assert!(call(Member::Reset, &[d, p]).is_err());
        call(Member::End, &[d]).unwrap();
        call(Member::MultiSample, &[p, Int(2)]).unwrap();
        call(Member::Reset, &[d, p]).unwrap();
        assert_eq!(call(Member::TextureLOD, &[t]).unwrap(), Some(Int(1)));
        assert_eq!(call(Member::LevelCount, &[t]).unwrap(), Some(Int(3)));
    }
    #[test]
    fn presentation_parameters_outlive_the_device_without_retaining_it() {
        use crate::{
            d3dm::Graphics,
            vm::{
                Machine,
                Value::{Int, Reference as Ref},
            },
        };
        let a = fixture(&[], &[], &[]);
        let mut machine = Machine::new(1024);
        let mut graphics = Graphics::default();
        let params = Ref(machine.service_identity().unwrap());
        let device = Ref(machine.service_identity().unwrap());
        let control = Ref(machine.service_identity().unwrap());
        let invoke = |g: &mut Graphics, m: &mut Machine, member, args: &[_]| {
            g.call(
                m,
                &a,
                member,
                args,
                &crate::graphics::Graphics::new((320, 240), (false, 1)),
            )
            .unwrap()
        };
        for (member, args) in [
            (Member::Parameters, &[params][..]),
            (Member::Windowed, &[params, Int(1)]),
            (Member::SwapEffect, &[params, Int(1)]),
            (
                Member::Device,
                &[device, Int(0), Int(0), control, Int(0), params],
            ),
        ] {
            invoke(&mut graphics, &mut machine, member, args);
        }
        let copy = invoke(
            &mut graphics,
            &mut machine,
            Member::GetParameters,
            &[device],
        )
        .unwrap();
        assert_ne!(params, copy);
        let live = machine.collect([copy], |value, pending| {
            if let Ref(id) = value {
                graphics.trace(id, pending);
            }
        });
        graphics.sweep(&live);
        assert!(!graphics.has_device());
        for (member, value) in [(Member::Width, 320), (Member::Height, 240)] {
            assert_eq!(
                invoke(&mut graphics, &mut machine, member, &[copy]),
                Some(Int(value))
            );
        }
        graphics.sweep(&machine.collect([], |_, _| {}));
        assert!(!graphics.active());
    }

    #[test]
    fn comparison_getters_match_reflection_and_require_an_instance_boolean() {
        use crate::{
            d3dm::{caps, Graphics},
            vm::{Machine, Value},
        };
        const TOKEN: u32 = 0x0a000001;
        let mut m = Machine::new(1024);
        let addr = Value::FieldAddress(m.service_identity().unwrap(), 1);
        m.write_address(addr, Value::ComparisonCaps).unwrap();
        let properties = caps::Group::Alpha.properties(&mut m).unwrap();
        let properties = m.array(properties).unwrap().to_vec();
        assert_eq!(properties.len(), ALPHA_COMPARISONS.len());
        for prop in properties {
            let Value::CapsProperty(index) = prop else {
                panic!()
            };
            let property = &caps::PROPERTIES[index];
            let mut strings = b"\0ComparisonCaps\0".to_vec();
            let getter = strings.len() as u8;
            strings.extend_from_slice(format!("get_{}\0", property.name).as_bytes());
            let namespace = strings.len() as u8;
            strings.extend_from_slice(D3D.as_bytes());
            strings.push(0);
            let assembly = strings.len() as u8;
            strings.extend_from_slice(DX.as_bytes());
            strings.push(0);
            let mut tables = [0; 32];
            tables[..12].copy_from_slice(&[6, 0, 1, 0, namespace, 0, 9, 0, getter, 0, 1, 0]);
            tables[26] = assembly;
            let a = fixture(&tables, &strings, &[0, 3, INSTANCE, 0, 2]);
            let member = a.d3dm_member(TOKEN).unwrap();
            assert_eq!(caps::property(member).unwrap().name, property.name);
            let direct = Graphics::default()
                .call(
                    &mut m,
                    &a,
                    member,
                    &[addr],
                    &crate::graphics::Graphics::new((240, 320), (false, 1)),
                )
                .unwrap();
            assert_eq!(direct, Some(Value::Int(1)));
            assert_eq!(
                property.read(Value::ComparisonCaps, || unreachable!()),
                Ok(Value::Boolean(true))
            );
            for blob in [[0, 3, STATIC, 0, 2], [0, 3, INSTANCE, 0, 8]] {
                assert_eq!(fixture(&tables, &strings, &blob).d3dm_member(TOKEN), None);
            }
        }
    }

    #[test]
    fn mixed_graphics_references_are_order_independent() {
        // Two TypeRefs followed by two MemberRefs and one AssemblyRef.
        let mut strings = b"\0Device\0gl\0OpenGLES\0".to_vec();
        let ns = strings.len() as u8;
        strings.extend_from_slice(D3D.as_bytes());
        strings.push(0);
        let dx = strings.len() as u8;
        strings.extend_from_slice(DX.as_bytes());
        strings.push(0);
        for parents in [[9, 17], [17, 9], [17, 17]] {
            let mut tables = [0; 44];
            tables[..12].copy_from_slice(&[6, 0, 1, 0, ns, 0, 6, 0, 8, 0, 11, 0]);
            tables[12] = parents[0];
            tables[18] = parents[1];
            tables[38] = dx;
            let mut a = fixture(&tables, &strings, &[]);
            a.members = 12;
            a.rows[1] = 2;
            a.rows[10] = 2;
            let expected = if parents.contains(&9) {
                "Direct3D Mobile"
            } else {
                "OpenGL ES"
            };
            assert_eq!(super::super::graphics_api_for(&a), Some(expected));
        }
    }
}
