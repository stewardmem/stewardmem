//! The kernel-side plugin principal roster: GRANT, REVOKE,
//! LIST — operator acts through the `brain principal` CLI, never HTTP (an
//! HTTP mint is a privilege-escalation surface with zero measured need;
//! minting happens on the machine that owns the token files, the same
//! posture as `install-service.sh`) — and the auth middleware's plugin lane,
//! which resolves a minted bearer against this roster per request.
//!
//! The law: an extension is a kernel
//! CLIENT — its own credential, a scoped role; row-level authz is the
//! sandbox; nothing extension-authored ever runs inside the kernel. The
//! roster carries DATA grants only — name, role, domain, tools. A token is
//! born here (64 hex chars of random), lands in a 0600 file the operator
//! hands the plugin, and is stored NOWHERE in raw form: the roster holds its
//! SHA-256, and the bearer the middleware sees is hashed the same way before
//! the lookup, so a database leak mints no credentials.
//!
//! The principal the lane builds is deliberately the existing authz
//! machinery, not a new one: scopes = write over its ONE domain (write
//! implies read down, so the preset's `can: ["read","write"]` is exactly a
//! `write:*/<domain>` scope); roles = the granted role name, resolved
//! against the roles store by the SAME `authorize_tool`/`authorize_role`
//! seams every other principal passes (`plugin` ships `tools_allowed: []` —
//! the day-zero floor — and the roster's `tools` column is the only
//! widening, enforced by the roster arm in `authorize_tool`, consulted only
//! for [`PrincipalKind::Plugin`] so a JWT `sub` colliding with a roster
//! name inherits nothing).

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::policy::{Action, Principal, PrincipalKind, Scope};
use crate::server::router::route_guards::OPENAPI_ROUTES;

/// One roster row: the grant as the operator wrote it, plus the kill-switch
/// state the middleware will honor (`revoked` names live in
/// `revoked_principals`, not here — one kill-switch table, shared with the
/// mesh and the agent lane).
#[derive(Debug, Clone, PartialEq)]
pub struct RosterRow {
    pub name: String,
    pub role: String,
    pub domain: String,
    pub tools: Vec<String>,
    /// The principal names this identity manages (the reports-visibility
    /// source for a roster principal whose role carries
    /// `owner_filter: "reports"` — where a JWT reads its `manages` claim).
    /// Filled at grant time (`--manages a,b`); empty = manages nothing
    /// (deny-by-default: a reports role with no manages set reads nothing).
    pub manages: Vec<String>,
    pub routes: Option<Vec<String>>,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub revoked: bool,
}

const ROUTE_BOUND_ROLES: &[&str] = &["surface", "surface-text"];

/// Whether this is one of the app's own surface credentials (Siri, Shortcuts,
/// Spotlight). The role comes from the roster row the token resolved to: the
/// same role claimed in a person's JWT is not one, nor is a roster row that
/// only carries the name.
pub(crate) fn is_surface(principal: &Principal) -> bool {
    principal.kind == PrincipalKind::Plugin
        && principal
            .roles
            .iter()
            .any(|role| ROUTE_BOUND_ROLES.contains(&role.as_str()))
}

#[derive(Debug, Clone)]
pub struct RosterGrant {
    pub principal: Principal,
    routes: Option<Vec<String>>,
}

impl RosterGrant {
    pub fn admits(&self, route: Option<&str>) -> bool {
        self.routes
            .as_ref()
            .is_none_or(|named| named.iter().any(|r| Some(r.as_str()) == route))
    }
}

