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
/// The body asks for a single-use, pre-authorised, non-ephemeral key expiring with the invitation.
/// `ephemeral: false` is deliberate: a member's laptop is a device that keeps its identity and its
/// name, which is what makes a MagicDNS endpoint stable (ADR 0039).
///
/// **No tag is asked for.** A tag has to be declared in the tailnet's `tagOwners` before Tailscale
/// will attach it, so a request that names one is refused outright on a personal tailnet that has
/// never heard of it — which was every join code, before this was tried against a real one. Since
/// ADR 0041 a team's isolation is a network boundary rather than a policy over tags, so a personal
/// install needs none.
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
    // `-` is the API's own name for "the tailnet this credential belongs to", which is the only
    // tailnet a personal install has. Refusing an unnamed tailnet made every join code need a second
    // field a person does not know the value of.
    let named = if named.is_empty() { "-" } else { named };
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
    // `post_request` builds the head; the authorization is a header like any other.
    request.extend_from_slice(&crate::http::post_request(
        &target,
        &path,
        &[(
            "authorization",
            authorization(&credentials.api_key).as_str(),
        )],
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
/// - the invitation must be created with a credential that may create device invites, for a device
///   the credential's own tailnet owns;
/// - a shared node is **quarantined**: it can be reached but cannot initiate, so a peer that has to
///   call back needs the share in the other direction too.
///
/// An empty address makes a **link** and nobody is emailed: Tailscale answers with an `inviteUrl`
/// and sends nothing, which is what a person who will send the link themselves wants, and what a
/// self-hosted install should prefer to Tailscale sending mail on its behalf.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty node or a malformed address,
/// [`AerieError::PolicyDenied`] when Tailscale refuses, and [`AerieError::Storage`] when the answer is
/// not an invitation.
pub async fn share_node(api_key: &str, node_id: &str, email: &str) -> Result<Shared> {
    let (target, request) = invite_request(api_key, node_id, email)?;
    let answer = crate::http::exchange(&target, &crate::http::Limits::default(), &request).await?;
    if answer.status != 200 && answer.status != 201 {
        return Err(AerieError::PolicyDenied(format!(
            "Tailscale refused the share ({}): {}. Sharing needs a credential that may create device \
             invites, for a device the credential's own tailnet owns",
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

/// Builds the request that shares one node. Pure, so the shape is tested without a network.
///
/// The body is a **list** of invites — that is the endpoint's shape, not a choice — with one entry:
/// single use, no exit node, and an address only when there is one. Tailscale emails an invite that
/// names an address and only returns one that does not.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty node or a malformed address, and
/// [`AerieError::Internal`] when the body cannot be built.
pub fn invite_request(
    api_key: &str,
    node_id: &str,
    email: &str,
) -> Result<(crate::http::Target, Vec<u8>)> {
    if node_id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a share needs the node's Tailscale identifier".to_owned(),
        ));
    }
    let email = email.trim();
    if !email.is_empty() && !email.contains('@') {
        return Err(AerieError::Invalid(format!(
            "{email:?} is not an email address; Tailscale shares a node with a user, and an address \
             is how it names one. Leave it empty to make a link instead"
        )));
    }
    let target = api_target()?;
    let mut invite = serde_json::json!({
        "multiUse": false,
        // An exit node is a routing decision and not a share of this hub.
        "allowExitNode": false,
    });
    // The key is left out rather than sent empty: Tailscale's own contract is that an invite *with*
    // an address is emailed and one without is only returned.
    if !email.is_empty() {
        invite["email"] = serde_json::Value::String(email.to_owned());
    }
    let body = serde_json::Value::Array(vec![invite]);
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| AerieError::Internal(format!("the share request: {e}")))?;
    let path = format!("/api/v2/device/{}/device-invites", node_id.trim());
    let request = crate::http::post_request(
        &target,
        &path,
        &[("authorization", authorization(api_key).as_str())],
        "application/json",
        &bytes,
    )?;
    Ok((target, request))
}

/// One machine on the credential's own tailnet, as the API lists it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Machine {
    /// Tailscale's device identifier, which a share names.
    pub id: String,
    /// The `n…` node identifier, which some operations name instead. Either is accepted by the
    /// device-invite endpoint; this one is the readable one.
    pub node_id: String,
    /// The hostname the machine gave itself.
    pub hostname: String,
    /// The fully-qualified MagicDNS name, which is what a peer is paired by.
    pub fqdn: String,
    /// The platform it runs, for a person choosing between their own machines.
    pub os: String,
}

/// Lists the machines on the credential's own tailnet.
///
/// This is what turns "type the tailnet's DNS suffix and a node identifier" into something a person can
/// see: the API returns every device's `name` (its FQDN), so the suffix is **derived** rather than
/// asked for (no endpoint returns it), and a team's node is **picked** from a list rather than copied
/// out of another program.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when Tailscale refuses the credential and
/// [`AerieError::Storage`] when the answer is not a device list.
pub async fn devices(api_key: &str) -> Result<Vec<Machine>> {
    let (target, request) = devices_request(api_key)?;
    let answer = crate::http::exchange(&target, &crate::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(AerieError::PolicyDenied(format!(
            "Tailscale refused the credential ({}): {}",
            answer.status,
            String::from_utf8_lossy(&answer.body).trim()
        )));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| AerieError::Storage(format!("the Tailscale answer: {e}")))?;
    Ok(machines_in(&parsed))
}

/// Builds the request that lists the tailnet's machines. Pure, so the shape is tested without a
/// network.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when an empty credential is given.
pub fn devices_request(api_key: &str) -> Result<(crate::http::Target, Vec<u8>)> {
    if api_key.trim().is_empty() {
        return Err(AerieError::Invalid(
            "listing the tailnet's machines needs a credential".to_owned(),
        ));
    }
    let target = api_target()?;
    // `-` is the credential's own tailnet, and `fields=all` is what makes `name` (the FQDN) present.
    let request = crate::http::get_request(
        &target,
        "/api/v2/tailnet/-/devices?fields=all",
        &[("authorization", authorization(api_key).as_str())],
    )?;
    Ok((target, request))
}

/// Reads the machine list out of an answer.
fn machines_in(parsed: &serde_json::Value) -> Vec<Machine> {
    let text =
        |value: &serde_json::Value, key: &str| value[key].as_str().unwrap_or_default().to_owned();
    parsed["devices"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| Machine {
                    id: text(row, "id"),
                    node_id: text(row, "nodeId"),
                    hostname: text(row, "hostname"),
                    fqdn: text(row, "name"),
                    os: text(row, "os"),
                })
                .filter(|machine| !machine.fqdn.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The tailnet's DNS suffix, read off a machine's fully-qualified name.
///
/// No endpoint returns the suffix on its own; every device's `name` ends with it.
#[must_use]
pub fn suffix_of(fqdn: &str) -> Option<&str> {
    let (_, suffix) = fqdn.split_once('.')?;
    if suffix.is_empty() {
        None
    } else {
        Some(suffix)
    }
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

/// The `Authorization` header Tailscale's API takes for this credential.
///
/// An **API key** (`tskey-api-…`) is `Basic`, with the key as the username and no password — that is
/// the form every request example in the API reference uses. Any other credential is an **OAuth
/// client token**, which the API takes as `Bearer`.
///
/// This was **hex-encoded** rather than base64-encoded before it was tried against a real tailnet,
/// which is why every mint and every share answered `401 API token invalid`: hex is not a `Basic`
/// credential and nothing local could tell the difference.
fn authorization(api_key: &str) -> String {
    let key = api_key.trim();
    if key.starts_with("tskey-api-") {
        let encoded = {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(format!("{key}:"))
        };
        format!("Basic {encoded}")
    } else {
        format!("Bearer {key}")
    }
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
    fn the_request_asks_for_one_preauthorised_device_and_no_tag() {
        let (_, request) = key_request(&credentials(), "lab.ts.net", 604_800).unwrap();
        let text = String::from_utf8(request).unwrap();
        assert!(
            text.starts_with("POST /api/v2/tailnet/lab.ts.net/keys HTTP/1.1"),
            "{text}"
        );
        assert!(text.contains("\"reusable\":false"), "{text}");
        assert!(text.contains("\"preauthorized\":true"), "{text}");
        assert!(text.contains("\"ephemeral\":false"), "{text}");
        assert!(
            !text.contains("tags"),
            "a tag has to be declared in tagOwners before Tailscale accepts it: {text}"
        );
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
    fn a_request_with_no_tailnet_asks_for_the_credentials_own() {
        // `-` is the API's name for "the tailnet this credential belongs to". A personal install has
        // exactly one network, and asking somebody to type its identifier was a field with no answer.
        let none = Credentials {
            api_key: "k".to_owned(),
            tailnet: String::new(),
        };
        let (_, request) = key_request(&none, "", 3600).unwrap();
        let text = String::from_utf8(request).unwrap();
        assert!(
            text.starts_with("POST /api/v2/tailnet/-/keys"),
            "the credential's own tailnet is the default: {text}"
        );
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
mod device_tests {
    use super::*;

    #[test]
    fn listing_the_machines_asks_the_credentials_own_tailnet() {
        // `-` is the credential's own tailnet, and `fields=all` is what makes each device's `name`
        // (its FQDN) present — the suffix is read off those names because no endpoint returns it.
        let (_, request) = devices_request("tskey-api-abc").unwrap();
        let text = String::from_utf8(request).unwrap();
        assert!(
            text.starts_with("GET /api/v2/tailnet/-/devices?fields=all HTTP/1.1"),
            "{text}"
        );
        assert!(
            devices_request("  ").is_err(),
            "an empty credential is not a credential"
        );
        let (head, _) = text.split_once("\r\n\r\n").unwrap();
        assert!(
            head.to_ascii_lowercase().contains("authorization:"),
            "{head}"
        );
        assert!(
            !head.contains("tskey-api-abc "),
            "the key is in the path: {head}"
        );
    }

    #[test]
    fn a_machine_list_is_read_and_the_suffix_comes_off_a_name() {
        let parsed = serde_json::json!({
            "devices": [
                {
                    "id": "2367636913895434",
                    "nodeId": "nRkNVooJVK11CNTRL",
                    "hostname": "BEAST",
                    "name": "beast.lab.ts.net",
                    "os": "windows"
                },
                { "id": "1", "hostname": "no-name" }
            ]
        });
        let machines = machines_in(&parsed);
        assert_eq!(machines.len(), 1, "a device with no name is not a machine");
        assert_eq!(machines[0].hostname, "BEAST");
        assert_eq!(machines[0].fqdn, "beast.lab.ts.net");
        assert_eq!(machines[0].node_id, "nRkNVooJVK11CNTRL");
        assert_eq!(suffix_of(&machines[0].fqdn), Some("lab.ts.net"));
        assert_eq!(suffix_of("beast"), None);
        assert_eq!(suffix_of("beast."), None);
    }
}

#[cfg(test)]
mod share_tests {
    use super::*;

    #[test]
    fn a_share_asks_for_one_person_and_no_exit_node() {
        // The request shape is the whole contract with Tailscale here: a list of one invite, an
        // address, not reusable, and not an exit node.
        let (_, request) = invite_request("tskey-api-abc", "node-1", "a@b.c").unwrap();
        let text = String::from_utf8(request).unwrap();
        assert!(
            text.starts_with("POST /api/v2/device/node-1/device-invites HTTP/1.1"),
            "{text}"
        );
        assert!(text.contains("\"multiUse\":false"), "{text}");
        assert!(text.contains("\"allowExitNode\":false"), "{text}");
        assert!(text.contains("\"email\":\"a@b.c\""), "{text}");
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
    fn a_share_with_no_address_asks_for_a_link_and_emails_nobody() {
        // Tailscale emails an invite that names an address and only *returns* one that does not. A
        // self-hosted install wants the second: the person sends the link themselves.
        let (_, request) = invite_request("tskey-api-abc", "node-1", "   ").unwrap();
        let text = String::from_utf8(request).unwrap();
        let (_, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(
            !body.contains("email"),
            "an empty address must be left out, not sent empty: {body}"
        );
        assert!(body.starts_with("[{"), "the endpoint takes a list: {body}");
    }

    #[test]
    fn the_header_is_base64_basic_for_an_api_key_and_bearer_for_a_client_token() {
        // Tailscale's examples use `curl -u "tskey-api-…:"`, which is Basic with a base64 body; an
        // OAuth client token is a bearer. A hex-encoded Basic header is not a credential at all, and
        // nothing local said so until it met the real API.
        assert_eq!(authorization("tskey-api-abc"), "Basic dHNrZXktYXBpLWFiYzo=");
        assert_eq!(
            authorization(" tskey-api-abc \n"),
            "Basic dHNrZXktYXBpLWFiYzo="
        );
        assert_eq!(authorization("tskey-client-abc"), "Bearer tskey-client-abc");
    }

    #[test]
    fn a_share_needs_a_node_and_a_sane_address() {
        // The validation happens before any call, so both refusals are reachable without a network.
        let refused = invite_request("k", "  ", "a@b.c").unwrap_err();
        assert!(
            refused.message().contains("identifier"),
            "{}",
            refused.message()
        );
        let refused = invite_request("k", "node-1", "not-an-address").unwrap_err();
        assert!(refused.message().contains("email"), "{}", refused.message());
    }
}
