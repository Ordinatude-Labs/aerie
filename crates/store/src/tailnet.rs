//! The network a team, or a person, is reachable on.
//!
//! Tailscale answered the question "how do two machines that have never met reach each other" with a
//! private network per *tailnet*, and this module records which tailnet belongs to which thing:
//!
//! - **one per team**, because a team is the unit of shared work and a network that mixed two teams
//!   would let one team's machines reach the other's;
//! - **one per person**, so somebody's own laptop and workstation are reachable to each other and to
//!   nobody else.
//!
//! The record is a name and a suffix, not a network: joining is `tailscale up` on the machine, and
//! this hub's part is to know which network a team is on and to hand a new member a key for it
//! ([`crate::tailnet::mint`] is the hub's, and it never stores the key).
//!
//! **An endpoint is a name.** A tailnet address changes under a machine and a MagicDNS name does
//! not, so [`require_magic_dns`] is the one validation a peer passes: `https`, a hostname, no
//! address literal. A peer paired by address is a peer that stops working after a re-image.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// Whose network it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    /// A team's members and their installations.
    Team,
    /// One person's own devices.
    User,
}

impl Scope {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Team => "team",
            Self::User => "user",
        }
    }

    /// Reads one, or `None`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "team" => Some(Self::Team),
            "user" => Some(Self::User),
            _ => None,
        }
    }

    /// Both scopes, for a refusal that names them.
    #[must_use]
    pub fn names() -> &'static str {
        "team, user"
    }
}

/// The OAuth client that may act on the organisation's tailnet.
///
/// The secret never leaves the store through this struct: [`credential`] returns the sealed value and
/// the one caller that mints a key opens it with the master key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Credential {
    /// The client identifier, which is safe to show.
    pub client_id: String,
    /// The tailnet it acts on.
    pub tailnet: String,
    /// The MagicDNS suffix.
    pub dns_name: String,
}

/// The label this machine was given on the network.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Device {
    /// The label, which is ours to choose.
    pub label: String,
    /// Tailscale's identifier once it has joined, or empty.
    pub device_id: String,
}

/// One tailnet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tailnet {
    /// The identifier.
    pub id: String,
    /// Whose it is.
    pub scope: Scope,
    /// The team or user it belongs to.
    pub scope_id: String,
    /// The MagicDNS suffix, such as `example.ts.net`.
    pub dns_name: String,
    /// The identifier the Tailscale API names, when it differs from the DNS name.
    pub tailnet: String,
}

/// Checks a DNS name and returns it trimmed.
///
/// A suffix is `something.ts.net` for a managed tailnet, and Tailscale also serves names without a
/// dot inside a network (`host`). The suffix recorded here is the part that a peer's name must end
/// in, so it is at least one label and holds no scheme, port, or path.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty name, a name holding a scheme or a slash, and a name
/// that looks like an address.
pub fn validate_dns_name(text: &str) -> Result<String> {
    let name = text.trim().trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() {
        return Err(AerieError::Invalid(
            "a tailnet needs its MagicDNS name, such as example.ts.net".to_owned(),
        ));
    }
    if name.contains("://") || name.contains('/') {
        return Err(AerieError::Invalid(format!(
            "{name:?} is an address with a scheme or a path; give the DNS name alone"
        )));
    }
    if name.parse::<std::net::IpAddr>().is_ok() || name.starts_with('[') {
        return Err(AerieError::Invalid(format!(
            "{name:?} is an address; a tailnet is named by its MagicDNS suffix"
        )));
    }
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '.')
    {
        return Err(AerieError::Invalid(format!(
            "{name:?} holds a character a DNS name cannot carry"
        )));
    }
    Ok(name)
}

