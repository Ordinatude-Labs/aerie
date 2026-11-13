#![allow(unsafe_op_in_unsafe_fn)]

//! An optional OpenGL orbit window for the hub scene.
//!
//! The default desktop keeps its software 3D orbit and starts no graphics context. This binary is a
//! separate, feature-gated slice: built with `--features gl`, it opens one GL window, reads the same
//! `/window/scene` the broadcast uses, and renders the hub, bots, and edges with a shader. A failed
//! context is a sentence, not a crash: the desktop is unaffected.
//!
//! Build and run:
//!
//! ```text
//! cargo run -p aerie-orbit --features gl -- --hub http://127.0.0.1:8787
//! ```

use std::process::ExitCode;

use clap::Parser;

/// The orbit window's command line.
#[derive(Parser)]
#[command(name = "aerie-orbit", version, about)]
struct Args {
    /// The hub address, with or without a scheme.
    #[arg(long, env = "AERIE_HUB", default_value = "http://127.0.0.1:8787")]
    hub: String,
    /// Start in the 3D orbit (the only mode this window has).
    #[arg(long, default_value_t = 1)]
    _unused: u8,
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let args = Args::parse();
    #[cfg(feature = "gl")]
    {
        match gl::run(&args.hub) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                tracing::error!(%error, "the GL orbit stopped");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(feature = "gl"))]
    {
        let _ = args;
        eprintln!("aerie-orbit was built without the GL backend; rebuild with --features gl");
        ExitCode::FAILURE
    }
}

#[cfg(feature = "gl")]
mod gl {
    use std::error::Error;
    use std::num::NonZeroU32;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use aerie_hub::http::{Limits, Target, exchange, get_request};
    use glow::HasContext;
    use glutin::config::ConfigTemplateBuilder;
    use glutin::context::{ContextAttributesBuilder, PossiblyCurrentContext};
    use glutin::display::GetGlDisplay;
    use glutin::prelude::*;
    use glutin::surface::{Surface, WindowSurface};
    use glutin_winit::{DisplayBuilder, GlWindow};
    use winit::application::ApplicationHandler;
    use winit::dpi::PhysicalSize;
    use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
    use winit::raw_window_handle::HasWindowHandle;
    use winit::window::{Window, WindowId};

