//! The sending half of federation: one signed message to one paired peer.
//!
//! §7.49.145 left this open. The listener could read a signed message and nothing could
//! send one, so the bodies were reachable only by anything that could sign, which is a
//! description of a test and not of a product.
//!
//! # What the sender needs and what it must not need
//!
//! It needs the peer's endpoint and its own signing key. It must not need anything that
//! only the peer holds: the envelope names the sender by the fingerprint of the key that
//! signed it, so a peer can address an installation it has never heard from. That is why
//! [`aerie_store::federation::verify`] resolves a fingerprint and not a row identifier.
//!
//! # The endpoint is checked twice
//!
//! `pair` refuses an endpoint that is not `https` or loopback plaintext, and this module
//! refuses it again when it parses the endpoint into a [`Target`]. The second check is not
//! redundant: a row can be edited by something that is not this code, and the parse is
//! where a scheme actually becomes a connection.
//!
//! # A refusal is an answer
//!
//! A peer answers a delegation it will not accept with HTTP 200 and `refused` inside the
//! body, because the message was authentic and the answer is no. This module keeps that
//! shape: the refusal is a value, recorded as a row, and never an error. Only a transport
//! failure, a malformed answer, or a peer that cannot be reached is an error.

use aerie_core::{AerieError, Result};
use aerie_store::secret_store::MasterKey;
use sqlx::AnyPool;

use crate::api::FEDERATION_PATH;
use crate::http::{self, Limits, Target};

/// The endpoint as a target, and the path the message goes to.
///
/// A hub that sits behind a reverse proxy at a subpath keeps working, because the path in
/// the endpoint is kept and the message path is appended to it. The scheme decides TLS and
/// is not inferred from the host: `http` to anything but loopback is refused here as it is
/// at pairing.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the endpoint is not a URL this installation may
/// send to.
fn split_endpoint(endpoint: &str) -> Result<(Target, String)> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    let (scheme, rest) = endpoint.split_once("://").ok_or_else(|| {
        AerieError::Config(format!("the peer endpoint {endpoint:?} names no scheme"))
    })?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, String::new()),
    };
    if authority.is_empty() {
        return Err(AerieError::Config(format!(
            "the peer endpoint {endpoint:?} names no host"
        )));
    }
    let default_port = match scheme {
        "https" => 443,
        "http" => 80,
        other => {
            return Err(AerieError::Config(format!(
                "the peer endpoint {endpoint:?} uses {other}, and a peer is reached over \
                 https or over http to a loopback address"
            )));
        }
    };
    // An IPv6 literal is bracketed, so a colon inside the brackets is part of the host
    // and not a port separator.
    let (host, port) = match authority.strip_prefix('[') {
        Some(rest) => {
            let (inside, after) = rest.split_once(']').ok_or_else(|| {
                AerieError::Config(format!("the peer endpoint {endpoint:?} has an unclosed ["))
            })?;
            (
                inside.to_owned(),
                after.strip_prefix(':').map(str::to_owned),
            )
        }
        None => match authority.rsplit_once(':') {
            Some((host, port)) => (host.to_owned(), Some(port.to_owned())),
            None => (authority.to_owned(), None),
        },
    };
    let port: u16 = match port {
        Some(port) => port.parse().map_err(|_| {
            AerieError::Config(format!(
                "the peer endpoint {endpoint:?} has a port that is not a number"
            ))
        })?,
        None => default_port,
    };
    if port == 0 {
        return Err(AerieError::Config(format!(
            "the peer endpoint {endpoint:?} has port zero"
        )));
    }
    let tls = scheme == "https";
    if !tls && !http::is_loopback_host(&host) {
        return Err(AerieError::Config(format!(
            "the peer endpoint {endpoint:?} is plaintext and not loopback, so a message \
             would travel in the clear"
        )));
    }
    Ok((
        Target { host, port, tls },
        format!("{path}{FEDERATION_PATH}"),
    ))
}

/// The body of a message that asks a peer whether it is there.
#[must_use]
pub fn ping_body() -> String {
    r#"{"kind":"ping"}"#.to_owned()
}

/// The body of a message that asks a peer for its counts.
#[must_use]
pub fn status_body() -> String {
    r#"{"kind":"status"}"#.to_owned()
}

/// The body of a message that asks a peer to run one command.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the argv is empty or the cwd is blank, so a
/// message that cannot be acted on is refused here rather than at the peer.
pub fn run_body(machine: &str, cwd: &str, argv: &[String], origin_job: &str) -> Result<String> {
    if argv.is_empty() {
        return Err(AerieError::Invalid(
            "a delegated job names an argument vector".to_owned(),
        ));
    }
    if cwd.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a delegated job names a working directory".to_owned(),
        ));
    }
    serde_json::to_string(&serde_json::json!({
        "kind": "job.run",
        "machine": machine,
        "cwd": cwd,
        "argv": argv,
        "origin_job": origin_job,
    }))
    .map_err(|e| AerieError::Internal(format!("the job.run body cannot be serialised: {e}")))
}

