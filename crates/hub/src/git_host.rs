//! Reads the expected bundle hash from a commit status on the Git host.
//!
//! The v1 evidence path takes the expected hash from a flag (§7.49.192), so the hash comes from
//! whoever ran the command. That is safe against a bot and weak against the owner's own mistake: a
//! hash pasted from the wrong commit verifies the artefact against itself.
//!
//! This module reads the hash from where the build put it. It reuses [`crate::http`] rather than
//! opening a second egress path, and it reuses the transport's rule that a remote host must be TLS
//! — a source cannot ask for a plaintext connection by naming one.
//!
//! A status body is `{"statuses":[{"context":…,"state":…,"description":…}]}`. The hash is the
//! description of the latest status whose context matches, and it must be a bundle hash: sixty-four
//! lowercase hex characters, because anything else is a human-readable word.

use aerie_core::{AerieError, Result};

/// The GitHub API name, which is the default a source usually names.
pub const GITHUB_HOST: &str = "api.github.com";

/// The number of characters in a bundle hash.
const HASH_CHARS: usize = 64;

/// Returns the path of the combined status of one commit.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a component holds a character that would move the request
/// elsewhere. The store validates these on the way in, and this is the second check, because a row
/// can be edited by hand.
pub fn status_path(owner: &str, repo: &str, commit: &str) -> Result<String> {
    let ok = |value: &str| {
        !value.is_empty()
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    if !ok(owner) || !ok(repo) || !ok(commit) {
        return Err(AerieError::Invalid(
            "the owner, repository, and commit must each be one path component".to_owned(),
        ));
    }
    Ok(format!("/repos/{owner}/{repo}/commits/{commit}/status"))
}

/// Returns the sentence that refuses a status whose hash is not the artefact's.
///
/// The two hashes are named, because the operator's next question is which of them is right and the
/// answer is decided by comparing them, not by reading "mismatch".
#[must_use]
pub fn disagreement(source: &str, status_hash: &str, bundle_hash: &str) -> String {
    format!(
        "the commit status {source} names bundle hash {status_hash} and this artefact hashes to \
         {bundle_hash}: it is not the bundle for this commit"
    )
}

/// Reads the bundle hash from one commit's status, over the transport that already exists.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the sealed token cannot be opened,
/// [`AerieError::Invalid`] when the host answers something other than `200`, and whatever
/// [`hash_from_status`] returns for a status that is not usable.
pub async fn expected_hash(
    secrets: &aerie_store::SecretStore,
    source: &aerie_store::commit_status::Source,
    commit: &str,
) -> Result<String> {
    let token = secrets.open(&source.sealed)?;
    let target = crate::http::Target::parse(&source.host)?;
    let path = status_path(&source.owner, &source.repo, commit)?;
    let authorization = format!("Bearer {}", token.expose());
    let request = crate::http::get_request(
        &target,
        &path,
        &[
            ("Authorization", authorization.as_str()),
            ("Accept", "application/vnd.github+json"),
            ("User-Agent", "aerie-hub"),
        ],
    )?;
    let answer = crate::http::exchange(&target, &crate::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(AerieError::Invalid(format!(
            "{} answered {} for the commit status of {commit}",
            source.host, answer.status
        )));
    }
    hash_from_status(&String::from_utf8_lossy(&answer.body), &source.context)
}

/// Returns true when a value is a bundle hash: sixty-four lowercase hex characters.
#[must_use]
pub fn is_hash(value: &str) -> bool {
    value.len() == HASH_CHARS
        && value
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_uppercase())
}

