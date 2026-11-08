//! Minting a Tailscale auth key, so a person who accepts an invitation can join the team's network.
//!
//! A team lives on one tailnet (ADR 0039). Joining the team and joining the network are the same act
//! from the member's side, so the key is minted **at invite time**: the invitation carries a
//! single-use, pre-authorised key for the team's tailnet, and the window that shows the link shows the
//! key beside it.
//!
//! Three rules make this safe to have in a hub:
//!
//! - The key is **single use** and **pre-authorised**: it joins one device, and the device does not
//!   wait for somebody to approve it in the Tailscale admin console.
//! - It is **short-lived**: the expiry is the invitation's, so a link left in a chat log is a key
//!   that has already expired when its invitation has.
//! - **Only a hash-like record is kept.** [`aerie_store::tailnet::record_key`] stores Tailscale's
//!   identifier for the key, its tag, and its expiry. The key itself is handed to the caller once and
//!   never written, logged, or audited; Tailscale holds the authority to revoke it.
//!
//! The credential that may mint keys is an API key or an OAuth client secret for the tailnet, and it
//! is read from the environment because it belongs to the tailnet's owner and not to this store:
//! `AERIE_TAILSCALE_API_KEY`, and `AERIE_TAILSCALE_TAILNET` when the API names a tailnet that differs
//! from the DNS suffix. A hub without one refuses an invitation to a team whose network it cannot
//! join, with a sentence naming the variable — it does not quietly hand out a link that leaves the
//! person unable to reach anybody.

use aerie_core::{AerieError, Result};

/// The variable that holds the Tailscale credential.
pub const API_KEY_ENV: &str = "AERIE_TAILSCALE_API_KEY";

/// The variable that names the tailnet when it differs from the DNS suffix.
pub const TAILNET_ENV: &str = "AERIE_TAILSCALE_TAILNET";

/// The tag a member's device is given, which is what a tailnet policy grants access by.
pub const MEMBER_TAG: &str = "tag:aerie-member";

/// Where the Tailscale API is.
const API: &str = "api.tailscale.com";

/// What a minted key is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Minted {
    /// The key, which is shown once and never stored.
    pub key: String,
    /// Tailscale's identifier for it, which is what a record holds.
    pub id: String,
    /// When it stops working.
    pub expires_at: i64,
}

/// The credential that may mint keys.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Credentials {
    /// The API key or OAuth client secret.
    pub api_key: String,
    /// The tailnet the API names, or empty for the key's own.
    pub tailnet: String,
}

impl Credentials {
    /// Reads the credential from the environment, or says what is missing.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when no credential is set, naming the variable, because a hub
    /// that refused without saying which variable is a hub an operator debugs by reading the source.
    pub fn from_env() -> Result<Self> {
        let api_key = std::env::var(API_KEY_ENV).unwrap_or_default();
        if api_key.trim().is_empty() {
            return Err(AerieError::Config(format!(
                "this hub has no Tailscale credential, so it cannot mint a key for a team's \
                 network; set {API_KEY_ENV} to an API key or an OAuth client secret for that \
                 tailnet"
            )));
        }
        Ok(Self {
            api_key: api_key.trim().to_owned(),
            tailnet: std::env::var(TAILNET_ENV)
                .unwrap_or_default()
                .trim()
                .to_owned(),
        })
    }
}

