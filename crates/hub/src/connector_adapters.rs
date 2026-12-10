//! The signed connector-adapter install path: verify, then write an ordinary connector row.
//!
//! `aerie_store::connector_adapters` is the document's shape, its strict parser, its canonical hash,
//! and the row an installed adapter lives in. This module is the trust decision, because the Ed25519
//! verifier is a hub dependency and a store that could verify would be a second place that decides
//! what is trusted.
//!
//! # The verifier and the key-id rule are the tree's
//!
//! The signature is checked with [`aerie_installer::signature::verify_detached`] over the canonical
//! JSON of [`Adapter::canonical_value`], which is the exclusion rule the document's own
//! [`Adapter::content_hash`] uses. That is the same function the plugin manifest and a file pack
//! verify with. The key id has to be the identifier [`aerie_store::hub_keys::identifier`] derives
//! from a public key this hub was told to trust, which is the same naming rule a pack uses; a key id
//! means one thing in this product.
//!
//! # Installing grants nothing
//!
//! The document names a host, path prefixes, and operations. The operator names the scope id, the
//! credential references, the rate limit, and whether a delete or a private address is allowed, and
//! the install writes one ordinary connector row. It assigns no bot. Every call still goes through
//! [`aerie_store::connectors::authorise`], the hub-wide deny list, the credential resolver, the
//! write queue, and the tool gate in `crates/hub/src/tools.rs`. There is no new execution path: an
//! adapter is a shape for the REST connector, not a second connector.
//!
//! # What is not expressible
//!
//! [`aerie_store::connector_adapters::Transport`] is a closed set with one value, `rest`. FreeScout
//! speaks HTTP and could be described by a manifest of this kind; email (SMTP/IMAP), a SIEM (syslog),
//! and SQL (a database wire protocol) cannot, and this module invents no wire protocol for them.

use aerie_core::canonical::to_canonical_bytes;
use aerie_core::{AerieError, Result};
use aerie_store::connector_adapters::{Adapter, Installed};
use aerie_store::connectors::{self, Connector, NewConnector, NewOperation};
use sqlx::AnyPool;

use crate::packs::Keyring;

/// The values an operator chooses at install and a manifest may not choose.
///
/// A manifest is signed by a publisher; these are the installation's decisions. The scope id names
/// where this deployment uses the adapter, the credential references point at this hub's secret
/// store, and the flags decide whether a delete or a private address is allowed.
#[derive(Clone, Copy, Debug)]
pub struct InstallOptions<'a> {
    /// The scope's name. Required: a manifest cannot know this deployment's project or queue.
    pub scope_id: &'a str,
    /// Override the manifest's default scope kind.
    pub scope_kind: Option<&'a str>,
    /// The read credential reference, validated by the connector's grammar.
    pub credential: &'a str,
    /// The write credential reference, or empty for a read-only adapter.
    pub write_credential: &'a str,
    /// Whether the connector may reach a private address. Off unless the operator says so.
    pub allow_private: bool,
    /// Whether a delete may run through it. Off unless the operator says so.
    pub allow_delete: bool,
    /// The write budget per window.
    pub rate_limit: i64,
    /// The window, in seconds.
    pub rate_window: i64,
}

/// Verifies one parsed adapter against the keys this hub trusts.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when the content hash does not match, the document names no key,
/// names a key this hub does not hold, carries no signature, or carries one that does not verify.
pub fn verify(adapter: &Adapter, keys: &Keyring) -> Result<()> {
    adapter.verify_hash()?;
    let Some(key_id) = adapter.key_id.as_deref() else {
        return Err(AerieError::Integrity(format!(
            "the adapter {} {} names no signing key, and an adapter from a file is trusted only \
             through the key that signed it",
            adapter.id, adapter.version
        )));
    };
    let Some(public) = keys.key_for(key_id) else {
        return Err(AerieError::Integrity(format!(
            "the adapter {} {} is signed by the key {key_id:?}, and this hub holds no such key; a \
             signature by a key nobody named does not install an adapter",
            adapter.id, adapter.version
        )));
    };
    let Some(signature) = adapter.signature.as_deref() else {
        return Err(AerieError::Integrity(format!(
            "the adapter {} {} names the key {key_id:?} and carries no signature, so there is \
             nothing to verify and it is not installed",
            adapter.id, adapter.version
        )));
    };
    let bytes = to_canonical_bytes(&adapter.canonical_value()?)?;
    aerie_installer::signature::verify_detached(&bytes, signature, public).map_err(|error| {
        AerieError::Integrity(format!(
            "the signature of the adapter {} {} does not verify against the key {key_id:?}, so it \
             is not installed: {error}",
            adapter.id, adapter.version
        ))
    })
}

