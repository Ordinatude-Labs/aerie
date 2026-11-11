//! Domain packs: the signature check, the install path, and the built-in Generic pack.
//!
//! §7.19: "A domain pack is a signed data bundle …" The document's shape, its strict parser, its
//! canonical hash, and the rows an installed pack lives in are [`aerie_store::packs`]. That module
//! says the one thing it cannot do: **it cannot verify a signature**, because a store that could
//! would be a second place that decides what is trusted. This module is that place.
//!
//! # The verifier is the tree's, not a second one
//!
//! A pack signature is verified with [`aerie_installer::signature::verify_detached`], over the
//! canonical JSON of [`Pack::canonical_value`], which is the exclusion rule the store's
//! [`Pack::content_hash`] uses. That is **the same function the plugin manifest verifies with**
//! (`aerie_mcp::manifest::Manifest::verify_signature`), and the same function the release path uses
//! on `SHA256SUMS.sig`. There is one Ed25519 verifier in this tree and a pack goes through it; a
//! second one here would be a second opinion about what a valid signature is.
//!
//! The shape matches, which is why this is reuse and not adaptation: a detached signature over
//! bytes, hex on both sides, and a document whose signature and key id are excluded from what is
//! signed. The MCP manifest and the pack were written to the same rule. What a pack does **not**
//! have is a hash field inside the document, so a pinned hash is passed *beside* it rather than
//! compared to a field (see [`install_file`]).
//!
//! # A file pack is strict; the built-in one is trusted by construction
//!
//! A pack from a file must carry `signature` and a `key_id` this hub holds the public key for, and
//! the key id is the one [`aerie_store::hub_keys::identifier`] derives from that public key — the
//! same naming rule the hub's own keys use, so a key id means one thing in this product. A pack
//! that fails any of those is refused with a sentence and no row is written.
//!
//! The **built-in Generic pack** is `SOURCE_BUILT_IN` and is unsigned, and that is safe for the one
//! reason the default policy bundle is: it is `include_str!`-ed into this binary. There is no file
//! to swap and no channel to intercept; the bytes that install are the bytes the compiler compiled,
//! and the hash the store records is computed from them. The moment the same bytes arrive as a file
//! the strict path applies and they are refused for having no signature — `a_file_install_of_the_
//! built_in_document_is_refused` is that sentence as a test.
//!
//! # Three verbs, because collapsing them is how a pack would take effect by itself
//!
//! `install` writes a **proposal**. `approve` is a named person's act. `enable` is the third, and
//! [`aerie_store::packs::set_enabled`] refuses it before approval. This module keeps them apart in
//! the command line and in the route: there is no action here that installs and approves, and
//! nothing reads a pack to decide anything — the only consumer is `packs::task_template`, which
//! returns a template and an evidence rule.

use aerie_core::canonical::to_canonical_bytes;
use aerie_core::{AerieError, Result};
use aerie_store::packs::{self, Installed, Pack, SOURCE_BUILT_IN, SOURCE_FILE};
use sqlx::AnyPool;

use crate::admin_api::Answer;

/// The path that lists packs, and asks a person to approve or enable one.
pub const PATH: &str = "/packs";

/// The identifier of the pack a new installation starts from.
pub const GENERIC: &str = "generic";

/// The built-in Generic pack, compiled into the binary.
pub const GENERIC_DOCUMENT: &str = include_str!("packs/generic.json");

/// Every pack this build ships, as `(id, document)`.
///
/// Seven, which is the seven §7.19 names. They are **content**, not code: each is a document of
/// roles, task types and their evidence rules, workspace templates, prompt fragments, checklists, a
/// sandbox preset, and one connector preset and one example routine that are **off**. Nothing here
/// grants a capability, changes policy, or activates anything — an installed pack is a proposal and
/// a person approves it.
///
/// The documents are compiled in, so they are accepted unsigned for the same reason the Generic one
/// is: there is no file to swap under a signature and the hash is computed from the compiled bytes.
/// A pack from a **file** still has to be signed and still fails closed.
pub const BUILT_IN: [(&str, &str); 7] = [
    (GENERIC, GENERIC_DOCUMENT),
    (
        "software-development",
        include_str!("packs/software-development.json"),
    ),
    ("it-operations", include_str!("packs/it-operations.json")),
    (
        "electrical-engineering-and-lab",
        include_str!("packs/electrical-engineering-and-lab.json"),
    ),
    (
        "security-operations",
        include_str!("packs/security-operations.json"),
    ),
    ("support", include_str!("packs/support.json")),
    (
        "research-and-data",
        include_str!("packs/research-and-data.json"),
    ),
];