/// The answer to one message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answer {
    /// The body the peer sent back, as JSON.
    pub body: serde_json::Value,
}

/// Signs one body and sends it to one paired peer.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no peer has that identifier,
/// [`AerieError::PolicyDenied`] for a revoked peer, [`AerieError::Config`] for an endpoint
/// that is not safe, and [`AerieError::Protocol`] for a transport failure or an answer
/// that is not JSON.
pub async fn send(pool: &AnyPool, master: &MasterKey, peer_id: &str, body: &str) -> Result<Answer> {
    let peer = aerie_store::federation::peer(pool, peer_id).await?;
    if peer.revoked {
        return Err(AerieError::PolicyDenied(format!(
            "the peer {peer_id} is revoked, so nothing may be sent to it"
        )));
    }
    let (target, path) = split_endpoint(&peer.endpoint)?;
    let nonce = uuid::Uuid::new_v4().to_string();
    let issued_at = aerie_core::now_unix();
    let signed = aerie_store::federation::signed_bytes(&nonce, issued_at, body);
    let (key, signature) = aerie_store::hub_keys::sign_bytes_for(
        pool,
        master,
        aerie_store::hub_keys::FEDERATION_ROLE,
        &signed,
    )
    .await?;
    let envelope = serde_json::to_vec(&serde_json::json!({
        "fingerprint": key_fingerprint(&key)?,
        "nonce": nonce,
        "issued_at": issued_at,
        "body": body,
        "signature": signature,
    }))
    .map_err(|e| AerieError::Internal(format!("the envelope cannot be serialised: {e}")))?;
    let request = http::post_request(
        &target,
        &path,
        &[("X-Aerie-Peer", &peer.fingerprint)],
        "application/json",
        &envelope,
    )?;
    let response = http::exchange(&target, &Limits::default(), &request).await?;
    if response.status != 200 {
        let text = String::from_utf8_lossy(&response.body);
        return Err(AerieError::Protocol(format!(
            "the peer answered {}: {}",
            response.status,
            text.chars().take(512).collect::<String>()
        )));
    }
    let body = serde_json::from_slice(&response.body)
        .map_err(|e| AerieError::Protocol(format!("the peer's answer is not JSON: {e}")))?;
    Ok(Answer { body })
}

/// The fingerprint of one signing key, computed where pairing computes it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the stored key is not hex, which is a row no
/// signature could have been made with either.
fn key_fingerprint(key: &aerie_store::hub_keys::HubKey) -> Result<String> {
    aerie_store::hub_keys::fingerprint(&key.public_key)
        .map_err(|e| AerieError::Storage(format!("the signing key is unusable: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_peer_is_reached_over_tls_on_the_default_port() {
        let (target, path) = split_endpoint("https://peer.example").unwrap();
        assert_eq!(target.host, "peer.example");
        assert_eq!(target.port, 443);
        assert!(target.tls);
        assert_eq!(path, FEDERATION_PATH);
    }

    #[test]
    fn a_loopback_peer_is_reached_in_plaintext_and_an_ipv6_literal_keeps_its_colons() {
        let (target, _path) = split_endpoint("http://127.0.0.1:9000").unwrap();
        assert!(!target.tls);
        assert_eq!(target.port, 9000);
        let (v6, _path) = split_endpoint("http://[::1]:9001").unwrap();
        assert_eq!(v6.host, "::1");
        assert_eq!(v6.port, 9001);
    }

    #[test]
    fn a_subpath_is_kept_because_a_hub_can_sit_behind_a_proxy() {
        let (_target, path) = split_endpoint("https://peer.example/aerie").unwrap();
        assert_eq!(path, format!("/aerie{FEDERATION_PATH}"));
    }

    #[test]
    fn a_plaintext_remote_endpoint_and_a_scheme_that_is_not_http_are_both_refused() {
        let plaintext = split_endpoint("http://peer.example");
        let error = plaintext.expect_err("a plaintext remote peer was accepted");
        assert!(
            error.message().contains("travel in the clear"),
            "the refusal says something else: {}",
            error.message()
        );
        assert!(split_endpoint("ftp://peer.example").is_err());
        assert!(split_endpoint("peer.example").is_err());
        assert!(split_endpoint("https://peer.example:0").is_err());
        assert!(split_endpoint("https://peer.example:port").is_err());
        assert!(split_endpoint("https://").is_err());
    }

    #[test]
    fn a_body_that_cannot_be_acted_on_is_refused_here_and_not_at_the_peer() {
        let argv = vec!["uname".to_owned()];
        assert!(run_body("machine-1", " ", &argv, "origin").is_err());
        assert!(run_body("machine-1", "/tmp", &[], "origin").is_err());
        let body = run_body("machine-1", "/tmp", &argv, "origin").unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["kind"], "job.run");
        assert_eq!(parsed["origin_job"], "origin");
    }
}