/// Checks that a peer's endpoint is a MagicDNS name and not an address, and returns it normalised.
///
/// The rule is the decision (ADR 0039): a tailnet address belongs to a machine that may be replaced,
/// and a MagicDNS name belongs to the machine's identity in the network. A peer paired by address is
/// a peer that silently stops answering; a peer paired by name is one Tailscale keeps pointing at the
/// right machine.
///
/// `https` is required and a port is allowed, because a hub published with `tailscale serve` is https
/// on 443 and one bound directly may be on another port.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a plaintext scheme, an address literal, a missing host, and a
/// host with a character a name cannot carry.
pub fn require_magic_dns(endpoint: &str) -> Result<String> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    // One exception, and it is the same one every transport rule in this program makes: a **loopback**
    // peer is this machine, so a name has nothing to keep pointing at and plaintext reaches nobody
    // else. The smoke test pairs a hub with its own listener this way.
    if let Some(rest) = endpoint.strip_prefix("http://") {
        let host = rest.split(':').next().unwrap_or_default();
        let loopback = host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback());
        if !loopback {
            return Err(AerieError::Invalid(format!(
                "{endpoint:?} is not https; a peer is reached over TLS on the tailnet, and plaintext \
                 is allowed only to a loopback address"
            )));
        }
        return Ok(endpoint.to_owned());
    }
    let Some(rest) = endpoint.strip_prefix("https://") else {
        return Err(AerieError::Invalid(format!(
            "{endpoint:?} is not https; a peer is reached over TLS on the tailnet"
        )));
    };
    if rest.is_empty() {
        return Err(AerieError::Invalid("the endpoint names no host".to_owned()));
    }
    // A host, and optionally a port. A path is not part of a peer's endpoint.
    if rest.contains('/') {
        return Err(AerieError::Invalid(format!(
            "{endpoint:?} has a path; a peer's endpoint is its host and port"
        )));
    }
    let host = if rest.starts_with('[') {
        // `[::1]:8443` is an address in brackets, which is exactly what this refuses.
        return Err(AerieError::Invalid(format!(
            "{endpoint:?} is an address literal; use the machine's MagicDNS name"
        )));
    } else if let Some((host, port)) = rest.rsplit_once(':') {
        if port.is_empty() || !port.chars().all(|character| character.is_ascii_digit()) {
            return Err(AerieError::Invalid(format!("{port:?} is not a port")));
        }
        host
    } else {
        rest
    };
    if host.is_empty() {
        return Err(AerieError::Invalid("the endpoint names no host".to_owned()));
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Err(AerieError::Invalid(format!(
            "{host:?} is an address literal; use the machine's MagicDNS name, such as \
hub.tailnet-name.ts.net"
        )));
    }
    if !host
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '.')
    {
        return Err(AerieError::Invalid(format!("{host:?} is not a hostname")));
    }
    Ok(endpoint.to_owned())
}

/// True when `host` is inside the tailnet named by `dns_name`.
///
/// A MagicDNS name is either the suffix itself or a label in front of it, so `hub.example.ts.net`
/// is inside `example.ts.net` and `hub.example.ts.net.evil` is not.
#[must_use]
pub fn within(host: &str, dns_name: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let dns = dns_name.trim_end_matches('.').to_ascii_lowercase();
    host == dns || host.ends_with(&format!(".{dns}"))
}

/// Records the tailnet one team or person is on, replacing a record that exists.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty owner or a name that is not a DNS name, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn set(
    pool: &AnyPool,
    scope: Scope,
    scope_id: &str,
    dns_name: &str,
    tailnet: &str,
) -> Result<String> {
    let owner = scope_id.trim();
    if owner.is_empty() {
        return Err(AerieError::Invalid(format!(
            "a {} tailnet belongs to a {}",
            scope.as_str(),
            scope.as_str()
        )));
    }
    let dns_name = validate_dns_name(dns_name)?;
    let now = now_unix();
    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM tailnets WHERE scope = $1 AND scope_id = $2")
            .bind(scope.as_str())
            .bind(owner)
            .fetch_optional(pool)
            .await?;
    if let Some(id) = existing {
        sqlx::query(
            "UPDATE tailnets SET dns_name = $2, tailnet = $3, updated_at = $4 WHERE id = $1",
        )
        .bind(&id)
        .bind(&dns_name)
        .bind(tailnet.trim())
        .bind(now)
        .execute(pool)
        .await?;
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO tailnets (id, scope, scope_id, dns_name, tailnet, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $6)",
    )
    .bind(&id)
    .bind(scope.as_str())
    .bind(owner)
    .bind(&dns_name)
    .bind(tailnet.trim())
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns the tailnet one team or person is on, if any.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn get(pool: &AnyPool, scope: Scope, scope_id: &str) -> Result<Option<Tailnet>> {
    let row = sqlx::query(
        "SELECT id, scope, scope_id, dns_name, tailnet FROM tailnets \
         WHERE scope = $1 AND scope_id = $2",
    )
    .bind(scope.as_str())
    .bind(scope_id.trim())
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(tailnet_of))
}

