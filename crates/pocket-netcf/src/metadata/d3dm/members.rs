//! Route by declaring type, then require the full CLI signature.
//! Unknown owners can only match a recognized custom vertex layout.
use super::FontProperty as F;
use super::*;
use Member::*;
use Type::{Bool, Class, Float, Int, Value, Void};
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

type Key<'a> = (&'a str, &'a str, &'a str, u8, Type<'a>, &'a [Type<'a>]);
pub(super) fn resolve(key: Key<'_>) -> Option<Member> {
    match key.1 {
        "IndexBuffer" | "VertexBuffer" | "VertexInformation" => buffers(key),
        "Device" => device(key),
        "RenderStateManager" => render_state(key),
        "Font" | "FontDescription" | "Sprite" => sprites_and_fonts(key),
        "Vector3" | "Matrix" | "Transforms" => geometry(key),
        "Mesh" | "BaseMesh" | "AttributeRange" => meshes(key),
        "PresentParameters" | "DisplayMode" | "DisplayModeCollection" => presentation(key),
        "Caps" | "ComparisonCaps" | "DeviceCaps" | "SurfaceCaps" | "VertexProcessingCaps" => {
            capabilities(key)
        }
        "Material" | "ColorValue" => material(key),
        "AdapterDetails" | "AdapterInformation" | "AdapterListCollection" | "Manager" => {
            adapters(key)
        }
        "Light" | "LightsCollection" => lighting(key),
        "Texture" | "BaseTexture" | "Resource" | "TextureLoader" | "PaletteEntry" => textures(key),
        "TextureStateManager" | "TextureStateManagerCollection" => texture_stages(key),
        _ => vertex_fields(key),
    }
}

fn buffers(key: Key<'_>) -> Option<Member> {
    Some(match key {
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
        (D3D, "VertexBuffer", "Lock", INSTANCE, ARRAY, [Int, TYPE, LOCK, Int]) => {
            Mesh(M::VertexArray)
        }
        (D3D, "IndexBuffer", "Lock", INSTANCE, ARRAY, [Int, TYPE, LOCK, Int]) => {
            Mesh(M::IndexArray)
        }
        (D3D, "VertexBuffer", "Lock", INSTANCE, STREAM, [Int, Int, LOCK]) => VertexStreamLock,
        (D3D, "IndexBuffer", "Lock", INSTANCE, STREAM, [Int, Int, LOCK]) => Mesh(M::LockIndices),
        (D3D, "IndexBuffer", "Unlock", INSTANCE, Void, []) => Mesh(M::UnlockIndices),
        (D3D, "VertexInformation", "GetFormatSize", STATIC, Int, [Value(D3D, "VertexFormats")]) => {
            FormatSize
        }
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
            "VertexBuffer",
            ".ctor",
            INSTANCE,
            Void,
            [Class("System", "Type"), Int, Class(D3D, "Device"), Value(D3D, "Usage"), Value(D3D, "VertexFormats"), Value(D3D, "Pool")],
        ) => Buffer,
        (D3D, "VertexBuffer", "SetData", INSTANCE, Void, [Type::Object, Int, LOCK]) => VertexData,
        (D3D, "VertexBuffer", "get_Disposed", INSTANCE, Bool, []) => Disposed,
        (D3D, "VertexBuffer", "add_Created", INSTANCE, Void, [EVENT]) => CreatedHandler,
        (
            D3D,
            "VertexBuffer",
            "Lock",
            INSTANCE,
            Class("System", "Array"),
            [Int, Value(D3D, "LockFlags")],
        ) => Lock,
        (D3D, "VertexBuffer", "Unlock", INSTANCE, Void, []) => Unlock,
        _ => return None,
    })
}

