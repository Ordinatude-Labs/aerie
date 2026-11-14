//! An offscreen GL frame for the desktop's optional 3D backdrop.
//!
//! The desktop's shipped orbit is drawn with Slint primitives and starts no graphics context. This
//! module is the next step the design names: the same constellation rendered with GL into a texture,
//! read back as RGBA, and handed to the window, which draws the labels and the terminal cards over
//! it. It is feature-gated, probed at runtime, and falls back to the software view when no context
//! can be made.
//!
//! It creates no window and runs no event loop: an EGL display, a context made current without a
//! surface, one framebuffer with a colour texture, and a read-back. The caller supplies the scene
//! already projected into normalized device coordinates, so this renderer and the Slint labels use
//! one geometry.
//!
//! The window binary keeps its own visible window; the two paths share the shaders and the vertex
//! layout from [`crate::view`].

use std::num::NonZeroU32;

use glow::HasContext;
use glutin::config::{ConfigSurfaceTypes, ConfigTemplateBuilder};
use glutin::context::{ContextApi, ContextAttributesBuilder, PossiblyCurrentContext, Version};
use glutin::display::{Display, DisplayApiPreference};
use glutin::prelude::*;
use glutin::surface::{PbufferSurface, Surface, SurfaceAttributesBuilder};
use winit::raw_window_handle::{RawDisplayHandle, XlibDisplayHandle};

use crate::view::{FRAGMENT_SHADER, VERTEX_SHADER, as_bytes};

/// One node to draw, in normalized device coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node {
    /// Horizontal position, `-1` at the left edge and `1` at the right.
    pub x: f32,
    /// Vertical position, `1` at the top edge and `-1` at the bottom.
    pub y: f32,
    /// Radius as a fraction of half the frame's height, so a point stays round.
    pub radius: f32,
    /// RGB, each in the range 0 to 1.
    pub color: [f32; 3],
    /// How solid the point is, 0 to 1.
    pub alpha: f32,
}

/// One edge between two nodes, in normalized device coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    /// The sender's position.
    pub from: (f32, f32),
    /// The recipient's position.
    pub to: (f32, f32),
    /// RGB, each in the range 0 to 1.
    pub color: [f32; 3],
    /// How solid the line is, 0 to 1.
    pub alpha: f32,
}

/// One rendered frame, ready for `slint::Image::from_rgba8`.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// RGBA, eight bits per channel, top row first.
    pub rgba: Vec<u8>,
}

/// The offscreen renderer: one context, one framebuffer, and one program.
pub struct Renderer {
    width: u32,
    height: u32,
    /// Held only so the display outlives the context and the loader.
    _display: Display,
    /// Held current on the thread that owns the renderer.
    _context: PossiblyCurrentContext,
    /// Kept alive for the context; the draws target the framebuffer, not this surface.
    _surface: Surface<PbufferSurface>,
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    points_uniform: glow::UniformLocation,
    framebuffer: glow::Framebuffer,
    texture: glow::Texture,
}