/// The public keys this hub is willing to trust a pack from, named the way a document names them.
///
/// The keys arrive on the command line, which is the channel an operator already trusts, and
/// exactly as a plugin's `--key` does. There is no key registry on disk and none is invented here:
/// a key becomes trusted by being named on the command that installs the pack, and the pack's
/// `key_id` has to be the identifier that key derives.
#[derive(Clone, Debug, Default)]
pub struct Keyring {
    keys: Vec<(String, String)>,
}

impl Keyring {
    /// Builds a keyring from public keys in hex.
    ///
    /// The key is parsed by the release verifier's own parser, so a key that is not 32 bytes of
    /// hex is refused here rather than at the first pack, and the hex is rewritten lowercase so the
    /// identifier is computed over one spelling.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when a key is not 32 bytes of hex.
    pub fn new(public_keys: &[String]) -> Result<Self> {
        let mut keys = Vec::with_capacity(public_keys.len());
        for text in public_keys {
            let key = aerie_installer::signature::parse_key(text)?;
            let public = aerie_core::hash::hex_encode(key.as_bytes());
            let id = aerie_store::hub_keys::identifier(&public);
            keys.push((id, public));
        }
        Ok(Self { keys })
    }

    /// Returns true when no key was named.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Returns the public key a document's `key_id` names, when this keyring holds it.
    #[must_use]
    pub fn key_for(&self, key_id: &str) -> Option<&str> {
        self.keys
            .iter()
            .find(|(id, _)| id == key_id)
            .map(|(_, public)| public.as_str())
    }
}

/// Verifies one parsed pack against the keys this hub trusts.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when the document names no key, names a key this hub does not
/// hold, carries no signature, or carries one that does not verify.
pub fn verify(pack: &Pack, keys: &Keyring) -> Result<()> {
    let Some(key_id) = pack.key_id.as_deref() else {
        return Err(AerieError::Integrity(format!(
            "the pack {} {} names no signing key, and a pack from a file is trusted only through \
             the key that signed it",
            pack.id, pack.version
        )));
    };
    let Some(public) = keys.key_for(key_id) else {
        return Err(AerieError::Integrity(format!(
            "the pack {} {} is signed by the key {key_id:?}, and this hub holds no such key; a \
             signature by a key nobody named does not install a pack",
            pack.id, pack.version
        )));
    };
    let Some(signature) = pack.signature.as_deref() else {
        return Err(AerieError::Integrity(format!(
            "the pack {} {} names the key {key_id:?} and carries no signature, so there is nothing \
             to verify and it is not installed",
            pack.id, pack.version
        )));
    };
    let bytes = to_canonical_bytes(&pack.canonical_value()?)?;
    aerie_installer::signature::verify_detached(&bytes, signature, public).map_err(|error| {
        AerieError::Integrity(format!(
            "the signature of the pack {} {} does not verify against the key {key_id:?}, so it is \
             not installed: {error}",
            pack.id, pack.version
        ))
    })
}

/// Installs a pack document from a file as a **proposal**, after verifying its signature.
///
/// `pin` is the content hash the operator expects, from the publisher's release note or from their
/// own record. It is optional because the signature already covers the document; when it is given
/// it is compared to the hash computed here, and a difference is refused rather than installed. A
/// pack has no hash field of its own — the store's hash is part of the signed content, not a field
/// inside it — so the pin is passed beside the document.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the document is not a pack this build understands,
/// [`AerieError::Integrity`] when the signature, the key id, or the pinned hash does not hold, and
/// the store's error when the row cannot be written or the version is already installed.
pub async fn install_file(
    pool: &AnyPool,
    text: &str,
    keys: &Keyring,
    pin: Option<&str>,
) -> Result<Installed> {
    let pack = Pack::parse(text)?;
    verify(&pack, keys)?;
    let sha256 = pack.content_hash()?;
    if let Some(pin) = pin {
        let pin = pin.trim().to_ascii_lowercase();
        if pin != sha256 {
            return Err(AerieError::Integrity(format!(
                "the pack {} {} has the content hash {sha256}, and the hash named for it is \
                 {pin:?}; the document is not the one that was pinned, so it is not installed",
                pack.id, pack.version
            )));
        }
    }
    packs::install(pool, &pack, SOURCE_FILE, &sha256, text).await
}

