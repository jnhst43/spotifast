//! Frosted glass for the floating player bar: the page under it, blurred so
//! its words are gone and only their colours mix, as under Spotify's bar.
//!
//! egui has no backdrop blur, so the bar asks the GL painter for one. A paint
//! callback, drawn before the card, copies the pixels under the bar into a
//! texture, lets the GPU shrink it into mipmaps, and draws a small level back
//! over the card's rounded shape. That is one copy, one mipmap pass and one
//! quad a frame, with no extra render target.
//!
//! It needs GLSL 1.30 or OpenGL ES 3.0 for `textureLod` and `gl_VertexID`.
//! Older GL, and frames drawn without GL such as tests, get no blur, and
//! [`working`] tells the bar to paint its card opaque instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use egui::Rect;

/// Whether the last blur drew, so the card knows to let it show through.
static WORKS: AtomicBool = AtomicBool::new(false);

/// The GL objects, made on first use in the window's context.
static STATE: Mutex<Option<Blur>> = Mutex::new(None);

/// How far the colours run into each other, in points.
const BLUR_POINTS: f32 = 22.0;

/// Whether the frosted backdrop drew in the last frame.
pub fn working() -> bool {
    WORKS.load(Ordering::Relaxed)
}

/// Draws the page under `area` blurred into `card`, a rounded rect with
/// corners of `radius` points, before anything else `painter` draws there.
pub fn backdrop(painter: &egui::Painter, area: Rect, card: Rect, radius: f32) {
    let callback = egui_glow::CallbackFn::new(move |info, glow_painter| {
        // SAFETY: the painter calls back on the thread that owns its GL
        // context, with that context current, and restores its own state
        // afterwards.
        let drew = unsafe { draw(glow_painter.gl(), &info, card, radius) };
        WORKS.store(drew, Ordering::Relaxed);
    });
    painter.add(egui::PaintCallback {
        rect: area,
        callback: Arc::new(callback),
    });
}

struct Blur {
    /// Which GL context the objects belong to; a window made again gets a
    /// new context, and new objects.
    context: usize,
    program: glow::Program,
    vertices: glow::VertexArray,
    texture: glow::Texture,
    size: (i32, i32),
    picture: Option<glow::UniformLocation>,
    level: Option<glow::UniformLocation>,
    extent: Option<glow::UniformLocation>,
    shape: Option<glow::UniformLocation>,
    corner: Option<glow::UniformLocation>,
}

unsafe fn draw(
    gl: &Arc<glow::Context>,
    info: &egui::PaintCallbackInfo,
    card: Rect,
    radius: f32,
) -> bool {
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let context = Arc::as_ptr(gl) as usize;
    if state.as_ref().is_none_or(|blur| blur.context != context) {
        // A dead context's objects went with it.
        *state = unsafe { Blur::new(gl, context) };
    }
    let Some(blur) = state.as_mut() else {
        return false;
    };
    let view = info.viewport_in_pixels();
    if view.width_px <= 0 || view.height_px <= 0 {
        return true;
    }
    let ppp = info.pixels_per_point;
    let area = info.viewport;
    // The card in the copied picture's pixels, from its bottom left.
    let shape = [
        (card.left() - area.left()) * ppp,
        (area.bottom() - card.bottom()) * ppp,
        (card.right() - area.left()) * ppp,
        (area.bottom() - card.top()) * ppp,
    ];
    unsafe {
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(blur.texture));
        if blur.size != (view.width_px, view.height_px) {
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                view.width_px,
                view.height_px,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            blur.size = (view.width_px, view.height_px);
        }
        gl.copy_tex_sub_image_2d(
            glow::TEXTURE_2D,
            0,
            0,
            0,
            view.left_px,
            view.from_bottom_px,
            view.width_px,
            view.height_px,
        );
        gl.generate_mipmap(glow::TEXTURE_2D);
        gl.use_program(Some(blur.program));
        gl.uniform_1_i32(blur.picture.as_ref(), 0);
        gl.uniform_1_f32(blur.level.as_ref(), (BLUR_POINTS * ppp).max(1.0).log2());
        gl.uniform_2_f32(
            blur.extent.as_ref(),
            view.width_px as f32,
            view.height_px as f32,
        );
        gl.uniform_4_f32(blur.shape.as_ref(), shape[0], shape[1], shape[2], shape[3]);
        gl.uniform_1_f32(blur.corner.as_ref(), radius * ppp);
        gl.bind_vertex_array(Some(blur.vertices));
        gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        gl.bind_vertex_array(None);
    }
    true
}

