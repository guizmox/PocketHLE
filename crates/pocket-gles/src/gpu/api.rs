//! GL symbol signatures and fallback names, in driver lookup order.
use super::{c_char, c_void, Host};
use std::ffi::CStr;

fn lookup(mut load: impl FnMut(&CStr) -> *mut c_void, names: &[&CStr]) -> Option<*mut c_void> {
    names.iter().map(|name| load(name)).find(|p| !p.is_null())
}

// Each field and its cast share one explicit ABI. A missing optional
// extension must remain None, even on drivers exposing other extensions.
macro_rules! gl_api {
    (@type optional $ty:ty) => { Option<$ty> };
    (@type required $ty:ty) => { $ty };
    (@load optional $ptr:expr, $name:literal) => { $ptr };
    (@load required $ptr:expr, $name:literal) => {
        $ptr.ok_or_else(|| format!("driver lacks {}", $name.to_string_lossy()))?
    };
    ($( $kind:ident $field:ident : $ty:ty, [$primary:literal $(,$alias:literal)*] ),* $(,)?) => {
        #[allow(non_snake_case)]
        pub(super) struct Gl {
            $(pub(super) $field: gl_api!(@type $kind $ty),)*
        }
        impl Gl {
            pub(super) unsafe fn load(host:&Host) -> Result<Self,String> {
                Ok(Self {
                    $($field: {
                        // SAFETY: Host returns addresses for the active context.
                        // Every alias must have the declared core ABI.
                        let ptr = lookup(|n| host.load(n), &[$primary $(,$alias)*])
                            .map(|p| std::mem::transmute::<*mut c_void, $ty>(p));
                        gl_api!(@load $kind ptr, $primary)
                    },)*
                })
            }
        }
    };
}