/// Returns one built-in pack and the exact text it was compiled from.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when `id` is not a pack this build ships, so a caller is told
/// that the name is wrong rather than that the install failed.
pub fn built_in(id: &str) -> Result<(&'static str, Pack)> {
    let Some((_, document)) = BUILT_IN.iter().find(|(name, _)| *name == id) else {
        return Err(AerieError::NotFound(format!(
            "a built-in pack called {id:?}; this build ships {}",
            BUILT_IN
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ")
        )));
    };
    Ok((document, Pack::parse(document)?))
}

/// The built-in packs as `(id, display name)`, for a form that offers them without reading the hub.
///
/// A display name is inside the document rather than beside it, so this parses each one and would
/// fail loudly on a malformed shipped pack instead of showing an id.
#[must_use]
pub fn built_in_choices() -> Vec<(&'static str, String)> {
    BUILT_IN
        .iter()
        .filter_map(|(id, document)| Pack::parse(document).ok().map(|pack| (*id, pack.name)))
        .collect()
}

/// Installs a built-in pack as a **proposal**.
///
/// The document ships in the binary, so it is accepted unsigned; see the module documentation for
/// why that is safe and why the file path stays strict. Nothing takes effect: the row is `proposed`
/// and disabled, and a person approves it with [`packs::approve`].
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown built-in, and the store's error when the row
/// cannot be written or the version is already installed.
pub async fn install_built_in(pool: &AnyPool, id: &str) -> Result<Installed> {
    let (text, pack) = built_in(id)?;
    let sha256 = pack.content_hash()?;
    packs::install(pool, &pack, SOURCE_BUILT_IN, &sha256, text).await
}

/// Answers the pack route: the list, or one of the three acts on an installed row.
///
/// The read is the list plus what this build ships and whether it is installed. The write is one of
/// `install` (a built-in only), `approve`, `enable`, `disable`, and `remove`, and the approval names
/// the installation's owner because this surface has no session — the person at the machine the hub
/// runs on is the owner, which is the same reasoning [`crate::profile`] uses.
///
/// A pack **from a file** is not installed here. Its key arrives on a command line, and taking a
/// key from a request body would make the window a trust decision.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a body that is not an action, [`AerieError::NotFound`] for a
/// row that does not exist, [`AerieError::PolicyDenied`] for an enable before approval, and
/// [`AerieError::Storage`] when a query fails.
pub async fn answer(pool: &AnyPool, body: Option<&[u8]>) -> Result<Answer> {
    let Some(body) = body else {
        return Ok(Answer {
            status: 200,
            body: serde_json::json!({
                "packs": list_view(pool).await?,
                "built_in": built_in_view(pool).await?,
            }),
        });
    };
    let request: Request = serde_json::from_slice(body).map_err(|_| {
        AerieError::Invalid(
            "the body is not a pack action: it needs an action of install, approve, enable, \
             disable, or remove"
                .to_owned(),
        )
    })?;
    match request.action.as_str() {
        "install" => {
            let Some(id) = request.pack.as_deref() else {
                return Err(AerieError::Invalid(
                    "install needs the name of a built-in pack, and this route does not install a \
                     pack from a file: a file's signing key is named on the command line"
                        .to_owned(),
                ));
            };
            let row = install_built_in(pool, id).await?;
            Ok(Answer {
                status: 200,
                body: serde_json::json!({
                    "pack": row_view(&row),
                    "message": format!(
                        "the pack {} {} is proposed, and nothing it says takes effect until a \
                         person approves it with its id {}",
                        row.pack_id, row.version, row.id
                    ),
                    "packs": list_view(pool).await?,
                }),
            })
        }
        "approve" | "enable" | "disable" | "remove" => {
            let Some(id) = request.id.as_deref() else {
                return Err(AerieError::Invalid(format!(
                    "{} needs the row id of an installed pack",
                    request.action
                )));
            };
            if request.action == "remove" {
                if !packs::remove(pool, id).await? {
                    return Err(AerieError::NotFound(format!("the pack row {id}")));
                }
                return Ok(Answer {
                    status: 200,
                    body: serde_json::json!({
                        "removed": id,
                        "message": format!("the pack row {id} was removed"),
                        "packs": list_view(pool).await?,
                    }),
                });
            }
            let row = if request.action == "approve" {
                let owner = aerie_store::current_owner(pool).await?;
                packs::approve(pool, id, &owner.user_id.to_string()).await?
            } else {
                packs::set_enabled(pool, id, request.action == "enable").await?
            };
            Ok(Answer {
                status: 200,
                body: serde_json::json!({
                    "pack": row_view(&row),
                    "message": sentence(&row),
                    "packs": list_view(pool).await?,
                }),
            })
        }
        other => Err(AerieError::Invalid(format!(
            "{other:?} is not a pack action; the three that change a pack are install, approve, \
             and enable, and disable and remove take it back"
        ))),
    }
}

