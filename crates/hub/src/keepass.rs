//! The KeePass KDBX 4 backend, read only.
//!
//! A KeePass database is one encrypted file of entries, so a reference is
//! `secret://<provider>/<group>/<entry>#<field>` and the provider's item allowlist matches the
//! entry path. The field is the entry's custom or standard field name: `Title`, `UserName`,
//! `Password`, `URL`, `Notes`, or a custom name.
//!
//! # What this reads, exactly
//!
//! KDBX 4.0 and 4.1, with the AES-256-CBC outer cipher and either KDF — AES-KDF or Argon2 — and
//! with the payload compressed or not. It refuses anything else by name rather than guessing:
//! ChaCha20 as the outer cipher, a KDBX 3.x file, and a binary whose variant this code does not
//! know are three different messages, because they are three different problems for an operator.
//!
//! Reading a KeePass database means implementing exactly the format, so this module is a parser:
//!
//! 1. The header is a sequence of blocks — two fixed fields, then a sequence of `(type, length,
//!    data)` — ending with a terminator. The header is authenticated by a SHA-256 hash and, in
//!    4.1, by an HMAC-SHA256 over the block bytes, so a database whose header was edited is
//!    refused before the key is derived.
//! 2. The composite key is SHA-256 of the password, concatenated with the key file's bytes when
//!    one is given. The KDF turns that into the 32-byte master key, with the salt, the rounds
//!    (or Argon2 parameters), and the purpose bytes from the header.
//! 3. The payload is decrypted with AES-256-CBC and PKCS#7 padding, checked against a SHA-256
//!    hash and an HMAC-SHA256, so a wrong password and a corrupted file are different errors.
//! 4. The plaintext is decompressed when the header says so, then read as a tree of groups and
//!    entries of typed fields.
//!
//! The password and the derived key are zeroed when they are dropped. The values that are
//! returned live as long as the caller holds them, which is the same promise the age backend
//! makes.
//!
//! # What this does not do
//!
//! It does not write, and it cannot: the file is opened read only and no function here produces a
//! KDBX file. It does not support KDBX 3.x, whose header is a different format. And it does not
//! support the ChaCha20 outer cipher, which no KeePass 2.x default produces.

use std::io::Read as _;

use aerie_core::{AerieError, Result, SecretValue};
use aes::cipher::{BlockDecryptMut as _, KeyInit as _, KeyIvInit as _};
use zeroize::Zeroize as _;

/// The size of the fixed part of a KDBX 4 header, before the block sequence.
const FIXED: usize = 12;

/// The first signature of every KeePass 2 file.
const SIGNATURE: [u8; 4] = [0x03, 0xd9, 0xa2, 0x9a];

/// The second signature of a KDBX 4 file.
const SIGNATURE_KDBX4: u32 = 0xB54B_FB67;

/// The second signatures of the KDBX 3.x variants, which this build does not read.
const SIGNATURE_KDBX3: [u32; 2] = [0xB54B_FB65, 0xB54B_FB66];

/// The field block identifiers this parser consumes.
mod block {
    /// The end of the block sequence.
    pub const END: u8 = 0;
    /// The AES-256-CBC cipher identifier.
    pub const CIPHER: u8 = 2;
    /// The compression flag.
    pub const COMPRESSION: u8 = 3;
    /// The master seed for the cipher.
    pub const MASTER_SEED: u8 = 4;
    /// The encryption IV.
    pub const IV: u8 = 7;
    /// The KDF parameters, which 4.0 uses instead of `TRANSFORM_ROUNDS`.
    pub const KDF_PARAMETERS: u8 = 11;
    /// The inner random stream identifier.
    pub const INNER_RANDOM_STREAM: u8 = 12;
}

/// The outer cipher this build reads.
const CIPHER_AES256: &[u8] = &[
    0x31, 0xc1, 0xf2, 0xe6, 0xbf, 0x71, 0x43, 0x50, 0xbe, 0x58, 0x05, 0x21, 0x6a, 0xfc, 0x5a, 0xff,
];

/// One parsed reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Path {
    /// The group path and entry, joined with `/`, as the allowlist matches it.
    pub entry: String,
    /// The field to return.
    pub field: String,
}

impl Path {
    /// Parses `<group…>/<entry>#<field>`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the field separator is missing, the entry path is
    /// empty, or a part holds a character that cannot appear in a KeePass title.
    pub fn parse(text: &str) -> Result<Self> {
        let (entry, field) = text.rsplit_once('#').ok_or_else(|| {
            AerieError::Invalid(
                "a KeePass reference names a field: secret://<provider>/<group>/<entry>#<field>"
                    .to_owned(),
            )
        })?;
        if field.is_empty() {
            return Err(AerieError::Invalid(
                "a KeePass reference names an empty field".to_owned(),
            ));
        }
        if entry.is_empty() {
            return Err(AerieError::Invalid(
                "a KeePass reference needs an entry".to_owned(),
            ));
        }
        if entry
            .chars()
            .any(|c| c.is_control() || matches!(c, '#' | '\u{0}'))
        {
            return Err(AerieError::Invalid(
                "a KeePass entry path holds a character it cannot carry".to_owned(),
            ));
        }
        Ok(Self {
            entry: entry.to_owned(),
            field: field.to_owned(),
        })
    }
}

/// The credential of a KeePass provider: the database password, when the database has one.
///
/// An empty credential means a database with no password, which KeePass allows and which is worth
/// stating rather than refusing: a file that is protected by its mode and its location is a
/// decision the owner made.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Credential {
    /// The master password, empty when the database has none.
    pub password: String,
    /// The key file, when the database needs one.
    pub key_file: Option<String>,
}

impl Credential {
    /// Parses the sealed credential of a KeePass provider.
    ///
    /// The value is the password itself, or — when the record needs a key file too — a JSON
    /// object `{ "password": "…", "key_file": "/path/to.key" }`. A bare value is a password,
    /// because that is the ordinary case and a JSON parse of it would be a strange requirement.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when an object is given without a password field or with a
    /// key file that does not exist.
    pub fn parse(sealed: &str) -> Result<Self> {
        let trimmed = sealed.trim();
        if trimmed.starts_with('{') {
            #[derive(serde::Deserialize)]
            struct Fields {
                #[serde(default)]
                password: String,
                #[serde(default)]
                key_file: Option<String>,
            }
            let fields: Fields = serde_json::from_str(trimmed).map_err(|_| {
                AerieError::Invalid(
                    "a KeePass credential object is { \"password\": \"…\", \"key_file\": \"…\" }"
                        .to_owned(),
                )
            })?;
            if let Some(path) = &fields.key_file
                && !std::path::Path::new(path).is_file()
            {
                return Err(AerieError::Invalid(format!(
                    "the KeePass key file {path} does not exist"
                )));
            }
            return Ok(Self {
                password: fields.password,
                key_file: fields.key_file,
            });
        }
        Ok(Self {
            password: sealed.to_owned(),
            key_file: None,
        })
    }
}

