//! Audio capture from the machine's own input device.
//!
//! There is no audio protocol an agent can speak the way it speaks X11: a capture device
//! is owned by a sound server, and the server is what grants access. So this module runs
//! a recorder that is already on the machine — `parec` from PulseAudio or PipeWire, or
//! `pw-record` from PipeWire — and wraps what it produces. That is a deliberate
//! exception to the rule that this agent speaks protocols itself, and the reason is that
//! the alternative is a C binding to a sound server in the binary of an agent whose job
//! is to be small and auditable.
//!
//! What a recorder gives is raw PCM. It is wrapped in a WAV header here, because a
//! header is twelve fields and a reader that cannot open the file is not evidence. The
//! format is fixed — 16-bit little-endian, 16 kHz, mono — so nothing about the file
//! depends on a setting that the command does not state.
//!
//! Audio is off unless the machine opts in, every recording is one explicit act with a
//! duration and a maximum of ten minutes, and the row that records it holds the duration,
//! the size, and the hash and never the sound.

use aerie_core::{AerieError, Result};

/// The longest one recording may be, in seconds.
///
/// The plan's limit is ten minutes, and it is a limit on the command and not on the
/// person: a recording that runs longer is a recording nobody is watching.
pub const MAX_SECS: u64 = 10 * 60;

/// The sample rate of every recording.
pub const RATE: u32 = 16_000;

/// The channel count of every recording.
pub const CHANNELS: u16 = 1;

/// The bits per sample of every recording.
pub const BITS: u16 = 16;

/// How long the recorder is given beyond the recording itself, in seconds.
///
/// A sound server takes a moment to start a stream: a request for one second that killed
/// the recorder after one second would produce nothing at all. The extra time is not
/// returned to the caller — the recording is trimmed to the duration that was asked for
/// — so it exists to make a short recording possible, not longer.
pub const STARTUP_GRACE_SECS: u64 = 2;

/// The recorders this build knows, in the order it tries them.
///
/// PulseAudio and PipeWire both ship `parec`; a PipeWire-only host has `pw-record`. A
/// machine with neither has no sound server this build can reach, and the command says
/// so rather than recording silence.
pub const RECORDERS: [&str; 2] = ["parec", "pw-record"];

/// Returns the recorder to use, or `None` when the machine has neither.
#[must_use]
pub fn recorder() -> Option<&'static str> {
    RECORDERS.into_iter().find(|name| on_path(name))
}

/// Returns true when a program is on the search path.
fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(name);
        candidate.is_file()
    })
}

/// Wraps raw PCM in a WAV header.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the buffer is not a whole number of samples.
pub fn wav(pcm: &[u8]) -> Result<Vec<u8>> {
    let frame = usize::from(CHANNELS) * usize::from(BITS / 8);
    if !pcm.len().is_multiple_of(frame) {
        return Err(AerieError::Invalid(format!(
            "{} bytes is not a whole number of {frame}-byte frames",
            pcm.len()
        )));
    }
    let data_len = u32::try_from(pcm.len()).map_err(|_| {
        AerieError::Invalid("the recording is too long for a WAV header".to_owned())
    })?;
    let byte_rate = RATE * u32::from(CHANNELS) * u32::from(BITS / 8);
    let block_align = CHANNELS * (BITS / 8);
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&CHANNELS.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&BITS.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    Ok(out)
}

