//! The desktop window's per-launch secret, end to end against its embedded hub.
//!
//! The window proves it started the hub with `x-aerie-owner-secret`; a loopback request without
//! that secret gets no owner authority (ADR 0069).

use std::ffi::OsStr;
use std::path::Path;

use aerie_desktop::hub::{self, HubClient};

/// Sends one request built by the window client and returns its status, naming the body on refusal.
async fn status_of(client: &HubClient, request: Vec<u8>) -> (u16, Vec<u8>) {
    let answer = client.exchange(&request).await.expect("the hub answers");
    (answer.status, answer.body)
}

/// Sends one request without the window client and returns its status and response body.
async fn raw_status(target: &aerie_hub::http::Target, request: Vec<u8>) -> (u16, Vec<u8>) {
    let answer = aerie_hub::http::exchange(target, &aerie_hub::http::Limits::default(), &request)
        .await
        .expect("the hub answers");
    (answer.status, answer.body)
}

/// Starts the embedded hub in a fresh temporary directory.
fn start_hub() -> (tempfile::TempDir, hub::Running) {
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let running = hub::start(scratch.path()).expect("the embedded hub starts");
    (scratch, running)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_secret_is_required_for_owner_routes() {
    let (_scratch, running) = start_hub();
    assert!(!running.owner_secret.is_empty());
    assert!(
        !format!("{running:?}").contains(&running.owner_secret),
        "the secret must be redacted from Debug"
    );
    let client =
        HubClient::new(&running.address, &running.owner_secret).expect("the window client");
    assert!(
        !format!("{client:?}").contains(&running.owner_secret),
        "the client must redact the secret from Debug"
    );

    // The window client carries Host, Origin and the secret, so the provider read and write work.
    let request = client
        .get_request(aerie_hub::provider_config::PATH, &[])
        .expect("a request");
    let (status, body) = status_of(&client, request).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));

    let body = serde_json::to_vec(&serde_json::json!({
        "name": "local",
        "base_url": "http://127.0.0.1:11434/v1",
        "models": ["model-a"],
    }))
    .expect("a provider body");
    let request = client
        .post_request(
            aerie_hub::provider_config::PATH,
            &[],
            "application/json",
            &body,
        )
        .expect("a request");
    let (status, response) = status_of(&client, request).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&response));

    // A loopback request with no secret is refused, even from this machine.
    let target = aerie_hub::http::Target::parse(&running.address).expect("the hub address");
    let request = aerie_hub::http::post_request(
        &target,
        aerie_hub::provider_config::PATH,
        &[],
        "application/json",
        &body,
    )
    .expect("a request");
    let (status, _) = raw_status(&target, request).await;
    assert_eq!(status, 403);

    // The secret alone is not enough: a state-changing request also needs its Origin.
    let request = aerie_hub::http::post_request(
        &target,
        aerie_hub::provider_config::PATH,
        &[(aerie_hub::api::OWNER_SECRET_HEADER, &running.owner_secret)],
        "application/json",
        &body,
    )
    .expect("a request");
    let (status, _) = raw_status(&target, request).await;
    assert_eq!(status, 403);
}

#[test]
fn the_orbit_child_gets_the_window_secret_in_its_environment_not_argv() {
    let (_scratch, running) = start_hub();
    let expected_hub = format!("http://{}", running.address);
    let command =
        hub::orbit_command(Path::new("aerie-orbit"), &running.address).expect("the orbit command");
    let args: Vec<&OsStr> = command.get_args().collect();
    assert_eq!(args, vec![OsStr::new("--hub"), OsStr::new(&expected_hub)]);
    assert!(
        args.iter()
            .all(|arg| !arg.to_string_lossy().contains(&running.owner_secret)),
        "the secret must never be on the command line"
    );
    assert!(
        command
            .get_envs()
            .any(|(name, value)| name == "AERIE_OWNER_SECRET"
                && value == Some(OsStr::new(&running.owner_secret))),
        "the secret must travel in AERIE_OWNER_SECRET"
    );
}