fn split_names(csv: &str) -> Vec<String> {
    csv.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// Mint one bearer: 64 hex chars from 32 random bytes (the agent-token
/// shape; `openssl rand -hex 32` in `install-service.sh` is the shell
/// spelling of the same length and entropy).
pub fn mint_token() -> String {
    use rand::Rng;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// SHA-256 hex of a presented bearer — the ONLY token material the roster
/// stores or compares.
pub fn hash_token(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(token.as_bytes());
    hex::encode(h.finalize())
}

/// Validate a grant against the SAME vocabularies the rest of the tree
/// enforces: the name is domain-charset (it becomes an audit actor, a
/// kill-switch key and a filename), the role must EXIST in the roles store
/// (a grant against an unknown role is a typo wearing an escalation's
/// clothes), the domain is domain-charset, and each named tool fits the
/// role-store tool bound. `plugin` is not the only grantable role — the
/// operator names the posture — but every grant names an EXISTING one.
pub fn validate_grant(
    conn: &Connection,
    name: &str,
    role: &str,
    domain: &str,
    tools: &[&str],
    manages: &[&str],
    routes: Option<&[&str]>,
) -> Result<(), String> {
    if !crate::storage_layout::is_valid_domain(name) {
        return Err(format!(
            "invalid principal name '{name}' (lowercase alnum + hyphen, max 63 — it \
             becomes an audit actor and a kill-switch key)"
        ));
    }
    if crate::role::load(conn, role)?.is_none() {
        return Err(format!(
            "role '{role}' is not in the roles store — a grant names an existing \
             role (ship-with or operator-created), never an invention"
        ));
    }
    if !crate::storage_layout::is_valid_domain(domain) {
        return Err(format!(
            "invalid domain '{domain}' (lowercase alnum + hyphen, max 63)"
        ));
    }
    for t in tools {
        if t.is_empty() || t.len() > 63 {
            return Err(format!("tool name '{t}' invalid (1..=63 chars)"));
        }
    }
    // Each manages entry names a PRINCIPAL (it becomes an owner-filter
    // allowlist key), so it carries the same charset law the principal name
    // does. Empty = manages nothing — the deny-by-default a reports role
    // already applies; there is no wildcard and none is wanted.
    for m in manages {
        if !crate::storage_layout::is_valid_domain(m) {
            return Err(format!(
                "invalid manages entry '{m}' (lowercase alnum + hyphen, max 63 — \
                 each entry names a principal)"
            ));
        }
    }
    if routes.is_none() && ROUTE_BOUND_ROLES.contains(&role) {
        return Err(format!(
            "principal_routes_invalid: role '{role}' is granted only with --routes"
        ));
    }
    if routes.is_some_and(<[&str]>::is_empty) {
        return Err("principal_routes_invalid: --routes names no route".to_string());
    }
    if let Some(unknown) = routes
        .unwrap_or_default()
        .iter()
        .find(|r| !OPENAPI_ROUTES.contains(r))
    {
        return Err(format!(
            "principal_routes_invalid: '{unknown}' is not a route this server serves"
        ));
    }
    Ok(())
}

/// Grant (or deliberately re-grant) one principal: the roster row upserted,
/// the audit row written. The token itself NEVER passes through here — the
/// caller mints it, hashes it, and writes the raw form only to the 0600
/// file. A re-grant under the SAME name rotates the hash and the fields
/// (the roster is identity, the audit chain is history) — but a REVOKED
/// name stays dead: the kill-switch table wins at request time, so the
/// remedy for a revoked principal is a new name, never an un-revoke.
#[allow(clippy::too_many_arguments)] // the signature IS the roster's column list
pub fn grant(
    conn: &Connection,
    name: &str,
    role: &str,
    domain: &str,
    tools: &[&str],
    manages: &[&str],
    routes: Option<&[&str]>,
    token_hash: &str,
    now: i64,
    expires_at: Option<i64>,
) -> Result<(), String> {
    validate_grant(conn, name, role, domain, tools, manages, routes)?;
    let routes = routes.map(|named| named.join(","));
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(|e| format!("principals table: {e}"))?;
    tx.execute(
        "INSERT INTO principals(name, role, domain, tools, manages, routes, token_hash, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(name) DO UPDATE SET
             role = excluded.role,
             domain = excluded.domain,
             tools = excluded.tools,
             manages = excluded.manages,
             routes = excluded.routes,
             token_hash = excluded.token_hash,
             created_at = excluded.created_at,
             expires_at = excluded.expires_at",
        params![
            name,
            role,
            domain,
            tools.join(","),
            if manages.is_empty() {
                None
            } else {
                Some(manages.join(","))
            },
            routes,
            token_hash,
            now,
            expires_at
        ],
    )
    .map_err(|e| format!("principals table: {e} (has the migration run?)"))?;
    crate::audit::record_tenant_checked(
        &tx,
        crate::audit::AuditKind::Auth,
        "operator",
        &format!("principal:{name}"),
        crate::audit::AuditStatus::Ok,
        &format!(
            "grant: role={role} domain={domain} tools={} manages={} routes={}",
            tools.join(","),
            manages.join(","),
            routes.as_deref().unwrap_or("*")
        ),
        crate::audit::DEFAULT_TENANT,
    )
    .map_err(|e| format!("principal grant not audited: {e}"))?;
    tx.commit()
        .map_err(|e| format!("principal grant not committed: {e}"))
}

#[allow(clippy::too_many_arguments)]
pub fn mint_into(
    conn: &Connection,
    name: &str,
    role: &str,
    domain: &str,
    tools: &[&str],
    manages: &[&str],
    routes: Option<&[&str]>,
    out: &std::path::Path,
    now: i64,
    expires_at: Option<i64>,
) -> Result<(), String> {
    let token = mint_token();
    grant(
        conn,
        name,
        role,
        domain,
        tools,
        manages,
        routes,
        &hash_token(&token),
        now,
        expires_at,
    )?;
    crate::secret_file::write_owner_only_secret(out, &token)
}

pub fn open_roster(db: &std::path::Path) -> Result<Connection, String> {
    if !db.is_file() {
        return Err(format!(
            "no DB at {db:?} — pass --db PATH or set BRAIN_DB_PATH"
        ));
    }
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| format!("open {db:?}: {e}"))
}

const GRANT_USAGE: &str = "usage: brain-server --principal-grant --name N --role R --domain D \
     [--manages p1,p2] [--routes r1,r2] --out PATH --db PATH";
const REVOKE_USAGE: &str = "usage: brain-server --principal-revoke --name N --db PATH";
const HOLDS_USAGE: &str = "usage: brain-server --principal-holds --token PATH --db PATH";

type Flags<'a> = std::collections::BTreeMap<&'a str, &'a str>;

fn absolute(flags: &Flags<'_>, key: &str) -> bool {
    flags
        .get(key)
        .is_some_and(|path| std::path::Path::new(path).is_absolute())
}

fn roster_flags<'a>(
    argv: &'a [String],
    known: &[&'static str],
    usage: &str,
) -> Result<Flags<'a>, String> {
    let mut flags = Flags::new();
    for pair in argv.get(1..).unwrap_or_default().chunks(2) {
        let [flag, value] = pair else {
            return Err(usage.to_string());
        };
        let Some(key) = known.iter().find(|k| **k == *flag).map(|k| &k[2..]) else {
            return Err(usage.to_string());
        };
        if flags.insert(key, value.as_str()).is_some() {
            return Err(usage.to_string());
        }
    }
    if !absolute(&flags, "db") {
        return Err(
            "principal_store_required: --db names the store this act writes, as an absolute path"
                .to_string(),
        );
    }
    Ok(flags)
}