/// Reads the bundle hash out of one commit-status body.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not JSON, when no status carries the context,
/// when the status that does is not `success`, and when its description is not a bundle hash. Each
/// sentence names what the caller has to fix.
pub fn hash_from_status(body: &str, context: &str) -> Result<String> {
    let parsed: serde_json::Value = serde_json::from_str(body).map_err(|_| {
        AerieError::Invalid("the commit status body is not JSON; check the host name".to_owned())
    })?;
    let statuses = parsed
        .get("statuses")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            AerieError::Invalid(
                "the answer holds no `statuses` array; this is not a commit status".to_owned(),
            )
        })?;
    let mut seen: Vec<String> = Vec::new();
    for status in statuses {
        let name = status
            .get("context")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if name != context {
            if !name.is_empty() {
                seen.push(name.to_owned());
            }
            continue;
        }
        let state = status
            .get("state")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if state != "success" {
            return Err(AerieError::Invalid(format!(
                "the commit status {context} is {state} and not success, so there is no hash to \
                 verify against"
            )));
        }
        let description = status
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim();
        if !is_hash(description) {
            return Err(AerieError::Invalid(format!(
                "the commit status {context} describes the build as `{description}`, which is not a \
                 bundle hash"
            )));
        }
        return Ok(description.to_owned());
    }
    if seen.is_empty() {
        return Err(AerieError::Invalid(format!(
            "no commit status carries the context {context}, and this commit has no statuses"
        )));
    }
    Err(AerieError::Invalid(format!(
        "no commit status carries the context {context}; this commit has {}",
        seen.join(", ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_is_one_commit_and_a_refusal_is_not_a_detour() {
        assert_eq!(
            status_path(
                "Ordinatude-Labs",
                "aerie",
                "0123456789abcdef0123456789abcdef01234567"
            )
            .unwrap(),
            "/repos/Ordinatude-Labs/aerie/commits/0123456789abcdef0123456789abcdef01234567/status"
        );
        assert!(status_path("owner", "../repo", "abc").is_err());
        assert!(status_path("owner", "repo", "abc/../../x").is_err());
    }

    #[test]
    fn the_hash_is_the_description_of_the_status_that_matches() {
        let body = r#"{"statuses":[
            {"context":"ci/test","state":"success","description":"all green"},
            {"context":"aerie/bundle","state":"success","description":"66e27b0d0c3f1e0a9e4b27a9b5b1f0e2b6f7f6a0e6b8a5d4c3b2a19081726354"}
        ]}"#;
        assert_eq!(
            hash_from_status(body, "aerie/bundle").unwrap(),
            "66e27b0d0c3f1e0a9e4b27a9b5b1f0e2b6f7f6a0e6b8a5d4c3b2a19081726354"
        );
    }

    #[test]
    fn a_status_that_is_not_success_has_no_hash_and_says_which_it_is() {
        let body = r#"{"statuses":[
            {"context":"aerie/bundle","state":"failure","description":"the bundle is not hashable"}
        ]}"#;
        let refused = hash_from_status(body, "aerie/bundle").unwrap_err();
        assert!(refused.to_string().contains("is failure"), "{refused}");
    }

    #[test]
    fn a_description_that_is_not_a_hash_is_refused_with_the_words_it_carries() {
        let body = r#"{"statuses":[
            {"context":"aerie/bundle","state":"success","description":"see the build log"}
        ]}"#;
        let refused = hash_from_status(body, "aerie/bundle").unwrap_err();
        assert!(
            refused.to_string().contains("see the build log"),
            "{refused}"
        );
    }

    #[test]
    fn a_missing_context_names_the_contexts_that_are_there() {
        let body = r#"{"statuses":[{"context":"ci/test","state":"success","description":"a"}]}"#;
        let refused = hash_from_status(body, "aerie/bundle").unwrap_err();
        assert!(refused.to_string().contains("ci/test"), "{refused}");
        let empty = hash_from_status(r#"{"statuses":[]}"#, "aerie/bundle").unwrap_err();
        assert!(empty.to_string().contains("no statuses"), "{empty}");
        let not_a_status = hash_from_status(r#"{"hello":"world"}"#, "aerie/bundle").unwrap_err();
        assert!(
            not_a_status.to_string().contains("statuses"),
            "{not_a_status}"
        );
    }

    #[tokio::test]
    async fn the_token_is_sent_and_the_hash_comes_back() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        // A loopback listener is the only plaintext target the transport allows, which is why this
        // test is a real request and not a mock: the header, the path, and the framing are the
        // parts that go wrong.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut seen = vec![0u8; 4096];
            let read = socket.read(&mut seen).await.unwrap();
            let request = String::from_utf8_lossy(&seen[..read]).to_string();
            let body = r#"{"statuses":[{"context":"aerie/bundle","state":"success","description":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}"#;
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(answer.as_bytes()).await.unwrap();
            request
        });
        let secrets =
            aerie_store::SecretStore::new(&aerie_store::MasterKey::from_bytes([7u8; 32])).unwrap();
        let source = aerie_store::commit_status::Source {
            id: "s-1".to_owned(),
            name: "ci".to_owned(),
            host: address.to_string(),
            owner: "Ordinatude-Labs".to_owned(),
            repo: "aerie".to_owned(),
            context: "aerie/bundle".to_owned(),
            sealed: secrets.seal("a-token").unwrap(),
            created_by: None,
            created_at: 0,
        };
        let hash = expected_hash(
            &secrets,
            &source,
            "0123456789abcdef0123456789abcdef01234567",
        )
        .await
        .unwrap();
        assert_eq!(hash, "a".repeat(64));
        let request = server.await.unwrap();
        assert!(
            request.contains("Authorization: Bearer a-token"),
            "the token was not sent: {request}"
        );
        assert!(
            request.contains(
                "/repos/Ordinatude-Labs/aerie/commits/0123456789abcdef0123456789abcdef01234567/status"
            ),
            "the path is not the commit status: {request}"
        );
    }

    #[tokio::test]
    async fn a_sealed_token_that_does_not_open_is_refused() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let secrets =
            aerie_store::SecretStore::new(&aerie_store::MasterKey::from_bytes([7u8; 32])).unwrap();
        let source = aerie_store::commit_status::Source {
            id: "s-1".to_owned(),
            name: "ci".to_owned(),
            host: address.to_string(),
            owner: "o".to_owned(),
            repo: "r".to_owned(),
            context: "aerie/bundle".to_owned(),
            sealed: "v1:not-a-sealed-value".to_owned(),
            created_by: None,
            created_at: 0,
        };
        // No request is made for a token that will not open, so the listener never accepts.
        assert!(
            expected_hash(&secrets, &source, "abc").await.is_err(),
            "a sealed value that does not open must not be sent anywhere"
        );
    }

    #[test]
    fn a_disagreement_names_both_hashes() {
        let sentence = disagreement("ci", "aaa", "bbb");
        assert!(sentence.contains("aaa"), "{sentence}");
        assert!(sentence.contains("bbb"), "{sentence}");
        assert!(sentence.contains("ci"), "{sentence}");
    }

    #[test]
    fn a_hash_is_sixty_four_lowercase_hex_characters() {
        assert!(is_hash(&"a".repeat(64)));
        assert!(!is_hash(&"A".repeat(64)));
        assert!(!is_hash(&"a".repeat(63)));
        assert!(!is_hash(""));
    }
}