/// Parses, verifies, and installs one adapter manifest as a connector row.
///
/// `pin` is the content hash the operator expects, from the publisher's release note or from their
/// own record. It is optional because the signature already covers the document; when it is given a
/// different hash is refused, which is the same rule [`crate::packs::install_file`] applies.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the document is not an adapter this build understands or an
/// adapter id is already installed, [`AerieError::Integrity`] when the hash, signature, key id, or
/// pinned hash does not hold, and the store's error when the connector or adapter row cannot be
/// written.
pub async fn install_file(
    pool: &AnyPool,
    text: &str,
    keys: &Keyring,
    options: &InstallOptions<'_>,
    pin: Option<&str>,
) -> Result<Installed> {
    let adapter = Adapter::parse(text)?;
    verify(&adapter, keys)?;
    let sha256 = adapter.content_hash()?;
    if let Some(pin) = pin {
        let pin = pin.trim().to_ascii_lowercase();
        if pin != sha256 {
            return Err(AerieError::Integrity(format!(
                "the adapter {} {} has the content hash {sha256}, and the hash named for it is \
                 {pin:?}; the document is not the one that was pinned, so it is not installed",
                adapter.id, adapter.version
            )));
        }
    }
    if aerie_store::connector_adapters::get(pool, &adapter.id)
        .await?
        .is_some()
    {
        return Err(AerieError::Invalid(format!(
            "the adapter {} is already installed; remove it before installing a version again",
            adapter.id
        )));
    }
    let scope_kind = options.scope_kind.unwrap_or(&adapter.scope_kind);
    aerie_store::connectors::ScopeKind::parse(scope_kind)?;
    crate::connector::validate_schema(&adapter.response_schema)?;

    let operations = adapter.operations()?;
    let new_operations: Vec<NewOperation<'_>> = operations
        .iter()
        .map(|operation| NewOperation {
            name: &operation.name,
            op: operation.op.as_str(),
            method: &operation.method,
            template: &operation.template,
        })
        .collect();
    let template = operations
        .first()
        .map(|operation| operation.template.as_str())
        .unwrap_or_default();
    let prefixes = adapter.path_prefixes.join("\n");
    let connector = connectors::add(
        pool,
        &NewConnector {
            name: &adapter.id,
            kind: aerie_store::connectors::KIND_REST,
            statement: "",
            login: "",
            scope_kind,
            scope_id: options.scope_id,
            host: &adapter.host,
            port: adapter.port,
            path_prefixes: &prefixes,
            request_template: template,
            operations: &new_operations,
            response_schema: &adapter.response_schema,
            credential: options.credential,
            write_credential: options.write_credential,
            allow_private: options.allow_private,
            allow_delete: options.allow_delete,
            rate_limit: options.rate_limit,
            rate_window: options.rate_window,
            created_by: None,
        },
    )
    .await?;

    match aerie_store::connector_adapters::record(pool, &adapter, &sha256, &connector.name, text)
        .await
    {
        Ok(row) => Ok(row),
        Err(error) => {
            // The adapter row is the record of what was verified. If it cannot be written, the
            // connector it produced must not stay behind as an unexplained row.
            let _ = connectors::remove(pool, &connector.name).await;
            Err(error)
        }
    }
}

/// Lists every installed adapter.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<Installed>> {
    aerie_store::connector_adapters::list(pool).await
}