fn device(key: Key<'_>) -> Option<Member> {
    Some(match key {
        (D3D, "Device", "set_Indices", INSTANCE, Void, [Class(D3D, "IndexBuffer")]) => Indices,
        (
            D3D,
            "Device",
            "DrawIndexedPrimitives",
            INSTANCE,
            Void,
            [Value(D3D, "PrimitiveType"), Int, Int, Int, Int, Int],
        ) => DrawIndexed,
        (D3D, "Device", "Clear", INSTANCE, Void, [Value(D3D, "ClearFlags"), Int, Float, Int]) => {
            Clear
        }
        (D3D, "Device", "SetTransform", INSTANCE, Void, [Value(D3D, "TransformType"), MATRIX]) => {
            TransformSlot
        }
        (
            D3D,
            "Device",
            "get_PresentationParameters",
            INSTANCE,
            Class(D3D, "PresentParameters"),
            [],
        ) => GetParameters,
        (D3D, "Device", "set_Material", INSTANCE, Void, [Value(D3D, "Material")]) => SetMaterial,
        (D3D, "Device", "get_Lights", INSTANCE, Class(D3D, "LightsCollection"), []) => Lights,
        (
            D3D,
            "Device",
            ".ctor",
            INSTANCE,
            Void,
            [Int, Value(D3D, "DeviceType"), Type::NativeInt, Value(D3D, "CreateFlags"), Class(D3D, "PresentParameters")],
        ) => DeviceHandle,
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
        (D3D, "Device", "set_CurrentTexturePalette", INSTANCE, Void, [Int]) => SetCurrentPalette,
        (D3D, "Device", "get_CurrentTexturePalette", INSTANCE, Int, []) => GetCurrentPalette,
        (D3D, "Device", "add_DeviceReset", INSTANCE, Void, [EVENT]) => ResetHandler,
        (D3D, "Device", "get_DeviceCaps", INSTANCE, Value(D3D, "Caps"), []) => Caps,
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
        (D3D, "Device", "get_DepthStencilSurface", INSTANCE, Class(D3D, "Surface"), []) => GetDepth,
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
        (D3D, "Device", "get_RenderState", INSTANCE, Class(D3D, "RenderStateManager"), []) => {
            RenderState
        }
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
        _ => return None,
    })
}

fn render_state(key: Key<'_>) -> Option<Member> {
    Some(match key {
        (D3D, "RenderStateManager", "set_FillMode", INSTANCE, Void, [Value(D3D, "FillMode")]) => {
            FillMode
        }
        (D3D, "RenderStateManager", "set_DitherEnable", INSTANCE, Void, [Bool]) => Dither,
        (D3D, "RenderStateManager", "set_SpecularEnable", INSTANCE, Void, [Bool]) => Specular,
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
        (D3D, "RenderStateManager", "get_FogEnd", INSTANCE, Float, []) => GetFog(FogProperty::End),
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
        (D3D, "RenderStateManager", "set_Ambient", INSTANCE, Void, [COLOR]) => Ambient,
        (D3D, "RenderStateManager", "set_ZBufferEnable", INSTANCE, Void, [Bool]) => DepthTest,
        (D3D, "RenderStateManager", "set_TexturePerspective", INSTANCE, Void, [Bool]) => {
            TexturePerspective
        }
        (D3D, "RenderStateManager", "set_ZBufferWriteEnable", INSTANCE, Void, [Bool]) => DepthWrite,
        (D3D, "RenderStateManager", "set_AlphaBlendEnable", INSTANCE, Void, [Bool]) => BlendEnable,
        (D3D, "RenderStateManager", "set_AlphaTestEnable", INSTANCE, Void, [Bool]) => AlphaTest,
        (
            D3D,
            "RenderStateManager",
            "set_AlphaFunction",
            INSTANCE,
            Void,
            [Value(D3D, "Compare")],
        ) => AlphaFunction,
        (D3D, "RenderStateManager", "set_ReferenceAlpha", INSTANCE, Void, [Int]) => ReferenceAlpha,
        (D3D, "RenderStateManager", "set_SourceBlend", INSTANCE, Void, [Value(D3D, "Blend")]) => {
            SourceBlend
        }
        (
            D3D,
            "RenderStateManager",
            "set_DestinationBlend",
            INSTANCE,
            Void,
            [Value(D3D, "Blend")],
        ) => DestinationBlend,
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
        (D3D, "RenderStateManager", "set_CullMode", INSTANCE, Void, [Value(D3D, "Cull")]) => Cull,
        (D3D, "RenderStateManager", "set_Lighting", INSTANCE, Void, [Bool]) => Lighting,
        _ => return None,
    })
}

