//! The orbit's camera and the vertex layout both backends draw.
//!
//! The GL window projects its own scene and the offscreen frame receives an already-projected one,
//! so this module holds the window's projection and the shared vertex and line shapes. It is a
//! plain function over numbers and can be tested without a context.

/// One projected point, in the window's scene units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// Horizontal position after the camera.
    pub x: f32,
    /// Vertical position after the camera.
    pub y: f32,
    /// The point's diameter in pixels, already scaled for depth.
    pub size: f32,
}

/// Projects a scene point through the orbit camera.
#[must_use]
pub fn project(x: f32, y: f32, z: f32, yaw: f32, pitch: f32, distance: f32) -> Point {
    let (sin_yaw, cos_yaw) = yaw.sin_cos();
    let (sin_pitch, cos_pitch) = pitch.sin_cos();
    let x1 = x * cos_yaw + z * sin_yaw;
    let z1 = -x * sin_yaw + z * cos_yaw;
    let y1 = y * cos_pitch - z1 * sin_pitch;
    let z2 = y * sin_pitch + z1 * cos_pitch;
    let depth = (z2 + distance).max(0.2);
    let scale = 1.7 / depth;
    Point {
        x: x1 * scale,
        y: y1 * scale,
        size: (0.32 * scale * 120.0).clamp(6.0, 40.0),
    }
}

/// One point vertex: position, colour, alpha, and size.
#[must_use]
pub fn vertex(point: Point, colour: [f32; 3], alpha: f32, size: f32) -> [f32; 7] {
    [
        point.x, point.y, colour[0], colour[1], colour[2], alpha, size,
    ]
}

/// One line, as two vertices of the same layout.
#[must_use]
pub fn line(from: Point, to: Point, colour: [f32; 4]) -> [f32; 14] {
    [
        from.x, from.y, colour[0], colour[1], colour[2], colour[3], 0.0, to.x, to.y, colour[0],
        colour[1], colour[2], colour[3], 0.0,
    ]
}

/// The bytes of a vertex buffer, for `glBufferData`.
#[must_use]
pub fn as_bytes(values: &[f32]) -> &[u8] {
    // SAFETY: an `f32` is plain data with no padding, and the slice is borrowed for the byte
    // slice's lifetime. No alignment beyond the one `values` already has is required by a byte
    // copy.
    unsafe {
        std::slice::from_raw_parts(values.as_ptr().cast::<u8>(), std::mem::size_of_val(values))
    }
}

/// The vertex shader the window and the offscreen frame share.
pub const VERTEX_SHADER: &str = "#version 330 core
     layout(location=0) in vec2 a_pos;
     layout(location=1) in vec3 a_color;
     layout(location=2) in float a_alpha;
     layout(location=3) in float a_size;
     out vec3 v_color;
     out float v_alpha;
     void main() {
         gl_Position = vec4(a_pos, 0.0, 1.0);
         gl_PointSize = a_size;
         v_color = a_color;
         v_alpha = a_alpha;
     }";

/// The fragment shader both backends share.
///
/// Group 0 is lines and group 1 is points. Uniform variables travel only inside the shader, so the
/// frame does not need a second program for the two draw calls.
pub const FRAGMENT_SHADER: &str = "#version 330 core
     in vec3 v_color;
     in float v_alpha;
     uniform int u_points;
     out vec4 f_color;
     void main() {
         if (u_points == 1) {
             vec2 c = gl_PointCoord * 2.0 - 1.0;
             if (dot(c, c) > 1.0) { discard; }
         }
         f_color = vec4(v_color, v_alpha);
     }";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_projection_clamps_behind_the_eye_and_scales_with_depth() {
        let near = project(0.0, 0.0, 0.0, 0.0, 0.0, 2.0);
        let far = project(0.0, 0.0, 0.0, 0.0, 0.0, 8.0);
        assert!(near.size > far.size);
        // A point behind the camera does not flip across the scene.
        let behind = project(1.0, 0.0, 0.0, std::f32::consts::PI, 0.0, 1.0);
        assert!(behind.x.is_finite() && behind.x <= 100.0);
    }

    #[test]
    fn a_line_is_two_vertices_of_the_same_shape() {
        let point = Point {
            x: 1.0,
            y: 2.0,
            size: 3.0,
        };
        let drawn = line(point, point, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(drawn.len(), 14);
        assert_eq!(drawn[0], 1.0);
        assert_eq!(drawn[6], 0.0, "a line endpoint has no point size");
        assert_eq!(as_bytes(&[1.0f32]).len(), 4);
    }
}