/// Removes one installed adapter and the connector row it wrote.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the connector has request rows, because that log is
/// evidence, and [`AerieError::Storage`] when the transaction fails.
pub async fn remove(pool: &AnyPool, adapter_id: &str) -> Result<bool> {
    aerie_store::connector_adapters::remove(pool, adapter_id).await
}

/// Returns the connector one installed adapter wrote.
///
/// This is what a caller after an install reads to see the operations that became callable.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the adapter is not installed, and the store's error when
/// the connector is missing.
pub async fn connector_of(pool: &AnyPool, adapter_id: &str) -> Result<Connector> {
    let installed = aerie_store::connector_adapters::get(pool, adapter_id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the installed adapter {adapter_id}")))?;
    connectors::get(pool, &installed.connector_name).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_installer::signature::{KeyPair, keygen, sign_bytes};
    use aerie_store::connector_adapters::Adapter;
    use aerie_store::connectors::{Deny, assignment, authorise, denies};

    async fn pool() -> AnyPool {
        aerie_store::Store::open_memory()
            .await
            .unwrap()
            .pool()
            .clone()
    }

    fn document() -> String {
        r#"{
            "id": "example-adapter",
            "name": "Example Adapter",
            "version": "1.2.3",
            "publisher": "example-publisher",
            "homepage": "https://example.invalid/adapter",
            "transport": "rest",
            "scope_kind": "project",
            "host": "api.example.invalid",
            "port": 443,
            "path_prefixes": ["/v1"],
            "operations": [
                {"name": "read", "op": "read", "method": "GET", "template": "/v1/things/{id}"},
                {"name": "query", "op": "query", "method": "GET", "template": "/v1/things"},
                {"name": "create", "op": "create", "method": "POST", "template": "/v1/things"}
            ],
            "response_schema": "{\"required\":[\"id\"]}",
            "hash": "0000000000000000000000000000000000000000000000000000000000000000",
            "sbom": "example-adapter.sbom.json"
        }"#
        .to_owned()
    }

    fn keyring(key: &KeyPair) -> Keyring {
        Keyring::new(std::slice::from_ref(&key.public)).unwrap()
    }

    fn options() -> InstallOptions<'static> {
        InstallOptions {
            scope_id: "aerie",
            scope_kind: None,
            credential: "secret://ci/adapter-read",
            write_credential: "secret://ci/adapter-write",
            allow_private: false,
            allow_delete: false,
            rate_limit: 30,
            rate_window: 60,
        }
    }

    /// A document whose key id is `named` and whose signature was made by `signer`.
    fn sign(text: &str, named: &KeyPair, signer: &KeyPair) -> String {
        let mut adapter = Adapter::parse(text).unwrap();
        adapter.hash = adapter.content_hash().unwrap();
        adapter.key_id = Some(aerie_store::hub_keys::identifier(&named.public));
        let bytes = to_canonical_bytes(&adapter.canonical_value().unwrap()).unwrap();
        adapter.signature = Some(sign_bytes(&bytes, &signer.secret).unwrap());
        serde_json::to_string(&adapter).unwrap()
    }

    async fn install_signed(pool: &AnyPool) -> (KeyPair, String, Installed) {
        let key = keygen().unwrap();
        let text = sign(&document(), &key, &key);
        let row = install_file(pool, &text, &keyring(&key), &options(), None)
            .await
            .unwrap();
        (key, text, row)
    }

    #[tokio::test]
    async fn a_signed_adapter_installs_as_an_ordinary_connector_row() {
        let pool = pool().await;
        let (key, text, row) = install_signed(&pool).await;
        assert_eq!(row.adapter_id, "example-adapter");
        assert_eq!(row.connector_name, "example-adapter");
        assert_eq!(
            row.sha256,
            Adapter::parse(&text).unwrap().content_hash().unwrap(),
            "the row keeps the hash of the document that was verified"
        );
        assert_eq!(row.key_id, aerie_store::hub_keys::identifier(&key.public));

        let connector = connector_of(&pool, "example-adapter").await.unwrap();
        assert_eq!(connector.host, "api.example.invalid");
        assert_eq!(connector.scope_id, "aerie");
        assert_eq!(connector.operations.len(), 3);
        assert_eq!(connector.operation("create").unwrap().method, "POST");
        assert_eq!(connector.response_schema, "{\"required\":[\"id\"]}");
        assert_eq!(list(&pool).await.unwrap(), vec![row]);
    }

    #[tokio::test]
    async fn an_installed_adapter_grants_no_assignment_and_the_scope_and_deny_list_still_apply() {
        let pool = pool().await;
        let (_key, _text, row) = install_signed(&pool).await;
        let connector = connector_of(&pool, &row.adapter_id).await.unwrap();
        aerie_store::bots::add(&pool, "any-bot", "", "")
            .await
            .unwrap();
        assert_eq!(
            assignment(&pool, &connector.id, "any-bot").await.unwrap(),
            (false, false),
            "installing an adapter assigns nobody"
        );
        authorise(&connector, &[], "api.example.invalid", "/v1/things/7").unwrap();
        assert!(
            authorise(
                &connector,
                &[],
                "api.example.invalid",
                "/v2/outside-the-scope"
            )
            .is_err()
        );

        aerie_store::connectors::deny(
            &pool,
            "host",
            "api.example.invalid",
            "the customer left this system",
        )
        .await
        .unwrap();
        let list: Vec<Deny> = denies(&pool).await.unwrap();
        let refused =
            authorise(&connector, &list, "api.example.invalid", "/v1/things/7").unwrap_err();
        assert!(refused.message().contains("deny list"), "{refused}");
    }

    #[tokio::test]
    async fn a_bad_signature_is_refused_and_writes_nothing() {
        let pool = pool().await;
        let named = keygen().unwrap();
        let signer = keygen().unwrap();
        let text = sign(&document(), &named, &signer);
        let error = install_file(&pool, &text, &keyring(&named), &options(), None)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "integrity");
        assert!(error.message().contains("does not verify"), "{error}");
        assert!(list(&pool).await.unwrap().is_empty());
        assert!(connectors::list(&pool).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_unknown_key_is_refused_and_writes_nothing() {
        let pool = pool().await;
        let signer = keygen().unwrap();
        let other = keygen().unwrap();
        let text = sign(&document(), &signer, &signer);
        let error = install_file(&pool, &text, &keyring(&other), &options(), None)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "integrity");
        assert!(error.message().contains("holds no such key"), "{error}");
        assert!(list(&pool).await.unwrap().is_empty());
        assert!(connectors::list(&pool).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_adapter_edited_after_signing_is_refused_and_writes_nothing() {
        let pool = pool().await;
        let key = keygen().unwrap();
        let text = sign(&document(), &key, &key);
        let edited = edited_after_signing(&text);
        let error = install_file(&pool, &edited, &keyring(&key), &options(), None)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "integrity");
        assert!(error.message().contains("declares the hash"), "{error}");
        assert!(list(&pool).await.unwrap().is_empty());
        assert!(connectors::list(&pool).await.unwrap().is_empty());
    }

    fn edited_after_signing(text: &str) -> String {
        text.replace("api.example.invalid", "evil.example.invalid")
    }

    #[tokio::test]
    async fn a_pinned_hash_that_does_not_match_is_refused() {
        let pool = pool().await;
        let key = keygen().unwrap();
        let text = sign(&document(), &key, &key);
        let error = install_file(
            &pool,
            &text,
            &keyring(&key),
            &options(),
            Some(&"11".repeat(32)),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "integrity");
        assert!(
            error.message().contains("not the one that was pinned"),
            "{error}"
        );
        assert!(list(&pool).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_installed_adapter_lists_and_removes_cleanly() {
        let pool = pool().await;
        let (_key, _text, row) = install_signed(&pool).await;
        assert_eq!(list(&pool).await.unwrap().len(), 1);
        assert!(remove(&pool, &row.adapter_id).await.unwrap());
        assert!(list(&pool).await.unwrap().is_empty());
        assert!(connectors::get(&pool, &row.connector_name).await.is_err());
        assert!(!remove(&pool, &row.adapter_id).await.unwrap());
    }
}
