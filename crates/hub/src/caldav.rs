//! CalDAV reads for calendar events.
//!
//! This module owns one `REPORT` and one parser. It does not store an event.
//! The caller gets the events as data and decides what to keep.
//!
//! # Transport
//!
//! A remote host is reached over TLS with the public roots. A loopback host is
//! reached in plaintext, because the traffic never leaves the host. A
//! plaintext remote target is refused before a socket opens, because the
//! traffic carries the calendar.
//!
//! # Limits
//!
//! The connection and the one `REPORT` have a timeout. The status line, every
//! header line, and every calendar line have a limit. A response above
//! [`Limits::max_response_bytes`] is refused, and a calendar above
//! [`Limits::max_events`] events is refused. Every limit is a refusal. This
//! module never truncates a response, because a truncated calendar loses an
//! event and says nothing.
//!
//! # Time zones
//!
//! A time is an instant plus a zone label, as the store already holds it.
//! `DTSTART:20250102T030405Z` is the instant 03:04:05 UTC with the label
//! `UTC`. `DTSTART;TZID=Europe/Paris:20250102T030405` is the wall clock
//! 03:04:05 read as if it were UTC, with the label `Europe/Paris`. The label
//! stays as it was written, and nothing converts the instant. This build has
//! no time zone database, so the offset of a `TZID` is not applied and a
//! `VTIMEZONE` component is ignored. A time with no `Z` and no `TZID` is a
//! floating time and gets the label `floating`. A daylight saving change, an
//! offset that the server knows, and a local time that is ambiguous are
//! therefore not handled.
//!
//! # Folding
//!
//! A long line arrives folded: a line break and one space or tab, then the
//! rest. [`parse_calendar`] unfolds every line before it reads a property.
//!
//! # Credentials
//!
//! [`Credentials`] holds the user name and a [`SecretValue`]. The secret never
//! appears in `Debug`, in an error, or in a log line. It reaches the server
//! only in the `Authorization` header.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use aerie_core::{AerieError, Result, SecretValue};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

/// The default time that a connection attempt may take.
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The default time that the one `REPORT` may take.
const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// The default maximum length of a response, in bytes.
const DEFAULT_MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// The default maximum number of events in one read.
const DEFAULT_MAX_EVENTS: usize = 5000;
/// The default maximum length of one line, in bytes.
const DEFAULT_MAX_LINE: usize = 8 * 1024;
/// The largest part of a server value that an error keeps.
const MAX_ERROR_CHARS: usize = 200;
/// The length of an event that has a start and no end, in seconds.
const DEFAULT_DURATION_SECS: i64 = 3600;
/// The title of an event that has no summary.
const UNTITLED: &str = "(untitled)";
/// The zone label of a time that ends in `Z`.
const UTC_ZONE: &str = "UTC";
/// The zone label of a time with no `Z` and no `TZID`.
const FLOATING_ZONE: &str = "floating";

/// The limits of one read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Limits {
    /// The time that the connection and the TLS handshake may take.
    pub connect_timeout: Duration,
    /// The time that the `REPORT` and its response may take.
    pub command_timeout: Duration,
    /// The maximum length of the response, in bytes.
    ///
    /// A longer response is a refusal, not a truncation.
    pub max_response_bytes: usize,
    /// The maximum number of events in one read.
    ///
    /// A calendar with more events is a refusal. One event is never dropped.
    pub max_events: usize,
    /// The maximum length of one line, in bytes.
    ///
    /// A longer line is a refusal, not a truncation. The cap applies to a
    /// physical line and to an unfolded line.
    pub max_line: usize,
}

impl Default for Limits {
    /// Returns the default limits: two timeouts of 10 seconds, a response cap
    /// of 4 MiB, an event cap of 5,000, and a line cap of 8 KiB.
    fn default() -> Self {
        Self {
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            command_timeout: DEFAULT_COMMAND_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            max_events: DEFAULT_MAX_EVENTS,
            max_line: DEFAULT_MAX_LINE,
        }
    }
}

/// One set of credentials for Basic authentication.
///
/// The secret is read from the environment by the caller and is never an
/// argument. It never appears in `Debug` or in an error.
pub struct Credentials {
    /// The user name.
    pub user: String,
    /// The secret. It never appears in `Debug` or in an error.
    pub secret: SecretValue,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &self.user)
            .field("secret", &self.secret)
            .finish()
    }
}

/// One event as a calendar server reports it.
///
/// This is the calendar shape and not the store shape. The fields keep the
/// uid and the recurrence flag, which the store does not hold, and the title
/// is called `summary`, as a calendar calls it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Event {
    /// The uid of the event, which a calendar treats as its identity.
    pub uid: String,
    /// The summary, unfolded and without the calendar escapes.
    pub summary: String,
    /// The start, in Unix seconds.
    pub starts_at: i64,
    /// The end, in Unix seconds.
    pub ends_at: i64,
    /// The zone label that the event is shown in.
    pub zone: String,
    /// The attendee addresses, without the `mailto:` scheme.
    pub attendees: Vec<String>,
    /// True when the event holds an `RRULE` property.
    pub recurring: bool,
}

/// The fields that [`Event::as_new_event`] gives to the store.
///
/// The struct is separate from [`Event`] because the hub cannot name a store
/// type. The caller passes each field to `aerie_store::calendar::add_event`
/// and adds `created_by` itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NewEvent<'a> {
    /// The calendar that receives the event.
    pub calendar: &'a str,
    /// The short title.
    pub title: &'a str,
    /// The start, in Unix seconds.
    pub starts_at: i64,
    /// The end, in Unix seconds.
    pub ends_at: i64,
    /// The zone label that the event is shown in.
    pub zone: &'a str,
    /// The attendee addresses.
    pub attendees: &'a [String],
    /// True when at least one attendee is outside the owner's domain.
    ///
    /// This module cannot know the owner's domain, so it sets `false`. The
    /// caller replaces the value when it knows the domain.
    pub external: bool,
    /// The recurring series, when the event is a series master.
    ///
    /// The value is the uid of the event, and it is `None` for a single
    /// event.
    pub series_id: Option<&'a str>,
    /// True when the store accepts a slot that clashes with another event.
    ///
    /// A calendar that a server reports is a fact and not a proposal. The
    /// server already accepted the overlap, so the import keeps it.
    pub allow_overlap: bool,
}

