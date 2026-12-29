// Text attachments are bounded and labelled by file name. Paths stay local.
// An explicit clipboard action can add a single PNG. The sender verifies
// vision support before building a request with structured image parts.

use std::path::{Path, PathBuf};

use aerie_core::Result;

/// How many files one message may carry.
///
/// Eight is a page of context, not a directory: the limit exists because every attachment is sent
/// with every following message in a conversation, and a prompt that grows without a bound is a
/// context window that fills and a bill that follows it.
pub const MAX_ATTACHMENTS: usize = 8;

/// How many bytes of one file are read.
///
/// A text file that is larger than this is not a file a person meant to attach; it is a log, a dump,
/// or a mistake. Reading a slice of it would attach a truncated document that looks complete, so the
/// whole file is refused and the sentence says the size.
pub const MAX_ATTACHMENT_BYTES: u64 = 64 * 1024;

/// One file, as the composer holds it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Attachment {
    /// The file's own name, which is what the transcript and the provider see. Never the path: the
    /// directory a person works in is not the model's business.
    pub name: String,
    /// The contents, as text.
    pub text: String,
    /// Re-encoded PNG bytes for a clipboard image. Kept out of transcript text.
    pub png: Option<std::sync::Arc<Vec<u8>>>,
}

impl Attachment {
    /// The number of bytes the attachment takes, for the line under the composer.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.png.as_ref().map_or(self.text.len(), |data| data.len())
    }
}

/// Encode an explicit clipboard paste with no file names or source metadata.
pub(crate) fn clipboard_image() -> Result<Attachment> {
    let mut clipboard = arboard::Clipboard::new()
        .map_err(|_| aerie_core::AerieError::Invalid("Cannot open the clipboard.".into()))?;
    let data = clipboard.get_image().map_err(|_| {
        aerie_core::AerieError::Invalid("Copy an image or take a screenshot first.".into())
    })?;
    encode_image(data.width, data.height, &data.bytes)
}

fn encode_image(width: usize, height: usize, rgba: &[u8]) -> Result<Attachment> {
    use image::ImageEncoder as _;
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || width * height > 9_000_000
        || width * height * 4 != rgba.len()
    {
        return Err(aerie_core::AerieError::Invalid(
            "Select a smaller image, up to 9 megapixels and 4096 pixels per side.".into(),
        ));
    }
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            rgba,
            width as u32,
            height as u32,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|_| aerie_core::AerieError::Invalid("Could not encode the image.".into()))?;
    if bytes.len() > 512 * 1024 {
        return Err(aerie_core::AerieError::Invalid(
            "The image exceeds 512 KiB. Capture a smaller area.".into(),
        ));
    }
    Ok(Attachment {
        name: "Clipboard.png".into(),
        text: String::new(),
        png: Some(std::sync::Arc::new(bytes)),
    })
}

pub(crate) fn thumbnail(file: &Attachment) -> slint::Image {
    let Some(bytes) = &file.png else {
        return slint::Image::default();
    };
    let Ok(image) = image::load_from_memory_with_format(bytes, image::ImageFormat::Png) else {
        return slint::Image::default();
    };
    let small = image.thumbnail(640, 320).to_rgba8();
    slint::Image::from_rgba8(
        slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            small.as_raw(),
            small.width(),
            small.height(),
        ),
    )
}

#[test]
fn only_bounded_rgba_becomes_a_png() {
    assert!(encode_image(usize::MAX, 1, &[]).is_err());
    assert!(encode_image(1, 1, &[]).is_err());
    let image = encode_image(1, 1, &[1, 2, 3, 255]).unwrap();
    assert!(image.png.unwrap().starts_with(b"\x89PNG"));
}

/// Reads one file as an attachment, or says why it cannot be one.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] for a path that is a directory, a file larger than
/// [`MAX_ATTACHMENT_BYTES`], a file that is not UTF-8 (an image, a PDF, a binary), and a file that
/// cannot be read. Every refusal is a sentence a person can act on, because the alternative is a
/// silent omission in a message they believe carries the file.
pub fn read_attachment(path: &Path) -> Result<Attachment> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let meta = std::fs::metadata(path)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("cannot read {name}: {e}")))?;
    if meta.is_dir() {
        return Err(aerie_core::AerieError::Invalid(format!(
            "{name} is a directory; attach a file"
        )));
    }
    if meta.len() > MAX_ATTACHMENT_BYTES {
        return Err(aerie_core::AerieError::Invalid(format!(
            "{name} is {} bytes, and one attachment may be at most {} bytes",
            meta.len(),
            MAX_ATTACHMENT_BYTES
        )));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("cannot read {name}: {e}")))?;
    let text = String::from_utf8(bytes).map_err(|_| {
        aerie_core::AerieError::Invalid(format!(
            "{name} is not text; this composer attaches text files only"
        ))
    })?;
    Ok(Attachment {
        name,
        text,
        png: None,
    })
}