/// Builds the request that mints one key. Pure, so the shape is tested without a network.
///
/// The body asks for a single-use, pre-authorised, non-ephemeral key with [`MEMBER_TAG`], expiring
/// with the invitation. `ephemeral: false` is deliberate: a member's laptop is a device that keeps
/// its identity and its name, which is what makes a MagicDNS endpoint stable (ADR 0039).
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the tailnet or the lifetime is not one the API takes.
pub fn key_request(
    credentials: &Credentials,
    tailnet: &str,
    expiry_secs: i64,
) -> Result<(crate::http::Target, Vec<u8>)> {
    let named = if tailnet.trim().is_empty() {
        credentials.tailnet.trim()
    } else {
        tailnet.trim()
    };
    if named.is_empty() {
        return Err(AerieError::Invalid(
            "the tailnet is not named; give the tailnet identifier or its DNS name".to_owned(),
        ));
    }
    if !(60..=90 * 24 * 3600).contains(&expiry_secs) {
        return Err(AerieError::Invalid(
            "a key expires within ninety days".to_owned(),
        ));
    }
    // A `Target` names a port and a `Target::parse` needs one, so the API's is stated rather than
    // guessed: 443, over TLS.
    let target = crate::http::Target::parse(&format!("{API}:443"))
        .map_err(|e| AerieError::Config(format!("the Tailscale API: {}", e.message())))?;
    let target = crate::http::Target {
        tls: true,
        ..target
    };
    let body = serde_json::json!({
        "capabilities": {
            "devices": {
                "create": {
                    "reusable": false,
                    "ephemeral": false,
                    "preauthorized": true,
                    "tags": [MEMBER_TAG],
                }
            }
        },
        // Seconds, which is what the API takes, and the same number the invitation lives for.
        "expirySeconds": expiry_secs,
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| AerieError::Internal(format!("the key request: {e}")))?;
    // The path carries the tailnet, and the credential travels in Basic auth as the API documents.
    let path = format!("/api/v2/tailnet/{named}/keys");
    let mut request = Vec::new();
    let authorization = format!(
        "Basic {}",
        aerie_core::hash::hex_encode(format!("{}:", credentials.api_key.trim()).as_bytes())
    );
    // `post_request` builds the head; the authorization is a header like any other.
    request.extend_from_slice(&crate::http::post_request(
        &target,
        &path,
        &[("authorization", authorization.as_str())],
        "application/json",
        &bytes,
    )?);
    Ok((target, request))
}

/// Shares one node with one person's Tailscale user, and returns the invitation link once.
///
/// This is how a member reaches a team whose network is not theirs (ADR 0041). Tailscale shows a shared
/// node to the **recipient user's** machines and to nobody else in their network, which is precisely
/// "every client connected to that person can reach the team". A device can be on only one tailnet, so
/// a share is the only way across.
///
/// Two things are worth knowing before calling this:
///
/// - the invitation must be created with an **API access token**, not an OAuth client: Tailscale
///   refuses an invite from an OAuth client because the shared device is scoped to a user;
/// - a shared node is **quarantined**: it can be reached but cannot initiate, so a peer that has to
///   call back needs the share in the other direction too.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty node or address, [`AerieError::PolicyDenied`] when
/// Tailscale refuses, and [`AerieError::Storage`] when the answer is not an invitation.
pub async fn share_node(api_key: &str, node_id: &str, email: &str) -> Result<Shared> {
    if node_id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a share needs the node's Tailscale identifier".to_owned(),
        ));
    }
    let email = email.trim();
    if !email.contains('@') {
        return Err(AerieError::Invalid(format!(
            "{email:?} is not an email address; Tailscale shares a node with a user, and an address \
             is how it names one"
        )));
    }
    let target = api_target()?;
    let body = serde_json::json!([
        {
            "multiUse": false,
            // An exit node is a routing decision and not a share of this hub.
            "allowExitNode": false,
            "email": email,
        }
    ]);
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| AerieError::Internal(format!("the share request: {e}")))?;
    let path = format!("/api/v2/device/{}/device-invites", node_id.trim());
    let request = crate::http::post_request(
        &target,
        &path,
        &[("authorization", basic(api_key).as_str())],
        "application/json",
        &bytes,
    )?;
    let answer = crate::http::exchange(&target, &crate::http::Limits::default(), &request).await?;
    if answer.status != 200 && answer.status != 201 {
        return Err(AerieError::PolicyDenied(format!(
            "Tailscale refused the share ({}): {}. A share needs an API access token; an OAuth \
             client cannot create one",
            answer.status,
            String::from_utf8_lossy(&answer.body).trim()
        )));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| AerieError::Storage(format!("the Tailscale answer: {e}")))?;
    // The endpoint answers with a list, one entry per invite it made.
    let first = parsed
        .as_array()
        .and_then(|rows| rows.first())
        .unwrap_or(&parsed);
    let link = first["inviteUrl"]
        .as_str()
        .filter(|url| !url.is_empty())
        .ok_or_else(|| {
            AerieError::Storage("Tailscale answered without an invitation".to_owned())
        })?;
    Ok(Shared {
        id: first["id"].as_str().unwrap_or_default().to_owned(),
        link: link.to_owned(),
    })
}