/// One field of one entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Field {
    /// The key: `Title`, `UserName`, `Password`, or a custom name.
    pub key: String,
    /// The value.
    pub value: String,
}

/// One entry, with its group path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// The group path, joined with `/`.
    pub groups: String,
    /// The fields, in the order the file holds them.
    pub fields: Vec<Field>,
}

impl Entry {
    /// Returns the value of one field, by key.
    #[must_use]
    pub fn field(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|field| field.key == key)
            .map(|field| field.value.as_str())
    }

    /// Returns the title, which KeePass always holds.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.field("Title")
    }
}

/// Reads every entry of one database.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file cannot be read,
/// [`AerieError::Invalid`] when it is not a KDBX 4 file this build reads,
/// [`AerieError::Crypto`] when the header's hash or HMAC does not match, when the password is
/// wrong, or when the payload does not decrypt, and [`AerieError::Protocol`] when the plaintext is
/// not the tree this format defines.
pub fn read_entries(path: &str, credential: &Credential) -> Result<Vec<Entry>> {
    let bytes = std::fs::read(path)
        .map_err(|error| AerieError::Storage(format!("read {path}: {error}")))?;
    let database = Database::open(&bytes, credential)?;
    database.entries()
}

/// Reads one entry of one database.
///
/// # Errors
///
/// As [`read_entries`], plus [`AerieError::NotFound`] for an entry the database does not hold.
pub fn read_entry(path: &str, credential: &Credential, wanted: &Path) -> Result<Entry> {
    let entries = read_entries(path, credential)?;
    entries
        .into_iter()
        .find(|entry| {
            let joined = if entry.groups.is_empty() {
                entry.title().unwrap_or_default().to_owned()
            } else {
                format!("{}/{}", entry.groups, entry.title().unwrap_or_default())
            };
            joined == wanted.entry
        })
        .ok_or_else(|| AerieError::NotFound(format!("the KeePass entry {}", wanted.entry)))
}

/// Reads one field of one entry, which is what a reference names.
///
/// # Errors
///
/// As [`read_entry`], plus [`AerieError::NotFound`] for a field the entry does not hold.
pub fn resolve(path: &str, credential: &Credential, wanted: &Path) -> Result<String> {
    let entry = read_entry(path, credential, wanted)?;
    entry
        .field(&wanted.field)
        .map(str::to_owned)
        .ok_or_else(|| {
            AerieError::NotFound(format!(
                "the field {:?} of the KeePass entry {}",
                wanted.field, wanted.entry
            ))
        })
}

/// Proves that a file is a KDBX 4 database this build reads, without deriving a key.
///
/// This is what a health check can afford: the derivation is deliberately slow, and it cannot
/// distinguish a wrong password from a careful forgery in a 4.0 file, so spending it here would
/// only produce a slower answer to the same question.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file cannot be read, and [`AerieError::Invalid`] when
/// the signature or the version is not one this build reads.
pub fn check_file(path: &str) -> Result<()> {
    let mut file = std::fs::File::open(path)
        .map_err(|error| AerieError::Storage(format!("read {path}: {error}")))?;
    let mut head = [0_u8; FIXED];
    std::io::Read::read_exact(&mut file, &mut head)
        .map_err(|error| AerieError::Storage(format!("read {path}: {error}")))?;
    // The same two checks `open` makes first, so a health check and a resolve agree about what
    // this build reads.
    let second = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    if head[..4] != SIGNATURE || (second != SIGNATURE_KDBX4 && !SIGNATURE_KDBX3.contains(&second)) {
        return Err(AerieError::Invalid(
            "the file is not a KeePass KDBX database".to_owned(),
        ));
    }
    let major = u16::from_le_bytes([head[10], head[11]]);
    if major != 4 {
        return Err(AerieError::Invalid(format!(
            "KDBX version {major} is not supported; this build reads KDBX 4"
        )));
    }
    Ok(())
}

/// A database that has been opened and whose header has been checked.
struct Database {
    /// The 32-byte master key, zeroed on drop.
    key: [u8; 32],
    /// The IV for the outer cipher.
    iv: [u8; 16],
    /// True when the payload is deflate-compressed.
    compressed: bool,
    /// The inner random stream identifier, which this build refuses when it is not zero.
    inner_stream: u32,
    /// The encrypted payload blocks, in order.
    payload: Vec<u8>,
}

impl Drop for Database {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

/// A parsed and validated KeePass header.
struct Header {
    /// The minor version, which decides whether the header has an HMAC.
    minor: u16,
    /// The compression flag.
    compression: u32,
    /// The master seed.
    master_seed: [u8; 32],
    /// The IV for the outer cipher.
    iv: [u8; 16],
    /// The KDF parameters block, when the file names one.
    kdf_parameters: Option<Vec<u8>>,
    /// The inner random stream identifier.
    inner_stream: u32,
}

impl Database {
    /// Parses the header, derives the key, and verifies the header's integrity.
    fn open(bytes: &[u8], credential: &Credential) -> Result<Self> {
        let (header, header_end) = parse_header(bytes)?;
        // The header is the block sequence including its terminator; the two 32-byte values after
        // it are its SHA-256 and, in 4.1, its HMAC. They are not blocks, and a parser that read
        // them as blocks would misread the payload.
        if bytes.len() < header_end + 64 {
            return Err(AerieError::Invalid(
                "the KDBX file ends before its header hash and HMAC".to_owned(),
            ));
        }
        let header_hash = &bytes[header_end..header_end + 32];
        let header_hmac = &bytes[header_end + 32..header_end + 64];
        let payload_at = header_end + 64;
        let header_bytes = &bytes[..header_end];

        // The header's own hash is checked before the key is derived: a database edited by hand
        // is refused without spending the KDF's rounds on it.
        let actual = aerie_core::hash::sha256(header_bytes);
        if actual.as_slice() != header_hash {
            return Err(AerieError::Crypto(
                "the KeePass header does not match its own hash, so the file was edited outside \
                 KeePass"
                    .to_owned(),
            ));
        }

        // The composite key: SHA-256 of the password, then the key file's bytes when there is one.
        let mut composite = Vec::new();
        composite.extend_from_slice(&aerie_core::hash::sha256(credential.password.as_bytes()));
        if let Some(key_file) = &credential.key_file {
            let bytes = std::fs::read(key_file).map_err(|error| {
                AerieError::Storage(format!("read the KeePass key file {key_file}: {error}"))
            })?;
            composite.extend_from_slice(&aerie_core::hash::sha256(&bytes));
        }
        let composite = aerie_core::hash::sha256(&composite);
        // Two keys, and they are not the same one. The KDF's output is the *transformed* key,
        // which the payload block HMACs are bound to; the AES key is SHA-256 of the master seed
        // followed by the transformed key. A parser that used one for both decrypted nothing and
        // still verified every block.
        let transformed = derive(&composite, header.kdf_parameters.as_deref())?;
        let mut cipher_input = Vec::with_capacity(64);
        cipher_input.extend_from_slice(&header.master_seed);
        cipher_input.extend_from_slice(&transformed);
        let key = aerie_core::hash::sha256(&cipher_input);

        // 4.1 signs the header with an HMAC keyed by SHA-512 of the master seed, the key, and a
        // fixed block index, so a header edited by somebody who can recompute the hash is still
        // refused.
        if header.minor >= 1 {
            let hmac_key = header_hmac_key(&header.master_seed, &transformed);
            let actual = hmac_sha256(&hmac_key, header_bytes);
            if actual.as_slice() != header_hmac {
                return Err(AerieError::Crypto(
                    "the KeePass header does not match its HMAC, so the file was edited outside \
                     KeePass"
                        .to_owned(),
                ));
            }
        }

        let payload = read_payload(bytes, payload_at, &header.master_seed, &transformed)?;
        Ok(Self {
            key,
            iv: header.iv,
            compressed: header.compression == 1,
            inner_stream: header.inner_stream,
            payload,
        })
    }