fn roster_of(flags: &Flags<'_>) -> Result<(Connection, i64), String> {
    let db = std::path::Path::new(flags["db"]);
    let conn = open_roster(db)?;
    let dir = db.parent().unwrap_or_else(|| std::path::Path::new("/"));
    crate::audit::init_chain_key(dir).map_err(|e| format!("audit chain key: {e}"))?;
    Ok((conn, roster_now()?))
}

fn roster_now() -> Result<i64, String> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .map_err(|e| format!("clock: {e}"))
}

fn grant_named(argv: &[String]) -> Result<serde_json::Value, String> {
    let known = [
        "--name",
        "--role",
        "--domain",
        "--manages",
        "--routes",
        "--out",
        "--db",
    ];
    let flags = roster_flags(argv, &known, GRANT_USAGE)?;
    if !absolute(&flags, "out")
        || ["name", "role", "domain"]
            .iter()
            .any(|k| !flags.contains_key(k))
    {
        return Err(GRANT_USAGE.to_string());
    }
    let (conn, now) = roster_of(&flags)?;
    let named =
        |key: &str| -> Option<Vec<&str>> { flags.get(key).map(|csv| csv.split(',').collect()) };
    let role = flags["role"];
    if flags.contains_key("manages")
        && !crate::role::load(&conn, role)?.is_some_and(|role| role.can(crate::role::OWNER_TEXT))
    {
        return Err(format!(
            "principal_manages_invalid: role '{role}' does not read its named owners' text"
        ));
    }
    mint_into(
        &conn,
        flags["name"],
        role,
        flags["domain"],
        &[],
        &named("manages").unwrap_or_default(),
        named("routes").as_deref(),
        std::path::Path::new(flags["out"]),
        now,
        None,
    )?;
    Ok(serde_json::json!({ "granted": flags["name"], "token_file": flags["out"] }))
}