/// Returns every tailnet, teams first, in name order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<Tailnet>> {
    let rows = sqlx::query(
        "SELECT id, scope, scope_id, dns_name, tailnet FROM tailnets ORDER BY scope, dns_name",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(tailnet_of).collect())
}

/// Removes a record. The network itself is Tailscale's and is untouched.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no record.
pub async fn remove(pool: &AnyPool, scope: Scope, scope_id: &str) -> Result<()> {
    let affected = sqlx::query("DELETE FROM tailnets WHERE scope = $1 AND scope_id = $2")
        .bind(scope.as_str())
        .bind(scope_id.trim())
        .execute(pool)
        .await?
        .rows_affected();
    if affected == 0 {
        return Err(AerieError::NotFound(format!(
            "no {} tailnet recorded",
            scope.as_str()
        )));
    }
    Ok(())
}

/// Records that a key was minted, without the key.
///
/// Tailscale holds the authority to revoke a key, and the row exists so the hub can say which
/// invitations have a key outstanding and when it stops working. A row of a key the hub cannot
/// revoke is still worth having: it is the difference between "we made three keys" and a guess.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn record_key(
    pool: &AnyPool,
    tailnet_id: &str,
    invitation_id: &str,
    key_id: &str,
    tag: &str,
    expires_at: i64,
) -> Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO tailnet_keys \
         (id, tailnet_id, invitation_id, key_id, tag, expires_at, minted_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&id)
    .bind(tailnet_id)
    .bind(invitation_id)
    .bind(key_id)
    .bind(tag)
    .bind(expires_at)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Reads the configured credential, or `None` when the window has not been given one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn credential(pool: &AnyPool) -> Result<Option<Credential>> {
    let row = sqlx::query(
        "SELECT client_id, tailnet, dns_name FROM tailnet_credentials \
         ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(|row| Credential {
        client_id: row.get::<String, _>("client_id"),
        tailnet: row.get::<String, _>("tailnet"),
        dns_name: row.get::<String, _>("dns_name"),
    }))
}

/// Reads the sealed secret of the configured credential, or `None`.
///
/// The caller opens it; nothing here does, which is the same rule a provider's credential follows.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn sealed_secret(pool: &AnyPool) -> Result<Option<String>> {
    let row: Option<String> = sqlx::query_scalar(
        "SELECT client_secret FROM tailnet_credentials ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.filter(|secret| !secret.trim().is_empty()))
}

/// Records the credential the window was given, replacing any earlier one.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty secret or a name that is not a DNS name, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn set_credential(
    pool: &AnyPool,
    client_id: &str,
    sealed_secret: &str,
    tailnet: &str,
    dns_name: &str,
) -> Result<()> {
    if sealed_secret.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a Tailscale credential needs its secret".to_owned(),
        ));
    }
    let dns_name = validate_dns_name(dns_name)?;
    let now = now_unix();
    // One row: the installation acts as one client, and a second would be a secret nobody rotates.
    sqlx::query("DELETE FROM tailnet_credentials")
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO tailnet_credentials \
         (id, client_id, client_secret, tailnet, dns_name, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $6)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(client_id.trim())
    .bind(sealed_secret.trim())
    .bind(tailnet.trim())
    .bind(&dns_name)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// The label a machine is given on the network, or `None` before setup has made one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn device(pool: &AnyPool) -> Result<Option<Device>> {
    let row =
        sqlx::query("SELECT label, device_id FROM tailnet_devices ORDER BY created_at LIMIT 1")
            .fetch_optional(pool)
            .await?;
    Ok(row.as_ref().map(|row| Device {
        label: row.get::<String, _>("label"),
        device_id: row.get::<String, _>("device_id"),
    }))
}