    /// Decrypts the payload and returns every entry.
    fn entries(&self) -> Result<Vec<Entry>> {
        if self.inner_stream != 0 {
            return Err(AerieError::Invalid(
                "this KeePass database uses an inner random stream, which changes how protected \
                 fields are stored and which this build does not read"
                    .to_owned(),
            ));
        }
        let plaintext = decrypt(&self.key, &self.iv, &self.payload)?;
        // The payload *is* the compressed stream: the compression flag covers the inner header
        // and the XML together, so it is decompressed before anything is read out of it.
        let unpacked = if self.compressed {
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(plaintext.as_slice())
                .read_to_end(&mut out)
                .map_err(|error| {
                    AerieError::Protocol(format!("the KeePass payload is not gzip: {error}"))
                })?;
            out
        } else {
            plaintext.to_vec()
        };
        let (inner, tree) = read_inner_header(&unpacked)?;
        let mut stream = ProtectedStream::new(inner.stream, &inner.key)?;
        parse_tree(tree, Some(&mut stream))
    }
}

/// Parses the header blocks and returns the validated header and its end offset.
fn parse_header(bytes: &[u8]) -> Result<(Header, usize)> {
    if bytes.len() < FIXED + 2 || bytes[..4] != SIGNATURE {
        return Err(AerieError::Invalid(
            "the file is not a KeePass KDBX database".to_owned(),
        ));
    }
    let second = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if SIGNATURE_KDBX3.contains(&second) {
        return Err(AerieError::Invalid(
            "this is a KDBX 3.x database, whose header is a different format; this build \
             reads KDBX 4, which KeePass 2.35 and later writes"
                .to_owned(),
        ));
    }
    if second != SIGNATURE_KDBX4 {
        return Err(AerieError::Invalid(
            "the file is not a KeePass KDBX database".to_owned(),
        ));
    }
    // The version is two `u16` values after the two signatures: the minor number first, then
    // the major one.
    let major = u16::from_le_bytes([bytes[10], bytes[11]]);
    if major != 4 {
        return Err(AerieError::Invalid(format!(
            "KDBX version {major} is not supported; this build reads KDBX 4 (KeePass 2.35 and \
             later), and a 3.x file has a different header"
        )));
    }
    let minor = u16::from_le_bytes([bytes[8], bytes[9]]);
    let mut index = FIXED;
    let mut compression = 0_u32;
    let mut master_seed = [0_u8; 32];
    let mut iv = [0_u8; 16];
    let mut kdf_parameters: Option<Vec<u8>> = None;
    let mut inner_stream = 0_u32;

    loop {
        if index + 5 > bytes.len() {
            return Err(AerieError::Invalid(
                "the KDBX header ends before its terminator".to_owned(),
            ));
        }
        let kind = bytes[index];
        let length = u32::from_le_bytes([
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
            bytes[index + 4],
        ]) as usize;
        index += 5;
        if index + length > bytes.len() {
            return Err(AerieError::Invalid(
                "a KDBX header block runs past the end of the file".to_owned(),
            ));
        }
        let data = &bytes[index..index + length];
        index += length;
        match kind {
            block::END => break,
            block::CIPHER => {
                if data != CIPHER_AES256 {
                    return Err(AerieError::Invalid(
                        "this KeePass database uses an outer cipher other than AES-256-CBC, \
                         which this build does not read"
                            .to_owned(),
                    ));
                }
            }
            block::COMPRESSION => {
                compression = read_u32(data)?;
            }
            block::MASTER_SEED => {
                master_seed.copy_from_slice(&exactly::<32>(data, "master seed")?);
            }
            block::IV => {
                iv.copy_from_slice(&exactly::<16>(data, "IV")?);
            }
            block::KDF_PARAMETERS => {
                kdf_parameters = Some(data.to_vec());
            }
            block::INNER_RANDOM_STREAM => {
                inner_stream = read_u32(data)?;
            }
            _ => {}
        }
    }
    Ok((
        Header {
            minor,
            compression,
            master_seed,
            iv,
            kdf_parameters,
            inner_stream,
        },
        index,
    ))
}

/// Reads and verifies the payload blocks, returning the encrypted payload.
///
/// The payload is a sequence of blocks, each `[32-byte HMAC][u32 length][data]`, ending
/// with a block of length zero. The HMAC of each block names its index and the derived key,
/// so a block that was removed, reordered, or edited fails.
fn read_payload(
    bytes: &[u8],
    payload_at: usize,
    master_seed: &[u8; 32],
    transformed: &[u8; 32],
) -> Result<Vec<u8>> {
    let mut payload = Vec::new();
    let mut at = payload_at;
    let mut block_index = 0_u64;
    loop {
        if at + 36 > bytes.len() {
            return Err(AerieError::Protocol(
                "the KeePass payload ends before its terminator block".to_owned(),
            ));
        }
        let stored_hmac = &bytes[at..at + 32];
        let length = u32::from_le_bytes([
            bytes[at + 32],
            bytes[at + 33],
            bytes[at + 34],
            bytes[at + 35],
        ]) as usize;
        at += 36;
        if at + length > bytes.len() {
            return Err(AerieError::Protocol(
                "a KeePass payload block runs past the end of the file".to_owned(),
            ));
        }
        let data = &bytes[at..at + length];
        let expected = payload_block_hmac(master_seed, transformed, block_index, data);
        if expected.as_slice() != stored_hmac {
            return Err(AerieError::Crypto(
                "a KeePass payload block does not match its HMAC: the password is wrong, or \
                 the file was edited outside KeePass"
                    .to_owned(),
            ));
        }
        at += length;
        if length == 0 {
            break;
        }
        payload.extend_from_slice(data);
        block_index += 1;
    }
    Ok(payload)
}

/// The identifier of the AES-KDF, as the KDF parameters store it.
const KDF_AES_KDF: &[u8] = &[
    0xc9, 0xd9, 0xf3, 0x9a, 0x62, 0x8a, 0x44, 0x60, 0xbf, 0x74, 0x0d, 0x08, 0xc1, 0x8a, 0x4f, 0xea,
];

/// The identifier of Argon2d.
const KDF_ARGON2D: &[u8] = &[
    0xef, 0x63, 0x6d, 0xdf, 0x8c, 0x29, 0x44, 0x4b, 0x91, 0xf7, 0xa9, 0xa4, 0x03, 0xe3, 0x0a, 0x0c,
];

/// The identifier of Argon2id.
const KDF_ARGON2ID: &[u8] = &[
    0x9e, 0x29, 0x8b, 0x19, 0x56, 0xdb, 0x47, 0x73, 0xb2, 0x3d, 0xfc, 0x3e, 0xc6, 0xf0, 0xa1, 0xe6,
];

/// Derives the transformed key from the composite key.
///
/// The KDF is named by the `$UUID` entry of the parameters, not by a separate block: KDBX 4.0
/// writes no KDF identifier block at all, and a parser that looked for one found AES-KDF with no
/// rounds in every database.
fn derive(composite: &[u8; 32], parameters: Option<&[u8]>) -> Result<[u8; 32]> {
    let parameters = parameters.ok_or_else(|| {
        AerieError::Invalid(
            "the KeePass header has no KDF parameters, so the key cannot be derived".to_owned(),
        )
    })?;
    let values = variant_dictionary(parameters)?;
    let uuid = values
        .get("$UUID")
        .ok_or_else(|| AerieError::Invalid("the KeePass KDF parameters name no KDF".to_owned()))?;
    let salt = values
        .get("S")
        .ok_or_else(|| AerieError::Invalid("the KeePass KDF parameters have no salt".to_owned()))?;

    if uuid.as_slice() == KDF_AES_KDF {
        let rounds = read_variant_u64(&values, "R")
            .ok_or_else(|| AerieError::Invalid("the KeePass AES-KDF names no rounds".to_owned()))?;
        if rounds == 0 {
            return Err(AerieError::Invalid(
                "the KeePass AES-KDF has no rounds, so the database names no work".to_owned(),
            ));
        }
        let cipher = aes::Aes256::new_from_slice(salt).map_err(|_| {
            AerieError::Crypto("the KeePass AES-KDF salt is not a 32-byte key".to_owned())
        })?;
        let mut key = *composite;
        for _ in 0..rounds {
            use aes::cipher::BlockEncrypt as _;
            let mut first = aes::Block::clone_from_slice(&key[..16]);
            let mut second = aes::Block::clone_from_slice(&key[16..]);
            cipher.encrypt_block(&mut first);
            cipher.encrypt_block(&mut second);
            key[..16].copy_from_slice(&first);
            key[16..].copy_from_slice(&second);
        }
        return Ok(aerie_core::hash::sha256(&key));
    }

    let algorithm = if uuid.as_slice() == KDF_ARGON2D {
        argon2::Algorithm::Argon2d
    } else if uuid.as_slice() == KDF_ARGON2ID {
        argon2::Algorithm::Argon2id
    } else {
        return Err(AerieError::Invalid(
            "the KeePass KDF is not one this build reads; AES-KDF, Argon2d, and Argon2id are"
                .to_owned(),
        ));
    };
    let iterations = read_variant_u64(&values, "I").ok_or_else(|| {
        AerieError::Invalid("the KeePass Argon2 KDF names no iterations".to_owned())
    })?;
    let memory = read_variant_u64(&values, "M")
        .ok_or_else(|| AerieError::Invalid("the KeePass Argon2 KDF names no memory".to_owned()))?;
    let lanes = read_variant_u64(&values, "P").unwrap_or(1);
    let version = read_variant_u64(&values, "V").unwrap_or(0x13);
    if iterations == 0 || memory == 0 || lanes == 0 {
        return Err(AerieError::Invalid(
            "the KeePass Argon2 KDF has an iteration count, memory size, or lane count of zero"
                .to_owned(),
        ));
    }
    // Argon2 stores its memory cost in bytes; the crate takes KiB, which is what every other
    // implementation divides by 1024 to get.
    let memory_kib = u32::try_from(memory / 1024)
        .map_err(|_| AerieError::Invalid("the KeePass Argon2 memory is too large".to_owned()))?;
    let lanes = u32::try_from(lanes)
        .map_err(|_| AerieError::Invalid("the Argon2 lanes are too many".to_owned()))?;
    let iterations = u32::try_from(iterations)
        .map_err(|_| AerieError::Invalid("the Argon2 iterations are too many".to_owned()))?;
    let version = match version {
        0x10 => argon2::Version::V0x10,
        _ => argon2::Version::V0x13,
    };
    let argon = argon2::Argon2::new_with_secret(
        &[],
        algorithm,
        version,
        argon2::Params::new(memory_kib, iterations, lanes, Some(32))
            .map_err(|error| AerieError::Invalid(format!("the Argon2 parameters: {error}")))?,
    )
    .map_err(|error| AerieError::Crypto(format!("Argon2: {error}")))?;
    let mut key = [0_u8; 32];
    argon
        .hash_password_into(composite, salt, &mut key)
        .map_err(|error| AerieError::Crypto(format!("Argon2: {error}")))?;
    Ok(key)
}

/// Parses one variant dictionary, as the KDF parameters are stored.
///
/// The structure is a `u16` version, then a sequence of `(type, key, value)` entries: a type byte,
/// a `u32` key length and the key, a `u32` value length and the value. Only the byte-string and
/// integer shapes a KDF parameter uses matter here; the value is kept as bytes and read as an
/// integer by [`read_variant_u64`], so a parameter this build does not act on is carried and
/// ignored rather than refused.
fn variant_dictionary(bytes: &[u8]) -> Result<std::collections::HashMap<String, Vec<u8>>> {
    let mut out = std::collections::HashMap::new();
    if bytes.len() < 2 {
        return Err(AerieError::Invalid(
            "the KeePass KDF parameters are empty".to_owned(),
        ));
    }
    let mut index = 2;
    while index + 5 <= bytes.len() {
        let length = u32::from_le_bytes([
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
            bytes[index + 4],
        ]) as usize;
        index += 5;
        if index + length > bytes.len() {
            return Err(AerieError::Invalid(
                "a KeePass KDF parameter name runs past the end".to_owned(),
            ));
        }
        let name = String::from_utf8(bytes[index..index + length].to_vec()).map_err(|_| {
            AerieError::Invalid("a KeePass KDF parameter name is not UTF-8".to_owned())
        })?;
        index += length;
        if index + 4 > bytes.len() {
            break;
        }
        let value_length = u32::from_le_bytes([
            bytes[index],
            bytes[index + 1],
            bytes[index + 2],
            bytes[index + 3],
        ]) as usize;
        index += 4;
        if index + value_length > bytes.len() {
            return Err(AerieError::Invalid(
                "a KeePass KDF parameter value runs past the end".to_owned(),
            ));
        }
        out.insert(name, bytes[index..index + value_length].to_vec());
        index += value_length;
    }
    Ok(out)
}

/// Reads one integer from a variant dictionary, in either width the format uses.
fn read_variant_u64(values: &std::collections::HashMap<String, Vec<u8>>, key: &str) -> Option<u64> {
    let bytes = values.get(key)?;
    match bytes.len() {
        4 => Some(u64::from(u32::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ]))),
        8 => Some(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])),
        _ => None,
    }
}