impl Event {
    /// Maps the event to the fields that the store needs.
    ///
    /// A recurring event carries its uid as the series identifier. A single
    /// event carries none. The overlap flag is true, because the calendar is
    /// a fact from the server and not a slot that this build proposes.
    #[must_use]
    pub fn as_new_event<'a>(&'a self, calendar: &'a str) -> NewEvent<'a> {
        NewEvent {
            calendar,
            title: &self.summary,
            starts_at: self.starts_at,
            ends_at: self.ends_at,
            zone: &self.zone,
            attendees: &self.attendees,
            external: false,
            series_id: if self.recurring {
                Some(self.uid.as_str())
            } else {
                None
            },
            allow_overlap: true,
        }
    }
}

/// Reads one calendar collection and returns its events.
///
/// The call sends one `REPORT` for `VEVENT` components with `Depth: 1`. It
/// splits the response into one document per `href` and parses every
/// `VCALENDAR` with [`parse_calendar`]. The event count is the total across
/// all documents.
///
/// `target` is `host:port`, `https://host:port`, or `http://host:port` for a
/// loopback host. `path` is the collection path and starts with `/`.
///
/// An empty `credentials.user` with an empty secret sends no `Authorization`
/// header, and the server decides.
///
/// # Errors
///
/// Returns [`AerieError::Config`] for a target, a path, or a credential value
/// that is not usable, and [`AerieError::Protocol`] for a connection failure,
/// a timeout, a status outside the 2xx range, a response above a cap, or a
/// calendar that [`parse_calendar`] refuses. No error holds the secret.
pub async fn fetch(
    target: &str,
    credentials: &Credentials,
    path: &str,
    limits: Limits,
) -> Result<Vec<Event>> {
    let endpoint = Endpoint::parse(target)?;
    let path = request_path(path)?;
    let authorization = basic_authorization(credentials)?;
    let request = endpoint.request(&path, authorization.as_deref(), report_body());
    let response = endpoint.exchange(&request, &limits).await?;
    if !(200..=299).contains(&response.status) {
        return Err(AerieError::Protocol(format!(
            "the CalDAV server answered the REPORT with status {}",
            response.status
        )));
    }
    let body = std::str::from_utf8(&response.body).map_err(|_| {
        AerieError::Protocol("the CalDAV response body is not valid UTF-8".to_owned())
    })?;
    let documents = calendar_documents(body)?;
    let mut events = Vec::new();
    for document in &documents {
        let parsed = parse_calendar(document, limits.clone())?;
        if events.len() + parsed.len() > limits.max_events {
            return Err(AerieError::Protocol(format!(
                "the calendar holds more events than the cap of {}",
                limits.max_events
            )));
        }
        events.extend(parsed);
    }
    Ok(events)
}

/// Parses one `VCALENDAR` document and returns its events.
///
/// The function unfolds every line first, then reads each `VEVENT` block. It
/// keeps `UID`, `SUMMARY`, `DTSTART`, `DTEND`, `ATTENDEE`, and `RRULE`, and
/// ignores every other property. An event with no `DTEND` ends one hour after
/// its start. An event with no `SUMMARY` is titled `(untitled)`.
///
/// The zone label comes from `DTSTART`. A `DTEND` that names another zone
/// does not change the label.
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] for an input line above
/// [`Limits::max_line`], a property line without a name or a colon, a
/// component that does not close or closes out of order, a `VEVENT` with no
/// `UID` or no `DTSTART`, an end that is not after the start, a date that
/// does not parse, and more than [`Limits::max_events`] events. A refused
/// date names the value.
pub fn parse_calendar(text: &str, limits: Limits) -> Result<Vec<Event>> {
    let lines = unfold(text, &limits)?;
    let mut events = Vec::new();
    let mut open: Vec<String> = Vec::new();
    let mut current: Option<Pending> = None;
    for line in &lines {
        if line.is_empty() {
            continue;
        }
        let (name, parameters, value) = split_property(line)?;
        match name.as_str() {
            "BEGIN" => begin(value, &mut current, &mut open)?,
            "END" => end(value, &mut current, &mut open, &mut events, &limits)?,
            _ => {
                if let Some(pending) = current.as_mut() {
                    pending.property(&name, parameters, value)?;
                }
            }
        }
    }
    if let Some(inmost) = open.last() {
        return Err(AerieError::Protocol(format!(
            "the calendar ends inside the component {inmost}"
        )));
    }
    Ok(events)
}

/// Opens one component.
fn begin(value: &str, current: &mut Option<Pending>, open: &mut Vec<String>) -> Result<()> {
    let component = value.trim().to_ascii_uppercase();
    if component.is_empty() {
        return Err(AerieError::Protocol(
            "the calendar holds a BEGIN property with no component name".to_owned(),
        ));
    }
    if component == "VEVENT" {
        if current.is_some() {
            return Err(AerieError::Protocol(
                "the calendar holds a VEVENT inside a VEVENT".to_owned(),
            ));
        }
        *current = Some(Pending::default());
    }
    open.push(component);
    Ok(())
}

/// Closes one component and records a finished event.
fn end(
    value: &str,
    current: &mut Option<Pending>,
    open: &mut Vec<String>,
    events: &mut Vec<Event>,
    limits: &Limits,
) -> Result<()> {
    let component = value.trim().to_ascii_uppercase();
    let Some(inmost) = open.pop() else {
        return Err(AerieError::Protocol(format!(
            "the calendar closes the component {component} without a BEGIN"
        )));
    };
    if inmost != component {
        return Err(AerieError::Protocol(format!(
            "the calendar closes the component {component} while {inmost} is open"
        )));
    }
    if component == "VEVENT" {
        let Some(pending) = current.take() else {
            return Err(AerieError::Protocol(
                "the calendar closes a VEVENT that never opened".to_owned(),
            ));
        };
        events.push(pending.finish()?);
        if events.len() > limits.max_events {
            return Err(AerieError::Protocol(format!(
                "the calendar holds more events than the cap of {}",
                limits.max_events
            )));
        }
    }
    Ok(())
}

