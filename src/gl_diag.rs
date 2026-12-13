//! Logs what the OpenGL context the overlay draws with will and won't do, for when the overlay
//! draws nothing and says nothing. The OpenGL version always goes in `swQolSuite.log`; the
//! rest (shader tests, the state the game leaves at swap time) runs only when the user asks for
//! it with `swqol-opengl-debug.txt`, and goes in that file (see [`crate::log`]). Called on the
//! game's render thread, with its context current. Nothing game-specific.

use std::ffi::{c_char, c_void, CStr};
use std::fmt::Write as _;

use hudhook::windows::core::PCSTR;
use hudhook::windows::Win32::Graphics::OpenGL::{
    glGetError, glGetIntegerv, glGetString, glIsEnabled, wglGetProcAddress, GL_RENDERER, GL_VERSION,
};

use crate::log;

const GL_SHADING_LANGUAGE_VERSION: u32 = 0x8B8C;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_INFO_LOG_LENGTH: u32 = 0x8B84;
const GL_CURRENT_PROGRAM: u32 = 0x8B8D;
const GL_CONTEXT_PROFILE_MASK: u32 = 0x9126;
const GL_DRAW_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
const GL_DRAW_BUFFER: u32 = 0x0C01;
const GL_PIXEL_UNPACK_BUFFER_BINDING: u32 = 0x88EF;
const GL_UNPACK_ROW_LENGTH: u32 = 0x0CF2;
const GL_UNPACK_SKIP_ROWS: u32 = 0x0CF3;
const GL_UNPACK_SKIP_PIXELS: u32 = 0x0CF4;
const GL_UNPACK_ALIGNMENT: u32 = 0x0CF5;
const GL_COLOR_WRITEMASK: u32 = 0x0C23;
const GL_VIEWPORT: u32 = 0x0BA2;
const GL_FRAMEBUFFER_SRGB: u32 = 0x8DB9;
const GL_RASTERIZER_DISCARD: u32 = 0x8C89;
const GL_PRIMITIVE_RESTART: u32 = 0x8F9D;
const GL_CLIP_DISTANCE0: u32 = 0x3000;

/// hudhook 0.7.1's overlay shaders, word for word, then the same in newer GLSL versions.
const VERTEX_BODY: &str = "
    uniform mat4 projection_matrix;
    in vec2 position;
    in vec4 color;
    in vec2 uv;

    out vec2 frag_uv;
    out vec4 frag_color;

    void main() {
        frag_uv = uv;
        frag_color = color;
        gl_Position = projection_matrix * vec4(position.xy, 0.0, 1.0);
    }
";
const FRAGMENT_BODY: &str = "
    uniform sampler2D tex;
    in vec2 frag_uv;
    in vec4 frag_color;
    out vec4 out_color;

    void main() {
        out_color = frag_color * texture(tex, frag_uv.st);
    }
";
const VERSIONS: [&str; 5] = ["130", "140", "150", "330 core", "410 core"];

type CreateShader = unsafe extern "system" fn(u32) -> u32;
type ShaderSource = unsafe extern "system" fn(u32, i32, *const *const c_char, *const i32);
type CompileShader = unsafe extern "system" fn(u32);
type GetIv = unsafe extern "system" fn(u32, u32, *mut i32);
type GetInfoLog = unsafe extern "system" fn(u32, i32, *mut i32, *mut c_char);
type DeleteObject = unsafe extern "system" fn(u32);
type CreateProgram = unsafe extern "system" fn() -> u32;
type AttachShader = unsafe extern "system" fn(u32, u32);
type LinkProgram = unsafe extern "system" fn(u32);

struct Gl {
    create_shader: CreateShader,
    shader_source: ShaderSource,
    compile_shader: CompileShader,
    get_shader_iv: GetIv,
    get_shader_info_log: GetInfoLog,
    delete_shader: DeleteObject,
    create_program: CreateProgram,
    attach_shader: AttachShader,
    link_program: LinkProgram,
    get_program_iv: GetIv,
    get_program_info_log: GetInfoLog,
    delete_program: DeleteObject,
}

/// `name`'s address in the current context, or `None` (wglGetProcAddress may also return 1, 2,
/// 3 or -1 for "not found").
fn proc(name: &CStr) -> Option<*const c_void> {
    // SAFETY: `name` is NUL-terminated.
    let addr = unsafe { wglGetProcAddress(PCSTR(name.as_ptr().cast())) }? as usize;
    (addr > 3 && addr != usize::MAX).then_some(addr as *const c_void)
}