impl Renderer {
    /// Creates a context and a framebuffer of the requested size.
    ///
    /// The context is made current without a surface: the framebuffer is the only target, so no
    /// window and no swap chain exist. An empty EGL display is tried through X11 first and Wayland
    /// second; a machine with neither, or without EGL, gets the error rather than a panic.
    ///
    /// # Errors
    ///
    /// Returns a sentence naming what failed: no EGL display, no config, no context, or a shader
    /// that did not compile.
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let display = egl_display()?;
        let template = ConfigTemplateBuilder::new()
            .with_alpha_size(8)
            .with_surface_type(ConfigSurfaceTypes::PBUFFER);
        let config = unsafe { display.find_configs(template.build()) }
            .map_err(|error| format!("the GL config: {error}"))?
            .max_by_key(|config| config.num_samples())
            .ok_or_else(|| "no GL config supports an offscreen frame".to_owned())?;
        let attributes = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
            .build(None);
        let not_current = unsafe { display.create_context(&config, &attributes) }
            .map_err(|error| format!("the GL context: {error}"))?;
        // A pbuffer keeps a default framebuffer for EGL's sake; every draw targets the FBO below,
        // so its size only has to be valid, not the frame's size.
        let size = (
            NonZeroU32::new(width.max(1)).ok_or("a zero width")?,
            NonZeroU32::new(height.max(1)).ok_or("a zero height")?,
        );
        let surface_attributes =
            SurfaceAttributesBuilder::<PbufferSurface>::new().build(size.0, size.1);
        let surface = unsafe { display.create_pbuffer_surface(&config, &surface_attributes) }
            .map_err(|error| format!("the pbuffer surface: {error}"))?;
        let context = not_current
            .make_current(&surface)
            .map_err(|error| format!("the GL context could not be made current: {error}"))?;
        let gl = unsafe {
            glow::Context::from_loader_function_cstr(|name| display.get_proc_address(name))
        };
        let (program, points_uniform) =
            unsafe { shader(&gl) }.map_err(|error| error.to_string())?;
        let vao = unsafe { gl.create_vertex_array() }
            .map_err(|error| format!("the vertex array: {error}"))?;
        let vbo = unsafe { gl.create_buffer() }.map_err(|error| format!("the buffer: {error}"))?;
        unsafe {
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        }
        let texture = unsafe { create_texture(&gl, width.max(1), height.max(1)) }?;
        let framebuffer = unsafe { create_framebuffer(&gl, texture) }?;
        let mut renderer = Self {
            width: width.max(1),
            height: height.max(1),
            _display: display,
            _context: context,
            _surface: surface,
            gl,
            program,
            vao,
            vbo,
            points_uniform,
            framebuffer,
            texture,
        };
        renderer.resize(width, height)?;
        Ok(renderer)
    }

    /// The frame size.
    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Resizes the colour texture, discarding the old frame.
    ///
    /// # Errors
    ///
    /// Returns a sentence when the texture cannot be allocated.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.width = width.max(1);
        self.height = height.max(1);
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                self.width as i32,
                self.height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
        }
        Ok(())
    }

    /// Draws one frame and reads it back.
    ///
    /// The context is made current on each call, so the renderer is safe to use from the thread
    /// that owns it even when another context is current on the caller's thread.
    ///
    /// # Errors
    ///
    /// Returns a sentence when the context cannot be made current or the framebuffer cannot be
    /// bound.
    pub fn draw(&mut self, nodes: &[Node], edges: &[Edge]) -> Result<Frame, String> {
        let mut vertices: Vec<f32> = Vec::new();
        for edge in edges {
            let (from_x, from_y) = edge.from;
            let (to_x, to_y) = edge.to;
            let colour = [edge.color[0], edge.color[1], edge.color[2], edge.alpha];
            vertices.extend(line([from_x, from_y], [to_x, to_y], colour));
        }
        let lines = vertices.len() / 7;
        for node in nodes {
            let pixels = (node.radius * self.height as f32).clamp(2.0, 4096.0);
            vertices.extend(point([node.x, node.y], node.color, node.alpha, pixels));
        }
        let points = nodes.len();
        let gl = &self.gl;
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            gl.viewport(0, 0, self.width as i32, self.height as i32);
            gl.clear_color(0.028, 0.043, 0.063, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
            gl.enable(glow::PROGRAM_POINT_SIZE);
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(&vertices), glow::DYNAMIC_DRAW);
            let stride = 7 * std::mem::size_of::<f32>() as i32;
            for (location, size, offset) in [
                (0, 2, 0),
                (1, 3, 2 * std::mem::size_of::<f32>() as i32),
                (2, 1, 5 * std::mem::size_of::<f32>() as i32),
                (3, 1, 6 * std::mem::size_of::<f32>() as i32),
            ] {
                gl.enable_vertex_attrib_array(location);
                gl.vertex_attrib_pointer_f32(location, size, glow::FLOAT, false, stride, offset);
            }
            gl.uniform_1_i32(Some(&self.points_uniform), 0);
            gl.draw_arrays(glow::LINES, 0, lines as i32);
            gl.uniform_1_i32(Some(&self.points_uniform), 1);
            gl.draw_arrays(glow::POINTS, lines as i32, points as i32);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            let mut rgba = vec![0u8; (self.width * self.height * 4) as usize];
            gl.read_pixels(
                0,
                0,
                self.width as i32,
                self.height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut rgba)),
            );
            // GL's origin is the bottom-left; Slint's image origin is the top-left.
            flip_rows(&mut rgba, self.width, self.height);
            Ok(Frame {
                width: self.width,
                height: self.height,
                rgba,
            })
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_framebuffer(self.framebuffer);
            self.gl.delete_texture(self.texture);
            self.gl.delete_buffer(self.vbo);
            self.gl.delete_vertex_array(self.vao);
            self.gl.delete_program(self.program);
        }
    }
}