fn revoke_named(argv: &[String]) -> Result<serde_json::Value, String> {
    let flags = roster_flags(argv, &["--name", "--db"], REVOKE_USAGE)?;
    let name = *flags.get("name").ok_or(REVOKE_USAGE)?;
    let (conn, now) = roster_of(&flags)?;
    if !list(&conn)?.iter().any(|row| row.name == name) {
        return Err(format!(
            "principal_unknown: this store's roster holds no '{name}'"
        ));
    }
    revoke_grant(&conn, name, "turned off", "operator", now)?;
    Ok(serde_json::json!({ "revoked": name }))
}

fn holds_named(argv: &[String]) -> Result<serde_json::Value, String> {
    let flags = roster_flags(argv, &["--token", "--db"], HOLDS_USAGE)?;
    if !absolute(&flags, "token") {
        return Err(HOLDS_USAGE.to_string());
    }
    let token = crate::secret_file::read_owner_only_token(std::path::Path::new(flags["token"]))?;
    let conn = open_roster(std::path::Path::new(flags["db"]))?;
    match plugin_principal_for_token(&conn, &token, roster_now()?) {
        Ok(Some(grant)) => Ok(serde_json::json!({ "holds": grant.principal.sub })),
        Err(broken) if !broken.starts_with("identity_") => Err(broken),
        _ => Err("principal_unknown: this store does not accept that credential".to_string()),
    }
}

type NamedAct = fn(&[String]) -> Result<serde_json::Value, String>;

const NAMED_ACTS: [(&str, NamedAct); 3] = [
    ("--principal-grant", grant_named),
    ("--principal-revoke", revoke_named),
    ("--principal-holds", holds_named),
];

fn act_named(word: Option<&String>) -> Option<NamedAct> {
    NAMED_ACTS
        .iter()
        .find(|(name, _)| word.is_some_and(|word| word == name))
        .map(|(_, act)| *act)
}

pub fn names_an_act(word: Option<&String>) -> bool {
    act_named(word).is_some()
}

pub fn run_named_act(argv: &[String]) -> Option<i32> {
    let done = act_named(argv.first())?(argv);
    Some(match done {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    })
}

