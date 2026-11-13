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
fn encode(token: &str) -> String {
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