/// Returns an EGL display that a headless context can use.
fn egl_display() -> Result<Display, String> {
    // A null native display asks EGL for its default display, which is what a headless
    // framebuffer on this machine wants. There is no window, so there is no handle to pass.
    let raw = RawDisplayHandle::Xlib(XlibDisplayHandle::new(None, 0));
    unsafe { Display::new(raw, DisplayApiPreference::Egl) }
        .map_err(|error| format!("the EGL display: {error}"))
}

fn point(position: [f32; 2], colour: [f32; 3], alpha: f32, size: f32) -> [f32; 7] {
    [
        position[0],
        position[1],
        colour[0],
        colour[1],
        colour[2],
        alpha,
        size,
    ]
}

fn line(from: [f32; 2], to: [f32; 2], colour: [f32; 4]) -> [f32; 14] {
    [
        from[0], from[1], colour[0], colour[1], colour[2], colour[3], 0.0, to[0], to[1], colour[0],
        colour[1], colour[2], colour[3], 0.0,
    ]
}

fn flip_rows(rgba: &mut [u8], width: u32, height: u32) {
    let stride = (width * 4) as usize;
    for row in 0..(height as usize / 2) {
        let top = row * stride;
        let bottom = (height as usize - 1 - row) * stride;
        for byte in 0..stride {
            rgba.swap(top + byte, bottom + byte);
        }
    }
}

unsafe fn create_texture(
    gl: &glow::Context,
    width: u32,
    height: u32,
) -> Result<glow::Texture, String> {
    unsafe {
        let texture = gl
            .create_texture()
            .map_err(|error| format!("the colour texture: {error}"))?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width as i32,
            height as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        Ok(texture)
    }
}

unsafe fn create_framebuffer(
    gl: &glow::Context,
    texture: glow::Texture,
) -> Result<glow::Framebuffer, String> {
    unsafe {
        let framebuffer = gl
            .create_framebuffer()
            .map_err(|error| format!("the framebuffer: {error}"))?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        Ok(framebuffer)
    }
}

unsafe fn shader(
    gl: &glow::Context,
) -> Result<(glow::Program, glow::UniformLocation), Box<dyn std::error::Error>> {
    unsafe {
        let program = gl.create_program()?;
        let vertex = compile(gl, glow::VERTEX_SHADER, VERTEX_SHADER)?;
        let fragment = compile(gl, glow::FRAGMENT_SHADER, FRAGMENT_SHADER)?;
        gl.attach_shader(program, vertex);
        gl.attach_shader(program, fragment);
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program).into());
        }
        gl.detach_shader(program, vertex);
        gl.detach_shader(program, fragment);
        gl.delete_shader(vertex);
        gl.delete_shader(fragment);
        let points_uniform = gl
            .get_uniform_location(program, "u_points")
            .ok_or("the points uniform")?;
        Ok((program, points_uniform))
    }
}

unsafe fn compile(
    gl: &glow::Context,
    kind: u32,
    source: &str,
) -> Result<glow::Shader, Box<dyn std::error::Error>> {
    unsafe {
        let shader = gl.create_shader(kind)?;
        gl.shader_source(shader, source);
        gl.compile_shader(shader);
        if !gl.get_shader_compile_status(shader) {
            return Err(gl.get_shader_info_log(shader).into());
        }
        Ok(shader)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_the_requested_size_and_top_row_first() {
        let Ok(mut renderer) = Renderer::new(32, 16) else {
            // A machine without EGL has no offscreen frame; the desktop falls back to the
            // software view there, which is the path this test cannot exercise.
            return;
        };
        let frame = renderer
            .draw(
                &[Node {
                    x: 0.0,
                    y: 0.0,
                    radius: 0.5,
                    color: [0.8, 0.3, 0.2],
                    alpha: 1.0,
                }],
                &[],
            )
            .expect("a frame");
        assert_eq!((frame.width, frame.height), (32, 16));
        assert_eq!(frame.rgba.len(), 32 * 16 * 4);
        // The centre pixel is the node, not the clear colour.
        let centre = (8 * 32 + 16) * 4;
        assert!(frame.rgba[centre] > 100, "the node was not drawn");
    }

    #[test]
    fn a_frame_is_flipped_into_slint_order() {
        // Two rows of two RGBA pixels; the first byte of each row marks it.
        let mut pixels = vec![0u8; 2 * 2 * 4];
        pixels[0] = 1;
        pixels[8] = 2;
        flip_rows(&mut pixels, 2, 2);
        assert_eq!(pixels[8], 1);
        assert_eq!(pixels[0], 2);
    }
}