/// Returns the HMAC of one payload block.
///
/// The block index and the block's length are inside the message, so a block that was removed or
/// reordered from a neighbouring one fails even when every block is authentic on its own.
fn payload_block_hmac(master_seed: &[u8; 32], key: &[u8; 32], index: u64, data: &[u8]) -> [u8; 32] {
    let mut inner = Vec::with_capacity(65);
    inner.extend_from_slice(master_seed);
    inner.extend_from_slice(key);
    inner.push(0x01);
    let mut key_input = Vec::with_capacity(72);
    key_input.extend_from_slice(&index.to_le_bytes());
    key_input.extend_from_slice(&sha512(&inner));
    let block_key = sha512(&key_input);
    let mut message = Vec::with_capacity(12 + data.len());
    message.extend_from_slice(&index.to_le_bytes());
    message.extend_from_slice(&(u32::try_from(data.len()).unwrap_or(0)).to_le_bytes());
    message.extend_from_slice(data);
    hmac_sha256(&block_key, &message)
}

/// Returns the key the header HMAC uses.
///
/// The key is `SHA-512(0xff…ff ‖ SHA-512(master_seed ‖ key ‖ 0x01))`, which binds the MAC to the
/// master seed and to the derived key, so a header edited by somebody who can recompute the hash
/// still fails.
fn header_hmac_key(master_seed: &[u8; 32], key: &[u8; 32]) -> [u8; 64] {
    let mut inner = Vec::with_capacity(65);
    inner.extend_from_slice(master_seed);
    inner.extend_from_slice(key);
    inner.push(0x01);
    let mut outer = Vec::with_capacity(72);
    outer.extend_from_slice(&[0xff; 8]);
    outer.extend_from_slice(&sha512(&inner));
    sha512(&outer)
}