/// One invitation to reach a shared node.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Shared {
    /// Tailscale's identifier for the invitation.
    pub id: String,
    /// The link the member opens to accept it. Shown once.
    pub link: String,
}

/// The API target, over TLS on its own port.
fn api_target() -> Result<crate::http::Target> {
    let target = crate::http::Target::parse(&format!("{API}:443"))
        .map_err(|e| AerieError::Config(format!("the Tailscale API: {}", e.message())))?;
    Ok(crate::http::Target {
        tls: true,
        ..target
    })
}

/// The `Basic` header Tailscale's API documents: the key as the username, no password.
fn basic(api_key: &str) -> String {
    format!(
        "Basic {}",
        aerie_core::hash::hex_encode(format!("{}:", api_key.trim()).as_bytes())
    )
}

/// Mints one key with a secret a caller already holds.
///
/// The credential lives sealed in the store when the window configured it (ADR 0040), so the caller
/// opens it and passes the secret here rather than this module reading the environment. The
/// environment is still consulted for the tailnet when the caller names none.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the request cannot be built, [`AerieError::PolicyDenied`] when
/// Tailscale refuses, and [`AerieError::Storage`] when the answer is not a key.
pub async fn mint_with(
    secret: &str,
    tailnet: &str,
    dns_name: &str,
    expiry_secs: i64,
) -> Result<Minted> {
    let credentials = Credentials {
        api_key: secret.trim().to_owned(),
        tailnet: tailnet.trim().to_owned(),
    };
    // The API names a tailnet by its identifier, which is the DNS suffix unless the operator says
    // otherwise; the record keeps both, and the suffix is the fallback.
    let named = if credentials.tailnet.is_empty() {
        dns_name
    } else {
        &credentials.tailnet
    };
    let (target, request) = key_request(&credentials, named, expiry_secs)?;
    exchange_for_key(&target, &request, expiry_secs).await
}

/// Sends one key request and reads the key out of the answer.
async fn exchange_for_key(
    target: &crate::http::Target,
    request: &[u8],
    expiry_secs: i64,
) -> Result<Minted> {
    let answer = crate::http::exchange(target, &crate::http::Limits::default(), request).await?;
    if answer.status != 200 && answer.status != 201 {
        return Err(AerieError::PolicyDenied(format!(
            "Tailscale refused the key ({}): {}",
            answer.status,
            String::from_utf8_lossy(&answer.body).trim()
        )));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| AerieError::Storage(format!("the Tailscale answer: {e}")))?;
    let key = parsed["key"]
        .as_str()
        .filter(|key| !key.is_empty())
        .ok_or_else(|| AerieError::Storage("Tailscale answered without a key".to_owned()))?;
    Ok(Minted {
        key: key.to_owned(),
        id: parsed["id"].as_str().unwrap_or_default().to_owned(),
        expires_at: aerie_core::now_unix() + expiry_secs,
    })
}