impl Blur {
    unsafe fn new(gl: &glow::Context, context: usize) -> Option<Self> {
        let version = egui_glow::ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            return None;
        }
        let head = format!(
            "{}{}",
            version.version_declaration(),
            if version.is_embedded() {
                "precision mediump float;\n"
            } else {
                ""
            }
        );
        unsafe {
            let program = gl.create_program().ok()?;
            let mut shaders = Vec::new();
            for (kind, body) in [
                (glow::VERTEX_SHADER, VERTEX),
                (glow::FRAGMENT_SHADER, FRAGMENT),
            ] {
                let shader = gl.create_shader(kind).ok()?;
                gl.shader_source(shader, &format!("{head}{body}"));
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    log::warn!(
                        "the player bar's blur did not compile: {}",
                        gl.get_shader_info_log(shader)
                    );
                    return None;
                }
                gl.attach_shader(program, shader);
                shaders.push(shader);
            }
            gl.link_program(program);
            for shader in shaders {
                gl.detach_shader(program, shader);
                gl.delete_shader(shader);
            }
            if !gl.get_program_link_status(program) {
                log::warn!(
                    "the player bar's blur did not link: {}",
                    gl.get_program_info_log(program)
                );
                return None;
            }
            let vertices = gl.create_vertex_array().ok()?;
            let texture = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            for (name, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
            }
            Some(Self {
                context,
                program,
                vertices,
                texture,
                size: (0, 0),
                picture: gl.get_uniform_location(program, "u_picture"),
                level: gl.get_uniform_location(program, "u_level"),
                extent: gl.get_uniform_location(program, "u_extent"),
                shape: gl.get_uniform_location(program, "u_shape"),
                corner: gl.get_uniform_location(program, "u_corner"),
            })
        }
    }
}

/// A quad over the whole callback, its corners from the vertex number.
const VERTEX: &str = r"
out vec2 v_at;
void main() {
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    v_at = corner;
    gl_Position = vec4(corner * 2.0 - 1.0, 0.0, 1.0);
}
";

/// A small mipmap level, softened by four more taps around it, inside the
/// card's rounded shape with a smooth edge. Premultiplied, as egui blends.
const FRAGMENT: &str = r"
uniform sampler2D u_picture;
uniform float u_level;
uniform vec2 u_extent;
uniform vec4 u_shape;
uniform float u_corner;
in vec2 v_at;
out vec4 f_color;
void main() {
    vec2 px = v_at * u_extent;
    vec2 centre = (u_shape.xy + u_shape.zw) * 0.5;
    vec2 inner = (u_shape.zw - u_shape.xy) * 0.5 - vec2(u_corner);
    vec2 q = abs(px - centre) - inner;
    float outside = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - u_corner;
    float cover = clamp(0.5 - outside, 0.0, 1.0);
    if (cover <= 0.0) {
        discard;
    }
    vec2 reach = exp2(u_level) * 0.5 / u_extent;
    vec3 mixed = textureLod(u_picture, v_at, u_level).rgb * 0.4
        + textureLod(u_picture, v_at + vec2(reach.x, reach.y), u_level).rgb * 0.15
        + textureLod(u_picture, v_at + vec2(-reach.x, reach.y), u_level).rgb * 0.15
        + textureLod(u_picture, v_at + vec2(reach.x, -reach.y), u_level).rgb * 0.15
        + textureLod(u_picture, v_at + vec2(-reach.x, -reach.y), u_level).rgb * 0.15;
    f_color = vec4(mixed, 1.0) * cover;
}
";
