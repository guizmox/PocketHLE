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
        use self::FontProperty as F;
        use Member::*;
        use Type::{Bool, Class, Float, Int, Value, Void};
        let (ns, owner) = self.owner(token)?;
        if !is_namespace(ns) {
            return None;
        }
        let name = self.member_name(token)?;
        let signature = self.external_signature(token)?;
        let (flags, ret, args) = (signature.flags, signature.ret, signature.args());
        const EVENT: Type = Class("System", "EventHandler");
        const MATRIX: Type = Value(DX, "Matrix");
        const VECTOR: Type = Value(DX, "Vector3");
        const COLOR: Type = Value("System.Drawing", "Color");
        const FOG_MODE: Type = Value(D3D, "FogMode");
        const RGBA: Type = Value(D3D, "ColorValue");
        use LightMember as L;
        use MeshMember as M;
        const STREAM: Type = Class(DX, "GraphicsStream");
        const LOCK: Type = Value(D3D, "LockFlags");
        const DEVICE: Type = Class(D3D, "Device");
        const MESH: Type = Class(D3D, "Mesh");
        const FLAGS: Type = Value(D3D, "MeshFlags");
        const ARRAY: Type = Class("System", "Array");
        const TYPE: Type = Class("System", "Type");
        Some(match (ns, owner, name, flags, ret, args) {
            (
                D3D,
                "IndexBuffer",
                ".ctor",
                INSTANCE,
                Void,
                [TYPE, Int, DEVICE, Value(D3D, "Usage"), Value(D3D, "Pool")],
            ) => IndexBuffer,
            (D3D, "IndexBuffer", "add_Created", INSTANCE, Void, [EVENT]) => IndexCreated,
            (D3D, "IndexBuffer", "SetData", INSTANCE, Void, [Type::Object, Int, LOCK]) => IndexData,
            (D3D, "Device", "set_Indices", INSTANCE, Void, [Class(D3D, "IndexBuffer")]) => Indices,
            (
                D3D,
                "Device",
                "DrawIndexedPrimitives",
                INSTANCE,
                Void,
                [Value(D3D, "PrimitiveType"), Int, Int, Int, Int, Int],
            ) => DrawIndexed,
            (
                D3D,
                "RenderStateManager",
                "set_FillMode",
                INSTANCE,
                Void,
                [Value(D3D, "FillMode")],
            ) => FillMode,
            (D3D, "FontDescription", name, INSTANCE, Void, [ty]) => {
                FontProperty(match (name, ty) {
                    ("set_FaceName", Type::Text) => F::FaceName,
                    ("set_Height", Int) => F::Height,
                    ("set_Width", Int) => F::Width,
                    ("set_Weight", Value(D3D, "FontWeight")) => F::Weight,
                    ("set_CharSet", Value(D3D, "CharacterSet")) => F::CharSet,
                    ("set_OutputPrecision", Value(D3D, "Precision")) => F::OutputPrecision,
                    ("set_PitchAndFamily", Value(D3D, "PitchAndFamily")) => F::PitchAndFamily,
                    ("set_Quality", Value(D3D, "FontQuality")) => F::Quality,
                    _ => return None,
                })
            }
            (D3D, "Font", "OnResetDevice", INSTANCE, Void, []) => FontReset,
            (D3D, "Sprite", ".ctor", INSTANCE, Void, [DEVICE]) => Sprite,
            (D3D, "Sprite", "OnResetDevice", INSTANCE, Void, []) => SpriteReset,
            (D3D, "Sprite", "Begin", INSTANCE, Void, [Value(D3D, "SpriteFlags")]) => SpriteBegin,
            (D3D, "Sprite", "End", INSTANCE, Void, []) => SpriteEnd,
            (
                D3D,
                "Font",
                "DrawText",
                INSTANCE,
                Int,
                [Class(D3D, "Sprite"), Type::Text, Value("System.Drawing", "Point"), COLOR]
                | [Class(D3D, "Sprite"), Type::Text, Int, Int, COLOR]
                | [Class(D3D, "Sprite"), Type::Text, Value("System.Drawing", "Rectangle"), Value(D3D, "DrawTextFormat"), COLOR],
            ) => DrawText,
            (
                D3D,
                "Font",
                ".ctor",
                INSTANCE,
                Void,
                [DEVICE, Class("System.Drawing", "Font")] | [DEVICE, Value(D3D, "FontDescription")],
            ) => Font,
            (DX, "Vector3", name, FIELD, Float, []) => {
                VectorAxis(["X", "Y", "Z"].iter().position(|&n| n == name)?)
            }
            (D3D, "VertexBuffer", "Lock", INSTANCE, ARRAY, [Int, TYPE, LOCK, Int]) => {
                Mesh(M::VertexArray)
            }
            (D3D, "IndexBuffer", "Lock", INSTANCE, ARRAY, [Int, TYPE, LOCK, Int]) => {
                Mesh(M::IndexArray)
            }
            (D3D, "BaseMesh", "GenerateAdjacency", INSTANCE, Void, [Float, Type::IntArray]) => {
                Mesh(M::Adjacency)
            }
            (D3D, "Mesh", "Optimize", INSTANCE, MESH, [FLAGS, Type::IntArray]) => Mesh(M::Optimize),
            (D3D, "Mesh", "Sphere", STATIC, MESH, [DEVICE, Float, Int, Int]) => Mesh(M::Sphere),
            (D3D, "Mesh", "Cylinder", STATIC, MESH, [DEVICE, Float, Float, Float, Int, Int]) => {
                Mesh(M::Cylinder)
            }
            (
                D3D,
                "Device",
                "Clear",
                INSTANCE,
                Void,
                [Value(D3D, "ClearFlags"), Int, Float, Int],
            ) => Clear,
            (
                D3D,
                "Device",
                "SetTransform",
                INSTANCE,
                Void,
                [Value(D3D, "TransformType"), MATRIX],
            ) => TransformSlot,
            (
                D3D,
                "Device",
                "get_PresentationParameters",
                INSTANCE,
                Class(D3D, "PresentParameters"),
                [],
            ) => GetParameters,
            (D3D, "PresentParameters", "get_BackBufferWidth", INSTANCE, Int, []) => Width,
            (D3D, "PresentParameters", "get_BackBufferHeight", INSTANCE, Int, []) => Height,
            (D3D, "RenderStateManager", "set_DitherEnable", INSTANCE, Void, [Bool]) => Dither,
            (D3D, "RenderStateManager", "set_SpecularEnable", INSTANCE, Void, [Bool]) => Specular,
            (
                D3D,
                "Caps",
                "get_VertexProcessingCaps",
                INSTANCE,
                Value(D3D, "VertexProcessingCaps"),
                [],
            ) => VertexCaps,
            (D3D, "VertexProcessingCaps", "get_SupportsPositionalLights", INSTANCE, Bool, []) => {
                PositionalLights
            }
            (DX, "Matrix", "get_Identity", STATIC, MATRIX, []) => Identity,
            (DX, "Matrix", "op_Multiply" | "Multiply", STATIC, MATRIX, [MATRIX, MATRIX]) => {
                Multiply
            }
            (DX, "Matrix", "Invert", STATIC, MATRIX, [MATRIX]) => Invert,
            (DX, "Matrix", "Translation", STATIC, MATRIX, [Float, Float, Float]) => Translation,
            (DX, "Matrix", "RotationX", STATIC, MATRIX, [Float]) => RotationX,
            (DX, "Matrix", "RotationZ", STATIC, MATRIX, [Float]) => RotationZ,
            (D3D, "Material", "get_Diffuse", INSTANCE, COLOR, []) => Diffuse,
            (
                D3D,
                "Mesh",
                ".ctor",
                INSTANCE,
                Void,
                [Int, Int, Value(D3D, "MeshFlags"), Value(D3D, "VertexFormats"), Class(D3D, "Device")],
            ) => Mesh(M::New),
            (D3D, "BaseMesh", "get_VertexBuffer", INSTANCE, Class(D3D, "VertexBuffer"), []) => {
                Mesh(M::VertexBuffer)
            }
            (D3D, "BaseMesh", "get_IndexBuffer", INSTANCE, Class(D3D, "IndexBuffer"), []) => {
                Mesh(M::IndexBuffer)
            }
            (D3D, "VertexBuffer", "Lock", INSTANCE, STREAM, [Int, Int, LOCK]) => VertexStreamLock,
            (D3D, "IndexBuffer", "Lock", INSTANCE, STREAM, [Int, Int, LOCK]) => {
                Mesh(M::LockIndices)
            }
            (D3D, "IndexBuffer", "Unlock", INSTANCE, Void, []) => Mesh(M::UnlockIndices),
            (D3D, "Mesh", "LockAttributeBuffer", INSTANCE, STREAM, [LOCK]) => {
                Mesh(M::LockAttributes)
            }
            (D3D, "Mesh", "UnlockAttributeBuffer", INSTANCE, Void, [Type::IntArray]) => {
                Mesh(M::UnlockAttributes)
            }
            (
                D3D,
                "Mesh",
                "SetAttributeTable",
                INSTANCE,
                Void,
                [Type::ValueArray(D3D, "AttributeRange")],
            ) => Mesh(M::SetTable),
            (D3D, "BaseMesh", "DrawSubset", INSTANCE, Void, [Int]) => Mesh(M::DrawSubset),
            (D3D, "BaseMesh", "Dispose", INSTANCE, Void, []) => Mesh(M::Dispose),
            (
                D3D,
                "VertexInformation",
                "GetFormatSize",
                STATIC,
                Int,
                [Value(D3D, "VertexFormats")],
            ) => FormatSize,
            (D3D, "AttributeRange", name, INSTANCE, Void, [Int]) => RangeField(
                [
                    "set_AttributeId",
                    "set_FaceStart",
                    "set_FaceCount",
                    "set_VertexStart",
                    "set_VertexCount",
                ]
                .iter()
                .position(|&n| n == name)?,
            ),
            (D3D, "ColorValue", ".ctor", INSTANCE, Void, [Float, Float, Float, Float]) => {
                ColorValue
            }
            (D3D, "Material", "set_DiffuseColor", INSTANCE, Void, [RGBA]) => {
                MaterialField(MaterialProperty::DiffuseColor)
            }
            (D3D, "Material", "set_AmbientColor", INSTANCE, Void, [RGBA]) => {
                MaterialField(MaterialProperty::AmbientColor)
            }
            (D3D, "Material", "set_SpecularColor", INSTANCE, Void, [RGBA]) => {
                MaterialField(MaterialProperty::SpecularColor)
            }
            (D3D, "Material", "set_SpecularSharpness", INSTANCE, Void, [Float]) => {
                MaterialField(MaterialProperty::Sharpness)
            }

            (D3D, "CustomVertex.PositionColoredTextured", "Color", FIELD, Int, []) => {
                Color(Layout::PositionColoredTextured, 3)
            }
            (D3D, owner, "Format", FIELD, Value(D3D, "VertexFormats"), []) => {
                Format(vertex_layout(owner)?)
            }
            (D3D, owner, field, FIELD, Float, []) => {
                let layout = vertex_layout(owner)?;
                let components = match layout {
                    Layout::PositionTextured | Layout::PositionColoredTextured => {
                        let uv = if layout == Layout::PositionTextured {
                            3
                        } else {
                            4
                        };
                        let i = match field {
                            "X" => 0,
                            "Y" => 1,
                            "Z" => 2,
                            "Tu" => uv,
                            "Tv" => uv + 1,
                            _ => return None,
                        };
                        return Some(VertexFloat(layout, i));
                    }
                    Layout::PositionColored => 3,
                    Layout::PositionNormal | Layout::PositionNormalColored => 6,
                    Layout::PositionNormalTextured => 8,
                };
                let index = ["X", "Y", "Z", "Nx", "Ny", "Nz", "Tu", "Tv"][..components]
                    .iter()
                    .position(|&n| n == field)?;
                VertexFloat(layout, index)
            }
            (
                D3D,
                "Manager",
                "GetDeviceCaps",
                STATIC,
                Value(D3D, "Caps"),
                [Int, Value(D3D, "DeviceType")],
            ) => QueryCaps,
            (
                D3D,
                "AdapterListCollection",
                "GetEnumerator",
                INSTANCE,
                Class("System.Collections", "IEnumerator"),
                [],
            ) => AdapterEnumerator,
            (
                D3D,
                "DisplayModeCollection",
                "GetEnumerator",
                INSTANCE,
                Class("System.Collections", "IEnumerator"),
                [],
            ) => ModeEnumerator,
            (
                D3D,
                "AdapterInformation",
                "get_CurrentDisplayMode",
                INSTANCE,
                Value(D3D, "DisplayMode"),
                [],
            ) => CurrentMode,
            (
                D3D,
                "AdapterInformation",
                "get_SupportedDisplayModes",
                INSTANCE,
                Class(D3D, "DisplayModeCollection"),
                [],
            ) => SupportedModes,
            (
                D3D,
                "AdapterDetails",
                "get_DriverVersion",
                INSTANCE,
                Class("System", "Version"),
                [],
            ) => DriverVersion,
            (D3D, "AdapterDetails", "get_Revision", INSTANCE, Int, []) => Revision,
            (D3D, "AdapterDetails", "get_SubSystemId", INSTANCE, Int, []) => SubSystemId,
            (D3D, "DisplayMode", "get_Width", INSTANCE, Int, []) => ModeWidth,
            (D3D, "DisplayMode", "get_Height", INSTANCE, Int, []) => ModeHeight,
            (D3D, "DisplayMode", "get_RefreshRate", INSTANCE, Int, []) => ModeRefresh,
            (D3D, "DisplayMode", "get_Format", INSTANCE, Value(D3D, "Format"), []) => ModeFormat,
            (D3D, "Manager", "get_Adapters", STATIC, Class(D3D, "AdapterListCollection"), []) => {
                Adapters
            }
            (D3D, "Caps", "get_MaxTextureBlendStages", INSTANCE, Int, []) => MaxTextureBlendStages,
            (D3D, "Caps", "get_MaxSimultaneousTextures", INSTANCE, Int, []) => {
                MaxSimultaneousTextures
            }
            (D3D, "Caps", "get_AdapterOrdinal", INSTANCE, Int, []) => AdapterOrdinal,
            (
                D3D,
                "AdapterListCollection",
                "get_Item",
                INSTANCE,
                Class(D3D, "AdapterInformation"),
                [Int],
            ) => AdapterItem,
            (
                D3D,
                "AdapterInformation",
                "get_Information",
                INSTANCE,
                Value(D3D, "AdapterDetails"),
                [],
            ) => AdapterInformation,
            (D3D, "AdapterInformation", "get_Adapter", INSTANCE, Int, []) => AdapterIndex,
            (D3D, "AdapterDetails", "get_Description", INSTANCE, Type::Text, []) => Description,
            (D3D, "AdapterDetails", "get_DeviceId", INSTANCE, Int, []) => DeviceId,
            (
                D3D,
                "AdapterDetails",
                "get_DeviceIdentifier",
                INSTANCE,
                Value("System", "Guid"),
                [],
            ) => Identifier,
            (D3D, "AdapterDetails", "get_DriverName", INSTANCE, Type::Text, []) => DriverName,
            (D3D, "AdapterDetails", "get_VendorId", INSTANCE, Int, []) => VendorId,
            (D3D, "Caps", "get_DeviceCaps", INSTANCE, Value(D3D, "DeviceCaps"), []) => HardwareCaps,
            (D3D, "DeviceCaps", "get_SupportsHardwareRasterization", INSTANCE, Bool, []) => {
                HardwareRasterization
            }
            (D3D, "DeviceCaps", "get_SupportsHardwareTransformAndLight", INSTANCE, Bool, []) => {
                HardwareLighting
            }
            (D3D, "Material", "set_Diffuse", INSTANCE, Void, [COLOR]) => {
                MaterialField(MaterialProperty::Diffuse)
            }
            (D3D, "Material", "set_Ambient", INSTANCE, Void, [COLOR]) => {
                MaterialField(MaterialProperty::Ambient)
            }
            (D3D, "Device", "set_Material", INSTANCE, Void, [Value(D3D, "Material")]) => {
                SetMaterial
            }
            (D3D, "Device", "get_Lights", INSTANCE, Class(D3D, "LightsCollection"), []) => Lights,
            (D3D, "LightsCollection", "get_Item", INSTANCE, Class(D3D, "Light"), [Int]) => {
                LightItem
            }
            (D3D, "RenderStateManager", "get_FogEnable", INSTANCE, Bool, []) => {
                GetFog(FogProperty::Enabled)
            }
            (D3D, "RenderStateManager", "set_FogEnable", INSTANCE, Void, [Bool]) => {
                SetFog(FogProperty::Enabled)
            }
            (D3D, "RenderStateManager", "get_RangeFogEnable", INSTANCE, Bool, []) => {
                GetFog(FogProperty::Range)
            }
            (D3D, "RenderStateManager", "set_RangeFogEnable", INSTANCE, Void, [Bool]) => {
                SetFog(FogProperty::Range)
            }
            (D3D, "RenderStateManager", "get_FogColor", INSTANCE, COLOR, []) => {
                GetFog(FogProperty::Color)
            }
            (D3D, "RenderStateManager", "set_FogColor", INSTANCE, Void, [COLOR]) => {
                SetFog(FogProperty::Color)
            }
            (D3D, "RenderStateManager", "get_FogVertexMode", INSTANCE, FOG_MODE, []) => {
                GetFog(FogProperty::Vertex)
            }
            (D3D, "RenderStateManager", "set_FogVertexMode", INSTANCE, Void, [FOG_MODE]) => {
                SetFog(FogProperty::Vertex)
            }
            (D3D, "RenderStateManager", "get_FogTableMode", INSTANCE, FOG_MODE, []) => {
                GetFog(FogProperty::Table)
            }
            (D3D, "RenderStateManager", "set_FogTableMode", INSTANCE, Void, [FOG_MODE]) => {
                SetFog(FogProperty::Table)
            }
            (D3D, "RenderStateManager", "get_FogStart", INSTANCE, Float, []) => {
                GetFog(FogProperty::Start)
            }
            (D3D, "RenderStateManager", "set_FogStart", INSTANCE, Void, [Float]) => {
                SetFog(FogProperty::Start)
            }
            (D3D, "RenderStateManager", "get_FogEnd", INSTANCE, Float, []) => {
                GetFog(FogProperty::End)
            }
            (D3D, "RenderStateManager", "set_FogEnd", INSTANCE, Void, [Float]) => {
                SetFog(FogProperty::End)
            }
            (D3D, "RenderStateManager", "get_FogDensity", INSTANCE, Float, []) => {
                GetFog(FogProperty::Density)
            }
            (D3D, "RenderStateManager", "set_FogDensity", INSTANCE, Void, [Float]) => {
                SetFog(FogProperty::Density)
            }
            (D3D, "RenderStateManager", "get_SpecularEnable", INSTANCE, Bool, []) => GetSpecular,
            (D3D, "RenderStateManager", "get_LocalViewer", INSTANCE, Bool, []) => GetLocalViewer,
            (D3D, "RenderStateManager", "set_LocalViewer", INSTANCE, Void, [Bool]) => LocalViewer,
            (D3D, "Material", "set_Specular", INSTANCE, Void, [COLOR]) => {
                MaterialField(MaterialProperty::Specular)
            }
            (D3D, "Light", "get_Type", INSTANCE, Value(D3D, "LightType"), []) => Light(L::GetType),
            (D3D, "Light", "set_Type", INSTANCE, Void, [Value(D3D, "LightType")]) => {
                Light(L::SetType)
            }
            (D3D, "Light", "get_Enabled", INSTANCE, Bool, []) => Light(L::GetEnabled),
            (D3D, "Light", "set_Enabled", INSTANCE, Void, [Bool]) => Light(L::SetEnabled),
            (D3D, "Light", "get_Range", INSTANCE, Float, []) => Light(L::GetRange),
            (D3D, "Light", "set_Range", INSTANCE, Void, [Float]) => Light(L::SetRange),
            (D3D, "Light", "get_Position", INSTANCE, VECTOR, []) => Light(L::GetPosition),
            (D3D, "Light", "set_Position", INSTANCE, Void, [VECTOR]) => Light(L::SetPosition),
            (D3D, "Light", "get_Direction", INSTANCE, VECTOR, []) => Light(L::GetDirection),
            (D3D, "Light", "set_Direction", INSTANCE, Void, [VECTOR]) => Light(L::SetDirection),
            (D3D, "Light", "get_Attenuation0", INSTANCE, Float, []) => Light(L::GetAttenuation(0)),
            (D3D, "Light", "set_Attenuation0", INSTANCE, Void, [Float]) => {
                Light(L::SetAttenuation(0))
            }
            (D3D, "Light", "get_Attenuation1", INSTANCE, Float, []) => Light(L::GetAttenuation(1)),
            (D3D, "Light", "set_Attenuation1", INSTANCE, Void, [Float]) => {
                Light(L::SetAttenuation(1))
            }
            (D3D, "Light", "get_Attenuation2", INSTANCE, Float, []) => Light(L::GetAttenuation(2)),
            (D3D, "Light", "set_Attenuation2", INSTANCE, Void, [Float]) => {
                Light(L::SetAttenuation(2))
            }
            (D3D, "Light", "get_Ambient", INSTANCE, COLOR, []) => {
                Light(L::GetColor(LightColor::Ambient))
            }
            (D3D, "Light", "set_Ambient", INSTANCE, Void, [COLOR]) => {
                Light(L::SetColor(LightColor::Ambient))
            }
            (D3D, "Light", "get_AmbientColor", INSTANCE, RGBA, []) => {
                Light(L::GetColorValue(LightColor::Ambient))
            }
            (D3D, "Light", "set_AmbientColor", INSTANCE, Void, [RGBA]) => {
                Light(L::SetColor(LightColor::Ambient))
            }
            (D3D, "Light", "get_Diffuse", INSTANCE, COLOR, []) => {
                Light(L::GetColor(LightColor::Diffuse))
            }
            (D3D, "Light", "set_Diffuse", INSTANCE, Void, [COLOR]) => {
                Light(L::SetColor(LightColor::Diffuse))
            }
            (D3D, "Light", "get_DiffuseColor", INSTANCE, RGBA, []) => {
                Light(L::GetColorValue(LightColor::Diffuse))
            }
            (D3D, "Light", "set_DiffuseColor", INSTANCE, Void, [RGBA]) => {
                Light(L::SetColor(LightColor::Diffuse))
            }
            (D3D, "Light", "get_Specular", INSTANCE, COLOR, []) => {
                Light(L::GetColor(LightColor::Specular))
            }
            (D3D, "Light", "set_Specular", INSTANCE, Void, [COLOR]) => {
                Light(L::SetColor(LightColor::Specular))
            }
            (D3D, "Light", "get_SpecularColor", INSTANCE, RGBA, []) => {
                Light(L::GetColorValue(LightColor::Specular))
            }
            (D3D, "Light", "set_SpecularColor", INSTANCE, Void, [RGBA]) => {
                Light(L::SetColor(LightColor::Specular))
            }
            (D3D, "Light", "Update", INSTANCE, Void, []) => Light(L::Update),
            (D3D, "RenderStateManager", "set_Ambient", INSTANCE, Void, [COLOR]) => Ambient,

            (
                D3D,
                "Device",
                ".ctor",
                INSTANCE,
                Void,
                [Int, Value(D3D, "DeviceType"), Type::NativeInt, Value(D3D, "CreateFlags"), Class(D3D, "PresentParameters")],
            ) => DeviceHandle,
            (D3D, "PresentParameters", "set_BackBufferWidth", INSTANCE, Void, [Int]) => SetWidth,
            (D3D, "PresentParameters", "set_BackBufferHeight", INSTANCE, Void, [Int]) => SetHeight,
            (D3D, "PresentParameters", "set_BackBufferCount", INSTANCE, Void, [Int]) => BackCount,
            (
                D3D,
                "PresentParameters",
                "set_BackBufferFormat",
                INSTANCE,
                Void,
                [Value(D3D, "Format")],
            ) => BackFormat,
            (
                D3D,
                "PresentParameters",
                "set_FullScreenPresentationInterval",
                INSTANCE,
                Void,
                [Value(D3D, "PresentInterval")],
            ) => Interval,
            (
                D3D,
                "PresentParameters",
                "set_MultiSample",
                INSTANCE,
                Void,
                [Value(D3D, "MultiSampleType")],
            ) => MultiSample,
            (
                D3D,
                "PresentParameters",
                "set_PresentFlag",
                INSTANCE,
                Void,
                [Value(D3D, "PresentFlag")],
            ) => PresentFlag,
            (
                D3D,
                "VertexBuffer",
                ".ctor",
                INSTANCE,
                Void,
                [DEVICE, Int, Value(D3D, "Usage"), Value(D3D, "VertexFormats"), Value(D3D, "Pool")],
            ) => RawBuffer,
            (D3D, "VertexBuffer", "get_SizeInBytes", INSTANCE, Int, []) => RawSize,
            (
                D3D,
                "Texture",
                ".ctor",
                INSTANCE,
                Void,
                [DEVICE, Int, Int, Int, Value(D3D, "Usage"), Value(D3D, "Format"), Value(D3D, "Pool")],
            ) => RawTexture,
            (
                D3D,
                "Texture",
                "LockRectangle",
                INSTANCE,
                STREAM,
                [Int, Value(D3D, "LockFlags"), Type::RefInt],
            ) => TextureLock,
            (D3D, "Texture" | "BaseTexture", "get_LevelOfDetail", INSTANCE, Int, []) => TextureLOD,
            (D3D, "Texture" | "BaseTexture", "set_LevelOfDetail", INSTANCE, Void, [Int]) => {
                SetTextureLOD
            }
            (D3D, "Texture" | "BaseTexture", "get_LevelCount", INSTANCE, Int, []) => LevelCount,
            (D3D, "Texture" | "BaseTexture" | "Resource", "PreLoad", INSTANCE, Void, []) => PreLoad,
            (D3D, "Texture", "UnlockRectangle", INSTANCE, Void, [Int]) => TextureUnlock,

            (
                DX,
                "Vector3",
                "op_UnaryNegation",
                STATIC,
                Value(DX, "Vector3"),
                [Value(DX, "Vector3")],
            ) => NegateVector,
            (DX, "Matrix", "Translation", STATIC, MATRIX, [Value(DX, "Vector3")]) => {
                TranslateVector
            }
            (
                D3D,
                "Font",
                "MeasureString",
                INSTANCE,
                Value("System.Drawing", "Rectangle"),
                [Class(D3D, "Sprite"), Type::Text, Type::RefValue("System.Drawing", "Rectangle"), Value(D3D, "DrawTextFormat")],
            ) => Measure,
            (D3D, "PresentParameters", ".ctor", INSTANCE, Void, []) => Parameters,
            (D3D, "PresentParameters", "set_Windowed", INSTANCE, Void, [Bool]) => Windowed,
            (
                D3D,
                "PresentParameters",
                "set_SwapEffect",
                INSTANCE,
                Void,
                [Value(D3D, "SwapEffect")],
            ) => SwapEffect,
            (
                D3D,
                "Device",
                ".ctor",
                INSTANCE,
                Void,
                [Int, Value(D3D, "DeviceType"), Class("System.Windows.Forms", "Control"), Value(D3D, "CreateFlags"), Class(D3D, "PresentParameters")],
            ) => Device,
            (D3D, "Device", "Reset", INSTANCE, Void, [Class(D3D, "PresentParameters")]) => Reset,
            (
                D3D,
                "PaletteEntry",
                ".ctor",
                INSTANCE,
                Void,
                [Type::Byte, Type::Byte, Type::Byte, Type::Byte],
            ) => PaletteEntry,
            (
                D3D,
                "Device",
                "GetBackBuffer",
                INSTANCE,
                Class(D3D, "Surface"),
                [Int, Value(D3D, "BackBufferType")],
            ) => GetBackBuffer,
            (
                D3D,
                "Device",
                "SetPaletteEntries",
                INSTANCE,
                Void,
                [Int, Type::ValueArray(D3D, "PaletteEntry")],
            ) => SetPalette,
            (
                D3D,
                "Device",
                "GetPaletteEntries",
                INSTANCE,
                Type::ValueArray(D3D, "PaletteEntry"),
                [Int],
            ) => GetPalette,
            (D3D, "Device", "set_CurrentTexturePalette", INSTANCE, Void, [Int]) => {
                SetCurrentPalette
            }
            (D3D, "Device", "get_CurrentTexturePalette", INSTANCE, Int, []) => GetCurrentPalette,
            (D3D, "Device", "add_DeviceReset", INSTANCE, Void, [EVENT]) => ResetHandler,
            (D3D, "Device", "get_DeviceCaps", INSTANCE, Value(D3D, "Caps"), []) => Caps,
            (D3D, "Caps", "get_SurfaceCaps", INSTANCE, Value(D3D, "SurfaceCaps"), []) => {
                SurfaceCaps
            }
            (D3D, "SurfaceCaps", "get_SupportsVidVertexBuffer", INSTANCE, Bool, []) => {
                VideoVertexBuffer
            }
            (D3D, "SurfaceCaps", "get_SupportsVidIndexBuffer", INSTANCE, Bool, []) => {
                VideoIndexBuffer
            }
            (D3D, "PresentParameters", "set_EnableAutoDepthStencil", INSTANCE, Void, [Bool]) => {
                AutoDepth
            }
            (
                D3D,
                "PresentParameters",
                "set_AutoDepthStencilFormat",
                INSTANCE,
                Void,
                [Value(D3D, "DepthFormat")],
            ) => DepthFormat,
            (D3D, "RenderStateManager", "set_ZBufferEnable", INSTANCE, Void, [Bool]) => DepthTest,
            (D3D, "RenderStateManager", "set_TexturePerspective", INSTANCE, Void, [Bool]) => {
                TexturePerspective
            }
            (
                D3D,
                "TextureLoader",
                "FromStream",
                STATIC,
                Class(D3D, "Texture"),
                [Class(D3D, "Device"), Class("System.IO", "Stream")],
            ) => FromStream,
            (D3D, "Transforms", "get_View", INSTANCE, MATRIX, []) => GetView,
            (DX, "Vector3", "Subtract", STATIC, VECTOR, [VECTOR, VECTOR]) => Subtract,
            (DX, "Matrix", field, FIELD, Float, []) => {
                MatrixElement(12 + ["M41", "M42", "M43"].iter().position(|&n| n == field)?)
            }
            (D3D, "Caps", "get_AlphaCompareCaps", INSTANCE, Value(D3D, "ComparisonCaps"), []) => {
                ComparisonCaps
            }
            (D3D, "ComparisonCaps", getter, INSTANCE, Bool, []) => {
                let name = getter.strip_prefix("get_")?;
                AlphaComparison(ALPHA_COMPARISONS.iter().position(|&n| n == name)?)
            }
            (D3D, "RenderStateManager", "set_ZBufferWriteEnable", INSTANCE, Void, [Bool]) => {
                DepthWrite
            }
            (D3D, "RenderStateManager", "set_AlphaBlendEnable", INSTANCE, Void, [Bool]) => {
                BlendEnable
            }
            (D3D, "RenderStateManager", "set_AlphaTestEnable", INSTANCE, Void, [Bool]) => AlphaTest,
            (
                D3D,
                "RenderStateManager",
                "set_AlphaFunction",
                INSTANCE,
                Void,
                [Value(D3D, "Compare")],
            ) => AlphaFunction,
            (D3D, "RenderStateManager", "set_ReferenceAlpha", INSTANCE, Void, [Int]) => {
                ReferenceAlpha
            }
            (
                D3D,
                "RenderStateManager",
                "set_SourceBlend",
                INSTANCE,
                Void,
                [Value(D3D, "Blend")],
            ) => SourceBlend,
            (
                D3D,
                "RenderStateManager",
                "set_DestinationBlend",
                INSTANCE,
                Void,
                [Value(D3D, "Blend")],
            ) => DestinationBlend,
            (
                D3D,
                "TextureStateManager",
                "get_MipMapLevelOfDetailBias" | "get_MipMapLodBias",
                INSTANCE,
                Float,
                [],
            ) => GetBias,
            (
                D3D,
                "TextureStateManager",
                "set_MipMapLevelOfDetailBias" | "set_MipMapLodBias",
                INSTANCE,
                Void,
                [Float],
            ) => SetBias,
            (D3D, "TextureStateManager", "get_MaxMipLevel", INSTANCE, Int, []) => GetMaxMip,
            (D3D, "TextureStateManager", "set_MaxMipLevel", INSTANCE, Void, [Int]) => SetMaxMip,
            (D3D, "RenderStateManager", name, INSTANCE, ret, args) if name.contains("Stencil") => {
                let (method, prop) = name.split_once('_')?;
                let (key, ty) = match prop {
                    "StencilEnable" => (0, Bool),
                    "StencilFail" => (1, Value(D3D, "Stencil")),
                    "StencilZBufferFail" => (2, Value(D3D, "Stencil")),
                    "StencilPass" => (3, Value(D3D, "Stencil")),
                    "StencilFunction" => (4, Value(D3D, "Compare")),
                    "ReferenceStencil" => (5, Int),
                    "StencilMask" => (6, Int),
                    "StencilWriteMask" => (7, Int),
                    _ => return None,
                };
                match (method, ret, args) {
                    ("set", Void, [arg]) if *arg == ty => SetStencil(key),
                    ("get", ty2, []) if ty2 == ty => GetStencil(key),
                    _ => return None,
                }
            }
            (D3D, "TextureStateManager", name, INSTANCE, ret, args) => {
                return stage_member(name, ret, args)
            }
            (
                D3D,
                "Device",
                "CreateRenderTarget",
                INSTANCE,
                Class(D3D, "Surface"),
                [Int, Int, Value(D3D, "Format"), Value(D3D, "MultiSampleType"), Bool],
            ) => CreateColor,
            (
                D3D,
                "Device",
                "CreateDepthStencilSurface",
                INSTANCE,
                Class(D3D, "Surface"),
                [Int, Int, Value(D3D, "DepthFormat" | "Format"), Value(D3D, "MultiSampleType")],
            ) => CreateDepth,
            (
                D3D,
                "Device",
                "SetRenderTarget",
                INSTANCE,
                Void,
                [Class(D3D, "Surface"), Class(D3D, "Surface")],
            ) => SetTarget,
            (
                D3D,
                "Device",
                "get_RenderTarget" | "GetRenderTarget",
                INSTANCE,
                Class(D3D, "Surface"),
                [],
            ) => GetTarget,
            (D3D, "Device", "get_DepthStencilSurface", INSTANCE, Class(D3D, "Surface"), []) => {
                GetDepth
            }
            (D3D, "Texture", "GetSurfaceLevel", INSTANCE, Class(D3D, "Surface"), [Int]) => {
                GetSurfaceLevel
            }
            (D3D, "Device", "GetTexture", INSTANCE, Class(D3D, "BaseTexture"), [Int]) => GetTexture,
            (D3D, "Device", "SetTexture", INSTANCE, Void, [Int, Class(D3D, "BaseTexture")]) => {
                SetTexture
            }
            (
                D3D,
                "Device",
                "get_TextureState",
                INSTANCE,
                Class(D3D, "TextureStateManagerCollection"),
                [],
            ) => TextureState,
            (
                D3D,
                "TextureStateManagerCollection",
                "get_Item",
                INSTANCE,
                Class(D3D, "TextureStateManager"),
                [Int],
            ) => TextureStage,
            (DX, "Matrix", "RotationAxis", STATIC, MATRIX, [VECTOR, Float]) => RotationAxis,
            (D3D, "CustomVertex.PositionColored", "Color", FIELD, Int, []) => {
                Color(Layout::PositionColored, 3)
            }
            (D3D, "CustomVertex.PositionNormalColored", "Color", FIELD, Int, []) => {
                Color(Layout::PositionNormalColored, 6)
            }
            (
                D3D,
                "VertexBuffer",
                ".ctor",
                INSTANCE,
                Void,
                [Class("System", "Type"), Int, Class(D3D, "Device"), Value(D3D, "Usage"), Value(D3D, "VertexFormats"), Value(D3D, "Pool")],
            ) => Buffer,
            (D3D, "VertexBuffer", "SetData", INSTANCE, Void, [Type::Object, Int, LOCK]) => {
                VertexData
            }
            (D3D, "VertexBuffer", "get_Disposed", INSTANCE, Bool, []) => Disposed,
            (D3D, "BaseMesh", "get_NumberVertices", INSTANCE, Int, []) => Mesh(M::VertexCount),
            (D3D, "BaseMesh", "get_VertexFormat", INSTANCE, Value(D3D, "VertexFormats"), []) => {
                Mesh(M::VertexFormat)
            }
            (D3D, "VertexBuffer", "add_Created", INSTANCE, Void, [EVENT]) => CreatedHandler,
            (D3D, "Device", "get_RenderState", INSTANCE, Class(D3D, "RenderStateManager"), []) => {
                RenderState
            }
            (D3D, "RenderStateManager", "set_CullMode", INSTANCE, Void, [Value(D3D, "Cull")]) => {
                Cull
            }
            (D3D, "RenderStateManager", "set_Lighting", INSTANCE, Void, [Bool]) => Lighting,
            (
                D3D,
                "VertexBuffer",
                "Lock",
                INSTANCE,
                Class("System", "Array"),
                [Int, Value(D3D, "LockFlags")],
            ) => Lock,
            (D3D, "VertexBuffer", "Unlock", INSTANCE, Void, []) => Unlock,
            (
                D3D,
                "Device",
                "Clear",
                INSTANCE,
                Void,
                [Value(D3D, "ClearFlags"), Value("System.Drawing", "Color"), Float, Int],
            ) => Clear,
            (D3D, "Device", "BeginScene", INSTANCE, Void, []) => Begin,
            (
                D3D,
                "Device",
                "SetStreamSource",
                INSTANCE,
                Void,
                [Int, Class(D3D, "VertexBuffer"), Int],
            ) => Stream,
            (
                D3D,
                "Device",
                "DrawPrimitives",
                INSTANCE,
                Void,
                [Value(D3D, "PrimitiveType"), Int, Int],
            ) => Draw,
            (D3D, "Device", "EndScene", INSTANCE, Void, []) => End,
            (D3D, "Device", "Present", INSTANCE, Void, []) => Present,
            (D3D, "Device", "get_Transform", INSTANCE, Class(D3D, "Transforms"), []) => Transform,
            (DX, "Matrix", "RotationY", STATIC, MATRIX, [Float]) => RotationY,
            (DX, "Matrix", "LookAtLH", STATIC, MATRIX, [VECTOR, VECTOR, VECTOR]) => LookAt,
            (DX, "Matrix", "PerspectiveFovLH", STATIC, MATRIX, [Float, Float, Float, Float]) => {
                Perspective
            }
            (DX, "Vector3", ".ctor", INSTANCE, Void, [Float, Float, Float]) => Vector,
            (D3D, "Transforms", "set_World", INSTANCE, Void, [MATRIX]) => World,
            (D3D, "Transforms", "set_View", INSTANCE, Void, [MATRIX]) => View,
            (D3D, "Transforms", "set_Projection", INSTANCE, Void, [MATRIX]) => Projection,
            _ => return None,
        })
    }
}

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