/// Records this machine's label, or returns the one it already has.
///
/// A label is generated once and never regenerated: it is the machine's name on the network, and a
/// name that changed on every start would be a name no peer could remember.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read or written.
pub async fn ensure_device(pool: &AnyPool, seed: &str) -> Result<Device> {
    if let Some(device) = device(pool).await? {
        return Ok(device);
    }
    let now = now_unix();
    // Four hex characters of the seed, so two machines of one person do not collide and the label is
    // still short enough to read out loud.
    let salt = aerie_core::hash::sha256_hex(seed.as_bytes());
    let suffix = &salt[..4];
    let label = format!("aerie-{suffix}");
    sqlx::query(
        "INSERT INTO tailnet_devices (id, label, device_id, created_at, updated_at) \
         VALUES ($1, $2, '', $3, $3)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&label)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(Device {
        label,
        device_id: String::new(),
    })
}

/// Records the node a team shares with its members.
///
/// The team's own tailnet holds this node; a member's machine reaches it because the node has been
/// shared with that member's Tailscale user (ADR 0041). One node per team is enough, because a shared
/// node is reachable by FQDN from every machine the recipient uses.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty node, and [`AerieError::Storage`] when the row cannot be
/// written.
pub async fn set_team_node(
    pool: &AnyPool,
    team_id: &str,
    node_id: &str,
    dns_name: &str,
) -> Result<()> {
    if node_id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a team node needs Tailscale's device identifier".to_owned(),
        ));
    }
    let now = now_unix();
    sqlx::query(
        "INSERT INTO tailnet_team_nodes (id, team_id, node_id, dns_name, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5) \
         ON CONFLICT(team_id) DO UPDATE SET node_id = excluded.node_id, \
         dns_name = excluded.dns_name, updated_at = excluded.updated_at",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(team_id)
    .bind(node_id.trim())
    .bind(dns_name.trim())
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// The node a team shares, or `None` when the team has no network of its own yet.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn team_node(pool: &AnyPool, team_id: &str) -> Result<Option<(String, String)>> {
    let row = sqlx::query("SELECT node_id, dns_name FROM tailnet_team_nodes WHERE team_id = $1")
        .bind(team_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(|row| {
        (
            row.get::<String, _>("node_id"),
            row.get::<String, _>("dns_name"),
        )
    }))
}

/// Records that a team's node was shared with one member's Tailscale user.
///
/// The invitation link is *not* stored: it is a bearer token for a node, so it is handed to the caller
/// once and the row keeps Tailscale's invitation identifier only.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn record_share(
    pool: &AnyPool,
    team_id: &str,
    node_id: &str,
    email: &str,
    invite_id: &str,
) -> Result<()> {
    let email = email.trim().to_ascii_lowercase();
    // One row per address: sharing again with the same person replaces the invitation rather than
    // accumulating links, and the replaced one is the caller's to revoke at Tailscale. An empty
    // address is a link, and links are several, so they are only ever inserted.
    if !email.is_empty() {
        sqlx::query("DELETE FROM tailnet_shares WHERE team_id = $1 AND email = $2")
            .bind(team_id)
            .bind(&email)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        "INSERT INTO tailnet_shares (id, team_id, node_id, email, invite_id, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(team_id)
    .bind(node_id)
    .bind(&email)
    .bind(invite_id)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// The members a team's node has been shared with, and whether they accepted.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn shares(pool: &AnyPool, team_id: &str) -> Result<Vec<(String, bool)>> {
    let rows = sqlx::query(
        "SELECT email, accepted_at FROM tailnet_shares WHERE team_id = $1 ORDER BY email",
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            (
                row.get::<String, _>("email"),
                row.get::<Option<i64>, _>("accepted_at").is_some(),
            )
        })
        .collect())
}

/// Sets a team's tag, which is the name the policy fragment grants its machines.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a tag with a character Tailscale does not allow, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn set_team_tag(pool: &AnyPool, team_id: &str, tag: &str) -> Result<()> {
    let tag = tag.trim();
    if !tag
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(AerieError::Invalid(format!(
            "{tag:?} is not a tag; use lowercase letters, digits, and -"
        )));
    }
    let affected = sqlx::query("UPDATE teams SET tailnet_tag = $2 WHERE id = $1")
        .bind(team_id)
        .bind(tag)
        .execute(pool)
        .await?
        .rows_affected();
    if affected == 0 {
        return Err(AerieError::NotFound("that team".to_owned()));
    }
    Ok(())
}