impl Gl {
    fn load() -> Option<Self> {
        // SAFETY: each pointer is the GL entry point of that name, whose signature is the
        // type it is transmuted to.
        unsafe {
            Some(Self {
                create_shader: std::mem::transmute::<*const c_void, CreateShader>(proc(c"glCreateShader")?),
                shader_source: std::mem::transmute::<*const c_void, ShaderSource>(proc(c"glShaderSource")?),
                compile_shader: std::mem::transmute::<*const c_void, CompileShader>(proc(c"glCompileShader")?),
                get_shader_iv: std::mem::transmute::<*const c_void, GetIv>(proc(c"glGetShaderiv")?),
                get_shader_info_log: std::mem::transmute::<*const c_void, GetInfoLog>(proc(c"glGetShaderInfoLog")?),
                delete_shader: std::mem::transmute::<*const c_void, DeleteObject>(proc(c"glDeleteShader")?),
                create_program: std::mem::transmute::<*const c_void, CreateProgram>(proc(c"glCreateProgram")?),
                attach_shader: std::mem::transmute::<*const c_void, AttachShader>(proc(c"glAttachShader")?),
                link_program: std::mem::transmute::<*const c_void, LinkProgram>(proc(c"glLinkProgram")?),
                get_program_iv: std::mem::transmute::<*const c_void, GetIv>(proc(c"glGetProgramiv")?),
                get_program_info_log: std::mem::transmute::<*const c_void, GetInfoLog>(proc(c"glGetProgramInfoLog")?),
                delete_program: std::mem::transmute::<*const c_void, DeleteObject>(proc(c"glDeleteProgram")?),
            })
        }
    }

    /// Compiles `source`; the shader (0 on failure to create one) and its status line.
    fn compile(&self, kind: u32, source: &str) -> (u32, String) {
        // SAFETY: GL calls with the context current; the source pointer and length describe
        // `source`, and the log buffer is as long as said.
        unsafe {
            let shader = (self.create_shader)(kind);
            if shader == 0 {
                return (0, "glCreateShader failed".to_owned());
            }
            let ptr = source.as_ptr().cast::<c_char>();
            let len = i32::try_from(source.len()).unwrap_or(i32::MAX);
            (self.shader_source)(shader, 1, &raw const ptr, &raw const len);
            (self.compile_shader)(shader);
            let mut ok = 0;
            (self.get_shader_iv)(shader, GL_COMPILE_STATUS, &raw mut ok);
            let info = info_log(shader, self.get_shader_iv, self.get_shader_info_log);
            (shader, if ok != 0 { format!("ok{info}") } else { format!("FAILED{info}") })
        }
    }

    /// Compiles and links the overlay's shaders with `#version {version}`, and a NUL at the end
    /// of the source (inside the length given) if `nul`, as hudhook 0.7.1 passed them.
    fn try_version(&self, version: &str, nul: bool) -> String {
        let end = if nul { "\0" } else { "" };
        let (vs, vs_status) = self.compile(GL_VERTEX_SHADER, &format!("#version {version}\n{VERTEX_BODY}{end}"));
        let (fs, fs_status) = self.compile(GL_FRAGMENT_SHADER, &format!("#version {version}\n{FRAGMENT_BODY}{end}"));
        let with = if nul { " with a NUL in the length" } else { "" };
        let mut text = format!("GLSL #version {version}{with}: vertex {vs_status}; fragment {fs_status}");
        // SAFETY: GL calls with the context current, on objects made here.
        unsafe {
            if vs != 0 && fs != 0 {
                let program = (self.create_program)();
                (self.attach_shader)(program, vs);
                (self.attach_shader)(program, fs);
                (self.link_program)(program);
                let mut ok = 0;
                (self.get_program_iv)(program, GL_LINK_STATUS, &raw mut ok);
                let info = info_log(program, self.get_program_iv, self.get_program_info_log);
                let _ = write!(text, "; link {}{info}", if ok != 0 { "ok" } else { "FAILED" });
                (self.delete_program)(program);
            }
            if vs != 0 {
                (self.delete_shader)(vs);
            }
            if fs != 0 {
                (self.delete_shader)(fs);
            }
        }
        text
    }
}

