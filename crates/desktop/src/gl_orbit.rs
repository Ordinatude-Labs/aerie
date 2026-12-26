//! The desktop's optional offscreen GL frame, drawn behind the Slint labels.
//!
//! The shipped orbit is drawn with Slint primitives and starts no graphics context. This module is
//! the next step the hub-view design names, behind the `gl-orbit` cargo feature: `aerie-orbit`
//! renders the same constellation into a texture with GL, reads it back, and the window draws it as
//! the map's backdrop while Slint keeps the names, the terminal cards, and the inspector.
//!
//! It creates no window and no event loop. A worker thread owns the context and renders one frame
//! per request; the window asks for a frame only when the scene or the camera changed, so a map that
//! nobody is touching draws nothing. A machine without a GL context gets one sentence and the
//! software view, which is the default and stays unaffected.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use aerie_orbit::offscreen::{Edge, Frame, Node, Renderer};
use slint::{ComponentHandle, Image, Model, SharedPixelBuffer};

use crate::{AppWindow, Workspace};
use std::sync::Mutex;

/// The square the GL frame covers, in scene units from the centre.
///
/// The Slint map draws the image at `centre ± unit * EXTENT` and multiplies a node's scene position
/// by `unit`, so dividing by this before rendering lands a node exactly under its label.
pub const EXTENT: f32 = 1.5;

/// The frame's pixel size. Slint scales it to the map, so it only has to be large enough to keep
/// the points round and the edges clean.
const FRAME_SIZE: u32 = 512;

/// One rendered frame request.
struct Job {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

/// The worker's handle.
#[derive(Clone)]
pub struct GlOrbit {
    jobs: Sender<()>,
    pending: Arc<Mutex<Option<Job>>>,
}

impl GlOrbit {
    /// Starts the worker. The context is created on the worker's own thread, so a failed probe is
    /// a sentence on the window rather than a failed click.
    fn start(window: slint::Weak<AppWindow>, workspace: Arc<Mutex<Workspace>>) -> Self {
        let (jobs, receiver): (Sender<()>, Receiver<()>) = channel();
        let pending = Arc::new(Mutex::new(None));
        let worker = Arc::clone(&pending);
        std::thread::spawn(move || run(window, receiver, worker, workspace));
        Self { jobs, pending }
    }

    /// Replace the one pending frame. Only an empty slot needs a wakeup.
    pub fn request(&self, nodes: Vec<Node>, edges: Vec<Edge>) {
        let mut pending = self.pending.lock().expect("frame slot");
        if pending.replace(Job { nodes, edges }).is_none() {
            let _ = self.jobs.send(());
        }
    }
}

/// Draws frames until the window closes.
fn run(
    window: slint::Weak<AppWindow>,
    jobs: Receiver<()>,
    pending: Arc<Mutex<Option<Job>>>,
    workspace: Arc<Mutex<Workspace>>,
) {
    let mut renderer = match Renderer::new(FRAME_SIZE, FRAME_SIZE) {
        Ok(renderer) => renderer,
        Err(error) => {
            forget_worker(&workspace);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = window.upgrade() {
                    window.set_hub_gl_active(false);
                    window.set_hub_gl_message(
                        format!("the GL frame could not start: {error}").into(),
                    );
                }
            });
            return;
        }
    };
    while jobs.recv().is_ok() {
        let Some(job) = pending.lock().expect("frame slot").take() else {
            continue;
        };
        let frame = renderer.draw(&job.nodes, &job.edges);

        let weak = window.clone();
        let forget = Arc::clone(&workspace);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match frame {
                Ok(frame) => {
                    window.set_hub_gl_frame(image(frame));
                    window.set_hub_gl_message(slint::SharedString::default());
                }
                Err(error) => {
                    window.set_hub_gl_active(false);
                    window.set_hub_gl_message(format!("the GL frame stopped: {error}").into());
                    forget_worker(&forget);
                }
            }
        });
    }
}

impl std::fmt::Debug for GlOrbit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("GlOrbit")
    }
}

/// Drops the dead worker, so the next click starts a fresh context.
fn forget_worker(workspace: &Arc<Mutex<Workspace>>) {
    if let Ok(mut state) = workspace.lock() {
        state.gl = None;
    }
}

/// Turns one read-back frame into a Slint image.
fn image(frame: Frame) -> Image {
    let mut buffer = SharedPixelBuffer::<slint::Rgba8Pixel>::new(frame.width, frame.height);
    buffer.make_mut_bytes().copy_from_slice(&frame.rgba);
    Image::from_rgba8(buffer)
}

/// The worker in the workspace, started on the first click.
pub fn toggle(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    if window.get_hub_gl_active() {
        window.set_hub_gl_active(false);
        window.set_hub_gl_message(slint::SharedString::default());
        return;
    }
    let worker = {
        let mut state = workspace.lock().expect("the workspace lock");
        state
            .gl
            .get_or_insert_with(|| GlOrbit::start(window.as_weak(), Arc::clone(workspace)))
            .clone()
    };
    window.set_hub_gl_message("starting the GL frame…".into());
    window.set_hub_gl_active(true);
    // The first frame arrives from the next paint; ask for one now so the click is not inert.
    request(window, &worker);
}

/// Queues the frame for the scene the map is drawing now.
pub fn request(window: &AppWindow, worker: &GlOrbit) {
    if !window.get_hub_gl_active() || window.get_hub_mode() != "3d" {
        return;
    }
    let drawn: Vec<_> = window.get_hub_nodes().iter().collect();
    let nodes: Vec<Node> = drawn
        .iter()
        .map(|node| Node {
            x: node.nx / EXTENT,
            y: -node.ny / EXTENT,
            radius: node.radius / EXTENT,
            color: rgb(node.accent),
            alpha: node.opacity.clamp(0.0, 1.0),
        })
        .collect();
    // The edges are rebuilt from the nodes this paint produced: the hub is the node whose kind is
    // `hub`, and every other node has one line to it.
    let hub = drawn
        .iter()
        .find(|node| node.kind == "hub")
        .map(|node| (node.nx, node.ny));
    let edges: Vec<Edge> = hub.map_or_else(Vec::new, |(hub_x, hub_y)| {
        drawn
            .iter()
            .filter(|node| node.kind != "hub")
            .map(|node| Edge {
                from: (hub_x / EXTENT, -hub_y / EXTENT),
                to: (node.nx / EXTENT, -node.ny / EXTENT),
                color: rgb(node.accent),
                alpha: (node.opacity * 0.6).clamp(0.0, 1.0),
            })
            .collect()
    });
    worker.request(nodes, edges);
}

/// A Slint colour as the three floats the renderer wants.
fn rgb(colour: slint::Color) -> [f32; 3] {
    [
        f32::from(colour.red()) / 255.0,
        f32::from(colour.green()) / 255.0,
        f32::from(colour.blue()) / 255.0,
    ]
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_worker_gets_only_the_last_camera() {
        let (jobs, rx) = channel();
        let worker = GlOrbit {
            jobs,
            pending: Arc::default(),
        };
        for x in [0.1, 0.3, 0.7] {
            worker.request(
                vec![Node {
                    x,
                    y: 0.0,
                    radius: 0.1,
                    color: [0.0; 3],
                    alpha: 1.0,
                }],
                vec![],
            );
        }
        rx.try_recv().unwrap();
        let last = worker.pending.lock().unwrap().take().unwrap();
        assert!((last.nodes[0].x - 0.7).abs() < f32::EPSILON);
        assert!(rx.try_recv().is_err());
    }
}
