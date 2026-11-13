//! A minimal SSDP responder so Plex and a UPnP browser can find the tuner without an IP.
//!
//! The responder answers `M-SEARCH` for the MediaServer device with the device description and the
//! HDHomeRun discovery URL. It is best-effort: a machine already running another SSDP daemon may
//! own port 1900, in which case the listener logs a warning and manual IP entry still works.

use std::net::{IpAddr, Ipv4Addr, UdpSocket as StdUdpSocket};
use std::sync::Arc;

use tokio::net::UdpSocket;
use tracing::warn;

use crate::State;

const DEVICE: &str = "urn:schemas-upnp-org:device:MediaServer:1";

/// Starts the responder on the standard multicast address.
pub(crate) fn spawn(state: Arc<State>) {
    tokio::spawn(async move {
        let socket = match UdpSocket::bind("0.0.0.0:1900").await {
            Ok(socket) => socket,
            Err(error) => {
                warn!(%error, "SSDP is unavailable; Plex can add the tuner by IP");
                return;
            }
        };
        let _ = socket.join_multicast_v4(Ipv4Addr::new(239, 255, 255, 250), Ipv4Addr::UNSPECIFIED);
        let mut buffer = [0u8; 2048];
        loop {
            let Ok((read, peer)) = socket.recv_from(&mut buffer).await else {
                continue;
            };
            let text = String::from_utf8_lossy(&buffer[..read]);
            if !text.starts_with("M-SEARCH ") {
                continue;
            }
            let Some(target) = header(&text, "st") else {
                continue;
            };
            if target != "ssdp:all" && target != DEVICE {
                continue;
            }
            let base = crate::base_url_for_ssdp(&state);
            let response = format!(
                "HTTP/1.1 200 OK\r\n\
                 CACHE-CONTROL: max-age=1800\r\n\
                 EXT:\r\n\
                 LOCATION: {base}/device.xml\r\n\
                 SERVER: Linux/1.0 UPnP/1.0 aerie-broadcast/{}\r\n\
                 ST: {DEVICE}\r\n\
                 USN: uuid:aerie-broadcast::{DEVICE}\r\n\
                 \r\n",
                env!("CARGO_PKG_VERSION")
            );
            let _ = socket.send_to(response.as_bytes(), peer).await;
        }
    });
}

/// The base URL a viewer on this network reaches, preferring the configured public URL.
pub(crate) fn base_url(state: &State) -> String {
    if let Some(url) = &state.config.public_url {
        return url.trim_end_matches('/').to_owned();
    }
    let port = state
        .config
        .listen
        .rsplit_once(':')
        .map(|(_, port)| port)
        .unwrap_or("7090");
    format!("http://{}:{port}", local_ip())
}

/// The machine's first non-loopback IPv4 address, found without sending a packet.
fn local_ip() -> String {
    StdUdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("8.8.8.8:80")?;
            socket.local_addr()
        })
        .map(|address| match address.ip() {
            IpAddr::V4(address) => address.to_string(),
            IpAddr::V6(address) => address.to_string(),
        })
        .unwrap_or_else(|_| "127.0.0.1".to_owned())
}

fn header<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    request.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}