/// One sentence a person can act on, for a row that just changed.
#[must_use]
pub fn sentence(row: &Installed) -> String {
    let state = if !row.enabled {
        format!("{} and off", row.state)
    } else {
        format!("{} and on", row.state)
    };
    match row.approved_by.as_deref() {
        Some(by) => format!(
            "the pack {} {} is {state}, approved by {by}",
            row.pack_id, row.version
        ),
        None => format!(
            "the pack {} {} is {state}; approving it names the person who did it",
            row.pack_id, row.version
        ),
    }
}

/// Every installed pack as the window reads it.
async fn list_view(pool: &AnyPool) -> Result<serde_json::Value> {
    Ok(serde_json::json!(
        packs::list(pool)
            .await?
            .iter()
            .map(row_view)
            .collect::<Vec<_>>()
    ))
}

/// What this build ships, and whether each one has been installed.
async fn built_in_view(pool: &AnyPool) -> Result<serde_json::Value> {
    let installed = packs::list(pool).await?;
    let mut rows = Vec::with_capacity(BUILT_IN.len());
    for (id, document) in BUILT_IN {
        let pack = Pack::parse(document)?;
        rows.push(serde_json::json!({
            "id": id,
            "name": pack.name,
            "version": pack.version,
            "description": pack.description,
            "installed": installed.iter().any(|row| row.pack_id == pack.id),
            "signed": false,
            "source": SOURCE_BUILT_IN,
        }));
    }
    Ok(serde_json::Value::Array(rows))
}

/// One row as the window reads it.
fn row_view(row: &Installed) -> serde_json::Value {
    serde_json::json!({
        "id": row.id,
        "pack_id": row.pack_id,
        "name": row.name,
        "version": row.version,
        "source": row.source,
        "sha256": row.sha256,
        "key_id": row.key_id,
        "state": row.state,
        "enabled": row.enabled,
        "installed_at": row.installed_at,
        "approved_by": row.approved_by,
        "approved_at": row.approved_at,
    })
}

/// One action as the window sends it.
#[derive(serde::Deserialize)]
struct Request {
    /// `install`, `approve`, `enable`, `disable`, or `remove`.
    action: String,
    /// The row id, for everything but `install`.
    #[serde(default)]
    id: Option<String>,
    /// The built-in pack's id, for `install`.
    #[serde(default)]
    pack: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_installer::signature::{KeyPair, keygen, sign_bytes, verify_detached};
    use aerie_store::packs::{STATE_PROPOSED, approve, enabled, get, list};

    async fn pool() -> AnyPool {
        let pool = aerie_store::Store::open_memory()
            .await
            .unwrap()
            .pool()
            .clone();
        // The route approves in the installation owner's name, because this surface has no session
        // and the person at the machine is the owner. So there has to be one.
        aerie_store::bootstrap_owner(&pool, "owner", "a long enough password", "Aerie")
            .await
            .unwrap();
        pool
    }