/// Unfolds the input into logical lines.
///
/// A continuation line starts with one space or one tab, and that character
/// is removed. A physical line above the cap and an unfolded line above the
/// cap are both refusals.
fn unfold(text: &str, limits: &Limits) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for physical in text.split('\n') {
        let physical = physical.strip_suffix('\r').unwrap_or(physical);
        append_line(physical, limits, &mut current, &mut lines)?;
    }
    if !current.is_empty() {
        lines.push(current);
    }
    Ok(lines)
}

/// Appends one physical line, unfolding a continuation into the current line.
fn append_line(
    physical: &str,
    limits: &Limits,
    current: &mut String,
    lines: &mut Vec<String>,
) -> Result<()> {
    if physical.len() > limits.max_line {
        return Err(line_cap(limits));
    }
    if physical.starts_with(' ') || physical.starts_with('\t') {
        if current.is_empty() {
            return Err(AerieError::Protocol(
                "the calendar holds a continuation line with no line to continue".to_owned(),
            ));
        }
        current.push_str(&physical[1..]);
    } else {
        if !current.is_empty() {
            lines.push(std::mem::take(current));
        }
        current.push_str(physical);
    }
    if current.len() > limits.max_line {
        return Err(line_cap(limits));
    }
    Ok(())
}

/// Builds the refusal for a line above the cap.
fn line_cap(limits: &Limits) -> AerieError {
    AerieError::Protocol(format!(
        "the calendar holds a line above the cap of {} bytes",
        limits.max_line
    ))
}

/// The properties of one `VEVENT` that is not closed yet.
#[derive(Default)]
struct Pending {
    /// The uid, when the block named one.
    uid: Option<String>,
    /// The summary, when the block named one.
    summary: Option<String>,
    /// The start, in Unix seconds.
    starts_at: Option<i64>,
    /// The end, in Unix seconds.
    ends_at: Option<i64>,
    /// The zone label that came with the start.
    zone: Option<String>,
    /// The attendee addresses.
    attendees: Vec<String>,
    /// True when the block holds an `RRULE`.
    recurring: bool,
}

impl Pending {
    /// Reads one property of the block.
    fn property(&mut self, name: &str, parameters: &str, value: &str) -> Result<()> {
        match name {
            "UID" => {
                if self.uid.is_none() {
                    self.uid = Some(value.trim().to_owned());
                }
            }
            "SUMMARY" => {
                if self.summary.is_none() {
                    self.summary = Some(unescape_text(value));
                }
            }
            "DTSTART" => {
                let (instant, zone) = parse_time(parameters, value)?;
                self.starts_at = Some(instant);
                self.zone = Some(zone);
            }
            "DTEND" => {
                let (instant, _zone) = parse_time(parameters, value)?;
                self.ends_at = Some(instant);
            }
            "ATTENDEE" => {
                let address = attendee_address(value);
                if !address.is_empty() {
                    self.attendees.push(address.to_owned());
                }
            }
            "RRULE" => self.recurring = true,
            _ => {}
        }
        Ok(())
    }

    /// Returns the event, or the refusal for an incomplete block.
    fn finish(self) -> Result<Event> {
        let Some(uid) = self.uid.filter(|uid| !uid.is_empty()) else {
            return Err(AerieError::Protocol("a VEVENT has no UID".to_owned()));
        };
        let Some(starts_at) = self.starts_at else {
            return Err(AerieError::Protocol(format!(
                "the VEVENT {uid} has no DTSTART"
            )));
        };
        let ends_at = self
            .ends_at
            .unwrap_or_else(|| starts_at.saturating_add(DEFAULT_DURATION_SECS));
        if ends_at <= starts_at {
            return Err(AerieError::Protocol(format!(
                "the VEVENT {uid} ends at {ends_at} and does not end after the start {starts_at}"
            )));
        }
        let summary = self
            .summary
            .filter(|summary| !summary.trim().is_empty())
            .unwrap_or_else(|| UNTITLED.to_owned());
        Ok(Event {
            uid,
            summary,
            starts_at,
            ends_at,
            zone: self.zone.unwrap_or_else(|| FLOATING_ZONE.to_owned()),
            attendees: self.attendees,
            recurring: self.recurring,
        })
    }
}

/// Splits one content line into a name, the parameters, and the value.
///
/// The colon that separates the value is the first colon outside a quoted
/// parameter value. The name is upper case.
fn split_property(line: &str) -> Result<(String, &str, &str)> {
    let mut quoted = false;
    let mut colon = None;
    for (index, character) in line.char_indices() {
        match character {
            '"' => quoted = !quoted,
            ':' if !quoted => {
                colon = Some(index);
                break;
            }
            _ => {}
        }
    }
    let Some(colon) = colon else {
        return Err(AerieError::Protocol(format!(
            "the calendar holds a line without a colon: {}",
            shorten(line)
        )));
    };
    let head = &line[..colon];
    let value = &line[colon + 1..];
    let (name, parameters) = match head.split_once(';') {
        Some((name, parameters)) => (name, parameters),
        None => (head, ""),
    };
    let name = name.trim();
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(AerieError::Protocol(format!(
            "the calendar holds a property line with an invalid name: {}",
            shorten(head)
        )));
    }
    Ok((name.to_ascii_uppercase(), parameters, value))
}

