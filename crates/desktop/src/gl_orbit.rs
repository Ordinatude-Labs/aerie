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

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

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

type Latest = Arc<Mutex<Option<Job>>>;

/// Each wakeup consumes the newest camera, even if many pointer events arrived during drawing.
#[derive(Clone)]
pub struct GlOrbit {
    wake: SyncSender<()>,
    latest: Latest,
}

impl GlOrbit {
    fn start(window: slint::Weak<AppWindow>, workspace: Arc<Mutex<Workspace>>) -> Self {
        let (wake, receiver) = sync_channel(1);
        let latest = Latest::default();
        let jobs = latest.clone();
        let weak = Arc::downgrade(&workspace);
        std::thread::spawn(move || run(window, receiver, jobs, weak));
        Self { wake, latest }
    }

    pub fn request(&self, nodes: Vec<Node>, edges: Vec<Edge>) {
        if let Ok(mut slot) = self.latest.lock() {
            *slot = Some(Job { nodes, edges });
            let _ = self.wake.try_send(());
        }
    }
}

fn run(
    window: slint::Weak<AppWindow>,
    wake: Receiver<()>,
    jobs: Latest,
    workspace: std::sync::Weak<Mutex<Workspace>>,
) {
    let mut renderer = Renderer::new(FRAME_SIZE, FRAME_SIZE);
    while wake.recv().is_ok() {
        let Some(job) = jobs.lock().ok().and_then(|mut s| s.take()) else {
            continue;
        };
        let frame = match &mut renderer {
            Ok(r) => r.draw(&job.nodes, &job.edges).map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        let failed = frame.is_err();
        let weak = window.clone();
        let ws = workspace.clone();
        let token = jobs.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let (Some(w), Some(workspace)) = (weak.upgrade(), ws.upgrade()) else {
                return;
            };
            let current = workspace.lock().ok().is_some_and(|state| {
                state
                    .gl
                    .as_ref()
                    .is_some_and(|gl| Arc::ptr_eq(&gl.latest, &token))
            });
            if !current {
                return;
            }
            match frame {
                Ok(frame) => {
                    w.set_hub_gl_frame(image(frame));
                    w.set_hub_gl_message(slint::SharedString::default());
                }
                Err(error) => {
                    release(&w, &workspace);
                    w.set_hub_gl_message(format!("the GL frame stopped: {error}").into());
                }
            }
        });
        if failed {
            break;
        }
    }
}

impl std::fmt::Debug for GlOrbit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("GlOrbit")
    }
}

/// Drop the sender to release the context. A late frame belongs to a different worker.
pub fn release(window: &AppWindow, workspace: &Arc<Mutex<Workspace>>) {
    if let Ok(mut state) = workspace.lock() {
        state.gl = None;
    }
    window.set_hub_gl_active(false);
    window.set_hub_gl_frame(Image::default());
    window.set_hub_gl_message(slint::SharedString::default());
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
        release(window, workspace);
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
    fn a_busy_worker_receives_the_final_camera_position() {
        let (wake, receiver) = sync_channel(1);
        let worker = GlOrbit {
            wake,
            latest: Latest::default(),
        };
        // Hold the consumer until the entire drag is queued.
        for x in 0..100 {
            worker.request(
                vec![Node {
                    x: x as f32,
                    y: 0.,
                    radius: 0.1,
                    color: [1.; 3],
                    alpha: 1.,
                }],
                vec![],
            );
        }
        receiver.try_recv().unwrap();
        let job = worker.latest.lock().unwrap().take().unwrap();
        assert_eq!(job.nodes[0].x, 99.);
        assert!(receiver.try_recv().is_err());
    }
}