fn sprites_and_fonts(key: Key<'_>) -> Option<Member> {
    Some(match key {
        (D3D, "FontDescription", name, INSTANCE, Void, [ty]) => FontProperty(match (name, ty) {
            ("set_FaceName", Type::Text) => F::FaceName,
            ("set_Height", Int) => F::Height,
            ("set_Width", Int) => F::Width,
            ("set_Weight", Value(D3D, "FontWeight")) => F::Weight,
            ("set_CharSet", Value(D3D, "CharacterSet")) => F::CharSet,
            ("set_OutputPrecision", Value(D3D, "Precision")) => F::OutputPrecision,
            ("set_PitchAndFamily", Value(D3D, "PitchAndFamily")) => F::PitchAndFamily,
            ("set_Quality", Value(D3D, "FontQuality")) => F::Quality,
            _ => return None,
        }),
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
        (
            D3D,
            "Font",
            "MeasureString",
            INSTANCE,
            Value("System.Drawing", "Rectangle"),
            [Class(D3D, "Sprite"), Type::Text, Type::RefValue("System.Drawing", "Rectangle"), Value(D3D, "DrawTextFormat")],
        ) => Measure,
        _ => return None,
    })
}

fn geometry(key: Key<'_>) -> Option<Member> {
    Some(match key {
        (DX, "Vector3", name, FIELD, Float, []) => {
            VectorAxis(["X", "Y", "Z"].iter().position(|&n| n == name)?)
        }
        (DX, "Matrix", "get_Identity", STATIC, MATRIX, []) => Identity,
        (DX, "Matrix", "op_Multiply" | "Multiply", STATIC, MATRIX, [MATRIX, MATRIX]) => Multiply,
        (DX, "Matrix", "Invert", STATIC, MATRIX, [MATRIX]) => Invert,
        (DX, "Matrix", "Translation", STATIC, MATRIX, [Float, Float, Float]) => Translation,
        (DX, "Matrix", "RotationX", STATIC, MATRIX, [Float]) => RotationX,
        (DX, "Matrix", "RotationZ", STATIC, MATRIX, [Float]) => RotationZ,
        (
            DX,
            "Vector3",
            "op_UnaryNegation",
            STATIC,
            Value(DX, "Vector3"),
            [Value(DX, "Vector3")],
        ) => NegateVector,
        (DX, "Matrix", "Translation", STATIC, MATRIX, [Value(DX, "Vector3")]) => TranslateVector,
        (D3D, "Transforms", "get_View", INSTANCE, MATRIX, []) => GetView,
        (DX, "Vector3", "Subtract", STATIC, VECTOR, [VECTOR, VECTOR]) => Subtract,
        (DX, "Matrix", field, FIELD, Float, []) => {
            MatrixElement(12 + ["M41", "M42", "M43"].iter().position(|&n| n == field)?)
        }
        (DX, "Matrix", "RotationAxis", STATIC, MATRIX, [VECTOR, Float]) => RotationAxis,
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

fn meshes(key: Key<'_>) -> Option<Member> {
    Some(match key {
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
        (D3D, "Mesh", "LockAttributeBuffer", INSTANCE, STREAM, [LOCK]) => Mesh(M::LockAttributes),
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
        (D3D, "BaseMesh", "get_NumberVertices", INSTANCE, Int, []) => Mesh(M::VertexCount),
        (D3D, "BaseMesh", "get_VertexFormat", INSTANCE, Value(D3D, "VertexFormats"), []) => {
            Mesh(M::VertexFormat)
        }
        _ => return None,
    })
}

fn presentation(key: Key<'_>) -> Option<Member> {
    Some(match key {
        (D3D, "PresentParameters", "get_BackBufferWidth", INSTANCE, Int, []) => Width,
        (D3D, "PresentParameters", "get_BackBufferHeight", INSTANCE, Int, []) => Height,
        (
            D3D,
            "DisplayModeCollection",
            "GetEnumerator",
            INSTANCE,
            Class("System.Collections", "IEnumerator"),
            [],
        ) => ModeEnumerator,
        (D3D, "DisplayMode", "get_Width", INSTANCE, Int, []) => ModeWidth,
        (D3D, "DisplayMode", "get_Height", INSTANCE, Int, []) => ModeHeight,
        (D3D, "DisplayMode", "get_RefreshRate", INSTANCE, Int, []) => ModeRefresh,
        (D3D, "DisplayMode", "get_Format", INSTANCE, Value(D3D, "Format"), []) => ModeFormat,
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
        _ => return None,
    })
}

fn capabilities(key: Key<'_>) -> Option<Member> {
    Some(match key {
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
        (D3D, "Caps", "get_MaxTextureBlendStages", INSTANCE, Int, []) => MaxTextureBlendStages,
        (D3D, "Caps", "get_MaxSimultaneousTextures", INSTANCE, Int, []) => MaxSimultaneousTextures,
        (D3D, "Caps", "get_AdapterOrdinal", INSTANCE, Int, []) => AdapterOrdinal,
        (D3D, "Caps", "get_DeviceCaps", INSTANCE, Value(D3D, "DeviceCaps"), []) => HardwareCaps,
        (D3D, "DeviceCaps", "get_SupportsHardwareRasterization", INSTANCE, Bool, []) => {
            HardwareRasterization
        }
        (D3D, "DeviceCaps", "get_SupportsHardwareTransformAndLight", INSTANCE, Bool, []) => {
            HardwareLighting
        }
        (D3D, "Caps", "get_SurfaceCaps", INSTANCE, Value(D3D, "SurfaceCaps"), []) => SurfaceCaps,
        (D3D, "SurfaceCaps", "get_SupportsVidVertexBuffer", INSTANCE, Bool, []) => {
            VideoVertexBuffer
        }
        (D3D, "SurfaceCaps", "get_SupportsVidIndexBuffer", INSTANCE, Bool, []) => VideoIndexBuffer,
        (D3D, "Caps", "get_AlphaCompareCaps", INSTANCE, Value(D3D, "ComparisonCaps"), []) => {
            ComparisonCaps
        }
        (D3D, "ComparisonCaps", getter, INSTANCE, Bool, []) => {
            let name = getter.strip_prefix("get_")?;
            AlphaComparison(ALPHA_COMPARISONS.iter().position(|&n| n == name)?)
        }
        _ => return None,
    })
}

fn material(key: Key<'_>) -> Option<Member> {
    Some(match key {
        (D3D, "Material", "get_Diffuse", INSTANCE, COLOR, []) => Diffuse,
        (D3D, "ColorValue", ".ctor", INSTANCE, Void, [Float, Float, Float, Float]) => ColorValue,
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
        (D3D, "Material", "set_Diffuse", INSTANCE, Void, [COLOR]) => {
            MaterialField(MaterialProperty::Diffuse)
        }
        (D3D, "Material", "set_Ambient", INSTANCE, Void, [COLOR]) => {
            MaterialField(MaterialProperty::Ambient)
        }
        (D3D, "Material", "set_Specular", INSTANCE, Void, [COLOR]) => {
            MaterialField(MaterialProperty::Specular)
        }
        _ => return None,
    })
}

fn vertex_fields(key: Key<'_>) -> Option<Member> {
    Some(match key {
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
        (D3D, "CustomVertex.PositionColored", "Color", FIELD, Int, []) => {
            Color(Layout::PositionColored, 3)
        }
        (D3D, "CustomVertex.PositionNormalColored", "Color", FIELD, Int, []) => {
            Color(Layout::PositionNormalColored, 6)
        }
        _ => return None,
    })
}

fn adapters(key: Key<'_>) -> Option<Member> {
    Some(match key {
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
        (D3D, "AdapterDetails", "get_DriverVersion", INSTANCE, Class("System", "Version"), []) => {
            DriverVersion
        }
        (D3D, "AdapterDetails", "get_Revision", INSTANCE, Int, []) => Revision,
        (D3D, "AdapterDetails", "get_SubSystemId", INSTANCE, Int, []) => SubSystemId,
        (D3D, "Manager", "get_Adapters", STATIC, Class(D3D, "AdapterListCollection"), []) => {
            Adapters
        }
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
        (D3D, "AdapterDetails", "get_DeviceIdentifier", INSTANCE, Value("System", "Guid"), []) => {
            Identifier
        }
        (D3D, "AdapterDetails", "get_DriverName", INSTANCE, Type::Text, []) => DriverName,
        (D3D, "AdapterDetails", "get_VendorId", INSTANCE, Int, []) => VendorId,
        _ => return None,
    })
}

fn lighting(key: Key<'_>) -> Option<Member> {
    Some(match key {
        (D3D, "LightsCollection", "get_Item", INSTANCE, Class(D3D, "Light"), [Int]) => LightItem,
        (D3D, "Light", "get_Type", INSTANCE, Value(D3D, "LightType"), []) => Light(L::GetType),
        (D3D, "Light", "set_Type", INSTANCE, Void, [Value(D3D, "LightType")]) => Light(L::SetType),
        (D3D, "Light", "get_Enabled", INSTANCE, Bool, []) => Light(L::GetEnabled),
        (D3D, "Light", "set_Enabled", INSTANCE, Void, [Bool]) => Light(L::SetEnabled),
        (D3D, "Light", "get_Range", INSTANCE, Float, []) => Light(L::GetRange),
        (D3D, "Light", "set_Range", INSTANCE, Void, [Float]) => Light(L::SetRange),
        (D3D, "Light", "get_Position", INSTANCE, VECTOR, []) => Light(L::GetPosition),
        (D3D, "Light", "set_Position", INSTANCE, Void, [VECTOR]) => Light(L::SetPosition),
        (D3D, "Light", "get_Direction", INSTANCE, VECTOR, []) => Light(L::GetDirection),
        (D3D, "Light", "set_Direction", INSTANCE, Void, [VECTOR]) => Light(L::SetDirection),
        (D3D, "Light", "get_Attenuation0", INSTANCE, Float, []) => Light(L::GetAttenuation(0)),
        (D3D, "Light", "set_Attenuation0", INSTANCE, Void, [Float]) => Light(L::SetAttenuation(0)),
        (D3D, "Light", "get_Attenuation1", INSTANCE, Float, []) => Light(L::GetAttenuation(1)),
        (D3D, "Light", "set_Attenuation1", INSTANCE, Void, [Float]) => Light(L::SetAttenuation(1)),
        (D3D, "Light", "get_Attenuation2", INSTANCE, Float, []) => Light(L::GetAttenuation(2)),
        (D3D, "Light", "set_Attenuation2", INSTANCE, Void, [Float]) => Light(L::SetAttenuation(2)),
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
        _ => return None,
    })
}

fn textures(key: Key<'_>) -> Option<Member> {
    Some(match key {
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
            D3D,
            "PaletteEntry",
            ".ctor",
            INSTANCE,
            Void,
            [Type::Byte, Type::Byte, Type::Byte, Type::Byte],
        ) => PaletteEntry,
        (
            D3D,
            "TextureLoader",
            "FromStream",
            STATIC,
            Class(D3D, "Texture"),
            [Class(D3D, "Device"), Class("System.IO", "Stream")],
        ) => FromStream,
        (D3D, "Texture", "GetSurfaceLevel", INSTANCE, Class(D3D, "Surface"), [Int]) => {
            GetSurfaceLevel
        }
        _ => return None,
    })
}

fn texture_stages(key: Key<'_>) -> Option<Member> {
    Some(match key {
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
        (D3D, "TextureStateManager", name, INSTANCE, ret, args) => {
            return stage_member(name, ret, args)
        }
        (
            D3D,
            "TextureStateManagerCollection",
            "get_Item",
            INSTANCE,
            Class(D3D, "TextureStateManager"),
            [Int],
        ) => TextureStage,
        _ => return None,
    })
}