/// Opens the session's file dialog and returns what was chosen.
///
/// Linux asks the desktop portal, not this program: the session already runs one, and asking it
/// means the window draws no file list of its own and needs no GTK at build time (ADR 0030). macOS
/// and Windows use their native dialog.
///
/// A Linux session with no portal is a real session — a bare X server, a remote shell, a machine
/// where the service is not running — so [`picker_usable`] answers first and the window offers a
/// field to type a path into instead. This function is only called when the dialog can work.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Unavailable`] when the dialog cannot be shown. A dialog the
/// person closed is `Ok(None)`, which is not an error.
pub fn pick_files() -> Result<Option<Vec<PathBuf>>> {
    let chosen = rfd::FileDialog::new()
        .set_title("Attach files")
        .add_filter(
            "Text",
            &[
                "txt", "md", "rs", "toml", "json", "yaml", "yml", "csv", "log", "sh", "py", "ts",
                "js", "html", "css", "sql",
            ],
        )
        .add_filter("All files", &["*"])
        .pick_files();
    Ok(chosen)
}

/// True when the platform file dialog can be offered.
///
/// It is asked once, at start, because a picker that fails when a person clicks it is a click that
/// does nothing. On Linux the dialog is the desktop portal's, and a session with no
/// `DBUS_SESSION_BUS_ADDRESS` cannot have a portal: the service is reached over the session bus
/// and there is none. macOS and Windows use their own dialog, which needs no session bus.
#[must_use]
pub fn picker_usable() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|value| !value.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory that is removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("aerie-attach-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_text_file_is_read_and_named_by_its_own_name() {
        let dir = Scratch::new("text");
        let path = dir.0.join("notes.md");
        std::fs::write(&path, b"# hello\n").unwrap();
        let attachment = read_attachment(&path).unwrap();
        assert_eq!(attachment.name, "notes.md");
        assert_eq!(attachment.text, "# hello\n");
        assert_eq!(attachment.bytes(), 8);
        // The path is not what travels: a provider is not told which directory a person works in.
        assert!(!attachment.name.contains(dir.0.to_string_lossy().as_ref()));
    }

    #[test]
    fn a_binary_file_is_refused_rather_than_attached_as_nonsense() {
        let dir = Scratch::new("binary");
        let path = dir.0.join("shot.png");
        std::fs::write(&path, [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x00, 0xff]).unwrap();
        let refused = read_attachment(&path).unwrap_err();
        assert!(
            refused.message().contains("not text"),
            "the sentence says what the problem is: {}",
            refused.message()
        );
    }

    #[test]
    fn a_file_past_the_limit_is_refused_before_it_is_read() {
        let dir = Scratch::new("large");
        let path = dir.0.join("app.log");
        let one_past = usize::try_from(MAX_ATTACHMENT_BYTES).unwrap() + 1;
        std::fs::write(&path, vec![b'a'; one_past]).unwrap();
        let refused = read_attachment(&path).unwrap_err();
        assert!(
            refused.message().contains("at most"),
            "{}",
            refused.message()
        );
    }

    #[test]
    fn a_directory_is_not_an_attachment() {
        let dir = Scratch::new("dir");
        let inside = dir.0.join("inner");
        std::fs::create_dir_all(&inside).unwrap();
        let refused = read_attachment(&inside).unwrap_err();
        assert!(
            refused.message().contains("directory"),
            "{}",
            refused.message()
        );
    }

    #[test]
    fn a_missing_file_says_which_one() {
        let refused = read_attachment(Path::new("/nonexistent/aerie/notes.md")).unwrap_err();
        assert!(
            refused.message().contains("notes.md"),
            "{}",
            refused.message()
        );
    }
}