gl_api! {
    optional CopyTexSubImage2D: unsafe extern "system" fn(u32, i32, i32, i32, i32, i32, i32, i32), [c"glCopyTexSubImage2D"],
    required CopyTexImage2D: unsafe extern "system" fn(u32, i32, u32, i32, i32, i32, i32, i32), [c"glCopyTexImage2D"],
    optional CompressedTexImage2D: unsafe extern "system" fn(u32, i32, u32, i32, i32, i32, i32, *const c_void), [c"glCompressedTexImage2D", c"glCompressedTexImage2DARB"],
    required GetString: unsafe extern "system" fn(u32) -> *const u8, [c"glGetString", c"glGetStringEXT"],
    required GetError: unsafe extern "system" fn() -> u32, [c"glGetError", c"glGetErrorEXT"],
    required Finish: unsafe extern "system" fn(), [c"glFinish"],
    required Flush: unsafe extern "system" fn(), [c"glFlush"],
    required GetFloatv: unsafe extern "system" fn(u32, *mut f32), [c"glGetFloatv"],
    required LineWidth: unsafe extern "system" fn(f32), [c"glLineWidth"],
    required GetIntegerv: unsafe extern "system" fn(u32, *mut i32), [c"glGetIntegerv", c"glGetIntegervEXT"],
    required CreateShader: unsafe extern "system" fn(u32) -> u32, [c"glCreateShader", c"glCreateShaderEXT"],
    required ShaderSource: unsafe extern "system" fn(u32, i32, *const *const c_char, *const i32), [c"glShaderSource", c"glShaderSourceEXT"],
    required CompileShader: unsafe extern "system" fn(u32), [c"glCompileShader", c"glCompileShaderEXT"],
    required GetShaderiv: unsafe extern "system" fn(u32, u32, *mut i32), [c"glGetShaderiv", c"glGetShaderivEXT"],
    required GetShaderInfoLog: unsafe extern "system" fn(u32, i32, *mut i32, *mut c_char), [c"glGetShaderInfoLog", c"glGetShaderInfoLogEXT"],
    required DeleteShader: unsafe extern "system" fn(u32), [c"glDeleteShader", c"glDeleteShaderEXT"],
    required CreateProgram: unsafe extern "system" fn() -> u32, [c"glCreateProgram", c"glCreateProgramEXT"],
    required AttachShader: unsafe extern "system" fn(u32, u32), [c"glAttachShader", c"glAttachShaderEXT"],
    required BindAttribLocation: unsafe extern "system" fn(u32, u32, *const c_char), [c"glBindAttribLocation", c"glBindAttribLocationEXT"],
    required LinkProgram: unsafe extern "system" fn(u32), [c"glLinkProgram", c"glLinkProgramEXT"],
    required GetProgramiv: unsafe extern "system" fn(u32, u32, *mut i32), [c"glGetProgramiv", c"glGetProgramivEXT"],
    required GetProgramInfoLog: unsafe extern "system" fn(u32, i32, *mut i32, *mut c_char), [c"glGetProgramInfoLog", c"glGetProgramInfoLogEXT"],
    required DeleteProgram: unsafe extern "system" fn(u32), [c"glDeleteProgram", c"glDeleteProgramEXT"],
    required UseProgram: unsafe extern "system" fn(u32), [c"glUseProgram", c"glUseProgramEXT"],
    required GetUniformLocation: unsafe extern "system" fn(u32, *const c_char) -> i32, [c"glGetUniformLocation", c"glGetUniformLocationEXT"],
    required Uniform1i: unsafe extern "system" fn(i32, i32), [c"glUniform1i", c"glUniform1iEXT"],
    required Uniform1f: unsafe extern "system" fn(i32, f32), [c"glUniform1f", c"glUniform1fEXT"],
    required Uniform2f: unsafe extern "system" fn(i32, f32, f32), [c"glUniform2f", c"glUniform2fEXT"],
    required UniformMatrix4fv: unsafe extern "system" fn(i32, i32, u8, *const f32), [c"glUniformMatrix4fv"],
    required Uniform4fv: unsafe extern "system" fn(i32, i32, *const f32), [c"glUniform4fv", c"glUniform4fvEXT"],
    required GenBuffers: unsafe extern "system" fn(i32, *mut u32), [c"glGenBuffers", c"glGenBuffersEXT"],
    required DeleteBuffers: unsafe extern "system" fn(i32, *const u32), [c"glDeleteBuffers", c"glDeleteBuffersEXT"],
    required BindBuffer: unsafe extern "system" fn(u32, u32), [c"glBindBuffer", c"glBindBufferEXT"],
    required BufferData: unsafe extern "system" fn(u32, isize, *const c_void, u32), [c"glBufferData", c"glBufferDataEXT"],
    required DisableVertexAttribArray: unsafe extern "system" fn(u32), [c"glDisableVertexAttribArray"],
    required EnableVertexAttribArray: unsafe extern "system" fn(u32), [c"glEnableVertexAttribArray", c"glEnableVertexAttribArrayEXT"],
    required VertexAttrib4fv: unsafe extern "system" fn(u32, *const f32), [c"glVertexAttrib4fv"],
    required VertexAttribPointer: unsafe extern "system" fn(u32, i32, u32, u8, i32, *const c_void), [c"glVertexAttribPointer", c"glVertexAttribPointerEXT"],
    required PolygonOffset: unsafe extern "system" fn(f32, f32), [c"glPolygonOffset"],
    required DrawElements: unsafe extern "system" fn(u32, i32, u32, *const c_void), [c"glDrawElements"],
    required DrawArrays: unsafe extern "system" fn(u32, i32, i32), [c"glDrawArrays", c"glDrawArraysEXT"],
    required GenFramebuffers: unsafe extern "system" fn(i32, *mut u32), [c"glGenFramebuffers", c"glGenFramebuffersEXT"],
    required DeleteFramebuffers: unsafe extern "system" fn(i32, *const u32), [c"glDeleteFramebuffers", c"glDeleteFramebuffersEXT"],
    required BindFramebuffer: unsafe extern "system" fn(u32, u32), [c"glBindFramebuffer", c"glBindFramebufferEXT"],
    required CheckFramebufferStatus: unsafe extern "system" fn(u32) -> u32, [c"glCheckFramebufferStatus", c"glCheckFramebufferStatusEXT"],
    required FramebufferTexture2D: unsafe extern "system" fn(u32, u32, u32, u32, i32), [c"glFramebufferTexture2D", c"glFramebufferTexture2DEXT"],
    required GenRenderbuffers: unsafe extern "system" fn(i32, *mut u32), [c"glGenRenderbuffers", c"glGenRenderbuffersEXT"],
    required DeleteRenderbuffers: unsafe extern "system" fn(i32, *const u32), [c"glDeleteRenderbuffers", c"glDeleteRenderbuffersEXT"],
    required BindRenderbuffer: unsafe extern "system" fn(u32, u32), [c"glBindRenderbuffer", c"glBindRenderbufferEXT"],
    required RenderbufferStorage: unsafe extern "system" fn(u32, u32, i32, i32), [c"glRenderbufferStorage", c"glRenderbufferStorageEXT"],
    required FramebufferRenderbuffer: unsafe extern "system" fn(u32, u32, u32, u32), [c"glFramebufferRenderbuffer", c"glFramebufferRenderbufferEXT"],
    required GenTextures: unsafe extern "system" fn(i32, *mut u32), [c"glGenTextures", c"glGenTexturesEXT"],
    required DeleteTextures: unsafe extern "system" fn(i32, *const u32), [c"glDeleteTextures", c"glDeleteTexturesEXT"],
    required BindTexture: unsafe extern "system" fn(u32, u32), [c"glBindTexture", c"glBindTextureEXT"],
    required TexImage2D: unsafe extern "system" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void), [c"glTexImage2D", c"glTexImage2DEXT"],
    required TexParameteri: unsafe extern "system" fn(u32, u32, i32), [c"glTexParameteri", c"glTexParameteriEXT"],
    required ActiveTexture: unsafe extern "system" fn(u32), [c"glActiveTexture", c"glActiveTextureEXT"],
    required PixelStorei: unsafe extern "system" fn(u32, i32), [c"glPixelStorei", c"glPixelStoreiEXT"],
    required Enable: unsafe extern "system" fn(u32), [c"glEnable", c"glEnableEXT"],
    required Disable: unsafe extern "system" fn(u32), [c"glDisable", c"glDisableEXT"],
    required Viewport: unsafe extern "system" fn(i32, i32, i32, i32), [c"glViewport", c"glViewportEXT"],
    required Scissor: unsafe extern "system" fn(i32, i32, i32, i32), [c"glScissor", c"glScissorEXT"],
    required DepthFunc: unsafe extern "system" fn(u32), [c"glDepthFunc", c"glDepthFuncEXT"],
    required DepthMask: unsafe extern "system" fn(u8), [c"glDepthMask", c"glDepthMaskEXT"],
    required BlendFunc: unsafe extern "system" fn(u32, u32), [c"glBlendFunc", c"glBlendFuncEXT"],
    required CullFace: unsafe extern "system" fn(u32), [c"glCullFace", c"glCullFaceEXT"],
    required FrontFace: unsafe extern "system" fn(u32), [c"glFrontFace", c"glFrontFaceEXT"],
    required ColorMask: unsafe extern "system" fn(u8, u8, u8, u8), [c"glColorMask", c"glColorMaskEXT"],
    required ClearColor: unsafe extern "system" fn(f32, f32, f32, f32), [c"glClearColor", c"glClearColorEXT"],
    required Clear: unsafe extern "system" fn(u32), [c"glClear", c"glClearEXT"],
    required ReadPixels: unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut c_void), [c"glReadPixels", c"glReadPixelsEXT"],
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lookup_stops_at_first_available_symbol() {
        let mut tried = Vec::new();
        let p = std::ptr::dangling_mut::<u8>().cast::<c_void>();
        let result = lookup(
            |n| {
                tried.push(n.to_owned());
                if n == c"ext" {
                    p
                } else {
                    std::ptr::null_mut()
                }
            },
            &[c"core", c"ext", c"other"],
        );
        assert_eq!(result, Some(p));
        assert_eq!(tried, [c"core".to_owned(), c"ext".to_owned()]);
        assert_eq!(lookup(|_| std::ptr::null_mut(), &[c"absent"]), None);
    }
}