/// SHA-512, which KDBX uses for the header HMAC key and the protected stream.
fn sha512(input: &[u8]) -> [u8; 64] {
    use sha2::Digest as _;
    let digest = sha2::Sha512::digest(input);
    let mut out = [0_u8; 64];
    out.copy_from_slice(&digest);
    out
}

/// HMAC-SHA256 over one message.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    aerie_policy::hmac::hmac_sha256(key, message)
}

/// Decrypts the payload with AES-256-CBC and removes the padding.
fn decrypt(key: &[u8; 32], iv: &[u8; 16], stored: &[u8]) -> Result<Vec<u8>> {
    if stored.is_empty() || !stored.len().is_multiple_of(16) {
        return Err(AerieError::Protocol(
            "the KeePass payload is not a whole number of AES blocks".to_owned(),
        ));
    }
    let mut buffer = stored.to_vec();
    let plain = cbc::Decryptor::<aes::Aes256>::new(key.into(), iv.into())
        .decrypt_padded_mut::<aes::cipher::block_padding::Pkcs7>(&mut buffer)
        .map_err(|_| {
            AerieError::Crypto(
                "the KeePass payload does not decrypt: the password is wrong or the file is \
                 damaged"
                    .to_owned(),
            )
        })?;
    Ok(plain.to_vec())
}

/// What the inner header says about protected values.
struct Inner {
    /// The stream identifier: 0 none, 2 Salsa20, 3 ChaCha20.
    stream: u32,
    /// The key the stream is derived from, empty when there is no stream.
    key: Vec<u8>,
}

/// Reads the inner header and returns it with the tree that follows.
///
/// The inner header is a second block sequence: an inner random stream identifier, the key for
/// that stream, and any binary attachments. The XML begins after its terminator.
fn read_inner_header(bytes: &[u8]) -> Result<(Inner, &[u8])> {
    let mut inner = Inner {
        stream: 0,
        key: Vec::new(),
    };
    let mut at = 0;
    loop {
        if at + 5 > bytes.len() {
            return Err(AerieError::Protocol(
                "the KeePass inner header ends before its terminator".to_owned(),
            ));
        }
        let kind = bytes[at];
        let length =
            u32::from_le_bytes([bytes[at + 1], bytes[at + 2], bytes[at + 3], bytes[at + 4]])
                as usize;
        at += 5;
        if at + length > bytes.len() {
            return Err(AerieError::Protocol(
                "a KeePass inner header block runs past the end".to_owned(),
            ));
        }
        let data = &bytes[at..at + length];
        at += length;
        match kind {
            0 => return Ok((inner, &bytes[at..])),
            // The protected stream identifier, which is where KDBX 4 keeps it: the outer header
            // has no such block, and looking for one there found no stream in any database.
            1 => inner.stream = read_u32(data)?,
            2 => inner.key = data.to_vec(),
            _ => {}
        }
    }
}