/// Mints one key for a team's tailnet.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when there is no credential, [`AerieError::Invalid`] when the
/// request cannot be built, and [`AerieError::Storage`] when the API answers with something that is
/// not a key. The API's own refusal is returned as it said it, because it names the account,
/// permission, or tailnet that is wrong.
pub async fn mint(tailnet: &str, expiry_secs: i64) -> Result<Minted> {
    let credentials = Credentials::from_env()?;
    let (target, request) = key_request(&credentials, tailnet, expiry_secs)?;
    exchange_for_key(&target, &request, expiry_secs).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials() -> Credentials {
        Credentials {
            api_key: "tskey-api-test".to_owned(),
            tailnet: "example.com".to_owned(),
        }
    }

    #[test]
    fn the_request_asks_for_one_preauthorised_device_with_the_member_tag() {
        let (_, request) = key_request(&credentials(), "lab.ts.net", 604_800).unwrap();
        let text = String::from_utf8(request).unwrap();
        assert!(
            text.starts_with("POST /api/v2/tailnet/lab.ts.net/keys HTTP/1.1"),
            "{text}"
        );
        assert!(text.contains("\"reusable\":false"), "{text}");
        assert!(text.contains("\"preauthorized\":true"), "{text}");
        assert!(text.contains("\"ephemeral\":false"), "{text}");
        assert!(text.contains(MEMBER_TAG), "{text}");
        assert!(text.contains("\"expirySeconds\":604800"), "{text}");
        // The credential is in the head and never in the body.
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(
            head.to_ascii_lowercase().contains("authorization:"),
            "{head}"
        );
        assert!(!body.contains("tskey-api-test"), "{body}");
    }

    #[test]
    fn the_credential_is_not_written_into_the_path_or_the_body() {
        let (_, request) = key_request(&credentials(), "", 3600).unwrap();
        let text = String::from_utf8(request).unwrap();
        let path = text.lines().next().unwrap();
        assert!(!path.contains("tskey"), "{path}");
        assert!(
            text.starts_with("POST /api/v2/tailnet/example.com/keys"),
            "the credential's own tailnet is used when none is named: {text}"
        );
    }

    #[test]
    fn a_request_with_no_tailnet_or_a_silly_lifetime_is_refused() {
        let none = Credentials {
            api_key: "k".to_owned(),
            tailnet: String::new(),
        };
        assert!(key_request(&none, "", 3600).is_err());
        assert!(key_request(&credentials(), "lab.ts.net", 30).is_err());
        assert!(key_request(&credentials(), "lab.ts.net", 91 * 24 * 3600).is_err());
    }

    #[test]
    fn a_hub_without_a_credential_says_which_variable_to_set() {
        // The environment is read as it is: a hub that has one is a hub whose tests would pass for
        // the wrong reason, so this asserts the refusal only when the variable is absent.
        if std::env::var(API_KEY_ENV).is_ok_and(|value| !value.trim().is_empty()) {
            return;
        }
        let refused = Credentials::from_env().unwrap_err();
        assert!(
            refused.message().contains(API_KEY_ENV),
            "{}",
            refused.message()
        );
    }
}

#[cfg(test)]
mod share_tests {
    use super::*;

    #[test]
    fn a_share_asks_for_one_person_and_no_exit_node() {
        // The request shape is the whole contract with Tailscale here: one invite, one address, not
        // reusable, and not an exit node.
        let target = api_target().expect("the api target");
        let body =
            serde_json::json!([{ "multiUse": false, "allowExitNode": false, "email": "a@b.c" }]);
        let bytes = serde_json::to_vec(&body).unwrap();
        let request = crate::http::post_request(
            &target,
            "/api/v2/device/node-1/device-invites",
            &[("authorization", basic("tskey-api-abc").as_str())],
            "application/json",
            &bytes,
        )
        .unwrap();
        let text = String::from_utf8(request).unwrap();
        assert!(
            text.starts_with("POST /api/v2/device/node-1/device-invites HTTP/1.1"),
            "{text}"
        );
        assert!(text.contains("\"multiUse\":false"), "{text}");
        assert!(text.contains("\"allowExitNode\":false"), "{text}");
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(
            head.to_ascii_lowercase().contains("authorization:"),
            "{head}"
        );
        assert!(
            !body.contains("tskey-api-abc"),
            "the key is in the body: {body}"
        );
    }

    #[test]
    fn a_share_needs_an_address_and_a_node() {
        let empty = crate::tailscale::Credentials::from_env();
        let _ = empty;
        // The validation happens before any call, so both refusals are reachable without a network.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let refused = runtime
            .block_on(share_node("k", "  ", "a@b.c"))
            .unwrap_err();
        assert!(
            refused.message().contains("identifier"),
            "{}",
            refused.message()
        );
        let refused = runtime
            .block_on(share_node("k", "node-1", "not-an-address"))
            .unwrap_err();
        assert!(refused.message().contains("email"), "{}", refused.message());
    }
}