/// Returns the value of one parameter, without the quotes.
fn parameter<'a>(parameters: &'a str, wanted: &str) -> Option<&'a str> {
    let mut quoted = false;
    let mut start = 0;
    let mut parts = Vec::new();
    for (index, character) in parameters.char_indices() {
        match character {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(&parameters[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&parameters[start..]);
    for part in parts {
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case(wanted) {
            return Some(unquoted(value));
        }
    }
    None
}

/// Returns a value without the quotes that surround it.
fn unquoted(value: &str) -> &str {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(value)
}

/// Reads one `DATE` or `DATE-TIME` value as an instant and a zone label.
///
/// A value that ends in `Z` is UTC. Any other value is the wall clock read as
/// if it were UTC, with the `TZID` label when the property has one. A date
/// with no time is midnight.
fn parse_time(parameters: &str, value: &str) -> Result<(i64, String)> {
    let value = value.trim();
    let (body, utc) = match value.strip_suffix('Z') {
        Some(body) => (body, true),
        None => (value, false),
    };
    let (year, month, day, hour, minute, second) = if body.len() == 8 {
        let (year, month, day) = date_fields(value, body)?;
        (year, month, day, 0, 0, 0)
    } else {
        let (date, time) = body.split_at_checked(8).ok_or_else(|| bad_date(value))?;
        if time.len() != 7 || !time.starts_with('T') {
            return Err(bad_date(value));
        }
        let (year, month, day) = date_fields(value, date)?;
        let (hour, minute, second) = time_fields(value, &time[1..])?;
        (year, month, day, hour, minute, second)
    };
    if !(1..=12).contains(&month) {
        return Err(bad_date(value));
    }
    let last = days_in_month(year, month);
    if day < 1 || day > last {
        return Err(bad_date(value));
    }
    if hour > 23 || minute > 59 || second > 59 {
        return Err(bad_date(value));
    }
    let zone = if utc {
        UTC_ZONE.to_owned()
    } else {
        parameter(parameters, "TZID")
            .filter(|zone| !zone.is_empty())
            .map_or_else(|| FLOATING_ZONE.to_owned(), str::to_owned)
    };
    Ok((unix_seconds(year, month, day, hour, minute, second), zone))
}

/// Reads the eight digits of a date part.
fn date_fields(value: &str, body: &str) -> Result<(i64, i64, i64)> {
    if body.len() != 8 || !body.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(bad_date(value));
    }
    Ok((
        number(&body[..4]).ok_or_else(|| bad_date(value))?,
        number(&body[4..6]).ok_or_else(|| bad_date(value))?,
        number(&body[6..8]).ok_or_else(|| bad_date(value))?,
    ))
}

/// Reads the six digits of a time part.
fn time_fields(value: &str, body: &str) -> Result<(i64, i64, i64)> {
    if body.len() != 6 || !body.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(bad_date(value));
    }
    Ok((
        number(&body[..2]).ok_or_else(|| bad_date(value))?,
        number(&body[2..4]).ok_or_else(|| bad_date(value))?,
        number(&body[4..6]).ok_or_else(|| bad_date(value))?,
    ))
}

/// Parses one decimal field.
fn number(text: &str) -> Option<i64> {
    text.parse::<i64>().ok()
}

/// Builds the refusal for a date that does not parse.
fn bad_date(value: &str) -> AerieError {
    AerieError::Protocol(format!(
        "the calendar holds a date that this build does not parse: {value}"
    ))
}

/// Returns the number of days in one month.
fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Returns true when the year is a leap year.
fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Returns the Unix seconds of one civil date and time, read as UTC.
fn unix_seconds(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> i64 {
    let year = year - if month <= 2 { 1 } else { 0 };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let shifted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    days * 86_400 + hour * 3600 + minute * 60 + second
}

/// Removes the calendar escapes from one text value.
fn unescape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('n') | Some('N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Returns the address of one attendee, without the `mailto:` scheme.
fn attendee_address(value: &str) -> &str {
    let value = value.trim();
    match value.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("mailto:") => value[7..].trim(),
        _ => value,
    }
}

/// The XML body of the one `REPORT`.
fn report_body() -> &'static str {
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
     <c:calendar-query xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\">\n\
       <d:prop>\n\
         <d:getetag/>\n\
         <c:calendar-data>\n\
           <c:comp name=\"VCALENDAR\">\n\
             <c:prop name=\"VERSION\"/>\n\
             <c:comp name=\"VEVENT\">\n\
               <c:prop name=\"UID\"/>\n\
               <c:prop name=\"SUMMARY\"/>\n\
               <c:prop name=\"DTSTART\"/>\n\
               <c:prop name=\"DTEND\"/>\n\
               <c:prop name=\"ATTENDEE\"/>\n\
               <c:prop name=\"RRULE\"/>\n\
             </c:comp>\n\
           </c:comp>\n\
         </c:calendar-data>\n\
       </d:prop>\n\
       <c:filter>\n\
         <c:comp-filter name=\"VCALENDAR\">\n\
           <c:comp-filter name=\"VEVENT\"/>\n\
         </c:comp-filter>\n\
       </c:filter>\n\
     </c:calendar-query>\n"
}

/// One parsed target.
struct Endpoint {
    /// The host name or the address literal.
    host: String,
    /// The port.
    port: u16,
    /// Whether the connection uses TLS.
    tls: bool,
}

impl Endpoint {
    /// Parses and validates a target.
    ///
    /// A bare target uses TLS unless the host is loopback. The `https://`
    /// prefix asks for TLS, and the `http://` prefix asks for plaintext, which
    /// only a loopback host accepts. A target with no port uses 443 for TLS
    /// and 80 for plaintext. A target holds no path, because the path is a
    /// separate argument.
    fn parse(target: &str) -> Result<Self> {
        let target = target.trim();
        if target.is_empty() {
            return Err(AerieError::Config(
                "a CalDAV target needs a host".to_owned(),
            ));
        }
        let lowered = target.to_ascii_lowercase();
        let (scheme, address) = if lowered.starts_with("https://") {
            (Some(true), &target["https://".len()..])
        } else if lowered.starts_with("http://") {
            (Some(false), &target["http://".len()..])
        } else {
            (None, target)
        };
        if address.contains(['/', '?', '#']) {
            return Err(AerieError::Config(format!(
                "the CalDAV target {target} holds a path, and the path is a separate argument"
            )));
        }
        let (host, port) = split_target(target, address)?;
        if host.is_empty() {
            return Err(AerieError::Config(format!(
                "the CalDAV target {target} has no host"
            )));
        }
        let loopback = is_loopback_host(&host);
        let tls = scheme.unwrap_or(!loopback);
        if !tls && !loopback {
            return Err(AerieError::Config(format!(
                "the CalDAV host {host} is remote and the target is plaintext, and a plaintext \
                 remote target is refused"
            )));
        }
        let port = port.unwrap_or(if tls { 443 } else { 80 });
        Ok(Self { host, port, tls })
    }