/// Revoke one principal: the kill-switch row (same upsert shape the mesh's
/// revoke writes — latest revocation wins) + the audit row. The CLI act
/// writes row + audit; the HTTP route (`POST /ops/agents/revoke`) remains
/// the fuller kill-switch for mesh identities (it drains in-flight runs).
/// The live consequence is the middleware's next `is_revoked` read: the
/// minted token 401s `identity_revoked` on the next call.
pub fn revoke_grant(
    conn: &Connection,
    name: &str,
    reason: &str,
    revoked_by: &str,
    now: i64,
) -> Result<(), String> {
    if name.is_empty() {
        return Err("principal name required".to_string());
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(|e| format!("revoked_principals: {e}"))?;
    tx.execute(
        "INSERT INTO revoked_principals(principal, revoked_at, reason, revoked_by)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(principal) DO UPDATE SET
             revoked_at = excluded.revoked_at,
             reason = excluded.reason,
             revoked_by = excluded.revoked_by",
        params![name, now, reason, revoked_by],
    )
    .map_err(|e| format!("revoked_principals: {e} (has the migration run?)"))?;
    crate::audit::record_tenant_checked(
        &tx,
        crate::audit::AuditKind::Auth,
        revoked_by,
        &format!("principal:{name}"),
        crate::audit::AuditStatus::Ok,
        &format!("revoke:{reason}"),
        crate::audit::DEFAULT_TENANT,
    )
    .map_err(|e| format!("principal revoke not audited: {e}"))?;
    tx.commit()
        .map_err(|e| format!("principal revoke not committed: {e}"))
}

/// The roster, oldest first, each row carrying its kill-switch state.
pub fn list(conn: &Connection) -> Result<Vec<RosterRow>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT p.name, p.role, p.domain, p.tools, p.manages, p.routes, p.created_at, p.expires_at,
                    EXISTS(SELECT 1 FROM revoked_principals r WHERE r.principal = p.name)
             FROM principals p ORDER BY p.created_at, p.name",
        )
        .map_err(|e| format!("principals table: {e} (has the migration run?)"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(RosterRow {
                name: r.get(0)?,
                role: r.get(1)?,
                domain: r.get(2)?,
                tools: split_names(&r.get::<_, String>(3)?),
                manages: split_names(&r.get::<_, Option<String>>(4)?.unwrap_or_default()),
                routes: r.get::<_, Option<String>>(5)?.as_deref().map(split_names),
                created_at: r.get(6)?,
                expires_at: r.get(7)?,
                revoked: r.get::<_, i64>(8)? != 0,
            })
        })
        .map_err(|e| format!("principals table: {e}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("principals read: {e}"))
}

/// The middleware's plugin lane: resolve a presented bearer against the
/// roster, fail-closed on every leg.
///
/// * `Ok(None)` — not a roster bearer; the middleware falls through to its
///   deny arm unchanged.
/// * `Err(code)` — a roster bearer that fails a LIVING check: `identity_
///   expired` past `expires_at`, `identity_revoked` on the kill-switch.
///   Both are 401s that name their cause.
/// * `Ok(Some(principal))` — the grant, as the existing authz machinery
///   sees it (see the module doc): one domain's write scope, the granted
///   role, the `Plugin` kind.
///
/// `now` is the caller's clock (unix seconds) so the lane is pure input →
/// decision and the tests drive expiry without sleeping.
pub fn plugin_principal_for_token(
    conn: &Connection,
    presented: &str,
    now: i64,
) -> Result<Option<RosterGrant>, String> {
    let token_hash = hash_token(presented);
    let row = conn
        .query_row(
            "SELECT name, role, domain, manages, routes, expires_at FROM principals WHERE token_hash = ?1",
            params![token_hash],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                ))
            },
        )
        .optional()
        .map_err(|e| format!("principal store error: {e}"))?;
    let Some((name, role, domain, manages_csv, routes_csv, expires_at)) = row else {
        return Ok(None);
    };
    if expires_at.is_some_and(|exp| exp < now) {
        return Err("identity_expired".to_string());
    }
    if super::super::workflow::mesh::is_revoked(conn, &name)
        .map_err(|e| format!("revocation store error: {e}"))?
    {
        return Err("identity_revoked".to_string());
    }
    let domain_lc = domain.trim().to_ascii_lowercase();
    // THE MANAGES UNION (the approve-action round's register row). This lane builds ONLY
    // `PrincipalKind::Plugin` principals — that kind IS the fence, the
    // named_tools rule repeated: the roster's `manages` column resolves into
    // the identity here and nowhere else, so a JWT `sub` colliding with a
    // roster name inherits nothing (a JWT's `manages` comes from its claim
    // alone, byte-for-byte as before this column existed). Empty/NULL =
    // manages nothing — the deny-by-default a reports role already applies.
    let manages = split_names(&manages_csv.unwrap_or_default());
    let unlisted = ROUTE_BOUND_ROLES.contains(&role.as_str()).then(Vec::new);
    let principal = Principal {
        sub: name,
        tenant: crate::audit::DEFAULT_TENANT.to_string(),
        scopes: vec![Scope {
            action: Action::Write,
            team: "*".to_string(),
            domain: domain_lc,
        }],
        jti: "plugin".to_string(),
        roles: vec![role],
        manages,
        kind: PrincipalKind::Plugin,
    };
    Ok(Some(RosterGrant {
        principal,
        routes: routes_csv.as_deref().map(split_names).or(unlisted),
    }))
}

