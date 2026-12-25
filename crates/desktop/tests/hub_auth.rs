//! The desktop window's per-launch secret, end to end against its embedded hub.
//!
//! The window proves it started the hub with `x-aerie-owner-secret`; a loopback request without
//! that secret gets no owner authority (ADR 0069).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use aerie_desktop::hub::{self, HubClient, SetupForm};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("aerie-hub-auth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Starts the embedded hub and completes the first run.
async fn started(scratch: &Scratch) -> hub::Running {
    let running = hub::start(&scratch.0).expect("the embedded hub starts");
    let token = hub::first_run_token(&scratch.0, "the test")
        .await
        .expect("a first-run token");
    hub::complete_setup(
        &running.address,
        &token,
        &SetupForm {
            name: "Sentinel".to_owned(),
            owner: "owner".to_owned(),
            password: String::new(),
            base_url: String::new(),
            api_key: String::new(),
            models: String::new(),
            reasoning: "openai".to_owned(),
            profile: "solo".to_owned(),
            pack: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");
    running
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_secret_is_required_for_owner_routes() {
    let scratch = Scratch::new("owner");
    let running = started(&scratch).await;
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
    let answer = client.exchange(&request).await.expect("the hub answers");
    assert_eq!(
        answer.status,
        200,
        "{}",
        String::from_utf8_lossy(&answer.body)
    );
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
    let answer = client.exchange(&request).await.expect("the hub answers");
    assert_eq!(
        answer.status,
        200,
        "{}",
        String::from_utf8_lossy(&answer.body)
    );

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
    let answer = aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request)
        .await
        .expect("the hub answers");
    assert_eq!(
        answer.status,
        403,
        "{}",
        String::from_utf8_lossy(&answer.body)
    );

    // The secret alone is not enough: a state-changing request also needs its Origin.
    let request = aerie_hub::http::post_request(
        &target,
        aerie_hub::provider_config::PATH,
        &[(aerie_hub::api::OWNER_SECRET_HEADER, &running.owner_secret)],
        "application/json",
        &body,
    )
    .expect("a request");
    let answer = aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request)
        .await
        .expect("the hub answers");
    assert_eq!(answer.status, 403);
}

#[test]
fn the_orbit_child_gets_the_window_secret_in_its_environment_not_argv() {
    let scratch = Scratch::new("orbit");
    let running = hub::start(&scratch.0).expect("the embedded hub starts");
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