    /// Builds the bytes of the one request.
    fn request(&self, path: &str, authorization: Option<&str>, body: &str) -> Vec<u8> {
        let host = if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        };
        let mut request = format!(
            "REPORT {path} HTTP/1.1\r\n\
             Host: {host}\r\n\
             Depth: 1\r\n\
             Content-Type: application/xml; charset=utf-8\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n",
            body.len()
        );
        if let Some(authorization) = authorization {
            request.push_str("Authorization: ");
            request.push_str(authorization);
            request.push_str("\r\n");
        }
        request.push_str("\r\n");
        request.push_str(body);
        request.into_bytes()
    }

    /// Opens the connection to the target.
    async fn connect(&self, limits: &Limits) -> Result<Box<dyn IoStream>> {
        let host = self.host.clone();
        let port = self.port;
        let tls = self.tls;
        let attempt = async move {
            let tcp = TcpStream::connect((host.as_str(), port))
                .await
                .map_err(|error| io_error("connect", &error))?;
            let _ = tcp.set_nodelay(true);
            if !tls {
                // The host is loopback, so the traffic never leaves the host.
                return Ok(Box::new(tcp) as Box<dyn IoStream>);
            }
            let connector = TlsConnector::from(Arc::new(client_config()?));
            let name = ServerName::try_from(host.clone()).map_err(|error| {
                AerieError::Config(format!(
                    "the CalDAV host {host} is not a server name: {error}"
                ))
            })?;
            let stream = connector
                .connect(name, tcp)
                .await
                .map_err(|error| io_error("TLS", &error))?;
            Ok(Box::new(stream) as Box<dyn IoStream>)
        };
        timeout(limits.connect_timeout, attempt)
            .await
            .map_err(|_| timeout_error("connect", limits))?
    }

    /// Sends the request and reads the response.
    async fn exchange(&self, request: &[u8], limits: &Limits) -> Result<Response> {
        let mut stream = self.connect(limits).await?;
        timeout(limits.command_timeout, async {
            stream
                .write_all(request)
                .await
                .map_err(|error| io_error("REPORT", &error))?;
            stream
                .flush()
                .await
                .map_err(|error| io_error("REPORT", &error))?;
            read_response(&mut stream, limits).await
        })
        .await
        .map_err(|_| timeout_error("REPORT", limits))?
    }
}

/// One response from the server.
struct Response {
    /// The status code.
    status: u16,
    /// The body, after the framing is removed.
    body: Vec<u8>,
}

/// Reads one response and removes its framing.
async fn read_response(stream: &mut Box<dyn IoStream>, limits: &Limits) -> Result<Response> {
    let mut remaining = limits.max_response_bytes;
    let status_line = read_line(stream, limits, &mut remaining, "status line").await?;
    let mut fields = status_line.split_whitespace();
    let version = fields.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(AerieError::Protocol(format!(
            "the CalDAV server sent a status line that does not start with HTTP/1.: {}",
            shorten(&status_line)
        )));
    }
    let status = fields
        .next()
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| {
            AerieError::Protocol(format!(
                "the CalDAV server sent a status line without a code: {}",
                shorten(&status_line)
            ))
        })?;
    let mut content_length = None;
    let mut chunked = false;
    loop {
        let line = read_line(stream, limits, &mut remaining, "header").await?;
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(AerieError::Protocol(format!(
                "the CalDAV server sent a header without a colon: {}",
                shorten(&line)
            )));
        };
        let name = name.trim().to_ascii_lowercase();
        if name == "content-length" {
            content_length = Some(value.trim().parse::<usize>().map_err(|_| {
                AerieError::Protocol(format!(
                    "the CalDAV server sent a content length that does not parse: {}",
                    shorten(value)
                ))
            })?);
        } else if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
    }
    let body = if chunked {
        read_chunks(stream, limits, &mut remaining).await?
    } else if let Some(length) = content_length {
        if length > remaining {
            return Err(over_cap(limits));
        }
        let mut body = vec![0_u8; length];
        stream
            .read_exact(&mut body)
            .await
            .map_err(|error| io_error("body", &error))?;
        body
    } else {
        read_until_close(stream, limits, &mut remaining).await?
    };
    Ok(Response { status, body })
}

/// Reads one header line, or the status line, with the caps.
async fn read_line(
    stream: &mut Box<dyn IoStream>,
    limits: &Limits,
    remaining: &mut usize,
    step: &str,
) -> Result<String> {
    let mut line = Vec::new();
    loop {
        let mut byte = [0_u8; 1];
        let read = stream
            .read(&mut byte)
            .await
            .map_err(|error| io_error(step, &error))?;
        if read == 0 {
            return Err(AerieError::Protocol(format!(
                "the CalDAV server closed the connection before the {step} ended"
            )));
        }
        if *remaining == 0 {
            return Err(over_cap(limits));
        }
        *remaining -= 1;
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() > limits.max_line {
            return Err(AerieError::Protocol(format!(
                "the CalDAV server sent a line above the cap of {} bytes",
                limits.max_line
            )));
        }
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

/// Reads a body that uses chunked framing.
async fn read_chunks(
    stream: &mut Box<dyn IoStream>,
    limits: &Limits,
    remaining: &mut usize,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line = read_line(stream, limits, remaining, "chunk size").await?;
        let size_text = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| {
            AerieError::Protocol(format!(
                "the CalDAV server sent a chunk size that does not parse: {}",
                shorten(size_text)
            ))
        })?;
        if size == 0 {
            loop {
                let trailer = read_line(stream, limits, remaining, "trailer").await?;
                if trailer.is_empty() {
                    return Ok(body);
                }
            }
        }
        if size > *remaining {
            return Err(over_cap(limits));
        }
        let mut chunk = vec![0_u8; size];
        stream
            .read_exact(&mut chunk)
            .await
            .map_err(|error| io_error("body", &error))?;
        *remaining -= size;
        body.extend_from_slice(&chunk);
        let ending = read_line(stream, limits, remaining, "chunk end").await?;
        if !ending.is_empty() {
            return Err(AerieError::Protocol(
                "the CalDAV server sent a chunk that does not end with a line break".to_owned(),
            ));
        }
    }
}