/// The per-principal tool grant: the named set from the roster row this
/// principal's `sub` resolves to, or an empty vec. Called ONLY with
/// `kind == Plugin` (the caller guards it) — the kind is what keeps a
/// colliding JWT `sub` from inheriting a plugin's grants.
pub fn named_tools(conn: &Connection, name: &str) -> Result<Vec<String>, String> {
    let csv: Option<String> = conn
        .query_row(
            "SELECT tools FROM principals WHERE name = ?1",
            params![name],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("principal store error: {e}"))?;
    Ok(split_names(&csv.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("db");
        crate::migration::run_migration(&mut conn, 0).expect("migrate fixture");
        conn
    }

    fn grant_fixture(conn: &Connection, token: &str) -> RosterRow {
        grant(
            conn,
            "edu-plugin",
            "plugin",
            "education",
            &["ump.recall", "ump.get"],
            &[],
            None,
            &hash_token(token),
            1_000,
            None,
        )
        .expect("grant");
        list(conn).expect("list").remove(0)
    }

    #[test]
    fn grant_round_trips_through_the_roster_and_the_audit_chain() {
        let conn = db();
        let row = grant_fixture(&conn, "bearer-one");
        assert_eq!(row.name, "edu-plugin");
        assert_eq!(row.role, "plugin");
        assert_eq!(row.domain, "education");
        assert_eq!(row.tools, vec!["ump.recall", "ump.get"]);
        assert!(!row.revoked);

        // the roster stores the HASH, never the bearer
        let stored: String = conn
            .query_row(
                "SELECT token_hash FROM principals WHERE name = 'edu-plugin'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, hash_token("bearer-one"));
        assert_ne!(stored, "bearer-one");

        // and the grant left its audit row: kind auth, the actor is the
        // operator, and the target names the principal. Columns carry HASHES
        // (target_hash/detail_hash) — the plaintext act lives only in the
        // chain's input, so the count + actor + kind are what a test can
        // read back.
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE kind='auth' AND actor='operator'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1, "the grant wrote one audited act");
    }

    #[test]
    fn a_grant_whose_audit_row_cannot_land_writes_no_roster_row() {
        let conn = db();
        conn.execute_batch("DROP TABLE audit_events").expect("drop");
        let refused = grant(
            &conn,
            "edu-plugin",
            "plugin",
            "education",
            &[],
            &[],
            None,
            &hash_token("bearer-one"),
            1_000,
            None,
        );
        assert!(refused.is_err(), "{refused:?}");
        assert!(list(&conn).expect("list").is_empty());
    }

    #[test]
    fn a_revoke_whose_audit_row_cannot_land_revokes_nothing() {
        let conn = db();
        grant_fixture(&conn, "bearer-one");
        conn.execute_batch("DROP TABLE audit_events").expect("drop");
        let refused = revoke_grant(&conn, "edu-plugin", "gone", "operator", 2_000);
        assert!(refused.is_err(), "{refused:?}");
        assert!(!list(&conn).expect("list")[0].revoked);
    }

    #[test]
    fn regrant_rotates_the_hash_and_the_roster_stays_one_row() {
        let conn = db();
        grant_fixture(&conn, "bearer-one");
        grant(
            &conn,
            "edu-plugin",
            "plugin",
            "education",
            &[],
            &[],
            None,
            &hash_token("bearer-two"),
            2_000,
            None,
        )
        .expect("re-grant");
        assert_eq!(list(&conn).unwrap().len(), 1, "the roster is identity");
        // the OLD bearer is dead: no row carries its hash any more
        assert!(
            plugin_principal_for_token(&conn, "bearer-one", 3_000)
                .unwrap()
                .is_none()
        );
        assert!(
            plugin_principal_for_token(&conn, "bearer-two", 3_000)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn the_lane_resolves_the_grant_and_fails_closed_on_every_leg() {
        let conn = db();
        let token = "minted-bearer";
        grant_fixture(&conn, token);

        // the happy lane: the principal is the grant, built from the ROSTER
        let p = plugin_principal_for_token(&conn, token, 2_000)
            .unwrap()
            .expect("a live grant resolves")
            .principal;
        assert_eq!(p.sub, "edu-plugin");
        assert_eq!(p.roles, vec!["plugin".to_string()]);
        assert_eq!(p.kind, PrincipalKind::Plugin);
        assert_eq!(p.scopes.len(), 1);
        assert_eq!(p.scopes[0].domain, "education");
        assert_eq!(p.scopes[0].action, Action::Write);

        // an unknown bearer is not a roster principal — the deny arm's world
        assert!(
            plugin_principal_for_token(&conn, "no-such-bearer", 2_000)
                .unwrap()
                .is_none()
        );

        // the kill-switch leg: revoke, then the SAME bearer 401s by name
        revoke_grant(&conn, "edu-plugin", "operator revoke", "operator", 3_000).unwrap();
        let err = plugin_principal_for_token(&conn, token, 4_000).unwrap_err();
        assert_eq!(err, "identity_revoked", "the kill-switch names itself");

        // the expiry leg: a past expires_at 401s by name, before revocation
        // is even consulted
        let conn2 = db();
        grant(
            &conn2,
            "edu-plugin",
            "plugin",
            "education",
            &[],
            &[],
            None,
            &hash_token("expiring"),
            1_000,
            Some(2_000),
        )
        .unwrap();
        let err = plugin_principal_for_token(&conn2, "expiring", 3_000).unwrap_err();
        assert_eq!(err, "identity_expired", "expiry names itself");
        // ... and the same grant is alive BEFORE the horizon
        assert!(
            plugin_principal_for_token(&conn2, "expiring", 1_500)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_revoked_name_stays_dead_across_a_regrant() {
        let conn = db();
        grant_fixture(&conn, "bearer-one");
        revoke_grant(&conn, "edu-plugin", "compromised", "operator", 2_000).unwrap();
        // re-granting the same name rotates the roster row but does NOT
        // revive it — the kill-switch table wins, so the remedy is a new
        // name, never an un-revoke
        grant(
            &conn,
            "edu-plugin",
            "plugin",
            "education",
            &[],
            &[],
            None,
            &hash_token("bearer-two"),
            3_000,
            None,
        )
        .expect("the upsert lands");
        let err = plugin_principal_for_token(&conn, "bearer-two", 4_000).unwrap_err();
        assert_eq!(err, "identity_revoked", "revive nothing");
        let row = &list(&conn).unwrap()[0];
        assert!(row.revoked, "the roster shows the kill-switch state");
    }

    #[test]
    fn validate_refuses_an_unknown_role_and_bad_names() {
        let conn = db();
        // the role must exist — `plugin` ships, `root` does not
        assert!(validate_grant(&conn, "edu-plugin", "plugin", "education", &[], &[], None).is_ok());
        assert!(
            validate_grant(&conn, "edu-plugin", "root", "education", &[], &[], None)
                .unwrap_err()
                .contains("not in the roles store")
        );
        assert!(validate_grant(&conn, "Bad Name", "plugin", "education", &[], &[], None).is_err());
        assert!(
            validate_grant(
                &conn,
                "edu-plugin",
                "plugin",
                "no such domain",
                &[],
                &[],
                None
            )
            .is_err()
        );
        assert!(
            validate_grant(&conn, "edu-plugin", "plugin", "education", &[""], &[], None).is_err()
        );
        assert!(
            validate_grant(
                &conn,
                "edu-plugin",
                "plugin",
                "education",
                &["ok-tool"],
                &[],
                None
            )
            .is_ok()
        );
    }

    #[test]
    fn named_tools_reads_the_roster_not_the_token() {
        let conn = db();
        grant_fixture(&conn, "bearer-one");
        assert_eq!(
            named_tools(&conn, "edu-plugin").unwrap(),
            vec!["ump.recall".to_string(), "ump.get".to_string()]
        );
        assert!(named_tools(&conn, "no-such-principal").unwrap().is_empty());
    }

    // ── the manages union (C2 G-6 item 2) ───────────────────────────────

    /// The roster's `manages` column resolves into the identity the plugin
    /// lane builds — and this lane is the ONLY site that does it, because it
    /// is the only site that builds `PrincipalKind::Plugin`. The kind is the
    /// fence (the named_tools rule): a JWT `sub` colliding with a roster
    /// name inherits nothing, and a JWT's `manages` stays its claim alone.
    #[test]
    fn the_roster_manages_union_resolves_into_the_plugin_identity() {
        let conn = db();
        grant(
            &conn,
            "support-supervisor",
            "plugin",
            "support",
            &[],
            &["support-agent"],
            None,
            &hash_token("sup-bearer"),
            1_000,
            None,
        )
        .expect("grant");
        let p = plugin_principal_for_token(&conn, "sup-bearer", 2_000)
            .unwrap()
            .expect("a live grant resolves")
            .principal;
        assert_eq!(p.kind, PrincipalKind::Plugin);
        assert_eq!(
            p.manages,
            vec!["support-agent".to_string()],
            "the roster value IS the resolved identity's manages set"
        );

        // a grant WITHOUT manages resolves empty — deny-by-default, the
        // reports role's own floor; NULL on the row reads as nothing.
        grant_fixture(&conn, "bare-bearer");
        let bare = plugin_principal_for_token(&conn, "bare-bearer", 2_000)
            .unwrap()
            .expect("resolves")
            .principal;
        assert!(
            bare.manages.is_empty(),
            "no manages named at grant time = manages nothing"
        );
    }

    /// The migration is replay-safe: a DB that already carries granted rows
    /// gains the column without losing them, and re-running the migration
    /// changes nothing (the presence-guarded ALTER is idempotent).
    #[test]
    fn the_manages_migration_is_replay_safe_and_keeps_rows() {
        let mut conn = db();
        grant(
            &conn,
            "support-supervisor",
            "plugin",
            "support",
            &[],
            &["support-agent", "support-agent-2"],
            None,
            &hash_token("replay-bearer"),
            1_000,
            None,
        )
        .expect("grant");
        // THE REPLAY: the same DB migrated again — what the migrate-rehearse
        // and every boot does. The presence-guarded ALTER must be idempotent
        // and the granted rows must survive untouched.
        crate::migration::run_migration(&mut conn, 0).expect("a second migration run");
        crate::migration::run_migration(&mut conn, 0).expect("a third migration run");
        let p = plugin_principal_for_token(&conn, "replay-bearer", 2_000)
            .unwrap()
            .expect("the row survived the replay")
            .principal;
        assert_eq!(
            p.manages,
            vec!["support-agent".to_string(), "support-agent-2".to_string()],
            "a rehearsal that replays the migration forgets no credential"
        );
    }

    /// Each manages entry names a PRINCIPAL (it becomes an owner-filter
    /// allowlist key), so it carries the principal-name charset law; there
    /// is no wildcard and none is wanted.
    #[test]
    fn a_bad_manages_entry_is_refused() {
        let conn = db();
        assert!(validate_grant(&conn, "sup", "plugin", "support", &[], &["ok-name"], None).is_ok());
        assert!(
            validate_grant(&conn, "sup", "plugin", "support", &[], &["Bad Name"], None).is_err()
        );
        let too_long = "a".repeat(64);
        assert!(
            validate_grant(&conn, "sup", "plugin", "support", &[], &[&too_long], None).is_err()
        );
    }

    /// A re-grant rotates the manages set with the rest of the row — the
    /// roster is identity, the audit chain is history.
    #[test]
    fn regrant_rotates_the_manages_set() {
        let conn = db();
        grant(
            &conn,
            "support-supervisor",
            "plugin",
            "support",
            &[],
            &["support-agent"],
            None,
            &hash_token("rot-bearer"),
            1_000,
            None,
        )
        .expect("grant");
        grant(
            &conn,
            "support-supervisor",
            "plugin",
            "support",
            &[],
            &[],
            None,
            &hash_token("rot-bearer"),
            2_000,
            None,
        )
        .expect("re-grant");
        let row = list(&conn).unwrap().remove(0);
        assert!(
            row.manages.is_empty(),
            "the re-grant's empty set replaced the old one"
        );
        let p = plugin_principal_for_token(&conn, "rot-bearer", 3_000)
            .unwrap()
            .expect("resolves")
            .principal;
        assert!(p.manages.is_empty());
    }

    /// THE JWT CLAIM IS THE ONLY JWT SOURCE (structural). The middleware's
    /// JWT arm fills `manages` from the CLAIM — `manages: claims.manages` —
    /// and no roster SQL lives in the middleware file: the roster is read
    /// ONLY through the plugin lane in `principals.rs`, so a JWT sub that
    /// collides with a roster name cannot inherit its manages set (the
    /// kind-is-the-fence law, held where the reader can see it).
    #[test]
    fn the_jwt_manages_source_is_its_claim_alone() {
        let auth_src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/server/router/auth.rs"),
        )
        .expect("read the middleware source");
        assert!(
            auth_src.contains("manages: claims.manages"),
            "the JWT principal's manages comes from the claim"
        );
        assert!(
            !auth_src.contains("FROM principals"),
            "no roster SQL in the middleware — the roster is read only through \
             the plugin lane, so a JWT cannot consult it"
        );
    }
}
