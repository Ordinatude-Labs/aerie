//! The HDHomeRun-compatible discovery, lineup, and guide documents.
//!
//! Plex Live TV & DVR does not accept an arbitrary HLS URL as a tuner. It accepts an HDHomeRun, so
//! this module answers the four small JSON documents Plex reads and one XMLTV guide with a single
//! 24/7 channel. The stream URL carries the broadcast token; discovery and the lineup are readable on
//! the LAN, as the design says.

use serde_json::{Value, json};

/// The one channel number Plex sees.
pub(crate) const CHANNEL: &str = "1";

/// The one channel name.
pub(crate) const CHANNEL_NAME: &str = "Aerie Hub";

/// Builds `/discover.json`.
pub(crate) fn discover(base: &str, version: &str) -> Value {
    json!({
        "FriendlyName": "Aerie Hub",
        "Manufacturer": "Aerie",
        "ModelNumber": "HDTC-2US",
        "FirmwareName": "aerie-broadcast",
        "FirmwareVersion": version,
        "DeviceID": "AERIE01",
        "DeviceAuth": "aerie",
        "TunerCount": 1,
        "BaseURL": base,
        "LineupURL": format!("{base}/lineup.json"),
    })
}

/// Builds `/lineup.json`.
pub(crate) fn lineup(base: &str, token: &str) -> Value {
    json!([{
        "GuideNumber": CHANNEL,
        "GuideName": CHANNEL_NAME,
        "URL": format!("{base}/auto/v{CHANNEL}?token={}", encode(token)),
    }])
}

/// Builds `/lineup_status.json`.
pub(crate) fn lineup_status() -> Value {
    json!({
        "ScanInProgress": 0,
        "ScanPossible": 1,
        "Source": "Cable",
        "SourceList": ["Cable"],
    })
}

/// Builds a 24-hour XMLTV guide with one programme.
pub(crate) fn xmltv(now: i64) -> String {
    let start = utc_stamp(now);
    let stop = utc_stamp(now.saturating_add(86_400));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE tv SYSTEM \"xmltv.dtd\">\n\
         <tv generator-info-name=\"aerie-broadcast\">\n\
         <channel id=\"aerie.hub\"><display-name>{CHANNEL_NAME}</display-name></channel>\n\
         <programme start=\"{start}\" stop=\"{stop}\" channel=\"aerie.hub\">\
         <title>{CHANNEL_NAME}</title>\
         <desc>A read-only view of the installation's bots and recent activity.</desc>\
         </programme>\n\
         </tv>\n"
    )
}

/// Percent-encodes the characters a token may contain that are not safe in a query string.
pub(crate) fn encode(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for byte in token.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Formats Unix seconds as the `YYYYMMDDhhmmss +0000` an XMLTV file expects.
fn utc_stamp(now: i64) -> String {
    let seconds = now.rem_euclid(86_400);
    let days = now.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}{:02}{:02}{:02} +0000",
        seconds / 3_600,
        (seconds % 3_600) / 60,
        seconds % 60
    )
}

/// Howard Hinnant's civil-from-days algorithm, with day zero at 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

/// The UPnP device description SSDP points at.
pub(crate) fn device_xml(base: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <root xmlns=\"urn:schemas-upnp-org:device-1-0\">\
         <specVersion><major>1</major><minor>0</minor></specVersion>\
         <device>\
         <deviceType>urn:schemas-upnp-org:device:MediaServer:1</deviceType>\
         <friendlyName>Aerie Hub</friendlyName>\
         <manufacturer>Aerie</manufacturer>\
         <modelName>HDHomeRun</modelName>\
         <modelNumber>HDTC-2US</modelNumber>\
         <serialNumber>AERIE01</serialNumber>\
         <UDN>uuid:aerie-broadcast</UDN>\
         <presentationURL>{base}/</presentationURL>\
         </device></root>\n"
    )
}

/// The browser player page. It asks for the TV token and hands it to the HLS URL; no CDN script is
/// loaded, so it works on a network with no internet access. Safari plays HLS natively; another
/// browser needs its own HLS support or an IP-TV player.
pub(crate) fn player_page() -> String {
    r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Aerie broadcast</title>
<style>
body{margin:0;background:#0c1118;color:#e8eef5;font:15px system-ui,sans-serif;display:grid;place-items:center;min-height:100vh}
main{width:min(900px,92vw)}h1{font-size:20px;margin:0 0 4px}p{color:#9fb0c2;margin:0 0 14px}
input{background:#151b26;color:#e8eef5;border:1px solid #2b313b;border-radius:6px;padding:9px 10px;width:min(520px,70%)}
button{background:#3b6ea5;color:white;border:0;border-radius:6px;padding:10px 14px;margin-left:6px;cursor:pointer}
video{width:100%;margin-top:14px;background:#000;border-radius:8px}
</style></head><body><main>
<h1>Aerie broadcast</h1>
<p>Paste the TV token from Settings → Management. The stream is read-only.</p>
<input id="token" placeholder="aerie-broadcast-..." autocomplete="off">
<button id="play">Play</button>
<video id="video" controls autoplay muted playsinline></video>
<p id="note">Safari plays this stream natively. Chrome and Firefox need an HLS-capable player or Plex.</p>
<script>
const params = new URLSearchParams(location.search);
const field = document.getElementById('token');
field.value = params.get('token') || '';
const play = () => {
  const token = field.value.trim();
  if (!token) { field.focus(); return; }
  document.getElementById('video').src = '/hls/index.m3u8?token=' + encodeURIComponent(token);
};
document.getElementById('play').addEventListener('click', play);
field.addEventListener('keydown', (event) => { if (event.key === 'Enter') play(); });
if (field.value) play();
</script>
</main></body></html>"#.to_owned()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lineup_has_one_channel_and_carries_the_token() {
        let lineup = lineup("http://10.0.0.5:7090", "aerie-broadcast-abc");
        assert_eq!(lineup[0]["GuideNumber"], "1");
        assert!(
            lineup[0]["URL"]
                .as_str()
                .is_some_and(|url| url.contains("token=aerie-broadcast-abc"))
        );
    }

    #[test]
    fn the_guide_names_the_channel_for_the_next_day() {
        let guide = xmltv(0);
        assert!(guide.contains("19700101000000 +0000"));
        assert!(guide.contains("19700102000000 +0000"));
        assert!(guide.contains("Aerie Hub"));
    }
}