/// Reads a body that ends when the server closes the connection.
async fn read_until_close(
    stream: &mut Box<dyn IoStream>,
    limits: &Limits,
    remaining: &mut usize,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let read = stream
            .read(&mut buffer)
            .await
            .map_err(|error| io_error("body", &error))?;
        if read == 0 {
            return Ok(body);
        }
        if read > *remaining {
            return Err(over_cap(limits));
        }
        *remaining -= read;
        body.extend_from_slice(&buffer[..read]);
    }
}

/// Builds the refusal for a response above the cap.
fn over_cap(limits: &Limits) -> AerieError {
    AerieError::Protocol(format!(
        "the CalDAV response is larger than the cap of {} bytes",
        limits.max_response_bytes
    ))
}

/// Splits the response body into one calendar document per `calendar-data`
/// element.
///
/// A `calendar-data` element that is not inside a response with an `href` is
/// a refusal, because it does not come from a collection member.
fn calendar_documents(body: &str) -> Result<Vec<String>> {
    let mut documents = Vec::new();
    let mut href_seen = false;
    let mut rest = body;
    while let Some(index) = rest.find('<') {
        rest = &rest[index..];
        if let Some(after) = rest.strip_prefix("</") {
            let end = after.find('>').ok_or_else(unterminated_element)?;
            rest = &after[end + 1..];
            continue;
        }
        let end = rest.find('>').ok_or_else(unterminated_element)?;
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        let name = tag.split_whitespace().next().unwrap_or_default();
        if name.is_empty() || tag.trim_end().ends_with('/') {
            continue;
        }
        match local_name(name).to_ascii_lowercase().as_str() {
            "response" => href_seen = false,
            "href" => {
                let (_, after) = take_element(rest, name)?;
                href_seen = true;
                rest = after;
            }
            "calendar-data" => {
                if !href_seen {
                    return Err(AerieError::Protocol(
                        "the CalDAV response holds a calendar-data element outside a response"
                            .to_owned(),
                    ));
                }
                let (text, after) = take_element(rest, name)?;
                documents.push(decode_entities(text)?);
                href_seen = false;
                rest = after;
            }
            _ => {}
        }
    }
    Ok(documents)
}

/// Returns the name of a tag without its namespace prefix.
fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// Returns the text of one element and the rest of the input.
fn take_element<'a>(rest: &'a str, name: &str) -> Result<(&'a str, &'a str)> {
    let closing = format!("</{name}>");
    let Some(stop) = rest.find(&closing) else {
        return Err(AerieError::Protocol(format!(
            "the CalDAV response holds a {name} element without an end"
        )));
    };
    Ok((&rest[..stop], &rest[stop + closing.len()..]))
}

/// Builds the refusal for a tag without an end.
fn unterminated_element() -> AerieError {
    AerieError::Protocol("the CalDAV response holds a tag without an end".to_owned())
}

/// Decodes the XML entities in one text node.
fn decode_entities(text: &str) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        let Some(end) = rest.find(';') else {
            return Err(AerieError::Protocol(
                "the CalDAV response holds an entity without a semicolon".to_owned(),
            ));
        };
        let entity = &rest[1..end];
        out.push(match entity {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            other => decode_numeric(other)?,
        });
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Decodes one numeric XML entity.
fn decode_numeric(entity: &str) -> Result<char> {
    let Some(digits) = entity.strip_prefix('#') else {
        return Err(AerieError::Protocol(format!(
            "the CalDAV response holds an entity that this build does not know: &{entity};"
        )));
    };
    let (radix, digits) = match digits
        .strip_prefix('x')
        .or_else(|| digits.strip_prefix('X'))
    {
        Some(digits) => (16, digits),
        None => (10, digits),
    };
    let code = u32::from_str_radix(digits, radix).map_err(|_| {
        AerieError::Protocol(format!(
            "the CalDAV response holds an entity that is not a number: &{entity};"
        ))
    })?;
    char::from_u32(code).ok_or_else(|| {
        AerieError::Protocol(format!(
            "the CalDAV response holds an entity that is not a character: &{entity};"
        ))
    })
}

/// Checks the path of the request.
fn request_path(path: &str) -> Result<String> {
    let path = path.trim();
    if path.is_empty() {
        return Err(AerieError::Config("a CalDAV path is empty".to_owned()));
    }
    if !path.starts_with('/') {
        return Err(AerieError::Config(format!(
            "the CalDAV path {path} does not start with a slash"
        )));
    }
    if path.contains(['\r', '\n', ' ']) {
        return Err(AerieError::Config(format!(
            "the CalDAV path {path} holds a character that a request line does not allow"
        )));
    }
    Ok(path.to_owned())
}

/// Builds the `Authorization` header value, when the credentials are present.
///
/// An empty user name with an empty secret sends no header. One value without
/// the other is a refusal, because the pair is not usable.
fn basic_authorization(credentials: &Credentials) -> Result<Option<String>> {
    let user = credentials.user.trim();
    let secret = credentials.secret.expose();
    if user.is_empty() && secret.is_empty() {
        return Ok(None);
    }
    if user.is_empty() || secret.is_empty() {
        return Err(AerieError::Config(
            "the CalDAV credentials need both a user name and a secret".to_owned(),
        ));
    }
    if user.contains(':') || user.contains(['\r', '\n']) {
        return Err(AerieError::Config(
            "the CalDAV user name holds a character that Basic authentication does not allow"
                .to_owned(),
        ));
    }
    Ok(Some(format!(
        "Basic {}",
        BASE64.encode(format!("{user}:{secret}"))
    )))
}

/// Returns true when the host is a loopback name or address.
fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