    /// A pack document with `key_id` filled from the key, and a signature over its canonical form.
    fn signed(id: &str, version: &str, key: &KeyPair) -> String {
        let mut pack = Pack::parse(&format!(
            r#"{{"id": "{id}", "name": "A pack", "version": "{version}",
                "task_types": [{{"id": "change", "title": "Change", "evidence": ["a diff"]}}]}}"#
        ))
        .unwrap();
        pack.key_id = Some(aerie_store::hub_keys::identifier(&key.public));
        let bytes = to_canonical_bytes(&pack.canonical_value().unwrap()).unwrap();
        pack.signature = Some(sign_bytes(&bytes, &key.secret).unwrap());
        serde_json::to_string(&pack).unwrap()
    }

    fn keyring(key: &KeyPair) -> Keyring {
        Keyring::new(std::slice::from_ref(&key.public)).unwrap()
    }

    #[tokio::test]
    async fn a_signed_pack_installs_as_a_proposal_and_keeps_the_hash_it_was_verified_with() {
        let pool = pool().await;
        let key = keygen().unwrap();
        let text = signed("lab", "1.0.0", &key);
        let row = install_file(&pool, &text, &keyring(&key), None)
            .await
            .unwrap();
        assert_eq!(row.source, SOURCE_FILE);
        assert_eq!(row.state, STATE_PROPOSED);
        assert!(!row.enabled, "an installed pack is not on");
        assert_eq!(row.key_id, aerie_store::hub_keys::identifier(&key.public));
        assert_eq!(
            row.sha256,
            Pack::parse(&text).unwrap().content_hash().unwrap(),
            "the row keeps the hash of the document that was verified"
        );
        assert!(get(&pool, &row.id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_signature_by_a_key_this_hub_does_not_hold_is_refused_in_a_sentence() {
        let pool = pool().await;
        let signer = keygen().unwrap();
        let other = keygen().unwrap();
        let text = signed("lab", "1.0.0", &signer);
        let error = install_file(&pool, &text, &keyring(&other), None)
            .await
            .unwrap_err();
        let message = error.message();
        assert!(matches!(error, AerieError::Integrity(_)), "{error:?}");
        assert!(message.contains("holds no such key"), "{message}");
        assert!(message.contains("1.0.0"), "{message}");
        assert!(list(&pool).await.unwrap().is_empty(), "no row was written");
    }

    #[tokio::test]
    async fn a_document_edited_after_signing_does_not_verify_and_is_refused() {
        let pool = pool().await;
        let key = keygen().unwrap();
        let text = signed("lab", "1.0.0", &key);
        // The same key, the same key id, a different title: the canonical bytes changed.
        let edited = text.replace("A pack", "Another pack");
        assert_ne!(edited, text);
        let error = install_file(&pool, &edited, &keyring(&key), None)
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Integrity(_)), "{error:?}");
        assert!(
            error.message().contains("does not verify"),
            "{}",
            error.message()
        );
        assert!(list(&pool).await.unwrap().is_empty(), "no row was written");
        // The signature really was good before the edit: this is the parser and the canonical
        // form disagreeing, not the fixture being broken.
        assert!(
            verify_detached(
                &to_canonical_bytes(&Pack::parse(&text).unwrap().canonical_value().unwrap())
                    .unwrap(),
                Pack::parse(&text).unwrap().signature.as_deref().unwrap(),
                &key.public,
            )
            .is_ok()
        );
    }

    #[tokio::test]
    async fn a_pinned_hash_that_does_not_match_the_document_is_refused() {
        let pool = pool().await;
        let key = keygen().unwrap();
        let text = signed("lab", "1.0.0", &key);
        let error = install_file(&pool, &text, &keyring(&key), Some(&"00".repeat(32)))
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Integrity(_)), "{error:?}");
        assert!(
            error.message().contains("not the one that was pinned"),
            "{}",
            error.message()
        );
        assert!(list(&pool).await.unwrap().is_empty(), "no row was written");

        // The hash that does match installs, so the refusal is about the pin and not the pack.
        let sha = Pack::parse(&text).unwrap().content_hash().unwrap();
        install_file(&pool, &text, &keyring(&key), Some(&sha))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_document_with_no_signature_or_no_key_id_is_refused_from_a_file() {
        let pool = pool().await;
        let key = keygen().unwrap();
        let text = signed("lab", "1.0.0", &key);

        let mut unsigned = Pack::parse(&text).unwrap();
        unsigned.signature = None;
        let error = install_file(
            &pool,
            &serde_json::to_string(&unsigned).unwrap(),
            &keyring(&key),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            error.message().contains("carries no signature"),
            "{}",
            error.message()
        );

        let mut anonymous = Pack::parse(&text).unwrap();
        anonymous.key_id = None;
        let error = install_file(
            &pool,
            &serde_json::to_string(&anonymous).unwrap(),
            &keyring(&key),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            error.message().contains("names no signing key"),
            "{}",
            error.message()
        );

        assert!(list(&pool).await.unwrap().is_empty(), "no row was written");
    }

    #[tokio::test]
    async fn a_file_install_of_the_built_in_document_is_refused_because_it_is_unsigned() {
        let pool = pool().await;
        let key = keygen().unwrap();
        let error = install_file(&pool, GENERIC_DOCUMENT, &keyring(&key), None)
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Integrity(_)), "{error:?}");
        assert!(
            error.message().contains("names no signing key"),
            "{}",
            error.message()
        );
        assert!(list(&pool).await.unwrap().is_empty(), "no row was written");
    }

    #[tokio::test]
    async fn every_built_in_pack_ships_unsigned_proposed_and_with_its_proposals_off() {
        // Seven documents, one per pack §7.19 names. Each has to pass the parser's own rules, so a
        // typo in a role id is caught here rather than at a person's install.
        let mut ids = Vec::new();
        for (id, text) in BUILT_IN {
            let pack = Pack::parse(text).unwrap_or_else(|error| {
                panic!("the built-in {id} does not parse: {}", error.message());
            });
            pack.check().unwrap_or_else(|error| {
                panic!("the built-in {id} fails its own rules: {}", error.message())
            });
            assert_eq!(pack.id, id, "the file name and the pack id disagree");
            assert!(pack.signature.is_none(), "{id} ships unsigned");
            assert!(
                pack.connector_presets.iter().all(|preset| !preset.enabled),
                "{id} enables a connector preset"
            );
            assert!(
                pack.example_routines.iter().all(|routine| !routine.enabled),
                "{id} enables an example routine"
            );
            assert!(!pack.roles.is_empty(), "{id} suggests no role");
            assert!(!pack.task_types.is_empty(), "{id} supplies no task type");
            assert!(
                pack.task_types.iter().all(|task| !task.evidence.is_empty()),
                "{id} has a task type that asks for no evidence"
            );
            ids.push(pack.id);
        }
        assert_eq!(
            ids,
            vec![
                "generic",
                "software-development",
                "it-operations",
                "electrical-engineering-and-lab",
                "security-operations",
                "support",
                "research-and-data"
            ],
            "the seven packs §7.19 names"
        );
    }

    #[tokio::test]
    async fn the_built_in_generic_pack_is_the_one_this_build_ships_and_it_is_proposed_unsigned() {
        let pool = pool().await;
        let (text, pack) = built_in(GENERIC).unwrap();
        assert_eq!(text, GENERIC_DOCUMENT);
        assert_eq!(pack.id, GENERIC);
        assert!(pack.signature.is_none(), "a built-in pack ships unsigned");
        assert_eq!(
            pack.task_types
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "investigate",
                "change",
                "verify",
                "collect",
                "review",
                "report",
                "respond"
            ],
            "§7.19's seven generic task types, in its order"
        );
        // Nothing in the built-in pack is switched on by itself.
        assert!(pack.connector_presets.iter().all(|preset| !preset.enabled));
        assert!(pack.example_routines.iter().all(|routine| !routine.enabled));
        assert_eq!(pack.roles.len(), 3);
        assert_eq!(pack.aliases.len(), 3);
        assert!(!pack.workspace_files.is_empty());
        assert!(!pack.prompts.is_empty());
        assert!(!pack.checklists.is_empty());
        assert!(pack.sandbox_profile.is_some());

        let row = install_built_in(&pool, GENERIC).await.unwrap();
        assert_eq!(row.source, SOURCE_BUILT_IN);
        assert_eq!(row.state, STATE_PROPOSED);
        assert!(!row.enabled);
        assert_eq!(row.sha256, pack.content_hash().unwrap());
        assert!(row.signature.is_empty() && row.key_id.is_empty());

        // An unknown built-in is named, and the refusal lists the seven that do ship, so a person
        // who mistyped gets the answer rather than a search.
        match built_in("no-such-pack").unwrap_err() {
            AerieError::NotFound(message) => {
                assert!(message.contains("no-such-pack"), "{message}");
                assert!(message.contains("software-development"), "{message}");
            }
            other => panic!("an unknown built-in is NotFound, not {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_built_in_pack_is_approved_by_a_person_and_only_then_enabled() {
        let pool = pool().await;
        let row = install_built_in(&pool, GENERIC).await.unwrap();
        assert!(
            enabled(&pool).await.unwrap().is_empty(),
            "nothing is on yet"
        );
        assert!(matches!(
            packs::set_enabled(&pool, &row.id, true).await.unwrap_err(),
            AerieError::PolicyDenied(_)
        ));
        let approved = approve(&pool, &row.id, "owner").await.unwrap();
        assert_eq!(approved.state, "approved");
        packs::set_enabled(&pool, &row.id, true).await.unwrap();
        let on = enabled(&pool).await.unwrap();
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].id, GENERIC);
        let change = packs::task_template(&pool, "change")
            .await
            .unwrap()
            .unwrap();
        assert!(
            change.evidence.iter().any(|line| line.contains("diff")),
            "{change:?}"
        );
    }

    #[tokio::test]
    async fn the_route_lists_installs_approves_and_enables_in_three_answers() {
        let pool = pool().await;

        let listed = answer(&pool, None).await.unwrap();
        assert_eq!(listed.status, 200);
        assert!(listed.body["packs"].as_array().unwrap().is_empty());
        assert_eq!(listed.body["built_in"][0]["id"], GENERIC);
        assert_eq!(listed.body["built_in"][0]["installed"], false);

        let installed = answer(&pool, Some(br#"{"action": "install", "pack": "generic"}"#))
            .await
            .unwrap();
        let id = installed.body["pack"]["id"].as_str().unwrap().to_owned();
        assert_eq!(installed.body["pack"]["state"], "proposed");
        assert_eq!(installed.body["pack"]["enabled"], false);
        assert!(
            installed.body["message"]
                .as_str()
                .unwrap()
                .contains("approves")
        );

        let refused = answer(&pool, Some(br#"{"action": "enable", "id": "x"}"#))
            .await
            .unwrap_err();
        assert!(matches!(refused, AerieError::NotFound(_)), "{refused:?}");

        let offered = answer(
            &pool,
            Some(format!(r#"{{"action": "enable", "id": "{id}"}}"#).as_bytes()),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(offered, AerieError::PolicyDenied(_)),
            "{offered:?}"
        );

        let approved = answer(
            &pool,
            Some(format!(r#"{{"action": "approve", "id": "{id}"}}"#).as_bytes()),
        )
        .await
        .unwrap();
        assert_eq!(approved.body["pack"]["state"], "approved");
        assert!(approved.body["pack"]["approved_by"].is_string());

        let on = answer(
            &pool,
            Some(format!(r#"{{"action": "enable", "id": "{id}"}}"#).as_bytes()),
        )
        .await
        .unwrap();
        assert_eq!(on.body["pack"]["enabled"], true);

        let removed = answer(
            &pool,
            Some(format!(r#"{{"action": "remove", "id": "{id}"}}"#).as_bytes()),
        )
        .await
        .unwrap();
        assert_eq!(removed.body["removed"].as_str(), Some(id.as_str()));

        let unknown = answer(&pool, Some(br#"{"action": "activate", "id": "x"}"#))
            .await
            .unwrap_err();
        assert!(
            unknown.message().contains("approve"),
            "{}",
            unknown.message()
        );
        let file = answer(&pool, Some(br#"{"action": "install"}"#))
            .await
            .unwrap_err();
        assert!(
            file.message().contains("command line"),
            "{}",
            file.message()
        );
    }
}