    #[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    pub fn run(hub: &str) -> Result<(), Box<dyn Error>> {
        let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
        event_loop.set_control_flow(ControlFlow::Wait);
        let proxy = event_loop.create_proxy();
        let hub = hub.to_owned();
        std::thread::spawn(move || poll(hub, proxy));
        let mut app = App::new();
        event_loop.run_app(&mut app)?;
        Ok(())
    }

    pub enum UserEvent {
        Scene(Vec<Bot>),
    }

    #[derive(Clone, Debug)]
    pub struct Bot {
        name: String,
        color: [f32; 3],
        enabled: bool,
    }

    fn poll(hub: String, proxy: EventLoopProxy<UserEvent>) {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::error!(%error, "the orbit has no runtime");
                return;
            }
        };
        loop {
            match runtime.block_on(fetch(&hub)) {
                Ok(bots) => {
                    let _ = proxy.send_event(UserEvent::Scene(bots));
                }
                Err(error) => tracing::warn!(%error, "the scene read failed"),
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    async fn fetch(hub: &str) -> Result<Vec<Bot>, Box<dyn Error + Send + Sync>> {
        let address = hub
            .trim()
            .strip_prefix("http://")
            .or_else(|| hub.trim().strip_prefix("https://"))
            .unwrap_or(hub.trim());
        let target = Target::parse(address)?;
        let request = get_request(&target, "/window/scene", &[])?;
        let answer = exchange(&target, &Limits::default(), &request).await?;
        if answer.status != 200 {
            return Err(format!("the hub answered {}", answer.status).into());
        }
        let value: serde_json::Value = serde_json::from_slice(&answer.body)?;
        let bots = value["bots"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| Bot {
                        name: row["name"].as_str().unwrap_or_default().to_owned(),
                        color: parse_colour(row["color"].as_str().unwrap_or_default()),
                        enabled: row["enabled"].as_bool().unwrap_or(true),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(bots)
    }

    fn parse_colour(value: &str) -> [f32; 3] {
        let value = value.trim().strip_prefix('#').unwrap_or(value);
        if value.len() == 6 {
            let red = u8::from_str_radix(&value[0..2], 16).unwrap_or(91);
            let green = u8::from_str_radix(&value[2..4], 16).unwrap_or(110);
            let blue = u8::from_str_radix(&value[4..6], 16).unwrap_or(165);
            return [
                f32::from(red) / 255.0,
                f32::from(green) / 255.0,
                f32::from(blue) / 255.0,
            ];
        }
        [0.36, 0.43, 0.65]
    }

    struct GlState {
        program: glow::Program,
        vao: glow::VertexArray,
        vbo: glow::Buffer,
        points_uniform: glow::UniformLocation,
    }

    struct App {
        window: Option<Window>,
        surface: Option<Surface<WindowSurface>>,
        context: Option<PossiblyCurrentContext>,
        gl: Option<glow::Context>,
        state: Option<GlState>,
        bots: Arc<Mutex<Vec<Bot>>>,
        yaw: f32,
        pitch: f32,
        distance: f32,
        dragging: bool,
        last: (f64, f64),
    }

    impl App {
        fn new() -> Self {
            Self {
                window: None,
                surface: None,
                context: None,
                gl: None,
                state: None,
                bots: Arc::new(Mutex::new(Vec::new())),
                yaw: 0.6,
                pitch: 0.35,
                distance: 6.5,
                dragging: false,
                last: (0.0, 0.0),
            }
        }

        fn init(&mut self, event_loop: &ActiveEventLoop) -> Result<(), Box<dyn Error>> {
            let attributes = Window::default_attributes()
                .with_title("Aerie orbit")
                .with_inner_size(PhysicalSize::new(1100, 760));
            let template = ConfigTemplateBuilder::new().with_alpha_size(8);
            let builder = DisplayBuilder::new().with_window_attributes(Some(attributes));
            let (window, config) = builder.build(event_loop, template, |configs| {
                configs.max_by_key(|config| config.num_samples()).unwrap()
            })?;
            let window = window.ok_or("no window")?;
            let raw = window.window_handle()?.as_raw();
            let display = config.display();
            let context_attributes = ContextAttributesBuilder::new()
                .with_context_api(glutin::context::ContextApi::OpenGl(Some(
                    glutin::context::Version::new(3, 3),
                )))
                .build(Some(raw));
            let not_current = unsafe { display.create_context(&config, &context_attributes)? };
            let surface_attributes = window.build_surface_attributes(Default::default())?;
            let surface = unsafe { display.create_window_surface(&config, &surface_attributes)? };
            let context = not_current.make_current(&surface)?;
            let gl = unsafe {
                glow::Context::from_loader_function_cstr(|name| display.get_proc_address(name))
            };
            let state = unsafe { shader(&gl)? };
            if let Ok(mut bots) = self.bots.lock()
                && bots.is_empty()
            {
                *bots = vec![Bot {
                    name: "Aerie".to_owned(),
                    color: [0.36, 0.43, 0.65],
                    enabled: true,
                }];
            }
            self.window = Some(window);
            self.surface = Some(surface);
            self.context = Some(context);
            self.gl = Some(gl);
            self.state = Some(state);
            Ok(())
        }

        fn draw(&mut self) {
            let (Some(gl), Some(state)) = (self.gl.as_ref(), self.state.as_ref()) else {
                return;
            };
            let (width, height) = self
                .window
                .as_ref()
                .map(|window| {
                    let size = window.inner_size();
                    (size.width.max(1) as f32, size.height.max(1) as f32)
                })
                .unwrap_or((1.0, 1.0));
            let bots = self
                .bots
                .lock()
                .map(|bots| bots.clone())
                .unwrap_or_default();
            let mut vertices: Vec<f32> = Vec::new();
            let mut points = 0;
            let hub = project(0.0, 0.0, 0.0, self.yaw, self.pitch, self.distance);
            for (index, bot) in bots.iter().enumerate() {
                let angle = std::f32::consts::TAU * index as f32 / bots.len().max(1) as f32;
                let point = project(
                    angle.cos() * 2.2,
                    angle.sin() * 2.2,
                    (index as f32 * 0.4).sin() * 0.5,
                    self.yaw,
                    self.pitch,
                    self.distance,
                );
                vertices.extend(line(hub, point, [0.16, 0.22, 0.30, 0.8]));
                let colour = if bot.enabled {
                    bot.color
                } else {
                    [0.35, 0.38, 0.42]
                };
                vertices.extend(vertex(
                    point,
                    colour,
                    if bot.enabled { 0.95 } else { 0.5 },
                    point.size,
                ));
                points += 1;
            }
            vertices.extend(vertex(
                project(0.0, 0.0, 0.0, self.yaw, self.pitch, self.distance),
                [0.23, 0.43, 0.65],
                1.0,
                (width.min(height) * 0.10).max(14.0),
            ));
            points += 1;
            unsafe {
                gl.viewport(0, 0, width as i32, height as i32);
                gl.clear_color(0.028, 0.043, 0.063, 1.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                gl.enable(glow::PROGRAM_POINT_SIZE);
                gl.use_program(Some(state.program));
                gl.bind_vertex_array(Some(state.vao));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(state.vbo));
                gl.buffer_data_u8_slice(
                    glow::ARRAY_BUFFER,
                    as_bytes(&vertices),
                    glow::DYNAMIC_DRAW,
                );
                let stride = 7 * std::mem::size_of::<f32>() as i32;
                for (location, size, offset) in [
                    (0, 2, 0),
                    (1, 3, 2 * std::mem::size_of::<f32>() as i32),
                    (2, 1, 5 * std::mem::size_of::<f32>() as i32),
                    (3, 1, 6 * std::mem::size_of::<f32>() as i32),
                ] {
                    gl.enable_vertex_attrib_array(location as u32);
                    gl.vertex_attrib_pointer_f32(
                        location as u32,
                        size,
                        glow::FLOAT,
                        false,
                        stride,
                        offset,
                    );
                }
                let lines = vertices.len() / 7 - points;
                gl.uniform_1_i32(Some(&state.points_uniform), 0);
                gl.draw_arrays(glow::LINES, 0, lines as i32);
                gl.uniform_1_i32(Some(&state.points_uniform), 1);
                gl.draw_arrays(glow::POINTS, lines as i32, points as i32);
            }
            if let (Some(context), Some(surface)) = (self.context.as_ref(), self.surface.as_ref()) {
                let _ = surface.swap_buffers(context);
            }
        }
    }

    impl ApplicationHandler<UserEvent> for App {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if self.window.is_none()
                && let Err(error) = self.init(event_loop)
            {
                tracing::error!(%error, "the GL context could not start");
                event_loop.exit();
            }
        }

        fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
            let UserEvent::Scene(bots) = event;
            let count = bots.len();
            if let Ok(mut current) = self.bots.lock() {
                *current = bots;
            }
            if let Some(window) = &self.window {
                let first = self
                    .bots
                    .lock()
                    .ok()
                    .and_then(|bots| bots.first().map(|bot| bot.name.clone()))
                    .unwrap_or_else(|| "Aerie".to_owned());
                window.set_title(&format!(
                    "Aerie orbit · {first} + {count} bot{} · drag to orbit · wheel to zoom",
                    if count == 1 { "" } else { "s" }
                ));
                window.request_redraw();
            }
        }

        fn window_event(
            &mut self,
            event_loop: &ActiveEventLoop,
            _id: WindowId,
            event: WindowEvent,
        ) {
            match event {
                WindowEvent::CloseRequested => event_loop.exit(),
                WindowEvent::RedrawRequested => self.draw(),
                WindowEvent::Resized(size) => {
                    if let (Some(context), Some(surface)) =
                        (self.context.as_ref(), self.surface.as_ref())
                    {
                        let width = NonZeroU32::new(size.width.max(1));
                        let height = NonZeroU32::new(size.height.max(1));
                        if let (Some(width), Some(height)) = (width, height) {
                            surface.resize(context, width, height);
                        }
                    }
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
                WindowEvent::MouseInput { state, button, .. } => {
                    if button == MouseButton::Left {
                        self.dragging = state == ElementState::Pressed;
                    }
                }
                WindowEvent::CursorMoved { position, .. } => {
                    if self.dragging {
                        self.yaw += (position.x - self.last.0) as f32 * 0.008;
                        self.pitch = (self.pitch + (position.y - self.last.1) as f32 * 0.006)
                            .clamp(-1.2, 1.2);
                        if let Some(window) = &self.window {
                            window.request_redraw();
                        }
                    }
                    self.last = (position.x, position.y);
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    let amount = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y,
                        MouseScrollDelta::PixelDelta(position) => position.y as f32 / 60.0,
                    };
                    self.distance = (self.distance - amount * 0.4).clamp(3.5, 11.0);
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
                WindowEvent::KeyboardInput { event, .. }
                    if event.state == ElementState::Pressed
                        && event.logical_key
                            == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape) =>
                {
                    event_loop.exit();
                }
                _ => {}
            }
        }
    }

    #[derive(Clone, Copy)]
    struct Point {
        x: f32,
        y: f32,
        size: f32,
    }

    fn project(x: f32, y: f32, z: f32, yaw: f32, pitch: f32, distance: f32) -> Point {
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

    fn vertex(point: Point, colour: [f32; 3], alpha: f32, size: f32) -> [f32; 7] {
        [
            point.x, point.y, colour[0], colour[1], colour[2], alpha, size,
        ]
    }

    fn line(from: Point, to: Point, colour: [f32; 4]) -> [f32; 14] {
        [
            from.x, from.y, colour[0], colour[1], colour[2], colour[3], 0.0, to.x, to.y, colour[0],
            colour[1], colour[2], colour[3], 0.0,
        ]
    }

    fn as_bytes(values: &[f32]) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(values.as_ptr().cast::<u8>(), std::mem::size_of_val(values))
        }
    }

    unsafe fn shader(gl: &glow::Context) -> Result<GlState, Box<dyn Error>> {
        let program = gl.create_program()?;
        let vertex = compile(
            gl,
            glow::VERTEX_SHADER,
            "#version 330 core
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
             }",
        )?;
        let fragment = compile(
            gl,
            glow::FRAGMENT_SHADER,
            "#version 330 core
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
             }",
        )?;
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
        let vao = gl.create_vertex_array()?;
        let vbo = gl.create_buffer()?;
        gl.bind_vertex_array(Some(vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        let points_uniform = gl
            .get_uniform_location(program, "u_points")
            .ok_or("the points uniform")?;
        Ok(GlState {
            program,
            vao,
            vbo,
            points_uniform,
        })
    }

    unsafe fn compile(
        gl: &glow::Context,
        kind: u32,
        source: &str,
    ) -> Result<glow::Shader, Box<dyn Error>> {
        let shader = gl.create_shader(kind)?;
        gl.shader_source(shader, source);
        gl.compile_shader(shader);
        if !gl.get_shader_compile_status(shader) {
            return Err(gl.get_shader_info_log(shader).into());
        }
        Ok(shader)
    }
}