/// Records for `seconds` and returns a WAV.
///
/// The recorder is stopped at the deadline and whatever it produced is kept: a recording
/// that ends a fraction early is a recording, and refusing it would lose the audio that
/// did arrive.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a duration outside the limit,
/// [`AerieError::Config`] when there is no recorder or no device, and
/// [`AerieError::Storage`] when the recorder cannot be started.
pub fn record(seconds: u64) -> Result<Vec<u8>> {
    if seconds == 0 || seconds > MAX_SECS {
        return Err(AerieError::Invalid(format!(
            "a recording is between 1 and {MAX_SECS} seconds, not {seconds}"
        )));
    }
    let Some(recorder) = recorder() else {
        return Err(AerieError::Config(format!(
            "there is no audio recorder on this machine: none of {} is on the path",
            RECORDERS.join(", ")
        )));
    };
    let mut command = std::process::Command::new(recorder);
    match recorder {
        "parec" => {
            command.args([
                "--format=s16le",
                &format!("--rate={RATE}"),
                &format!("--channels={CHANNELS}"),
                "--raw",
            ]);
        }
        _ => {
            command.args([
                "--format=s16",
                &format!("--rate={RATE}"),
                &format!("--channels={CHANNELS}"),
                "--raw",
            ]);
        }
    }
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| AerieError::Storage(format!("start {recorder}: {e}")))?;
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(seconds + STARTUP_GRACE_SECS);
    // The child is read on its own thread so the deadline is not the read's business: a
    // recorder that blocks on a full pipe must still be stopped on time.
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AerieError::Storage(format!("{recorder} has no output")))?;
    let reader = std::thread::spawn(move || {
        use std::io::Read as _;
        let mut pcm = Vec::new();
        let _ = stdout.read_to_end(&mut pcm);
        pcm
    });
    while std::time::Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // A recorder that ignores its pipe is stopped; the audio it made is already read.
    let _ = child.kill();
    let status = child.wait();
    let pcm = reader.join().unwrap_or_default();
    if pcm.is_empty() {
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            use std::io::Read as _;
            let _ = pipe.read_to_string(&mut stderr);
        }
        return Err(AerieError::Config(format!(
            "{recorder} produced no audio{}",
            if stderr.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", stderr.trim())
            }
        )));
    }
    let _ = status;
    // The duration that was asked for is the duration that is returned: the extra time
    // exists to let the stream start, and a caller that asked for one second does not get
    // three.
    let frame = usize::from(CHANNELS) * usize::from(BITS / 8);
    let wanted = usize::try_from(seconds).unwrap_or(usize::MAX) * RATE as usize * frame;
    if pcm.len() > wanted {
        wav(&pcm[..wanted - wanted % frame])
    } else {
        wav(&pcm[..pcm.len() - pcm.len() % frame])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_header_describes_the_pcm_that_follows() {
        let wav = wav(&[0u8; 320]).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
        assert_eq!(
            u16::from_le_bytes(wav[20..22].try_into().unwrap()),
            1,
            "PCM"
        );
        assert_eq!(
            u16::from_le_bytes(wav[22..24].try_into().unwrap()),
            CHANNELS
        );
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), RATE);
        assert_eq!(
            u32::from_le_bytes(wav[28..32].try_into().unwrap()),
            RATE * 2,
            "bytes a second"
        );
        assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), BITS);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 320);
        assert_eq!(wav.len(), 44 + 320);
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()),
            36 + 320,
            "the RIFF size counts everything after itself"
        );
    }

    #[test]
    fn a_partial_frame_is_refused() {
        assert!(wav(&[0u8; 3]).is_err());
        assert!(wav(&[]).is_ok());
    }

    #[test]
    fn a_duration_outside_the_limit_is_refused() {
        let error = record(0).unwrap_err();
        assert!(error.to_string().contains("between 1"), "{error}");
        let error = record(MAX_SECS + 1).unwrap_err();
        assert!(error.to_string().contains("between 1"), "{error}");
    }

    /// Records one second from the machine's own device.
    ///
    /// Gated on `AERIE_AUDIO_TEST`, which only `scripts/audio-check.sh` sets: a test that
    /// opens the microphone of whoever runs the suite is not a test that a person agreed
    /// to.
    #[test]
    fn one_second_of_audio_is_a_wav() {
        if std::env::var_os("AERIE_AUDIO_TEST").is_none() {
            return;
        }
        if recorder().is_none() {
            eprintln!("audio-check: no recorder on this machine, so the capture was skipped");
            return;
        }
        let wav = record(1).expect("one second of audio");
        assert_eq!(&wav[0..4], b"RIFF");
        let data = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert!(data > 0, "the recording holds no samples");
        assert_eq!(wav.len(), 44 + data);
        // A second of 16 kHz mono is 32 000 bytes; the deadline can stop it a little
        // early or late, so the size is checked as a band and not a number.
        assert!(
            (data as i64 - 32_000).abs() < 16_000,
            "a one-second recording held {data} bytes"
        );
    }
}
