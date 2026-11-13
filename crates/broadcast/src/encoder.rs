//! The two optional encoders: one MPEG-TS stream for Plex and one HLS package for a browser or TV.
//!
//! ffmpeg is an external program, not a linked library. A viewer starts an encoder; when the last
//! viewer has been gone for the configured linger, the child is killed and the segments are removed.
//! The hub never starts ffmpeg by itself.

use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tracing::warn;

use crate::scene::render;
use crate::{State, now_unix};

/// Starts the MPEG-TS encoder when it is not running, and returns a subscription to its bytes.
pub(crate) async fn ensure_ts(
    state: &Arc<State>,
) -> Result<tokio::sync::broadcast::Receiver<Vec<u8>>> {
    let receiver = state.ts.tx.subscribe();
    if !state.ts.running.swap(true, Ordering::SeqCst) {
        let state = Arc::clone(state);
        tokio::spawn(async move {
            if let Err(error) = run_ts(Arc::clone(&state)).await {
                warn!(%error, "the MPEG-TS encoder stopped");
            }
            state.ts.running.store(false, Ordering::SeqCst);
        });
    }
    Ok(receiver)
}

async fn run_ts(state: Arc<State>) -> Result<()> {
    let mut child = base_command(&state)
        .args(["-f", "mpegts", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| AerieError::Config(format!("cannot start ffmpeg for MPEG-TS: {error}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| AerieError::Config("ffmpeg did not open its input".to_owned()))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AerieError::Config("ffmpeg did not open its output".to_owned()))?;
    let sender = state.ts.tx.clone();
    let reader = tokio::spawn(async move {
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            match stdout.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let _ = sender.send(buffer[..read].to_vec());
                }
            }
        }
    });
    let delay = Duration::from_millis(1_000 / state.config.fps.max(1) as u64);
    loop {
        let idle = state.ts.viewers.load(Ordering::SeqCst) == 0
            && now_unix() - state.ts.last_viewer.load(Ordering::SeqCst)
                > state.config.linger.as_secs() as i64;
        if idle {
            break;
        }
        let scene = state.scene.lock().map_err(lock_error)?.clone();
        let frame = render(&scene, state.config.width, state.config.height, now_unix());
        if stdin.write_all(&frame).await.is_err() {
            break;
        }
        tokio::time::sleep(delay).await;
    }
    drop(stdin);
    let _ = child.kill().await;
    reader.abort();
    Ok(())
}

/// Starts the HLS encoder when it is not running.
pub(crate) async fn ensure_hls(state: &Arc<State>) -> Result<()> {
    state.hls.last_viewer.store(now_unix(), Ordering::SeqCst);
    if state.hls.running.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let state = Arc::clone(state);
    tokio::spawn(async move {
        if let Err(error) = run_hls(Arc::clone(&state)).await {
            warn!(%error, "the HLS encoder stopped");
        }
        state.hls.running.store(false, Ordering::SeqCst);
    });
    Ok(())
}

async fn run_hls(state: Arc<State>) -> Result<()> {
    let directory = &state.config.segment_dir;
    tokio::fs::create_dir_all(directory)
        .await
        .map_err(|error| AerieError::Storage(format!("the HLS directory: {error}")))?;
    remove_segments(directory).await;
    let playlist = directory.join("index.m3u8");
    let segments = directory.join("seg%03d.ts");
    let playlist_text = playlist.display().to_string();
    let segments_text = segments.display().to_string();
    let mut child = base_command(&state)
        .args([
            "-f",
            "hls",
            "-hls_time",
            "2",
            "-hls_list_size",
            "6",
            "-hls_flags",
            "delete_segments+append_list",
            "-hls_segment_filename",
            &segments_text,
            &playlist_text,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| AerieError::Config(format!("cannot start ffmpeg for HLS: {error}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| AerieError::Config("ffmpeg did not open its HLS input".to_owned()))?;
    let delay = Duration::from_millis(1_000 / state.config.fps.max(1) as u64);
    loop {
        let idle = now_unix() - state.hls.last_viewer.load(Ordering::SeqCst)
            > state.config.linger.as_secs() as i64;
        if idle {
            break;
        }
        let scene = state.scene.lock().map_err(lock_error)?.clone();
        let frame = render(&scene, state.config.width, state.config.height, now_unix());
        if stdin.write_all(&frame).await.is_err() {
            break;
        }
        tokio::time::sleep(delay).await;
    }
    drop(stdin);
    let _ = child.kill().await;
    Ok(())
}

/// Records that a viewer is still reading the HLS package.
pub(crate) fn touch_hls(state: &State) {
    state.hls.last_viewer.store(now_unix(), Ordering::SeqCst);
}

async fn remove_segments(directory: &std::path::Path) {
    let Ok(mut entries) = tokio::fs::read_dir(directory).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "ts" || extension == "m3u8" || extension == "tmp")
        {
            let _ = tokio::fs::remove_file(path).await;
        }
    }
}

fn base_command(state: &State) -> Command {
    let size = format!("{}x{}", state.config.width, state.config.height);
    let rate = state.config.fps.max(1).to_string();
    let keyframe = (state.config.fps.max(1) * 2).to_string();
    let mut command = Command::new("ffmpeg");
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        &size,
        "-r",
        &rate,
        "-i",
        "pipe:0",
        "-an",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-tune",
        "zerolatency",
        "-pix_fmt",
        "yuv420p",
        "-g",
        &keyframe,
    ]);
    command
}

fn lock_error<T>(error: std::sync::PoisonError<T>) -> AerieError {
    AerieError::Storage(format!("the broadcast scene lock was poisoned: {error}"))
}

/// What the Management page and the health route can say about the encoder.
pub(crate) fn ffmpeg_version() -> Option<String> {
    let output = std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().next().map(str::to_owned)
}