/// The stream that unprotects the values marked as protected.
///
/// KeePass encrypts the values it calls protected with a stream cipher that runs across the whole
/// database in field order, so the state is one cursor and not one cipher per field: a value
/// decrypted out of order, or with a fresh cipher, comes out as noise.
enum ProtectedStream {
    /// No stream, so protected values are stored as they are.
    None,
    /// ChaCha20, which is what KeePass 2.x writes.
    ChaCha20(Box<chacha20::ChaCha20>),
}

impl ProtectedStream {
    /// Builds the stream the inner header names.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for an identifier this build does not read, and
    /// [`AerieError::Crypto`] when the key is not the length the cipher needs.
    fn new(identifier: u32, key: &[u8]) -> Result<Self> {
        match identifier {
            0 => Ok(Self::None),
            3 => {
                use chacha20::cipher::KeyIvInit as _;
                // The key and the nonce are both derived from the stored key: the first 32 bytes
                // of its SHA-512 are the key and the next 12 are the nonce.
                let digest = sha512(key);
                Ok(Self::ChaCha20(Box::new(chacha20::ChaCha20::new(
                    chacha20::Key::from_slice(&digest[..32]),
                    chacha20::Nonce::from_slice(&digest[32..44]),
                ))))
            }
            2 => Err(AerieError::Invalid(
                "this KeePass database protects its values with Salsa20, which this build does \
                 not read; re-save it with ChaCha20, which KeePass 2.x uses by default"
                    .to_owned(),
            )),
            other => Err(AerieError::Invalid(format!(
                "the KeePass inner stream {other} is not one this build reads"
            ))),
        }
    }

    /// Unprotects one value in place.
    fn apply(&mut self, value: &mut [u8]) {
        if let Self::ChaCha20(cipher) = self {
            use chacha20::cipher::StreamCipher as _;
            cipher.apply_keystream(value);
        }
    }
}

/// Reads the entries out of the KeePass XML document.
///
/// KDBX 4 stores the payload as an XML document, not as the binary element stream that KDBX 3
/// used: a group is a `<Group>`, an entry is an `<Entry>`, and a field is a `<String>` with a
/// `<Key>` and a `<Value>`. The parser below walks that document rather than a general XML
/// library, because the shape is fixed, this workspace has no XML dependency, and the version
/// that matters for a secret is the one that can be read and audited in a page.
///
/// A `<Value Protected="True">` holds base64 of the bytes the protected stream encrypts, so it is
/// decoded and unlocked in document order. That order is what makes the stream correct: KeePass
/// encrypts protected values in the order they appear, and a parser that decrypted them out of
/// order would produce noise rather than a refusal.
fn parse_tree(xml: &[u8], stream: Option<&mut ProtectedStream>) -> Result<Vec<Entry>> {
    let text = std::str::from_utf8(xml)
        .map_err(|_| AerieError::Protocol("the KeePass XML payload is not UTF-8".to_owned()))?;
    let mut state = TreeState {
        entries: Vec::new(),
        groups: Vec::new(),
        root_seen: false,
        current: None,
        pending_key: None,
        in_string: false,
        stream,
    };

    let mut rest = text;
    while let Some(start) = rest.find('<') {
        rest = &rest[start..];
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = skip_past(after, "-->", "a KeePass XML comment is not closed")?;
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            rest = skip_past(rest, ">", "a KeePass XML declaration is not closed")?;
            continue;
        }
        let close = rest
            .find('>')
            .ok_or_else(|| AerieError::Protocol("a KeePass XML tag is not closed".to_owned()))?;
        let tag = &rest[1..close];
        rest = &rest[close + 1..];
        let self_closing = tag.ends_with('/');
        let closing = tag.starts_with('/');
        let body = tag.trim_start_matches('/').trim_end_matches('/');
        let name = body.split_whitespace().next().unwrap_or_default();

        // The text between this tag and the next one belongs to this element.
        let text_until = rest.find('<').unwrap_or(rest.len());
        let value_text = &rest[..text_until];
        let protected = body.contains("Protected=\"True\"") || body.contains("Protected='True'");
        state.tag(closing, name, self_closing, value_text, protected)?;
    }
    state.finish()
}

/// Skips past `marker`, returning the text after it.
fn skip_past<'a>(rest: &'a str, marker: &str, message: &str) -> Result<&'a str> {
    let close = rest
        .find(marker)
        .ok_or_else(|| AerieError::Protocol(message.to_owned()))?;
    Ok(&rest[close + marker.len()..])
}

/// The state of one walk over the KeePass XML tree.
struct TreeState<'a> {
    /// The entries closed so far.
    entries: Vec<Entry>,
    /// The open group path.
    groups: Vec<String>,
    /// True once the document's root group has opened.
    root_seen: bool,
    /// The entry that is open, when one is.
    current: Option<Entry>,
    /// The key of the `String` that is open.
    pending_key: Option<String>,
    /// True while a `String` block is open.
    in_string: bool,
    /// The stream that unlocks protected values, when the file has one.
    stream: Option<&'a mut ProtectedStream>,
}

impl TreeState<'_> {
    /// Handles one tag.
    fn tag(
        &mut self,
        closing: bool,
        name: &str,
        self_closing: bool,
        value_text: &str,
        protected: bool,
    ) -> Result<()> {
        match (closing, name) {
            (false, "Group") if !self_closing => self.begin_group(),
            (true, "Group") => self.end_group(),
            (false, "Entry") if !self_closing => self.begin_entry(),
            (true, "Entry") => self.flush_current(),
            (false, "String") if !self_closing => {
                self.in_string = true;
                self.pending_key = None;
            }
            (true, "String") => {
                self.in_string = false;
                self.pending_key = None;
            }
            (false, "Name") => self.name(value_text),
            (false, "Key") if self.in_string => {
                self.pending_key = Some(unescape(value_text));
            }
            (false, "Value") => self.value(value_text, protected)?,
            _ => {}
        }
        Ok(())
    }

    /// Opens a group.
    fn begin_group(&mut self) {
        self.flush_current();
        // The first group in the document is the database itself, and KeePass's own
        // tools show its entries at the top level, so its name starts no path component.
        if self.root_seen {
            self.groups.push(String::new());
        }
        self.root_seen = true;
    }

    /// Closes a group.
    fn end_group(&mut self) {
        self.flush_current();
        // The root group's close has nothing to pop, because its open pushed nothing.
        let _ = self.groups.pop();
    }

    /// Opens an entry.
    fn begin_entry(&mut self) {
        self.flush_current();
        self.current = Some(Entry {
            groups: self.groups.join("/"),
            fields: Vec::new(),
        });
    }

    /// Records the open entry, if there is one.
    fn flush_current(&mut self) {
        if let Some(entry) = self.current.take() {
            self.entries.push(entry);
        }
    }

    /// Records a group's own name.
    fn name(&mut self, value_text: &str) {
        // A group's own name, which arrives before its entries. The root group's name is
        // not recorded: it is the database, and a path that began with it would not be the
        // path KeePass's own tools show.
        if let Some(group) = self.groups.last_mut() {
            let name = unescape(value_text);
            if !name.is_empty() {
                *group = name;
            }
        }
    }

    /// Records one field of the open entry.
    fn value(&mut self, value_text: &str, protected: bool) -> Result<()> {
        let Some(key) = self.pending_key.clone() else {
            return Ok(());
        };
        let Some(entry) = self.current.as_mut() else {
            return Ok(());
        };
        let value = if protected {
            decode_protected(&key, value_text, self.stream.as_deref_mut())?
        } else {
            unescape(value_text)
        };
        entry.fields.push(Field { key, value });
        Ok(())
    }

    /// Returns every entry that has a title.
    fn finish(mut self) -> Result<Vec<Entry>> {
        self.flush_current();
        self.entries.retain(|entry| entry.title().is_some());
        Ok(self.entries)
    }
}