/// The tag a team's machines carry, or empty when the team has no network separation.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn team_tag(pool: &AnyPool, team_id: &str) -> Result<String> {
    let row: Option<String> = sqlx::query_scalar("SELECT tailnet_tag FROM teams WHERE id = $1")
        .bind(team_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.unwrap_or_default())
}

/// The policy fragment that lets one team's machines reach each other and nothing else.
///
/// This is the whole of "a network boundary per team" inside one tailnet: the tag is granted to the
/// team's machines, and a `grants` entry allows that tag to reach only itself. It is a fragment a
/// person pastes into the tailnet policy, or that the hub appends when it has `policy_file`; it is
/// returned here as text so both paths produce the same bytes.
///
/// The hosts inside the team reach each other on every port, because that is what a team is for. The
/// isolation is from *other* teams, and from the hub's own tag, which is granted separately.
#[must_use]
pub fn policy_fragment(tag: &str) -> String {
    let tag = format!("tag:{tag}");
    format!(
        "// Aerie: one team. Generated, safe to regenerate.\n\
         \"tagOwners\": {{\n  \"{tag}\": []\n}},\n\
         \"grants\": [\n  {{\"src\": [\"{tag}\"], \"dst\": [\"{tag}\"], \"ip\": [\"*\"]}}\n]\n"
    )
}