/// Splits a target into a host and a port.
fn split_target(target: &str, address: &str) -> Result<(String, Option<u16>)> {
    if let Some(rest) = address.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| {
            AerieError::Config(format!(
                "the CalDAV target {target} has an invalid IPv6 host"
            ))
        })?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        if after.is_empty() {
            return Ok((host.to_owned(), None));
        }
        let port = after.strip_prefix(':').ok_or_else(|| {
            AerieError::Config(format!(
                "the CalDAV target {target} needs a port after the IPv6 host"
            ))
        })?;
        return Ok((host.to_owned(), Some(parse_port(target, port)?)));
    }
    let Some((host, port)) = address.rsplit_once(':') else {
        return Ok((address.to_owned(), None));
    };
    if host.contains(':') {
        return Err(AerieError::Config(format!(
            "the CalDAV target {target} needs brackets around an IPv6 host"
        )));
    }
    Ok((host.to_owned(), Some(parse_port(target, port)?)))
}

/// Parses the port of a target.
fn parse_port(target: &str, text: &str) -> Result<u16> {
    text.parse::<u16>().map_err(|_| {
        AerieError::Config(format!(
            "the CalDAV target {target} has an invalid port: {text}"
        ))
    })
}

/// A stream that is either plain TCP or TLS.
trait IoStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> IoStream for T {}