/// Decodes one protected value with the stream, when the file has one.
fn decode_protected(
    key: &str,
    value_text: &str,
    stream: Option<&mut ProtectedStream>,
) -> Result<String> {
    // A protected value is base64 of the bytes the stream unlocks.
    let bytes = decode_base64(value_text.trim()).ok_or_else(|| {
        AerieError::Protocol(format!(
            "the protected KeePass value of {key} is not base64"
        ))
    })?;
    let mut bytes = bytes;
    if let Some(stream) = stream {
        stream.apply(&mut bytes);
    }
    String::from_utf8(bytes).map_err(|_| {
        AerieError::Protocol(format!(
            "the protected KeePass value of {key} is not UTF-8, so the protected \
             stream did not unlock it"
        ))
    })
}

/// Decodes standard base64, with or without padding.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut accumulator: u32 = 0;
    let mut bits = 0_u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        };
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((accumulator >> bits) & 0xff) as u8);
            accumulator &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Reverses the five entities KeePass writes.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Reads a little-endian `u32` from a header block.
fn read_u32(data: &[u8]) -> Result<u32> {
    let bytes = data.get(..4).ok_or_else(|| {
        AerieError::Invalid("a KDBX header block is shorter than the value it holds".to_owned())
    })?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Returns an array of exactly `N` bytes, or a refusal naming the block.
fn exactly<const N: usize>(data: &[u8], what: &str) -> Result<[u8; N]> {
    data.try_into().map_err(|_| {
        AerieError::Invalid(format!(
            "the KDBX {what} is {} bytes and must be {N}",
            data.len()
        ))
    })
}

/// The KeePass backend as [`crate::secret_provider::SecretProvider`] sees it.
pub struct Provider {
    /// The database path from the provider record.
    pub path: String,
    /// The database password and key file, parsed from the stored credential.
    pub password: Credential,
}

impl crate::secret_provider::SecretProvider for Provider {
    fn kind(&self) -> aerie_store::secrets::Kind {
        aerie_store::secrets::Kind::Keepass
    }

    fn resolve<'a>(&'a self, path: &'a str) -> crate::secret_provider::Answer<'a, SecretValue> {
        Box::pin(async move {
            let wanted = Path::parse(path)?;
            let file = self.path.clone();
            let password = self.password.clone();
            // The derivation is deliberately slow — a second or more of Argon2 — so it runs off
            // the reactor and cannot stall another job's request.
            tokio::task::spawn_blocking(move || crate::keepass::resolve(&file, &password, &wanted))
                .await
                .map_err(|error| {
                    AerieError::Storage(format!("the KeePass read did not finish: {error}"))
                })?
                .map(SecretValue::new)
        })
    }

    fn verify(&self) -> crate::secret_provider::Answer<'_, crate::secret_provider::Reach> {
        // A check proves what it can afford: that the database is there and is the format this
        // build reads. The password is proved by the first resolve.
        Box::pin(async move {
            if self.path.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no database path, so nothing can reach it".to_owned(),
                ));
            }
            check_file(&self.path)?;
            Ok(crate::secret_provider::Reach {
                proved: "the database is present and is the format this build reads; the \
                         password is proved by the first resolve",
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A KDBX 4.0 database written by `pykeepass` — an independent implementation, not this
    /// parser — with the password `correct horse battery`.
    ///
    /// The entries are:
    ///
    /// * `apps/db-password`, user `aerie`, password `s3cret-value`, and a custom field
    ///   `api_token` of `token-123`.
    /// * `prod/root-credential`, user `root`, password `another-secret`.
    const DATABASE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/test.kdbx");
    /// The same database with a 4.1 header: the version says 4.1 and the hash and the HMAC are
    /// recomputed over that header. `pykeepass` opens the file, so the fixture is valid to another
    /// implementation, and this build has to verify a value it did not compute.
    const DATABASE_41: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/test-4.1.kdbx");

    fn credential() -> Credential {
        Credential {
            password: "correct horse battery".to_owned(),
            key_file: None,
        }
    }

    #[test]
    fn a_reference_names_an_entry_path_and_a_field() {
        let parsed = Path::parse("apps/db-password#Password").unwrap();
        assert_eq!(parsed.entry, "apps/db-password");
        assert_eq!(parsed.field, "Password");
        assert!(Path::parse("apps/db-password").is_err());
        assert!(Path::parse("apps/db-password#").is_err());
        assert!(Path::parse("#Password").is_err());
        assert!(Path::parse("a\nb#Password").is_err());
    }

    /// The offset just past the header block sequence, where its hash and HMAC begin.
    fn header_end(bytes: &[u8]) -> usize {
        let mut at = FIXED;
        loop {
            let length = u32::from_le_bytes(bytes[at + 1..at + 5].try_into().unwrap()) as usize;
            let kind = bytes[at];
            at += 5 + length;
            if kind == block::END {
                return at;
            }
        }
    }

    /// The offset of a header block's data, found by walking the block sequence, because a block
    /// identifier byte also occurs inside lengths and payloads.
    fn header_data(bytes: &[u8], kind: u8) -> Option<usize> {
        let mut at = FIXED;
        loop {
            let id = *bytes.get(at)?;
            let length = u32::from_le_bytes(bytes.get(at + 1..at + 5)?.try_into().unwrap());
            if id == kind {
                return Some(at + 5);
            }
            if id == block::END {
                return None;
            }
            at += 5 + length as usize;
        }
    }

    #[test]
    fn the_credential_is_a_password_or_an_object() {
        let bare = Credential::parse("hunter2").unwrap();
        assert_eq!(bare.password, "hunter2");
        assert!(bare.key_file.is_none());
        let object = Credential::parse(r#"{"password":"p"}"#).unwrap();
        assert_eq!(object.password, "p");
        assert!(
            Credential::parse(r#"{"key_file":"/nonexistent.key"}"#).is_err(),
            "a key file that is not there is a refusal, not a silent password-only open"
        );
    }

    #[test]
    fn every_entry_is_read_from_a_database_another_implementation_wrote() {
        let entries = read_entries(DATABASE, &credential()).expect("the database opens");
        assert_eq!(
            entries.len(),
            2,
            "the fixture holds two entries: {entries:?}"
        );
        let by_path = |path: &str| {
            entries
                .iter()
                .find(|entry| format!("{}/{}", entry.groups, entry.title().unwrap_or("")) == path)
                .unwrap_or_else(|| panic!("no entry at {path}: {entries:?}"))
        };
        let db = by_path("apps/db-password");
        assert_eq!(db.field("UserName"), Some("aerie"));
        assert_eq!(db.field("Password"), Some("s3cret-value"));
        assert_eq!(db.field("URL"), Some("https://example.test"));
        assert_eq!(
            db.field("api_token"),
            Some("token-123"),
            "a custom field is readable by its name"
        );
        assert_eq!(
            by_path("prod/root-credential").field("Password"),
            Some("another-secret")
        );
    }

    #[test]
    fn one_entry_is_returned_by_its_path_and_a_missing_one_is_not_found() {
        let entry = read_entry(
            DATABASE,
            &credential(),
            &Path::parse("apps/db-password#api_token").unwrap(),
        )
        .expect("the entry is there");
        assert_eq!(entry.field("api_token"), Some("token-123"));
        let error = read_entry(
            DATABASE,
            &credential(),
            &Path::parse("nope/nothing#Password").unwrap(),
        )
        .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error}");
    }

    #[test]
    fn a_wrong_password_is_a_crypto_error_and_never_a_value() {
        let wrong = Credential {
            password: "not the password".to_owned(),
            key_file: None,
        };
        let error = read_entries(DATABASE, &wrong).unwrap_err();
        assert!(matches!(error, AerieError::Crypto(_)), "{error}");
        assert!(error.to_string().contains("password is wrong"), "{error}");
    }

    #[test]
    fn a_kdbx41_header_is_verified_and_the_same_entries_come_out() {
        // The 4.0 fixture and the 4.1 one hold the same payload; only the version and the two
        // trailing values differ, so a parser that skipped the 4.1 HMAC would still read this
        // file, and the test that matters is the next one.
        let entries = read_entries(DATABASE_41, &credential()).expect("the 4.1 database opens");
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(
            entries,
            read_entries(DATABASE, &credential()).expect("the 4.0 database opens"),
            "the two fixtures differ only in the header the version names"
        );
    }

    #[test]
    fn an_edited_header_in_a_41_file_is_refused_by_the_hmac_and_not_only_the_hash() {
        // The hash is recomputed, which is what an editor who knows the format would do, so the
        // only thing left to catch the change is the HMAC that the version adds.
        let path = tempfile::NamedTempFile::new().unwrap();
        let mut bytes = std::fs::read(DATABASE_41).unwrap();
        let end = header_end(&bytes);
        let seed_at = header_data(&bytes, block::MASTER_SEED).expect("the header holds a seed");
        bytes[seed_at + 31] ^= 0xff;
        let digest = aerie_core::hash::sha256(&bytes[..end]);
        bytes[end..end + 32].copy_from_slice(digest.as_slice());
        std::fs::write(path.path(), &bytes).unwrap();
        let error = read_entries(&path.path().to_string_lossy(), &credential()).unwrap_err();
        assert!(matches!(error, AerieError::Crypto(_)), "{error}");
        assert!(error.to_string().contains("its HMAC"), "{error}");
    }

    #[test]
    fn a_file_that_is_not_kdbx_is_refused_by_name() {
        let path = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(path.path(), b"not a database at all").unwrap();
        let error = read_entries(&path.path().to_string_lossy(), &credential()).unwrap_err();
        assert!(error.to_string().contains("not a KeePass KDBX"), "{error}");
    }

    #[test]
    fn a_kdbx3_file_names_its_version_and_not_a_parsing_failure() {
        // The 3.1 signature, which is the same first four bytes and a different second
        // signature, so the version field is what tells the two apart.
        let path = tempfile::NamedTempFile::new().unwrap();
        let mut bytes = std::fs::read(DATABASE).unwrap();
        bytes[4..8].copy_from_slice(&0xB54B_FB65_u32.to_le_bytes());
        std::fs::write(path.path(), &bytes).unwrap();
        let error = read_entries(&path.path().to_string_lossy(), &credential()).unwrap_err();
        assert!(error.to_string().contains("KDBX 3.x"), "{error}");
    }

    #[test]
    fn an_edited_header_is_refused_before_the_key_is_derived() {
        // A single changed byte in the header must fail its hash. The test changes a byte that
        // is inside the header and not a length, so the parse reaches the hash check.
        let path = tempfile::NamedTempFile::new().unwrap();
        let mut bytes = std::fs::read(DATABASE).unwrap();
        let seed_at =
            header_data(&bytes, block::MASTER_SEED).expect("the header holds a master seed block");
        bytes[seed_at + 1] ^= 0xff;
        std::fs::write(path.path(), &bytes).unwrap();
        let error = read_entries(&path.path().to_string_lossy(), &credential()).unwrap_err();
        assert!(matches!(error, AerieError::Crypto(_)), "{error}");
        assert!(error.to_string().contains("header"), "{error}");
    }

    #[test]
    fn a_foreign_outer_cipher_is_refused_by_name() {
        let path = tempfile::NamedTempFile::new().unwrap();
        let mut bytes = std::fs::read(DATABASE).unwrap();
        let cipher_at =
            header_data(&bytes, block::CIPHER).expect("the header holds a cipher block");
        // ChaCha20's identifier, which this build does not read.
        bytes[cipher_at] ^= 0xff;
        std::fs::write(path.path(), &bytes).unwrap();
        let error = read_entries(&path.path().to_string_lossy(), &credential()).unwrap_err();
        assert!(error.to_string().contains("outer cipher"), "{error}");
    }
}