/// `: <log>` for a shader or program with a non-empty info log, else nothing.
unsafe fn info_log(object: u32, get_iv: GetIv, get_log: GetInfoLog) -> String {
    let mut len = 0;
    get_iv(object, GL_INFO_LOG_LENGTH, &raw mut len);
    let Ok(cap) = usize::try_from(len) else { return String::new() };
    if cap <= 1 {
        return String::new();
    }
    let cap = cap.min(4096);
    let mut buf = vec![0u8; cap];
    let mut written = 0;
    get_log(object, i32::try_from(cap).unwrap_or(0), &raw mut written, buf.as_mut_ptr().cast());
    let written = usize::try_from(written).unwrap_or(0).min(cap);
    let text = String::from_utf8_lossy(&buf[..written]);
    format!(": {}", text.trim().replace('\n', " | "))
}

fn string(name: u32) -> String {
    // SAFETY: glGetString returns null or a NUL-terminated string owned by the driver.
    let p = unsafe { glGetString(name) };
    if p.is_null() {
        "?".to_owned()
    } else {
        // SAFETY: as above, non-null.
        unsafe { CStr::from_ptr(p.cast()) }.to_string_lossy().into_owned()
    }
}

fn ints<const N: usize>(name: u32) -> [i32; N] {
    // room for the largest query, whatever N is
    let mut out = [0i32; 16];
    // SAFETY: `out` is large enough for any of the queries made here.
    unsafe { glGetIntegerv(name, out.as_mut_ptr()) };
    let mut result = [0; N];
    result.copy_from_slice(&out[..N]);
    result
}

fn enabled(cap: u32) -> bool {
    // SAFETY: a plain query.
    unsafe { glIsEnabled(cap) != 0 }
}

/// The GL errors pending, oldest first (at most 8).
fn errors() -> Vec<String> {
    let mut found = Vec::new();
    for _ in 0..8 {
        // SAFETY: a plain query.
        let e = unsafe { glGetError() };
        if e == 0 {
            break;
        }
        found.push(format!("{e:#06x}"));
    }
    found
}

/// The context; with OpenGL debugging on, also whether the overlay's shaders compile in it.
/// Once, on the first frame.
pub fn log_context() {
    let context = format!(
        "OpenGL {} ({}), GLSL {}, profile mask {:#x}",
        string(GL_VERSION),
        string(GL_RENDERER),
        string(GL_SHADING_LANGUAGE_VERSION),
        ints::<1>(GL_CONTEXT_PROFILE_MASK)[0],
    );
    log::line(&format!("Overlay starting on the first hooked frame: {context}"));
    if !log::gl_debug() {
        return;
    }
    log::gl_line(&context);
    let pending = errors();
    let Some(gl) = Gl::load() else {
        log::gl_line("Couldn't load the GL shader functions to test the overlay's shaders");
        return;
    };
    for version in VERSIONS {
        log::gl_line(&gl.try_version(version, false));
    }
    log::gl_line(&gl.try_version(VERSIONS[0], true));
    let after = errors();
    log::gl_line(&format!("GL errors before the shader test: {pending:?}; after: {after:?}"));
}

/// The state the game leaves when it swaps buffers, which hudhook draws on top of without
/// resetting. For the first few frames, with OpenGL debugging on.
pub fn log_frame_state(frame: u32, display_size: [f32; 2]) {
    if !log::gl_debug() {
        return;
    }
    let errors = errors();
    let [r, g, b, a] = ints::<4>(GL_COLOR_WRITEMASK);
    log::gl_line(&format!(
        "frame {frame}: display {}x{}, viewport {:?}, draw fb {}, draw buffer {:#x}, program {}, \
         unpack buffer {}, unpack row/skip rows/skip px/align {}/{}/{}/{}, colour mask {r}{g}{b}{a}, \
         sRGB {}, rasterizer discard {}, primitive restart {}, clip distance 0 {}, pending GL errors {errors:?}",
        display_size[0],
        display_size[1],
        ints::<4>(GL_VIEWPORT),
        ints::<1>(GL_DRAW_FRAMEBUFFER_BINDING)[0],
        ints::<1>(GL_DRAW_BUFFER)[0],
        ints::<1>(GL_CURRENT_PROGRAM)[0],
        ints::<1>(GL_PIXEL_UNPACK_BUFFER_BINDING)[0],
        ints::<1>(GL_UNPACK_ROW_LENGTH)[0],
        ints::<1>(GL_UNPACK_SKIP_ROWS)[0],
        ints::<1>(GL_UNPACK_SKIP_PIXELS)[0],
        ints::<1>(GL_UNPACK_ALIGNMENT)[0],
        enabled(GL_FRAMEBUFFER_SRGB),
        enabled(GL_RASTERIZER_DISCARD),
        enabled(GL_PRIMITIVE_RESTART),
        enabled(GL_CLIP_DISTANCE0),
    ));
}