fn tailnet_of(row: &sqlx::any::AnyRow) -> Tailnet {
    Tailnet {
        id: row.get::<String, _>("id"),
        scope: Scope::parse(&row.get::<String, _>("scope")).unwrap_or(Scope::Team),
        scope_id: row.get::<String, _>("scope_id"),
        dns_name: row.get::<String, _>("dns_name"),
        tailnet: row.get::<String, _>("tailnet"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> crate::Store {
        crate::Store::open_memory().await.unwrap()
    }

    #[test]
    fn a_tailnet_is_named_by_its_suffix_and_not_by_an_address() {
        assert_eq!(
            validate_dns_name("Example.TS.net.").unwrap(),
            "example.ts.net"
        );
        for refused in [
            "",
            "http://example.ts.net",
            "example.ts.net/",
            "100.64.0.1",
            "[::]",
        ] {
            assert!(
                validate_dns_name(refused).is_err(),
                "{refused:?} was accepted as a tailnet name"
            );
        }
    }

    #[test]
    fn a_peer_is_named_and_never_addressed() {
        // The decision: an address changes under a machine and a MagicDNS name does not.
        assert_eq!(
            require_magic_dns("https://hub.example.ts.net").unwrap(),
            "https://hub.example.ts.net"
        );
        assert_eq!(
            require_magic_dns("https://hub.example.ts.net:8443/").unwrap(),
            "https://hub.example.ts.net:8443"
        );
        // A loopback peer is this machine, and plaintext to it reaches nobody else.
        assert_eq!(
            require_magic_dns("http://127.0.0.1:52265").unwrap(),
            "http://127.0.0.1:52265"
        );
        for refused in [
            "http://hub.example.ts.net",
            "http://100.64.0.7:8443",
            "https://100.64.0.7",
            "https://100.64.0.7:8443",
            "https://[fd7a:115c:a1e0::1]:8443",
            "https://hub.example.ts.net/api",
            "https://",
            "hub.example.ts.net",
        ] {
            assert!(
                require_magic_dns(refused).is_err(),
                "{refused:?} was accepted as an endpoint"
            );
        }
    }

    #[test]
    fn a_name_is_inside_the_tailnet_it_ends_in_and_not_one_that_looks_like_it() {
        assert!(within("hub.example.ts.net", "example.ts.net"));
        assert!(within("example.ts.net", "example.ts.net"));
        assert!(within("HUB.Example.TS.net.", "example.ts.net"));
        assert!(!within("hub.example.ts.net.evil", "example.ts.net"));
        assert!(!within("notexample.ts.net", "example.ts.net"));
    }

    #[tokio::test]
    async fn a_team_and_a_person_each_have_a_network() {
        let store = store().await;
        set(store.pool(), Scope::Team, "team-1", "lab.ts.net", "lab")
            .await
            .unwrap();
        set(store.pool(), Scope::User, "user-1", "ryan.ts.net", "")
            .await
            .unwrap();
        let team = get(store.pool(), Scope::Team, "team-1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(team.dns_name, "lab.ts.net");
        assert_eq!(team.tailnet, "lab");
        let user = get(store.pool(), Scope::User, "user-1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(user.dns_name, "ryan.ts.net");
        assert_eq!(
            user.tailnet, "",
            "an empty tailnet id means the DNS name is the id"
        );
        assert_eq!(list(store.pool()).await.unwrap().len(), 2);
        // The same owner identifier in the two scopes is two records, not one.
        set(store.pool(), Scope::User, "team-1", "other.ts.net", "")
            .await
            .unwrap();
        assert_eq!(list(store.pool()).await.unwrap().len(), 3);
        store.close().await;
    }

    #[tokio::test]
    async fn set_replaces_rather_than_duplicating() {
        let store = store().await;
        let first = set(store.pool(), Scope::Team, "team-1", "lab.ts.net", "")
            .await
            .unwrap();
        let second = set(store.pool(), Scope::Team, "team-1", "lab2.ts.net", "lab2")
            .await
            .unwrap();
        assert_eq!(first, second, "a second set made a second record");
        let team = get(store.pool(), Scope::Team, "team-1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(team.dns_name, "lab2.ts.net");
        store.close().await;
    }

    #[tokio::test]
    async fn a_key_is_recorded_without_the_key() {
        let store = store().await;
        let id = set(store.pool(), Scope::Team, "team-1", "lab.ts.net", "")
            .await
            .unwrap();
        record_key(
            store.pool(),
            &id,
            "invitation-1",
            "key-1",
            "tag:aerie-member",
            1000,
        )
        .await
        .unwrap();
        let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tailnet_keys")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(stored, 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_tailnet_needs_an_owner_and_a_name() {
        let store = store().await;
        assert!(
            set(store.pool(), Scope::Team, "  ", "lab.ts.net", "")
                .await
                .is_err()
        );
        assert!(
            set(store.pool(), Scope::Team, "team-1", "100.64.0.1", "")
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_credential_is_stored_sealed_and_never_read_back_as_a_secret() {
        let store = store().await;
        set_credential(
            store.pool(),
            "client-1",
            "sealed-secret",
            "lab",
            "lab.ts.net",
        )
        .await
        .unwrap();
        let shown = credential(store.pool()).await.unwrap().unwrap();
        assert_eq!(shown.client_id, "client-1");
        assert_eq!(shown.dns_name, "lab.ts.net");
        assert_eq!(
            sealed_secret(store.pool()).await.unwrap().as_deref(),
            Some("sealed-secret"),
            "the caller opens the sealed value; the store does not"
        );
        // A second credential replaces the first: one client acts for the installation.
        set_credential(store.pool(), "client-2", "other", "lab2", "lab2.ts.net")
            .await
            .unwrap();
        let shown = credential(store.pool()).await.unwrap().unwrap();
        assert_eq!(shown.client_id, "client-2");
        assert_eq!(
            sealed_secret(store.pool()).await.unwrap().as_deref(),
            Some("other")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_device_label_is_made_once_and_kept() {
        let store = store().await;
        let first = ensure_device(store.pool(), "some-machine").await.unwrap();
        assert!(first.label.starts_with("aerie-"), "{}", first.label);
        assert_eq!(first.label.len(), "aerie-".len() + 4);
        let again = ensure_device(store.pool(), "a different seed")
            .await
            .unwrap();
        assert_eq!(
            again.label, first.label,
            "a label is the machine's name and must not change"
        );
        // Two installations with different seeds get different labels.
        let other = crate::Store::open_memory().await.unwrap();
        let elsewhere = ensure_device(other.pool(), "another-machine")
            .await
            .unwrap();
        assert_ne!(elsewhere.label, first.label);
        store.close().await;
        other.close().await;
    }

    #[tokio::test]
    async fn a_team_tag_is_validated_and_read_back() {
        let store = store().await;
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &owner.user_id.to_string())
            .await
            .unwrap();
        set_team_tag(store.pool(), &team, "aerie-team-lab")
            .await
            .unwrap();
        assert_eq!(
            team_tag(store.pool(), &team).await.unwrap(),
            "aerie-team-lab"
        );
        assert!(
            set_team_tag(store.pool(), &team, "Aerie Team")
                .await
                .is_err(),
            "an invalid tag was accepted"
        );
        store.close().await;
    }

    #[test]
    fn the_policy_fragment_isolates_one_tag_to_itself() {
        let fragment = policy_fragment("aerie-team-lab");
        // It names the tag twice and grants it only to itself: reaching another team needs a second
        // grant, which this fragment does not write.
        assert!(fragment.contains("\"tag:aerie-team-lab\""), "{fragment}");
        assert_eq!(
            fragment.matches("tag:aerie-team-lab").count(),
            3,
            "{fragment}"
        );
        assert!(
            fragment.contains("\"src\": [\"tag:aerie-team-lab\"]"),
            "{fragment}"
        );
        assert!(
            fragment.contains("\"dst\": [\"tag:aerie-team-lab\"]"),
            "{fragment}"
        );
        assert!(!fragment.contains("tag:aerie-team-other"), "{fragment}");
    }

    #[tokio::test]
    async fn a_team_shares_one_node_with_each_member() {
        let store = store().await;
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &owner.user_id.to_string())
            .await
            .unwrap();
        set_team_node(store.pool(), &team, "node-1", "hub.lab.ts.net")
            .await
            .unwrap();
        let (node, dns) = team_node(store.pool(), &team).await.unwrap().unwrap();
        assert_eq!(node, "node-1");
        assert_eq!(dns, "hub.lab.ts.net");
        // A second write replaces the node rather than adding another: a team has one.
        set_team_node(store.pool(), &team, "node-2", "hub2.lab.ts.net")
            .await
            .unwrap();
        assert_eq!(
            team_node(store.pool(), &team).await.unwrap().unwrap().0,
            "node-2"
        );

        record_share(
            store.pool(),
            &team,
            "node-2",
            "Alice@Example.com",
            "invite-1",
        )
        .await
        .unwrap();
        let shared = shares(store.pool(), &team).await.unwrap();
        assert_eq!(shared.len(), 1);
        assert_eq!(
            shared[0].0, "alice@example.com",
            "the address is normalised"
        );
        assert!(!shared[0].1, "nothing has been accepted yet");
        // Sharing again with the same address updates rather than duplicating: one member, one node.
        record_share(
            store.pool(),
            &team,
            "node-2",
            "alice@example.com",
            "invite-2",
        )
        .await
        .unwrap();
        assert_eq!(shares(store.pool(), &team).await.unwrap().len(), 1);

        // A share with no address is a link: Tailscale emails nobody, and one team may hand out
        // several, so those rows are added rather than replacing one another.
        record_share(store.pool(), &team, "node-2", "", "invite-3")
            .await
            .unwrap();
        record_share(store.pool(), &team, "node-2", "  ", "invite-4")
            .await
            .unwrap();
        let shared = shares(store.pool(), &team).await.unwrap();
        assert_eq!(shared.len(), 3, "two links and one address: {shared:?}");
        assert_eq!(
            shared.iter().filter(|(email, _)| email.is_empty()).count(),
            2
        );
        // An address is still one row, however many times it is shared.
        record_share(store.pool(), &team, "node-2", "", "invite-5")
            .await
            .unwrap();
        record_share(
            store.pool(),
            &team,
            "node-2",
            "alice@example.com",
            "invite-6",
        )
        .await
        .unwrap();
        assert_eq!(shares(store.pool(), &team).await.unwrap().len(), 4);
        store.close().await;
    }

    #[tokio::test]
    async fn a_team_node_needs_an_identifier() {
        let store = store().await;
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &owner.user_id.to_string())
            .await
            .unwrap();
        assert!(
            set_team_node(store.pool(), &team, "  ", "").await.is_err(),
            "an empty node id was accepted"
        );
        store.close().await;
    }
}