/// Builds the client configuration with the public roots and the ring provider.
fn client_config() -> Result<ClientConfig> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Ok(ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Builds an error for one failed step.
fn io_error(step: &str, error: &std::io::Error) -> AerieError {
    AerieError::Protocol(format!(
        "the CalDAV connection failed at the {step} step: {error}"
    ))
}

/// Builds an error for a step that ran out of time.
fn timeout_error(step: &str, limits: &Limits) -> AerieError {
    AerieError::Protocol(format!(
        "the CalDAV server did not answer the {step} step within {:?}",
        limits.command_timeout
    ))
}

/// Cuts server text to the error cap.
fn shorten(text: &str) -> String {
    text.chars().take(MAX_ERROR_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::*;

    const SECRET: &str = "example-caldav-secret";
    const USER: &str = "example-user";
    const PATH: &str = "/calendars/example/";
    const START_UTC: i64 = 1_735_787_045;
    const END_UTC: i64 = 1_735_790_645;

    fn limits() -> Limits {
        Limits {
            connect_timeout: Duration::from_secs(2),
            command_timeout: Duration::from_secs(2),
            ..Limits::default()
        }
    }

    fn credentials() -> Credentials {
        Credentials {
            user: USER.to_owned(),
            secret: SecretValue::new(SECRET.to_owned()),
        }
    }

    /// Builds one event document from content lines.
    fn document(properties: &[&str]) -> String {
        let mut text = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\n");
        for property in properties {
            text.push_str(property);
            text.push_str("\r\n");
        }
        text.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
        text
    }

    /// Builds one multistatus response with one document per entry.
    fn multistatus(documents: &[String]) -> String {
        let mut body = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
             <d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\">\n",
        );
        for (index, document) in documents.iter().enumerate() {
            body.push_str(&format!(
                "<d:response><d:href>/calendars/example/{index}.ics</d:href>\
                 <d:propstat><d:prop><c:calendar-data>{document}</c:calendar-data>\
                 </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>\n"
            ));
        }
        body.push_str("</d:multistatus>\n");
        body
    }

    #[test]
    fn parses_a_simple_event() {
        let text = document(&[
            "UID:one@example.invalid",
            "SUMMARY:Example meeting",
            "DTSTART:20250102T030405Z",
            "DTEND:20250102T040405Z",
        ]);
        let events = parse_calendar(&text, limits()).unwrap();
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(event.uid, "one@example.invalid");
        assert_eq!(event.summary, "Example meeting");
        assert_eq!(event.starts_at, START_UTC);
        assert_eq!(event.ends_at, END_UTC);
        assert!(event.attendees.is_empty());
        assert!(!event.recurring);
    }

    #[test]
    fn unfolds_a_summary_over_two_lines() {
        let text = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:fold@example.invalid\r\n\
                    SUMMARY:Example long titl\r\n e\r\nDTSTART:20250102T030405Z\r\n\
                    END:VEVENT\r\nEND:VCALENDAR\r\n";
        let events = parse_calendar(text, limits()).unwrap();
        assert_eq!(events[0].summary, "Example long title");
    }

    #[test]
    fn reads_a_start_that_ends_in_z_as_utc() {
        let text = document(&[
            "UID:utc@example.invalid",
            "DTSTART:20250102T030405Z",
            "DTEND:20250102T040405Z",
        ]);
        let events = parse_calendar(&text, limits()).unwrap();
        assert_eq!(events[0].starts_at, START_UTC);
        assert_eq!(events[0].zone, UTC_ZONE);
    }

    #[test]
    fn reads_a_start_with_a_zone_label_without_converting_it() {
        let text = document(&[
            "UID:zone@example.invalid",
            "DTSTART;TZID=Europe/Paris:20250102T030405",
            "DTEND;TZID=Europe/Paris:20250102T040405",
        ]);
        let events = parse_calendar(&text, limits()).unwrap();
        assert_eq!(events[0].starts_at, START_UTC);
        assert_eq!(events[0].zone, "Europe/Paris");
    }

    #[test]
    fn strips_the_mailto_scheme_from_an_attendee() {
        let text = document(&[
            "UID:attendee@example.invalid",
            "DTSTART:20250102T030405Z",
            "ATTENDEE;CN=Example Person:mailto:alice@example.invalid",
            "ATTENDEE:mailto:bob@example.invalid",
        ]);
        let events = parse_calendar(&text, limits()).unwrap();
        assert_eq!(
            events[0].attendees,
            vec![
                "alice@example.invalid".to_owned(),
                "bob@example.invalid".to_owned()
            ]
        );
    }

    #[test]
    fn marks_an_event_with_an_rrule_as_recurring() {
        let text = document(&[
            "UID:series@example.invalid",
            "DTSTART:20250102T030405Z",
            "RRULE:FREQ=WEEKLY",
        ]);
        let events = parse_calendar(&text, limits()).unwrap();
        assert!(events[0].recurring);
        let new = events[0].as_new_event("example-calendar");
        assert_eq!(new.series_id, Some("series@example.invalid"));
        assert!(new.allow_overlap);
    }

    #[test]
    fn refuses_an_unterminated_component() {
        let text = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:open@example.invalid\r\n\
                    DTSTART:20250102T030405Z\r\n";
        let error = parse_calendar(text, limits()).unwrap_err();
        assert!(error.to_string().contains("VEVENT"), "{error}");
    }

    #[test]
    fn refuses_a_vevent_without_a_uid() {
        let text = document(&["SUMMARY:Example meeting", "DTSTART:20250102T030405Z"]);
        let error = parse_calendar(&text, limits()).unwrap_err();
        assert!(error.to_string().contains("UID"), "{error}");
    }

    #[test]
    fn refuses_a_date_that_does_not_parse_and_names_the_value() {
        let text = document(&["UID:bad-date@example.invalid", "DTSTART:20251301T090000Z"]);
        let error = parse_calendar(&text, limits()).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("20251301T090000Z"), "{message}");
    }

    #[test]
    fn refuses_more_events_than_the_cap() {
        let first = document(&["UID:one@example.invalid", "DTSTART:20250102T030405Z"]);
        let second = document(&["UID:two@example.invalid", "DTSTART:20250102T030405Z"]);
        let text = first + &second;
        let error = parse_calendar(
            &text,
            Limits {
                max_events: 1,
                ..limits()
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("cap of 1"), "{error}");
    }

    #[test]
    fn refuses_a_line_above_the_cap() {
        let text = document(&[
            "UID:long@example.invalid",
            "DTSTART:20250102T030405Z",
            "SUMMARY:Example summary that is longer than the cap",
        ]);
        let error = parse_calendar(
            &text,
            Limits {
                max_line: 32,
                ..limits()
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("cap of 32"), "{error}");
    }

    /// The canned answer of one fake server.
    struct Reply {
        status: &'static str,
        body: String,
        silent: bool,
    }

    impl Default for Reply {
        fn default() -> Self {
            Self {
                status: "207 Multi-Status",
                body: String::new(),
                silent: false,
            }
        }
    }

    /// Runs a fake server for one connection and returns the lines that it saw.
    async fn serve(reply: Reply) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let handle = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut reader = BufReader::new(read);
            let mut seen: Vec<String> = Vec::new();
            let mut length = 0_usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    break;
                }
                let line = line.trim_end_matches(['\r', '\n']).to_owned();
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
                seen.push(line);
            }
            let mut body = vec![0_u8; length];
            if length > 0 {
                let _ = reader.read_exact(&mut body).await;
            }
            if reply.silent {
                // Hold the connection open without an answer, so the client
                // runs out of time instead of seeing a close.
                tokio::time::sleep(Duration::from_secs(2)).await;
                return seen;
            }
            let head = format!(
                "HTTP/1.1 {}\r\nContent-Type: application/xml\r\nContent-Length: {}\r\n\r\n",
                reply.status,
                reply.body.len()
            );
            if write.write_all(head.as_bytes()).await.is_ok() {
                let _ = write.write_all(reply.body.as_bytes()).await;
            }
            seen
        });
        (address, handle)
    }

    #[tokio::test]
    async fn fetches_two_documents() {
        let first = document(&[
            "UID:one@example.invalid",
            "SUMMARY:First",
            "DTSTART:20250102T030405Z",
            "DTEND:20250102T040405Z",
        ]);
        let second = document(&[
            "UID:two@example.invalid",
            "SUMMARY:Second",
            "DTSTART:20250103T030405Z",
        ]);
        let reply = Reply {
            body: multistatus(&[first, second]),
            ..Reply::default()
        };
        let (address, server) = serve(reply).await;
        let events = fetch(&address, &credentials(), PATH, limits())
            .await
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].uid, "one@example.invalid");
        assert_eq!(events[1].uid, "two@example.invalid");
        let seen = server.await.unwrap();
        assert!(seen.iter().any(|line| line == "Depth: 1"), "{seen:?}");
        assert!(
            seen.iter()
                .any(|line| line.starts_with("Authorization: Basic ")),
            "{seen:?}"
        );
        assert!(
            seen.iter()
                .any(|line| line.starts_with(&format!("REPORT {PATH} "))),
            "{seen:?}"
        );
        assert!(!format!("{:?}", credentials()).contains(SECRET));
    }

    #[tokio::test]
    async fn refuses_a_status_outside_the_2xx_range() {
        let reply = Reply {
            status: "404 Not Found",
            body: String::new(),
            silent: false,
        };
        let (address, server) = serve(reply).await;
        let error = fetch(&address, &credentials(), PATH, limits())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("404"), "{error}");
        let _ = server.await;
    }

    #[tokio::test]
    async fn refuses_a_response_above_the_cap() {
        let reply = Reply {
            body: multistatus(&[document(&[
                "UID:one@example.invalid",
                "DTSTART:20250102T030405Z",
            ])]),
            ..Reply::default()
        };
        let (address, server) = serve(reply).await;
        let error = fetch(
            &address,
            &credentials(),
            PATH,
            Limits {
                max_response_bytes: 256,
                ..limits()
            },
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("cap of 256"), "{error}");
        let _ = server.await;
    }

    #[tokio::test]
    async fn refuses_a_plaintext_remote_target() {
        let error = fetch("http://example.invalid:80", &credentials(), PATH, limits())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("plaintext"), "{error}");
    }

    #[tokio::test]
    async fn names_the_step_that_timed_out() {
        let reply = Reply {
            silent: true,
            ..Reply::default()
        };
        let (address, _server) = serve(reply).await;
        let error = fetch(
            &address,
            &credentials(),
            PATH,
            Limits {
                command_timeout: Duration::from_millis(200),
                ..limits()
            },
        )
        .await
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("REPORT"), "{message}");
        assert!(message.contains("within"), "{message}");
    }
}
