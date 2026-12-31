//! The BPO operating register core — the `clients` table's complete storage
//! story plus the per-client delegation seams, converged onto the service
//! layer out of `src/clients.rs` (the pre-service domain module) and the
//! `handlers/clients.rs` bodies.
//!
//! OWNS (this aggregate's complete storage story):
//! - the `clients` register rows: insert ([`register`], canonical lowercase
//!   name/jurisdiction, `ON CONFLICT`-guarded), the archive flip
//!   ([`archive`] — WORM-lite, `status` is the only change), the reads
//!   ([`list`], [`by_name`]);
//! - the Art-28 DPA terms round-trip ([`set_dpa_terms`], blank/oversize
//!   fenced by [`MAX_DPA_FIELD`], stored as the row's `dpa_terms` JSON
//!   document);
//! - the registration fences re-asserted IN the core
//!   ([`validate_new_client`], [`validate_dpa_terms`]) so every future
//!   caller inherits them — the wire vocabulary is rendered at the handler
//!   from the typed variants;
//! - the per-client DELEGATION seams: [`require_active_client`] (the
//!   by-name resolve + archived-refusal every per-client route shares),
//!   [`coach_note`] (the QA-note write + its audit row INSIDE the caller's
//!   tx), [`termination_clause`] (the contract-end purge-or-return around
//!   the shared [`crate::service::purge`] / [`crate::service::dsar`]
//!   primitives), and [`dsar_context`] (the client's jurisdiction + latest
//!   transfer mechanism the DSAR certificate stamps);
//! - the auditor row filter ([`list_for_domain_grants`]): a
//!   `client-auditor`'s grant list scopes the emitted rows IN the core —
//!   row-scoping is a service duty, not call-site discipline.
//!
//! FK-children map: NONE — no parent-row DELETE lives in this aggregate.
//! The only mutation resembling a removal is [`archive`], which deletes
//! nothing (the audit-chain-preserving status flip). The termination clause
//! deletes `knowledge` rows ONLY through [`crate::service::purge::
//! purge_chunk_ids`], whose module header carries the complete FK-children
//! map (incl. the NO ACTION ceilings).
//!
//! pool authority: the domain registry stays at the handler — every fn
//! here takes `&rusqlite::Connection` or `&rusqlite::Transaction`, and
//! `register_services_receive_no_registry` (service/mod.rs) pins that at
//! the source AND the type level. The registry-scaffold step of
//! registration (which creates + migrates the domain file) therefore runs
//! at the handler, immediately before the tx is opened;
//! [`scaffold_and_register`] owns the in-tx story (archived-refusal,
//! profile bind, row insert).
//!
//! Wire-shape ceiling (honest): [`Client`] and [`DpaTerms`] keep their
//! legacy serde derives — the register row JSON and the stored `dpa_terms`
//! document ARE the wire/storage forms (byte-for-byte behavior pins outrank
//! the domain-type aspiration; the retention exemplar's ceiling).

use rusqlite::{Connection, Transaction};

/// Art 28 sub-processor terms — the evidence a controller checks before
/// authorizing the BPO. Free-text + bounded, exported as-is; CONFIG the operator fills, not a signed contract.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DpaTerms {
    pub retention_on_termination: String,
    pub deletion_timeline: String,
    pub audit_rights: String,
    pub breach_notification_timeline: String,
    pub onward_transfer_restriction: String,
    pub sub_sub_processor_list: String,
}
pub(crate) const MAX_DPA_FIELD: usize = 2000;

#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct Client {
    pub name: String,
    pub domain: String,
    pub jurisdiction: String,
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpa_terms: Option<DpaTerms>,
    pub status: String,
    pub created_at: i64,
    pub archived_at: Option<i64>,
}

/// Typed service error (the ServiceError convention: one enum per module).
/// `Database` carries the rusqlite text VERBATIM — the handler maps it onto
/// the route's frozen internal-error body byte-for-byte; every other variant
/// carries exactly the pre-move wire message.
#[derive(Debug)]
pub(crate) enum RegisterError {
    /// A query failed; the rusqlite message travels unchanged.
    Database(String),
    /// The `POST /clients` fence: a malformed name (charset/length).
    InvalidName,
    /// The `POST /clients` fence: a malformed isolation-domain label.
    InvalidDomain,
    /// The shared jurisdiction gate (same code as DSAR + transfers).
    InvalidJurisdiction,
    /// A duplicate register insert (`ON CONFLICT DO NOTHING` ate the row).
    Duplicate,
    /// The by-name resolve missed — one 404, existence never leaked wider.
    UnknownClient,
    /// The client row is archived — per-client writes refuse (409).
    ClientArchived,
    /// The client cannot be ended: its domain is `global` (`clients` empty) or
    /// the other `clients` use it too, or did until they ended.
    DomainShared {
        domain: String,
        clients: Vec<String>,
    },
    /// The domain named to confirm a termination is not the client's.
    ConfirmMismatch,
    /// An ARCHIVED client must not be silently re-registered; carries the
    /// client name for the exact pre-move conflict message.
    ArchivedReregister(String),
    /// The bound profile does not exist (bind fails CLOSED pre-write).
    ProfileNotFound(String),
    /// A DPA field is blank or over [`MAX_DPA_FIELD`]; carries the exact
    /// pre-move message (field named).
    InvalidDpa(String),
    /// The `dpa_terms` JSON document failed to serialize.
    Serialize(String),
    /// The in-tx legal-hold fence of the termination purge fired (an
    /// impossible-after-deferral race); carries the held map for the shared
    /// `409 legal_hold_active` envelope.
    LegalHold(std::collections::HashMap<i64, Vec<String>>),
}

impl std::fmt::Display for RegisterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RegisterError::Database(e) => write!(f, "database error: {e}"),
            RegisterError::InvalidName => write!(
                f,
                "name must be a lowercase domain-safe identifier (\u{2264} 63 chars)"
            ),
            RegisterError::InvalidDomain => write!(f, "domain must be a valid domain name"),
            RegisterError::InvalidJurisdiction => {
                write!(f, "jurisdiction must be a short lowercase country code")
            }
            RegisterError::Duplicate => write!(f, "client already exists"),
            RegisterError::UnknownClient => write!(f, "client not found"),
            RegisterError::ClientArchived => write!(f, "client not active (archived)"),
            RegisterError::DomainShared { domain, clients } if clients.is_empty() => write!(
                f,
                "not ended: domain {domain} holds every record saved without a domain; name it in confirm_domain to take them all"
            ),
            RegisterError::DomainShared { domain, clients } => write!(
                f,
                "not ended: domain {domain} is or was also used by {}, and records do not say whose they are; name it in confirm_domain to take them all",
                clients.join(", ")
            ),
            RegisterError::ConfirmMismatch => {
                write!(f, "confirm_domain is not this client's domain")
            }
            RegisterError::ArchivedReregister(name) => {
                write!(f, "client {name} is archived — re-register refused")
            }
            RegisterError::ProfileNotFound(e) => write!(f, "{e}"),
            RegisterError::InvalidDpa(msg) => write!(f, "{msg}"),
            RegisterError::Serialize(e) => write!(f, "serialize dpa_terms: {e}"),
            RegisterError::LegalHold(held) => write!(f, "legal hold active on {held:?}"),
        }
    }
}

impl From<rusqlite::Error> for RegisterError {
    fn from(e: rusqlite::Error) -> Self {
        RegisterError::Database(e.to_string())
    }
}

/// Validate a `POST /clients` payload before any write. One error per field in order
/// (name → domain → jurisdiction), matching `transfers::validate_register`; reuses the existing validators.
pub(crate) fn validate_new_client(
    name: &str,
    domain: &str,
    jurisdiction: &str,
) -> Result<(), RegisterError> {
    if !crate::storage_layout::is_valid_domain(name) {
        return Err(RegisterError::InvalidName);
    }
    if !crate::storage_layout::is_valid_domain(domain) {
        return Err(RegisterError::InvalidDomain);
    }
    // Same code + message as the DSAR + transfers `jurisdiction` gate.
    if !crate::transfers::is_jurisdiction_code(jurisdiction) {
        return Err(RegisterError::InvalidJurisdiction);
    }
    Ok(())
}

/// Insert a client row in the caller's tx. `name` is the PK, so a duplicate is caught
/// by `ON CONFLICT DO NOTHING` + row-count → [`RegisterError::Duplicate`] (409). Name + jurisdiction
/// land in canonical lowercase (validation is case-insensitive; storage is the vocabulary).
pub(crate) fn register(
    tx: &Transaction,
    name: &str,
    domain: &str,
    jurisdiction: &str,
    profile: Option<&str>,
    now: i64,
) -> Result<(), RegisterError> {
    let changed = tx
        .execute(
            "INSERT OR IGNORE INTO clients(name, domain, jurisdiction, profile, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                name.trim().to_ascii_lowercase(),
                domain.trim().to_ascii_lowercase(),
                jurisdiction.trim().to_ascii_lowercase(),
                profile.map(str::trim),
                now
            ],
        )
        .map_err(RegisterError::from)?;
    if changed == 0 {
        return Err(RegisterError::Duplicate);
    }
    Ok(())
}

/// Trust boundary: DPA terms ride out unredacted (Art 28 evidence), so nothing goes
/// out blank or oversized. Deterministic order; one error per field. The typed
/// [`RegisterError::InvalidDpa`] carries the exact pre-move message; the handler
/// renders the shared `dpa_field_invalid` code.
pub(crate) fn validate_dpa_terms(t: &DpaTerms) -> Result<(), RegisterError> {
    let fields: [(&str, &str); 6] = [
        ("retention_on_termination", &t.retention_on_termination),
        ("deletion_timeline", &t.deletion_timeline),
        ("audit_rights", &t.audit_rights),
        (
            "breach_notification_timeline",
            &t.breach_notification_timeline,
        ),
        (
            "onward_transfer_restriction",
            &t.onward_transfer_restriction,
        ),
        ("sub_sub_processor_list", &t.sub_sub_processor_list),
    ];
    for (name, value) in fields {
        let v = value.trim();
        if v.is_empty() {
            return Err(RegisterError::InvalidDpa(format!(
                "{name} must not be blank"
            )));
        }
        if v.len() > MAX_DPA_FIELD {
            return Err(RegisterError::InvalidDpa(format!(
                "{name} must be at most {MAX_DPA_FIELD} chars"
            )));
        }
    }
    Ok(())
}

/// Write the terms to the client row in the caller's tx (`WHERE name = ?`), returning
/// the affected row count so the handler 404s an unknown client without a second query.
/// The blank/oversize fence is re-asserted here (the fence holds of the FUNCTION).
pub(crate) fn set_dpa_terms(
    tx: &Transaction,
    name: &str,
    terms: &DpaTerms,
) -> Result<usize, RegisterError> {
    validate_dpa_terms(terms)?;
    let json = serde_json::to_string(terms).map_err(|e| RegisterError::Serialize(e.to_string()))?;
    tx.execute(
        "UPDATE clients SET dpa_terms = ?1 WHERE name = ?2",
        rusqlite::params![json, name.trim().to_ascii_lowercase()],
    )
    .map_err(RegisterError::from)
}

/// Audit-chain-preserving termination: flip the client row to `archived` (the
/// WORM-lite posture — nothing is DELETEd, `status` is the only change).
/// `Ok(false)` = already archived (handler maps to 409) or unknown (404).
pub(crate) fn archive(tx: &Transaction, name: &str, now: i64) -> Result<bool, RegisterError> {
    let n = tx
        .execute(
            "UPDATE clients SET status='archived', archived_at=?1 WHERE name=?2 AND status<>'archived'",
            rusqlite::params![now, name.trim().to_ascii_lowercase()],
        )
        .map_err(RegisterError::from)?;
    Ok(n > 0)
}

/// Parse stored DPA-term JSON, `None`-preserving: a client with no terms →
/// `None`, never a panic or a zeroed struct.
fn dpa_terms_of(json: Option<&str>) -> Option<DpaTerms> {
    json.and_then(|s| serde_json::from_str(s).ok())
}

fn client_row(r: &rusqlite::Row) -> rusqlite::Result<Client> {
    let dpa_terms: Option<String> = r.get(4)?;
    Ok(Client {
        name: r.get(0)?,
        domain: r.get(1)?,
        jurisdiction: r.get(2)?,
        profile: r.get(3)?,
        dpa_terms: dpa_terms_of(dpa_terms.as_deref()),
        status: r.get(5)?,
        created_at: r.get(6)?,
        archived_at: r.get(7)?,
    })
}

const CLIENT_SELECT: &str = "SELECT name, domain, jurisdiction, profile, dpa_terms, status, created_at, archived_at FROM clients";

/// The full register, ordered by name (a small operator table — no paging seam
/// yet; the dashboard reads it whole).
pub(crate) fn list(conn: &Connection) -> Result<Vec<Client>, RegisterError> {
    let mut stmt = conn
        .prepare(&format!("{CLIENT_SELECT} ORDER BY name"))
        .map_err(RegisterError::from)?;
    let rows = stmt
        .query_map([], client_row)
        .map_err(RegisterError::from)?;
    Ok(rows.flatten().collect())
}

/// The register as a principal may see it: an unfiltered list for a global
/// admin, or the row-level filter to exactly the granted client-domain(s)
/// (parent verification #7) for a `client-auditor`. The scoping predicate
/// lives HERE — defensive row-scoping in the core, not call-site discipline;
/// the handler's gate (403 on an empty grant set) stays in front of it.
pub(crate) fn list_for_domain_grants(
    conn: &Connection,
    granted: Option<&[String]>,
) -> Result<Vec<Client>, RegisterError> {
    let rows = list(conn)?;
    if let Some(g) = granted {
        Ok(rows
            .into_iter()
            .filter(|c| g.iter().any(|d| d == &c.domain))
            .collect())
    } else {
        Ok(rows)
    }
}

/// Resolve a single client by its PK. `None` → 404 in the handler.
pub(crate) fn by_name(conn: &Connection, name: &str) -> Result<Option<Client>, RegisterError> {
    conn.query_row(
        &format!("{CLIENT_SELECT} WHERE name = ?1"),
        rusqlite::params![name.to_ascii_lowercase()],
        client_row,
    )
    .map(Some)
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(other),
    })
    .map_err(RegisterError::from)
}

/// The per-client delegation seam: by-name resolve + the archived refusal
/// every per-client write path (DSAR, hold, coach, QA queue, termination)
/// shares — 404 unknown, 409 archived, before any domain-pool work. The
/// handler renders both from the typed variants, byte-identical to the
/// pre-move vocabulary.
pub(crate) fn require_active_client(
    conn: &Connection,
    name: &str,
) -> Result<Client, RegisterError> {
    let c = by_name(conn, name)?.ok_or(RegisterError::UnknownClient)?;
    if c.status != "active" {
        return Err(RegisterError::ClientArchived);
    }
    Ok(c)
}

/// The fence before a termination. It takes the client's domain whole, purge
/// and return alike, and a record names its domain but no client. So the domain
/// has to be this client's alone: never registered to another client, and not
/// `global`, where every record saved without a domain lives. A client that has
/// ended counts too, because a return and a legal hold leave its records there.
///
/// A caller that means it names the domain in `confirmed`. The answer is then
/// the other clients on a domain that is not the client's alone, for the audit
/// row, and `None` for one that is.
pub(crate) fn require_own_domain(
    conn: &Connection,
    client: &Client,
    confirmed: Option<&str>,
) -> Result<Option<Vec<String>>, RegisterError> {
    let named = confirmed.map(|d| d.trim().eq_ignore_ascii_case(&client.domain));
    if named == Some(false) {
        return Err(RegisterError::ConfirmMismatch);
    }
    let clients: Vec<String> = conn
        .prepare(
            "SELECT name FROM clients
              WHERE domain = ?1 AND name <> ?2 ORDER BY name",
        )?
        .query_map([&client.domain, &client.name], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if clients.is_empty() && client.domain != "global" {
        return Ok(None);
    }
    if named.is_none() {
        return Err(RegisterError::DomainShared {
            domain: client.domain.clone(),
            clients,
        });
    }
    Ok(Some(clients))
}

/// Composition seam, shared by the handler + CLI.
///
/// 1. The client's domain is made real BEFORE the tx opens
///    (the registry's register step at the handler — the pool authority
///    never crosses this boundary).
/// 2. THIS fn: the archived-refusal, the optional profile bind (fails CLOSED
///    before any client-row write) and the row insert — one caller-owned tx,
///    so a failed bind never leaves a `clients` row or `domain_profiles`
///    bind (atomicity).
///
/// `pool_for`'s note: the GLOBAL connection holding the `clients` (and
/// `domain_profiles`) tables is the caller's borrow.
pub(crate) fn scaffold_and_register(
    tx: &Transaction,
    name: &str,
    domain: &str,
    jurisdiction: &str,
    profile: Option<&str>,
    now: i64,
) -> Result<(), RegisterError> {
    validate_new_client(name, domain, jurisdiction)?;
    if let Some(existing) = by_name(tx, name)? {
        if existing.status != "active" {
            // An ARCHIVED client must not be silently re-registered: the
            // archive is a termination record. Re-activation is an
            // explicit operator action, not a register side effect.
            return Err(RegisterError::ArchivedReregister(name.to_string()));
        }
        return Ok(());
    }
    if let Some(p) = profile {
        crate::profile::bind(tx, domain, Some(p)).map_err(RegisterError::ProfileNotFound)?;
    }
    register(tx, name, domain, jurisdiction, profile, now)
}

/// The supervisor-coach write in the caller's tx: set/clear the `qa_note`
/// and — only when a row matched — emit its audit row INSIDE the same tx
/// (the audit-per-write law; the note content is never stored raw in the
/// audit — only the id + flagged flag). Returns the affected-row count so
/// the handler 404s an unknown proposal. `label` as in [`termination_clause`]:
/// another client's proposal is an unknown one.
pub(crate) fn coach_note(
    tx: &Transaction,
    client_key: &str,
    label: Option<&str>,
    proposal_id: i64,
    note: Option<String>,
    flagged: bool,
) -> Result<usize, RegisterError> {
    let n = tx
        .execute(
            "UPDATE proposals SET qa_note = ?1
              WHERE id = ?2 AND (?3 IS NULL OR domain = ?3)",
            rusqlite::params![note, proposal_id, label],
        )
        .map_err(|e| RegisterError::Database(format!("coach update failed: {e}")))?;
    if n > 0 {
        crate::audit::record(
            tx,
            crate::audit::AuditKind::Client,
            "api",
            &format!("client:{client_key}:coach:{proposal_id}:{flagged}"),
            crate::audit::AuditStatus::Ok,
            "coach",
        );
    }
    Ok(n)
}

/// The contract-end outcome: what the certificate reports about the data
/// phase of the termination (the archive + audit happen separately in the
/// caller's global-DB tx).
#[derive(Debug)]
pub(crate) struct TerminationOutcome {
    pub purged_chunk_count: i64,
    pub held_ids: Vec<i64>,
    pub exported_bundle: Option<String>,
}

/// The per-client termination clause's DATA phase, inside the caller's
/// DOMAIN-DB tx: the ids of the client's records, the hold split (held ids are
/// DEFERRED — never purged, reported on the certificate), then purge
/// ([`crate::service::purge::purge_chunk_ids`], the `dataset` tag riding as
/// the reason) or the return-path export
/// ([`crate::service::dsar::build_export_bundle`]). The archive flip +
/// audit row are the caller's global-DB story (which transaction this runs in
/// stays at the handler: the register's own when the domain shares its store,
/// one on the domain's file when it has one).
///
/// `label` is the client's domain on a store that domains share, and only rows
/// that carry it are the client's. `None` means the store is the client's
/// alone, so all of it is taken whatever a row is labelled. The registry's
/// `shared_label` decides which, at the handler.
pub(crate) fn termination_clause(
    tx: &Transaction,
    subject: &str,
    label: Option<&str>,
    purge: bool,
    now: i64,
    dataset: &str,
) -> Result<TerminationOutcome, RegisterError> {
    let active: Vec<i64> = tx
        .prepare("SELECT id FROM knowledge WHERE ?1 IS NULL OR domain = ?1 ORDER BY id")?
        .query_map([label], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let held_set = crate::legal_hold::active_hold_ids(tx)?;
    let held_ids: Vec<i64> = active
        .iter()
        .filter(|id| held_set.contains(id))
        .copied()
        .collect();
    let free: Vec<i64> = active
        .iter()
        .filter(|id| !held_set.contains(id))
        .copied()
        .collect();
    let (n, bundle) = if purge {
        // The review queue compares a new proposal with the whole store, so
        // another client's pending text can point at one of these records, and
        // the purge deletes whatever does. That text only loses the pointer.
        if let Some(label) = label {
            let mut unlink = tx.prepare(
                "UPDATE proposals SET conflict_with = NULL
                  WHERE conflict_with = ?1 AND domain <> ?2",
            )?;
            for id in &free {
                unlink.execute(rusqlite::params![id, label])?;
            }
        }
        let n =
            crate::service::purge::purge_chunk_ids(tx, &free, now, dataset, None).map_err(|e| {
                match e {
                    crate::service::purge::PurgeError::Database(m) => RegisterError::Database(m),
                    crate::service::purge::PurgeError::LegalHold(held) => {
                        RegisterError::LegalHold(held)
                    }
                }
            })?;
        (n, None)
    } else {
        (
            0,
            Some(
                crate::service::dsar::build_export_bundle(tx, subject, label, &active, &[])
                    .map_err(|e| match e {
                        crate::service::dsar::DsarError::Database(m) => RegisterError::Database(m),
                        crate::service::dsar::DsarError::LegalHold(held) => {
                            RegisterError::LegalHold(held)
                        }
                        other => RegisterError::Database(other.to_string()),
                    })?,
            ),
        )
    };
    Ok(TerminationOutcome {
        purged_chunk_count: n,
        held_ids,
        exported_bundle: bundle,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppState;
    use crate::alert::ChainWatchState;
    use crate::auth::jwks::KeyStore;
    use crate::domain_registry::DomainRegistry;
    use crate::handlers::auth::OptPrincipal;
    use crate::handlers::clients::{
        ClientDsarRequest, ClientEndRequest, ClientHoldRequest, CoachRequest,
        TerminationCertificate as Certificate, client_dsar, client_end, client_hold,
        client_proposals, coach_proposal, get_client, list_clients,
    };
    use crate::http_limit::{ConnectionTracker, RateLimiter};
    use crate::integrity::SnapshotState;
    use axum::Json;
    use axum::extract::{Path, State};
    use axum::http::StatusCode;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE clients(
                name TEXT PRIMARY KEY,
                domain TEXT NOT NULL,
                jurisdiction TEXT NOT NULL,
                profile TEXT,
                dpa_terms TEXT,
                status TEXT NOT NULL DEFAULT 'active',
                created_at INTEGER NOT NULL,
                archived_at INTEGER);",
        )
        .unwrap();
        conn
    }

    fn add_one(conn: &mut Connection) {
        let tx = conn.transaction().unwrap();
        register(&tx, "Acme Corp", "acme", "us", None, 1_000).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn client_register_round_trips_and_lists() {
        let mut conn = db();
        add_one(&mut conn);
        let rows = list(&conn).unwrap();
        assert_eq!(rows.len(), 1);
        // Canonical lowercase name + jurisdiction stored, per the plan.
        assert_eq!(rows[0].name, "acme corp");
        assert_eq!(rows[0].status, "active");
        assert_eq!(rows[0].created_at, 1_000);
        assert!(rows[0].archived_at.is_none());
        let one = by_name(&conn, "ACME CORP").unwrap().unwrap();
        assert_eq!(one.domain, "acme");
        assert_eq!(one.jurisdiction, "us");
    }

    #[test]
    fn validate_new_client_rejects_bad_name_and_jurisdiction() {
        assert!(validate_new_client("acme", "acme", "us").is_ok());
        assert!(validate_new_client("", "acme", "us").is_err());
        assert!(
            validate_new_client("ACME", "acme", "us").is_err(),
            "uppercase"
        );
        assert!(
            validate_new_client("..", "acme", "us").is_err(),
            "path-safe"
        );
        assert!(validate_new_client("acme", "bad domain", "us").is_err());
        assert!(
            validate_new_client("acme", "acme", "US").is_ok(),
            "case-insensitive code (like transfers)"
        );
        assert!(validate_new_client("acme", "acme", "not a code").is_err());
        assert!(validate_new_client("acme", "acme", "").is_err());
    }

    #[test]
    fn register_conflicts_on_duplicate_and_by_name_absent_is_none() {
        let mut conn = db();
        add_one(&mut conn);
        let tx = conn.transaction().unwrap();
        let dup = register(&tx, "acme corp", "acme", "us", None, 2_000);
        let err = dup.expect_err("duplicate must conflict");
        assert!(
            matches!(err, RegisterError::Duplicate),
            "handler maps conflict → 409, got: {err:?}"
        );
        tx.commit().unwrap();
        assert!(by_name(&conn, "no-such-client").unwrap().is_none());
    }

    /// Build a real multi-db registry (temp dir, migration-seeded global DB)
    /// so the scaffold seam exercises the actual `pool_for` creation step
    /// (the registry half that stays at the caller).
    fn registry() -> (
        tempfile::TempDir,
        crate::Pool,
        crate::domain_registry::DomainRegistry,
    ) {
        crate::register_sqlite_vec::register_sqlite_vec();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("brain.db");
        let mgr = crate::pool::SqliteConnectionManager::file(&path);
        let global: crate::Pool = r2d2::Pool::builder().build(mgr).expect("global pool");
        crate::migration::run_migration(
            &mut global.get().unwrap(),
            crate::config::DB_MMAP_SIZE_MIB,
        )
        .expect("migration seeds profiles + clients");
        let reg = crate::domain_registry::DomainRegistry::new(global.clone(), &path, true);
        (dir, global, reg)
    }

    /// The split composition: the registry scaffold (pool authority — stays
    /// at the caller) + the core's in-tx story.
    fn scaffold_via(
        reg: &DomainRegistry,
        global: &crate::Pool,
        name: &str,
        domain: &str,
        jurisdiction: &str,
        profile: Option<&str>,
        now: i64,
    ) -> Result<(), RegisterError> {
        reg.register(domain)
            .map_err(|e| RegisterError::Database(e.to_string()))?;
        let mut conn = global.get().unwrap();
        let tx = conn.transaction().unwrap();
        let out = scaffold_and_register(&tx, name, domain, jurisdiction, profile, now);
        if out.is_ok() {
            tx.commit().unwrap();
        }
        out
    }

    #[test]
    fn create_domain_scaffolding_is_idempotent_and_binds_profile() {
        crate::register_sqlite_vec::register_sqlite_vec();
        let (_dir, global, reg) = registry();
        scaffold_via(
            &reg,
            &global,
            "acme",
            "acme",
            "us",
            Some("health-hipaa"),
            1_000,
        )
        .unwrap();
        scaffold_via(
            &reg,
            &global,
            "acme",
            "acme",
            "us",
            Some("health-hipaa"),
            2_000,
        )
        .expect("second compose (same domain) must not error");
        let conn = global.get().unwrap();
        let rows = list(&conn).unwrap();
        assert_eq!(rows.len(), 1, "one client row across two composes");
        let bound: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM domain_profiles WHERE domain = 'acme'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bound, 1, "exactly one profile bind for the domain");
        drop(conn);
        let domain_conn = reg.register("acme").unwrap().get().unwrap();
        let knowledge: i64 = domain_conn
            .query_row("SELECT COUNT(*) FROM knowledge", [], |r| r.get(0))
            .unwrap();
        assert_eq!(knowledge, 0, "client domain DB was scaffolded by register");
    }

    #[test]
    fn create_domain_bad_profile_fails_closed_no_client_row() {
        crate::register_sqlite_vec::register_sqlite_vec();
        let (_dir, global, reg) = registry();
        let err = scaffold_via(
            &reg,
            &global,
            "acme",
            "acme",
            "us",
            Some("no-such-profile"),
            1_000,
        )
        .unwrap_err();
        assert!(
            matches!(err, RegisterError::ProfileNotFound(_)),
            "unknown profile closes the write, got: {err:?}"
        );
        let conn = global.get().unwrap();
        assert!(
            by_name(&conn, "acme").unwrap().is_none(),
            "tx atomicity: no clients row after a failed bind"
        );
        let bound: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM domain_profiles WHERE domain = 'acme'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bound, 0, "no domain_profiles bind persists on failure");
    }

    #[test]
    fn archive_is_idempotent_and_unknown_is_false() {
        let mut conn = db();
        add_one(&mut conn);
        let tx = conn.transaction().unwrap();
        assert!(
            archive(&tx, "acme corp", 5_000).unwrap(),
            "active → archived"
        );
        assert!(
            !archive(&tx, "acme corp", 6_000).unwrap(),
            "second archive is a no-op (idempotent)"
        );
        assert!(
            !archive(&tx, "no-such-client", 6_000).unwrap(),
            "unknown client affects zero rows"
        );
        tx.commit().unwrap();
        let one = by_name(&conn, "acme corp").unwrap().unwrap();
        assert_eq!(one.status, "archived");
        assert_eq!(one.archived_at, Some(5_000), "first archive stamps 5000");
    }

    #[test]
    fn dpa_terms_round_trip_and_list() {
        let mut conn = db();
        add_one(&mut conn);
        let terms = DpaTerms {
            retention_on_termination: "purge".into(),
            deletion_timeline: "within 30 days of end".into(),
            audit_rights: "annual + on request".into(),
            breach_notification_timeline: "within 72h".into(),
            onward_transfer_restriction: "no onward transfer".into(),
            sub_sub_processor_list: "none".into(),
        };
        let tx = conn.transaction().unwrap();
        let n = set_dpa_terms(&tx, "acme corp", &terms).unwrap();
        assert_eq!(n, 1, "known client updates one row");
        tx.commit().unwrap();
        let one = by_name(&conn, "acme corp").unwrap().unwrap();
        assert_eq!(one.dpa_terms.as_ref().unwrap(), &terms);
        let listed = list(&conn).unwrap();
        assert_eq!(
            listed[0].dpa_terms.as_ref().unwrap(),
            &terms,
            "list carries the parsed terms"
        );
        assert_eq!(one.status, "active");
    }

    #[test]
    fn validate_dpa_terms_rejects_blank_and_too_long() {
        let good = DpaTerms {
            retention_on_termination: "purge".into(),
            deletion_timeline: "within 30 days".into(),
            audit_rights: "annual".into(),
            breach_notification_timeline: "72h".into(),
            onward_transfer_restriction: "none".into(),
            sub_sub_processor_list: "none".into(),
        };
        assert!(validate_dpa_terms(&good).is_ok());
        let mut blank = good.clone();
        blank.audit_rights = "  ".into();
        let err = validate_dpa_terms(&blank).unwrap_err();
        assert!(matches!(err, RegisterError::InvalidDpa(_)));
        assert!(
            err.to_string().contains("audit_rights"),
            "error names the offending field"
        );
        let mut long = good.clone();
        long.onward_transfer_restriction = "x".repeat(MAX_DPA_FIELD + 1);
        assert!(validate_dpa_terms(&long).is_err());
    }

    #[test]
    fn set_dpa_terms_unknown_client_returns_zero() {
        let mut conn = db();
        add_one(&mut conn);
        let terms = DpaTerms {
            retention_on_termination: "purge".into(),
            deletion_timeline: "30d".into(),
            audit_rights: "annual".into(),
            breach_notification_timeline: "72h".into(),
            onward_transfer_restriction: "none".into(),
            sub_sub_processor_list: "none".into(),
        };
        let tx = conn.transaction().unwrap();
        let n = set_dpa_terms(&tx, "no-such-client", &terms).unwrap();
        assert_eq!(n, 0, "unknown client affects zero rows (handler 404s)");
        tx.commit().unwrap();
        assert!(by_name(&conn, "no-such-client").unwrap().is_none());
    }

    // ── the per-client delegation seams, driven through the handler fns ──
    // (the pre-move handlers/clients.rs pins, repointed verbatim — the
    // handler fns are the same call surface the routes bind.)

    fn app_state(dir: &tempfile::TempDir) -> std::sync::Arc<AppState> {
        app_state_with(dir, true, 4)
    }

    // The shared static embedder is loaded once and reused across tests: many
    // parallel tests each building a fresh model2vec instance raced on huggingface's
    // file-based cache lock ("Lock acquisition failed") under a cold CI cache.
    static TEST_EMBEDDER: std::sync::OnceLock<std::sync::Arc<dyn crate::embed::Embedder>> =
        std::sync::OnceLock::new();

    fn app_state_with(
        dir: &tempfile::TempDir,
        multi_db: bool,
        max_size: u32,
    ) -> std::sync::Arc<AppState> {
        crate::register_sqlite_vec::register_sqlite_vec();
        let path = dir.path().join("brain.db");
        let mgr = crate::pool::SqliteConnectionManager::file(&path);
        let pool: crate::Pool = r2d2::Pool::builder()
            .max_size(max_size)
            .build(mgr)
            .expect("pool");
        crate::migration::run_migration(&mut pool.get().unwrap(), crate::config::DB_MMAP_SIZE_MIB)
            .expect("migration");
        let model: std::sync::Arc<dyn crate::embed::Embedder> = TEST_EMBEDDER
            .get_or_init(|| {
                std::sync::Arc::new(
                    crate::embed::StaticEmbedder::new(crate::config::MODEL_ID).expect("model"),
                )
            })
            .clone();
        std::sync::Arc::new(AppState {
            token_store: crate::auth::TokenStore::new(),
            jwt_middleware_state: std::sync::Arc::new(
                crate::server::router::auth::JwtMiddlewareState::opaque_for_tests(
                    pool.clone(),
                    path.clone(),
                ),
            ),
            cors: tower_http::cors::CorsLayer::new(),
            chat_answer_cache: std::sync::Arc::new(
                crate::service::chat_answer_cache::ChatAnswerCache::new(),
            ),
            durability: Default::default(),
            loom: Default::default(),
            model,
            registry: DomainRegistry::new(pool.clone(), &path, multi_db),
            pool,
            db_path: path.clone(),
            connection_tracker: std::sync::Arc::new(ConnectionTracker::new()),
            rate_limiter: std::sync::Arc::new(RateLimiter::new()),
            snapshot: SnapshotState::default(),
            audit_chain_cache: std::sync::Arc::new(std::sync::Mutex::new(None)),
            auth_mode: crate::auth::AuthMode::Opaque,
            key_store: KeyStore::load(std::path::Path::new("/nonexistent"))
                .expect("empty key store"),
            revocation_cache: std::sync::Arc::new(crate::auth::revocation::RevocationCache::new()),
            jwt_issuer: String::new(),
            jwt_audience: String::new(),
            oidc_config: crate::handlers::well_known::OidcConfig::unconfigured(),
            ump_events: tokio::sync::broadcast::channel(crate::config::UMP_EVENT_BUFFER).0,
            alert_events: tokio::sync::broadcast::channel(crate::config::ALERT_EVENT_BUFFER).0,
            job_events: tokio::sync::broadcast::channel(crate::config::JOB_EVENT_BUFFER).0,
            alert_seq: std::sync::atomic::AtomicU64::new(0),
            chain_watch: ChainWatchState::default(),
            concurrency: &crate::concurrency::CONCURRENCY,
        })
    }

    fn register_client(state: &AppState, name: &str, domain: &str, jurisdiction: &str) {
        // The split composition: registry scaffold (pool authority) + the
        // core's in-tx story.
        state.registry.register(domain).expect("domain scaffold");
        let mut conn = state.pool.get().expect("global conn");
        let tx = conn.transaction().unwrap();
        scaffold_and_register(&tx, name, domain, jurisdiction, None, 1_000)
            .expect("register client");
        tx.commit().unwrap();
    }

    fn seed_subject(state: &AppState, domain: &str, owner: &str) {
        // registered-only; `register` is idempotent.
        let pool = state.registry.register(domain).expect("domain pool");
        pool.get()
            .unwrap()
            .execute(
                "INSERT INTO knowledge(content, content_hash, owner) VALUES ('data', 'h', ?1)",
                rusqlite::params![owner],
            )
            .expect("seed subject row");
    }

    fn count_knowledge(state: &AppState, domain: &str) -> i64 {
        state
            .registry
            .register(domain)
            .unwrap()
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM knowledge", [], |r| r.get(0))
            .unwrap_or(0)
    }

    #[tokio::test]
    async fn per_client_dsar_scoped_to_domain() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "beta", "beta-eu", "eu");
        register_client(&state, "acme", "acme-us", "us");
        seed_subject(&state, "beta-eu", "alice@beta");
        seed_subject(&state, "acme-us", "alice@beta");

        let resp = client_dsar(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("beta".to_string()),
            Json(ClientDsarRequest {
                subject: "alice@beta".to_string(),
                action: "purge".to_string(),
                dry_run: false,
                subject_exact: false,
            }),
        )
        .await
        .expect("dsar runs");
        assert_eq!(resp.status, "completed");
        assert_eq!(resp.jurisdiction.as_deref(), Some("eu"));
        assert_eq!(resp.deadline, resp.created_at + 30 * 86400);
        assert!(resp.rights.contains(&"objection"));
        assert!(resp.certificate.is_some(), "certificate present");
        assert_eq!(
            count_knowledge(&state, "beta-eu"),
            0,
            "beta-eu fully purged"
        );
        assert_eq!(
            count_knowledge(&state, "acme-us"),
            1,
            "acme-us untouched (domain isolation)"
        );
    }

    #[tokio::test]
    async fn per_client_dsar_unknown_or_archived_client_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let req = Json(ClientDsarRequest {
            subject: "s".to_string(),
            action: "purge".to_string(),
            dry_run: true,
            subject_exact: false,
        });
        let err = client_dsar(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("nope".to_string()),
            req,
        )
        .await
        .expect_err("unknown client 404s");
        assert_eq!(err.status, StatusCode::NOT_FOUND);

        register_client(&state, "beta", "beta-eu", "eu");
        state
            .pool
            .get()
            .unwrap()
            .execute("UPDATE clients SET status='archived' WHERE name='beta'", [])
            .expect("archive");
        let err = client_dsar(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("beta".to_string()),
            Json(ClientDsarRequest {
                subject: "s".to_string(),
                action: "purge".to_string(),
                dry_run: true,
                subject_exact: false,
            }),
        )
        .await
        .expect_err("archived client 409s");
        assert_eq!(err.status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn legal_hold_per_client_isolates_domains() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "beta", "beta-eu", "eu");
        register_client(&state, "acme", "acme-us", "us");
        let id_beta = {
            let pool = state.registry.register("beta-eu").unwrap();
            let conn = pool.get().unwrap();
            conn.execute(
                "INSERT INTO knowledge(content, content_hash, owner) VALUES ('data','h','alice')",
                [],
            )
            .expect("seed beta row");
            conn.query_row("SELECT MAX(id) FROM knowledge", [], |r| r.get(0))
                .unwrap()
        };
        let id_acme = {
            let pool = state.registry.register("acme-us").unwrap();
            let conn = pool.get().unwrap();
            conn.execute(
                "INSERT INTO knowledge(content, content_hash, owner) VALUES ('data','h','alice')",
                [],
            )
            .expect("seed acme row");
            conn.query_row("SELECT MAX(id) FROM knowledge", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(
            id_beta, id_acme,
            "identical autoincrement ids across domains"
        );

        let resp = client_hold(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("acme".to_string()),
            Json(ClientHoldRequest {
                ids: vec![id_acme],
                reason: "case 2026-118".to_string(),
            }),
        )
        .await
        .expect("hold lands on acme's domain");
        assert_eq!(resp.held, 1);

        let acme_held = {
            let conn = state.registry.register("acme-us").unwrap().get().unwrap();
            crate::legal_hold::active_hold_ids(&conn).unwrap()
        };
        assert!(acme_held.contains(&id_acme), "acme's id is held in acme-us");
        let beta_held = {
            let conn = state.registry.register("beta-eu").unwrap().get().unwrap();
            crate::legal_hold::active_hold_ids(&conn).unwrap()
        };
        assert!(
            !beta_held.contains(&id_beta),
            "beta's identical-id row is NOT held (isolation)"
        );
        assert!(
            acme_held != beta_held,
            "the held sets must differ across domains"
        );
    }

    #[tokio::test]
    async fn client_hold_unknown_or_archived_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let body = Json(ClientHoldRequest {
            ids: vec![1],
            reason: "case".to_string(),
        });
        let err = client_hold(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("nope".to_string()),
            body,
        )
        .await
        .expect_err("unknown client 404s");
        assert_eq!(err.status, StatusCode::NOT_FOUND);

        register_client(&state, "beta", "beta-eu", "eu");
        state
            .pool
            .get()
            .unwrap()
            .execute("UPDATE clients SET status='archived' WHERE name='beta'", [])
            .expect("archive");
        let err = client_hold(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("beta".to_string()),
            Json(ClientHoldRequest {
                ids: vec![1],
                reason: "case".to_string(),
            }),
        )
        .await
        .expect_err("archived client 409s");
        assert_eq!(err.status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn per_client_dsar_shim_single_pool_no_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state_with(&dir, false, 1);
        register_client(&state, "beta", "beta", "eu");
        seed_subject(&state, "global", "alice@beta");

        let resp = client_dsar(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("beta".to_string()),
            Json(ClientDsarRequest {
                subject: "alice@beta".to_string(),
                action: "purge".to_string(),
                dry_run: false,
                subject_exact: false,
            }),
        )
        .await
        .expect("shim dsar completes (no pool deadlock)");
        assert_eq!(resp.status, "completed");
        assert!(resp.certificate.is_some());
        assert_eq!(count_knowledge(&state, "global"), 0, "shim subject purged");
        let cert: Option<String> = state
            .pool
            .get()
            .unwrap()
            .query_row("SELECT certificate FROM dsar_requests LIMIT 1", [], |r| {
                r.get(0)
            })
            .expect("ledger row");
        assert!(
            cert.is_some() && cert.unwrap().contains("\"jurisdiction\":\"eu\""),
            "certificate backfilled with the client's jurisdiction"
        );
    }

    fn seed_rows(state: &AppState, domain: &str, n: i64) -> Vec<i64> {
        let pool = state.registry.register(domain).unwrap();
        let conn = pool.get().unwrap();
        let mut ids = Vec::new();
        for i in 0..n {
            conn.execute(
                "INSERT INTO knowledge(content, content_hash, owner) VALUES (?1, ?2, 'o')",
                rusqlite::params![format!("data-{i}"), format!("h{i}")],
            )
            .expect("seed row");
            ids.push(conn.last_insert_rowid());
        }
        ids
    }

    fn set_client_dpa_direct(state: &AppState, name: &str, retention: &str) {
        let terms = DpaTerms {
            retention_on_termination: retention.into(),
            deletion_timeline: "30d".into(),
            audit_rights: "annual".into(),
            breach_notification_timeline: "72h".into(),
            onward_transfer_restriction: "none".into(),
            sub_sub_processor_list: "none".into(),
        };
        let mut conn = state.pool.get().unwrap();
        let tx = conn.transaction().unwrap();
        set_dpa_terms(&tx, name, &terms).unwrap();
        tx.commit().unwrap();
    }

    #[tokio::test]
    async fn client_end_runs_termination_clause() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "acme", "acme-us", "us");
        set_client_dpa_direct(&state, "acme", "purge");
        seed_rows(&state, "acme-us", 2);

        let resp = client_end(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("acme".to_string()),
            Json(ClientEndRequest {
                purge_opt: None,
                dataset: "termination".to_string(),
                confirm_domain: None,
            }),
        )
        .await
        .expect("end follows the DPA purge policy");
        assert_eq!(resp.policy, "purge");
        assert_eq!(resp.purged_chunk_count, 2);
        assert!(resp.exported_bundle.is_none());
        assert!(resp.chain_head.is_some());
        assert_eq!(count_knowledge(&state, "acme-us"), 0);
        let c = by_name(&state.pool.get().unwrap(), "acme")
            .unwrap()
            .unwrap();
        assert_eq!(c.status, "archived");
        assert_eq!(c.archived_at, Some(resp.archived_at));
    }

    #[tokio::test]
    async fn client_end_return_exports_and_archives_no_purge() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "acme", "acme-us", "us");
        set_client_dpa_direct(&state, "acme", "return");
        seed_rows(&state, "acme-us", 2);

        let resp = client_end(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("acme".to_string()),
            Json(ClientEndRequest {
                purge_opt: Some(false),
                dataset: "termination".to_string(),
                confirm_domain: None,
            }),
        )
        .await
        .expect("return policy exports without purging");
        assert_eq!(resp.policy, "return");
        assert_eq!(resp.purged_chunk_count, 0);
        let bundle = resp.exported_bundle.as_deref().expect("bundle present");
        let v: serde_json::Value = serde_json::from_str(bundle).unwrap();
        assert_eq!(v["subject"].as_str(), Some("acme"));
        assert_eq!(v["knowledge"].as_array().unwrap().len(), 2);
        assert_eq!(count_knowledge(&state, "acme-us"), 2, "no purge on return");
        assert_eq!(
            by_name(&state.pool.get().unwrap(), "acme")
                .unwrap()
                .unwrap()
                .status,
            "archived"
        );
    }

    #[tokio::test]
    async fn client_end_defers_held_ids_and_archive_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "acme", "acme-us", "us");
        let ids = seed_rows(&state, "acme-us", 2);
        let pool = state.registry.register("acme-us").unwrap();
        let conn = pool.get().unwrap();
        conn.execute(
            "INSERT INTO legal_holds(knowledge_id, reason, held_by, held_at)
             VALUES (?1, 'case-42', 'test', 1)",
            rusqlite::params![ids[1]],
        )
        .expect("hold the second row");

        let resp = client_end(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("acme".to_string()),
            Json(ClientEndRequest {
                purge_opt: Some(true),
                dataset: "termination".to_string(),
                confirm_domain: None,
            }),
        )
        .await
        .expect("purge terminates");
        assert_eq!(resp.purged_chunk_count, 1, "only the free row purged");
        assert_eq!(
            resp.held_ids,
            vec![ids[1]],
            "held id deferred on the certificate, never purged"
        );
        assert_eq!(count_knowledge(&state, "acme-us"), 1, "held row survives");

        let err = client_end(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("acme".to_string()),
            Json(ClientEndRequest {
                purge_opt: Some(true),
                dataset: "termination".to_string(),
                confirm_domain: None,
            }),
        )
        .await
        .expect_err("already-archived client 409s");
        assert_eq!(err.status, StatusCode::CONFLICT);
    }

    /// `n` records that carry their domain's label, as every ingest path writes
    /// them. On a shared store the label is all that tells two clients apart.
    fn seed_labelled(state: &AppState, domain: &str, n: i64) -> Vec<i64> {
        let conn = state.registry.register(domain).unwrap().get().unwrap();
        (0..n)
            .map(|i| {
                conn.execute(
                    "INSERT INTO knowledge(content, content_hash, owner, domain)
                     VALUES (?1, ?1, 'o', ?2)",
                    rusqlite::params![format!("{domain}-{i}"), domain],
                )
                .expect("seed row");
                conn.last_insert_rowid()
            })
            .collect()
    }

    /// Every record id in the store that serves `domain`.
    fn ids_left(state: &AppState, domain: &str) -> Vec<i64> {
        let conn = state.registry.register(domain).unwrap().get().unwrap();
        conn.prepare("SELECT id FROM knowledge ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    async fn end(state: &std::sync::Arc<AppState>, name: &str, purge: Option<bool>) -> Certificate {
        client_end(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path(name.to_string()),
            Json(ClientEndRequest {
                purge_opt: purge,
                dataset: "termination".to_string(),
                confirm_domain: None,
            }),
        )
        .await
        .expect("the client ends")
        .0
    }

    /// Ending a client on a shared store erased every record in it that no
    /// legal hold froze, whichever client it belonged to.
    #[tokio::test]
    async fn ending_a_client_on_a_shared_store_purges_only_its_own_records() {
        let dir = tempfile::tempdir().unwrap();
        // One connection: the domain step must hand it back before the archive.
        let state = app_state_with(&dir, false, 1);
        register_client(&state, "acme", "acme-us", "us");
        register_client(&state, "beta", "beta-eu", "eu");
        register_client(&state, "empty", "empty-de", "de");
        let global = seed_labelled(&state, "global", 1);
        let acme = seed_labelled(&state, "acme-us", 2);
        let beta = seed_labelled(&state, "beta-eu", 3);

        let cert = end(&state, "empty", Some(true)).await;
        assert_eq!(cert.purged_chunk_count, 0, "it had no records of its own");
        assert_eq!(
            ids_left(&state, "global"),
            [global.clone(), acme.clone(), beta.clone()].concat(),
            "nobody else's record went"
        );

        // The same when the terms ask for the purge and the body does not.
        set_client_dpa_direct(&state, "acme", "purge");
        let cert = end(&state, "acme", None).await;
        assert_eq!(cert.policy, "purge");
        assert_eq!(cert.purged_chunk_count, 2, "the client's own records");
        assert_eq!(
            ids_left(&state, "global"),
            [global, beta].concat(),
            "the client's records are gone, the others stay"
        );
        let conn = state.pool.get().unwrap();
        let tombstones: Vec<i64> = conn
            .prepare("SELECT knowledge_id FROM tombstones ORDER BY knowledge_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(tombstones, acme, "the registry names only what was erased");
    }

    #[tokio::test]
    async fn ending_a_client_on_a_shared_store_reports_only_its_own_held_records() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state_with(&dir, false, 1);
        register_client(&state, "acme", "acme-us", "us");
        let acme = seed_labelled(&state, "acme-us", 2);
        let beta = seed_labelled(&state, "beta-eu", 2);
        {
            let conn = state.pool.get().unwrap();
            for id in [acme[1], beta[0]] {
                conn.execute(
                    "INSERT INTO legal_holds(knowledge_id, reason, held_by, held_at)
                     VALUES (?1, 'case-42', 'test', 1)",
                    [id],
                )
                .expect("hold");
            }
        }

        let cert = end(&state, "acme", Some(true)).await;
        assert_eq!(cert.purged_chunk_count, 1);
        assert_eq!(cert.held_ids, vec![acme[1]], "another client's hold leaked");
        assert_eq!(
            ids_left(&state, "global"),
            [vec![acme[1]], beta].concat(),
            "the held record and the other client's stay"
        );
    }

    /// The review queue compares a new proposal with the whole store, so another
    /// client's pending text can point at a record this client owns. The purge
    /// deletes whatever points at a record, and took that text with it.
    #[tokio::test]
    async fn ending_a_client_on_a_shared_store_keeps_another_clients_pending_proposal() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state_with(&dir, false, 1);
        register_client(&state, "acme", "acme-us", "us");
        let acme = seed_labelled(&state, "acme-us", 1);
        for domain in ["acme-us", "beta-eu"] {
            let conn = state.pool.get().unwrap();
            conn.execute(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at, owner,
                                       domain, conflict_with)
                 VALUES ('fact', ?1, 0.9, 0.5, 0, 'agent-1', ?1, ?2)",
                rusqlite::params![domain, acme[0]],
            )
            .expect("proposal");
        }

        let cert = end(&state, "acme", Some(true)).await;
        assert_eq!(cert.purged_chunk_count, 1);
        let conn = state.pool.get().unwrap();
        let left: Vec<(String, Option<i64>)> = conn
            .prepare("SELECT content, conflict_with FROM proposals ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            left,
            [("beta-eu".to_string(), None)],
            "another client's pending text stays and points at nothing erased"
        );
    }

    /// Two channel notes name the client, one of them in another domain.
    fn seed_notes_naming(state: &AppState, name: &str, domain: &str, other: &str) {
        let conn = state.registry.register(domain).unwrap().get().unwrap();
        for (run, domain) in [(1, domain), (2, other)] {
            conn.execute(
                "INSERT INTO workflow_runs(id, domain, kind, state_json, status, created_at, updated_at)
                 VALUES (?1, ?2, 'interview', '{}', 'active', 1, 1)",
                rusqlite::params![run, domain],
            )
            .expect("run");
            conn.execute(
                "INSERT INTO case_notes(domain, run_id, author, kind, content, created_at)
                 VALUES (?1, ?2, ?3, 'note', ?1, 1)",
                rusqlite::params![domain, run, name],
            )
            .expect("note");
        }
    }

    fn bundled(cert: &Certificate, list: &str) -> Vec<String> {
        let bundle = cert.exported_bundle.as_deref().expect("a return bundle");
        let v: serde_json::Value = serde_json::from_str(bundle).unwrap();
        v[list]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["content"].as_str().unwrap().to_string())
            .collect()
    }

    #[tokio::test]
    async fn the_return_bundle_of_a_shared_store_holds_only_the_clients_records() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state_with(&dir, false, 1);
        register_client(&state, "acme", "acme-us", "us");
        seed_labelled(&state, "global", 1);
        seed_labelled(&state, "acme-us", 2);
        seed_labelled(&state, "beta-eu", 2);
        seed_notes_naming(&state, "acme", "acme-us", "beta-eu");

        let cert = end(&state, "acme", None).await;
        assert_eq!(cert.policy, "return");
        assert_eq!(bundled(&cert, "knowledge"), ["acme-us-0", "acme-us-1"]);
        assert_eq!(bundled(&cert, "channel_notes"), ["acme-us"]);
        assert_eq!(
            ids_left(&state, "global").len(),
            5,
            "a return erases nothing"
        );
    }

    /// A store of its own is the client's whole, whatever label a row carries.
    #[tokio::test]
    async fn a_store_per_domain_ends_whole_and_touches_no_other_file() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "acme", "acme-us", "us");
        register_client(&state, "beta", "beta-eu", "eu");
        seed_rows(&state, "acme-us", 1);
        seed_labelled(&state, "acme-us", 1);
        seed_notes_naming(&state, "acme", "acme-us", "global");
        let beta = seed_labelled(&state, "beta-eu", 2);

        let cert = end(&state, "acme", None).await;
        assert_eq!(bundled(&cert, "knowledge"), ["data-0", "acme-us-0"]);
        assert_eq!(bundled(&cert, "channel_notes"), ["acme-us", "global"]);

        register_client(&state, "second", "acme-us", "us");
        let cert = end_naming(&state, "second", true, "acme-us").await.unwrap();
        assert_eq!(cert.purged_chunk_count, 2);
        assert!(ids_left(&state, "acme-us").is_empty());
        assert_eq!(ids_left(&state, "beta-eu"), beta);
    }

    /// `global` never gets a file of its own. Its store is the one every
    /// domain shared before `BRAIN_MULTI_DB` was turned on, and turning it on
    /// moves no rows, so other domains' records can still be in it. The route
    /// refuses a client on `global`; the clause under it keeps to the label.
    #[tokio::test]
    async fn the_clause_on_global_spares_the_rows_other_domains_left_there() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        seed_labelled(&state, "global", 2);
        let mut conn = state.pool.get().unwrap();
        let left_behind: i64 = conn
            .query_row(
                "INSERT INTO knowledge(content, content_hash, owner, domain)
                 VALUES ('old', 'old', 'o', 'beta-eu') RETURNING id",
                [],
                |r| r.get(0),
            )
            .unwrap();

        let tx = conn.transaction().unwrap();
        let label = state.registry.shared_label("global");
        let out = termination_clause(&tx, "house", label, true, 1, "termination").unwrap();
        tx.commit().unwrap();
        drop(conn);
        assert_eq!(out.purged_chunk_count, 2);
        assert_eq!(ids_left(&state, "global"), [left_behind]);
    }

    /// Asks to end `name` both ways and expects both refused with nothing done.
    async fn refused(state: &std::sync::Arc<AppState>, name: &str, domain: &str) -> String {
        let before = ids_left(state, domain);
        let mut told = String::new();
        for purge in [true, false] {
            let err = client_end(
                State(state.clone()),
                OptPrincipal(None),
                Path(name.to_string()),
                Json(ClientEndRequest {
                    purge_opt: Some(purge),
                    dataset: "termination".to_string(),
                    confirm_domain: None,
                }),
            )
            .await
            .map(drop)
            .expect_err("the domain is not this client's alone");
            assert_eq!(err.status, StatusCode::CONFLICT);
            assert_eq!(err.inner.code, "client_domain_shared");
            told = err.inner.message;
        }
        assert_eq!(ids_left(state, domain), before, "a refusal erases nothing");
        let conn = state.pool.get().unwrap();
        let client = by_name(&conn, name).unwrap().unwrap();
        assert_eq!(client.status, "active", "a refusal archives nothing");
        told
    }

    /// A record names its domain and no client, so ending one of two clients on
    /// a domain erased, or handed over, the records of both.
    #[tokio::test]
    async fn a_client_is_not_ended_while_another_uses_its_domain() {
        for multi_db in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = app_state_with(&dir, multi_db, 1);
            register_client(&state, "one", "shared-us", "us");
            register_client(&state, "two", "shared-us", "us");
            register_client(&state, "solo", "solo-eu", "eu");
            seed_labelled(&state, "shared-us", 2);
            seed_labelled(&state, "solo-eu", 1);

            let told = refused(&state, "one", "shared-us").await;
            assert!(told.contains("two"), "it names the other client: {told}");
            assert!(!told.contains("solo"), "and nobody else: {told}");
            refused(&state, "two", "shared-us").await;

            let cert = end(&state, "solo", Some(true)).await;
            assert_eq!(cert.purged_chunk_count, 1, "a domain of its own still ends");
        }
    }

    /// A return leaves the records where they are. The next client registered on
    /// that domain got them in its own bundle, or had them erased as its own.
    #[tokio::test]
    async fn a_client_is_not_ended_on_the_domain_of_one_that_was() {
        for multi_db in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = app_state_with(&dir, multi_db, 1);
            register_client(&state, "gone", "once-us", "us");
            seed_labelled(&state, "once-us", 2);
            let cert = end(&state, "gone", Some(false)).await;
            assert_eq!(cert.policy, "return");

            register_client(&state, "next", "once-us", "us");
            let told = refused(&state, "next", "once-us").await;
            assert!(told.contains("gone"), "it names the ended client: {told}");

            let cert = end_naming(&state, "next", true, "once-us").await.unwrap();
            assert_eq!(cert.purged_chunk_count, 2);
        }
    }

    async fn purge_unnamed(
        state: &std::sync::Arc<AppState>,
        name: &str,
    ) -> Result<Certificate, crate::handlers::HandlerError> {
        client_end(
            State(state.clone()),
            OptPrincipal(None),
            Path(name.to_string()),
            Json(ClientEndRequest {
                purge_opt: Some(true),
                dataset: "termination".to_string(),
                confirm_domain: None,
            }),
        )
        .await
        .map(|cert| cert.0)
    }

    /// The check read the register first and the erasure ran later, so a client
    /// registered on the domain in between lost its records with the other's.
    #[tokio::test]
    async fn a_client_registered_while_another_ends_keeps_its_records() {
        for multi_db in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = app_state_with(&dir, multi_db, 4);
            register_client(&state, "one", "shared-us", "us");
            let ids = seed_labelled(&state, "shared-us", 2);

            let mut conn = state.pool.get().unwrap();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            scaffold_and_register(&tx, "two", "shared-us", "us", None, 1_000).unwrap();
            let ending = tokio::spawn({
                let state = state.clone();
                async move { purge_unnamed(&state, "one").await }
            });
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            tx.commit().unwrap();

            let err = ending.await.unwrap().map(drop).expect_err("two is on it");
            assert_eq!(err.inner.code, "client_domain_shared");
            assert_eq!(ids_left(&state, "shared-us"), ids);
        }
    }

    /// With a store per domain the erasure locks another file than the register.
    #[tokio::test]
    async fn nobody_registers_while_a_client_with_its_own_store_ends() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state_with(&dir, true, 4);
        register_client(&state, "one", "own-us", "us");
        seed_labelled(&state, "own-us", 2);

        let own = state.registry.register("own-us").unwrap();
        let mut own = own.get().unwrap();
        let erasure_waits = own
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        let ending = tokio::spawn({
            let state = state.clone();
            async move { purge_unnamed(&state, "one").await }
        });
        let mut register = state.pool.get().unwrap();
        register
            .busy_timeout(std::time::Duration::ZERO)
            .expect("no waiting");
        let mut closed = false;
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            closed = register
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .is_err();
            if closed {
                break;
            }
        }
        assert!(closed, "the register takes no client while one is ending");
        drop(erasure_waits);
        let cert = ending.await.unwrap().expect("the client ends");
        assert_eq!(cert.purged_chunk_count, 2);
    }

    async fn end_naming(
        state: &std::sync::Arc<AppState>,
        name: &str,
        purge: bool,
        domain: &str,
    ) -> Result<Certificate, crate::handlers::HandlerError> {
        client_end(
            State(state.clone()),
            OptPrincipal(None),
            Path(name.to_string()),
            Json(ClientEndRequest {
                purge_opt: Some(purge),
                dataset: "termination".to_string(),
                confirm_domain: Some(domain.to_string()),
            }),
        )
        .await
        .map(|cert| cert.0)
    }

    /// The way out of the refusal: the caller names the domain it is about to
    /// take whole, and the audit row says so and whose records may be in it.
    #[tokio::test]
    async fn naming_the_domain_ends_a_client_that_shares_it() {
        for multi_db in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = app_state_with(&dir, multi_db, 1);
            register_client(&state, "one", "shared-us", "us");
            register_client(&state, "two", "shared-us", "us");
            register_client(&state, "house", "global", "us");
            register_client(&state, "solo", "solo-eu", "eu");
            seed_labelled(&state, "shared-us", 2);
            seed_labelled(&state, "global", 1);
            let solo = seed_labelled(&state, "solo-eu", 1);

            for (name, wrong) in [("one", "global"), ("one", ""), ("solo", "shared-us")] {
                let err = end_naming(&state, name, true, wrong)
                    .await
                    .map(drop)
                    .expect_err("that is not this client's domain");
                assert_eq!(err.status, StatusCode::BAD_REQUEST);
                assert_eq!(err.inner.code, "confirm_domain_mismatch");
            }
            assert_eq!(
                count_knowledge(&state, "shared-us"),
                if multi_db { 2 } else { 4 }
            );

            let cert = end_naming(&state, "one", false, "shared-us").await.unwrap();
            assert_eq!(bundled(&cert, "knowledge"), ["shared-us-0", "shared-us-1"]);
            let cert = end_naming(&state, "house", true, " Global ").await.unwrap();
            assert_eq!(cert.purged_chunk_count, 1);
            let cert = end_naming(&state, "solo", true, "solo-eu").await.unwrap();
            assert_eq!(cert.purged_chunk_count, solo.len() as i64);

            let conn = state.pool.get().unwrap();
            let still = by_name(&conn, "two").unwrap().unwrap();
            assert_eq!(still.status, "active", "only the named client is archived");
            let audited = |detail: &str| -> bool {
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM audit_events WHERE detail_hash = ?1)",
                    [crate::audit::hash(detail)],
                    |r| r.get(0),
                )
                .unwrap()
            };
            assert!(audited(
                "termination:return:termination:whole_domain:shared-us:two"
            ));
            assert!(audited(
                "termination:purge:termination:whole_domain:global:"
            ));
            assert!(
                audited("termination:purge:termination"),
                "its own domain: as before"
            );
        }
    }

    /// `global` holds every record saved without a domain.
    #[tokio::test]
    async fn a_client_on_global_is_not_ended() {
        for multi_db in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let state = app_state_with(&dir, multi_db, 1);
            register_client(&state, "house", "global", "us");
            seed_labelled(&state, "global", 2);
            let told = refused(&state, "house", "global").await;
            assert!(told.contains("global"), "it says why: {told}");
        }
    }

    #[test]
    fn client_end_unknown_client_404s_before_pool_work() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let err = rt.block_on(client_end(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("nope".to_string()),
            Json(ClientEndRequest {
                purge_opt: None,
                dataset: "termination".to_string(),
                confirm_domain: None,
            }),
        ));
        let err = err.expect_err("unknown client 404s");
        assert_eq!(err.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn coach_attaches_note_and_audits() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "beta", "beta-eu", "eu");
        let did: i64 = state
            .registry
            .register("beta-eu")
            .unwrap()
            .get()
            .unwrap()
            .query_row(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at, owner)
                 VALUES ('fact', 'body', 0.9, 0.5, 0, 'agent-1') RETURNING id",
                [],
                |r| r.get(0),
            )
            .unwrap();

        let resp = coach_proposal(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path(("beta".to_string(), did)),
            Json(CoachRequest {
                flagged: true,
                note: Some("follow up".to_string()),
            }),
        )
        .await
        .expect("coach runs");
        assert_eq!(resp["flagged"], true);
        assert_eq!(resp["status"], "coached");

        let note: Option<String> = state
            .registry
            .register("beta-eu")
            .unwrap()
            .get()
            .unwrap()
            .query_row("SELECT qa_note FROM proposals WHERE id = ?1", [did], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(note.as_deref(), Some("follow up"));

        let audited: i64 = state
            .registry
            .register("beta-eu")
            .unwrap()
            .get()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE kind = 'client'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(audited >= 1, "coach is audited");

        let err = coach_proposal(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path(("beta".to_string(), 99_999)),
            Json(CoachRequest {
                flagged: false,
                note: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND, "unknown proposal 404s");
    }

    #[tokio::test]
    async fn coach_audits_inside_the_tx() {
        // The audit-per-write law, twin of the retention pin: the note write
        // and its audit row run inside ONE caller tx — a rollback erases
        // both, a commit lands both.
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "beta", "beta-eu", "eu");
        let did: i64 = state
            .registry
            .register("beta-eu")
            .unwrap()
            .get()
            .unwrap()
            .query_row(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at, owner)
                 VALUES ('fact', 'body', 0.9, 0.5, 0, 'agent-1') RETURNING id",
                [],
                |r| r.get(0),
            )
            .unwrap();

        let mut conn = state.registry.register("beta-eu").unwrap().get().unwrap();
        let tx = conn.transaction().unwrap();
        let n = coach_note(
            &tx,
            "beta",
            None,
            did,
            Some("rolled back".to_string()),
            true,
        )
        .unwrap();
        assert_eq!(n, 1);
        tx.rollback().unwrap();

        let conn = state.registry.register("beta-eu").unwrap().get().unwrap();
        let note: Option<String> = conn
            .query_row("SELECT qa_note FROM proposals WHERE id = ?1", [did], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(note.is_none(), "the rolled-back note never lands");
        let audited: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE detail_hash = ?1",
                [crate::audit::hash("coach")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(audited, 0, "the audit row rolled back WITH the note write");
    }

    #[tokio::test]
    async fn qa_review_queue_surfaces_agent_interactions() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "beta", "beta-eu", "eu");
        let conn = state.registry.register("beta-eu").unwrap().get().unwrap();
        for (i, owner) in ["agent-1", "other-agent"].iter().enumerate() {
            conn.execute(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at, owner)
                 VALUES ('fact', ?1, 0.9, 0.5, ?2, ?3)",
                rusqlite::params![format!("body {i}"), i as i64, owner],
            )
            .unwrap();
        }
        let sup = crate::auth::Principal {
            sub: "super@beta".to_string(),
            tenant: "beta".to_string(),
            scopes: vec![crate::auth::Scope::parse("admin:beta/*").unwrap()],
            jti: "t".to_string(),
            roles: vec![],
            manages: vec!["agent-1".to_string()],
            kind: crate::auth::PrincipalKind::Jwt,
        };
        let resp = client_proposals(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(Some(sup)),
            Path("beta".to_string()),
        )
        .await
        .expect("qa list runs");
        assert_eq!(resp.len(), 1, "only the managed agent's proposal surfaces");
        assert_eq!(resp[0].owner.as_deref(), Some("agent-1"));
        assert!(resp[0].qa_score > 0, "qa list carries a score");
    }

    /// The two per-client review routes on a shared store: the queue showed
    /// every client's pending text, and a note could land on (and overwrite the
    /// note of) another client's proposal.
    #[tokio::test]
    async fn the_review_routes_of_a_shared_store_reach_only_the_clients_proposals() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state_with(&dir, false, 1);
        register_client(&state, "beta", "beta-eu", "eu");
        let [own, foreign] = ["beta-eu", "acme-us"].map(|domain| -> i64 {
            state
                .pool
                .get()
                .unwrap()
                .query_row(
                    "INSERT INTO proposals(kind, content, novelty, salience, created_at, owner,
                                           domain, qa_note)
                     VALUES ('fact', ?1, 0.9, 0.5, 0, 'agent-1', ?1, 'as it was') RETURNING id",
                    [domain],
                    |r| r.get(0),
                )
                .unwrap()
        });

        let queue = client_proposals(
            State(state.clone()),
            crate::handlers::auth::OptPrincipal(None),
            Path("beta".to_string()),
        )
        .await
        .expect("qa list runs");
        let shown: Vec<i64> = queue.iter().map(|p| p.id).collect();
        assert_eq!(shown, [own], "another client's pending text was shown");

        let coach = |id| {
            coach_proposal(
                State(state.clone()),
                crate::handlers::auth::OptPrincipal(None),
                Path(("beta".to_string(), id)),
                Json(CoachRequest {
                    flagged: false,
                    note: Some("coached".to_string()),
                }),
            )
        };
        let _ = coach(own).await.expect("the client's own proposal");
        let refused = coach(foreign).await.map(drop);
        let note = |id: i64| -> String {
            let conn = state.pool.get().unwrap();
            conn.query_row("SELECT qa_note FROM proposals WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(note(own), "coached");
        assert_eq!(note(foreign), "as it was");
        let err = refused.expect_err("not a proposal of this client");
        assert_eq!(err.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn client_auditor_sees_only_their_domain() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "acme", "acme-us", "us");
        register_client(&state, "beta", "beta-eu", "eu");

        let auditor = || {
            crate::handlers::auth::OptPrincipal(Some(crate::auth::Principal {
                sub: "compliance@acme".to_string(),
                tenant: "ops".to_string(),
                scopes: vec![crate::auth::Scope::parse("admin:ops/acme-us").unwrap()],
                jti: "a".to_string(),
                roles: vec!["client-auditor".to_string()],
                manages: vec![],
                kind: crate::auth::PrincipalKind::Jwt,
            }))
        };
        let list = list_clients(State(state.clone()), auditor())
            .await
            .expect("auditor list runs");
        let names: Vec<&str> = list["clients"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec!["acme"],
            "only the granted client-domain surfaces"
        );

        let denied = get_client(State(state.clone()), auditor(), Path("beta".to_string()))
            .await
            .expect_err("beta is not the auditor's client");
        assert_eq!(denied.status, StatusCode::NOT_FOUND);

        let ops = crate::handlers::auth::OptPrincipal(Some(crate::auth::Principal {
            sub: "ops".to_string(),
            tenant: "ops".to_string(),
            scopes: vec![crate::auth::Scope::parse("admin:ops/*").unwrap()],
            jti: "b".to_string(),
            roles: vec!["bpo-ops".to_string()],
            manages: vec![],
            kind: crate::auth::PrincipalKind::Jwt,
        }));
        let all = list_clients(State(state.clone()), ops)
            .await
            .expect("bpo-ops list runs");
        let names: Vec<&str> = all["clients"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        assert_eq!(names, vec!["acme", "beta"], "bpo-ops sees every client");
    }

    #[tokio::test]
    async fn client_auditor_with_no_granted_domain_sees_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        register_client(&state, "acme", "acme-us", "us");
        let auditor = || {
            crate::handlers::auth::OptPrincipal(Some(crate::auth::Principal {
                sub: "c".to_string(),
                tenant: "ops".to_string(),
                scopes: vec![],
                jti: "a".to_string(),
                roles: vec!["client-auditor".to_string()],
                manages: vec![],
                kind: crate::auth::PrincipalKind::Jwt,
            }))
        };
        let list = list_clients(State(state.clone()), auditor()).await;
        // v1.27.25 (S2-15): "Some([]) denies all" now denies at the GATE too —
        // an empty-grant auditor gets 403, not a silent 200-empty (the
        // row-filter equivalent was probe-food; the surface is closed).
        let denied_list = list.expect_err("empty-grant auditor must be denied at the gate");
        assert_eq!(denied_list.status, StatusCode::FORBIDDEN);
        let denied = get_client(State(state.clone()), auditor(), Path("acme".to_string()))
            .await
            .expect_err("no granted domain denies the lookup");
        assert_eq!(denied.status, StatusCode::NOT_FOUND);
    }

    /// The core-level half of the auditor isolation: the row filter runs in
    /// the service — a grant list scopes the emitted rows even when a future
    /// caller forgets to check at the gate.
    #[test]
    fn list_for_domain_grants_scopes_rows_in_the_core() {
        let mut conn = db();
        add_one(&mut conn);
        let tx = conn.transaction().unwrap();
        register(&tx, "beta", "beta-eu", "eu", None, 1_000).unwrap();
        tx.commit().unwrap();

        let grants = vec!["acme".to_string()];
        let rows = list_for_domain_grants(&conn, Some(&grants)).unwrap();
        assert_eq!(rows.len(), 1, "only the granted domain's row surfaces");
        assert_eq!(rows[0].domain, "acme");

        let empty: Vec<String> = Vec::new();
        assert!(
            list_for_domain_grants(&conn, Some(&empty))
                .unwrap()
                .is_empty(),
            "an empty grant set yields no rows (the handler adds the 403)"
        );
        assert_eq!(
            list_for_domain_grants(&conn, None).unwrap().len(),
            2,
            "an admin (no grant list) sees the whole register"
        );
    }

    // ── the universal legal-hold fence pins (moved from handlers/clients —
    // the erasure surfaces these pins exercise are OTHER aggregates; the
    // register was only ever the fixture scaffold. Call paths unchanged,
    // every assertion unchanged.) ──

    // The shared static embedder is loaded once and reused across tests: many
    // parallel tests each building a fresh model2vec instance raced on huggingface's
    // file-based cache lock ("Lock acquisition failed") under a cold CI cache.

    #[tokio::test]
    async fn client_auditor_can_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let auditor = OptPrincipal(Some(crate::auth::Principal {
            sub: "compliance@acme".to_string(),
            tenant: "ops".to_string(),
            scopes: vec![crate::auth::Scope::parse("admin:ops/acme-us").unwrap()],
            jti: "a".to_string(),
            roles: vec!["client-auditor".to_string()],
            manages: vec![],
            kind: crate::auth::PrincipalKind::Jwt,
        }));
        let err = crate::handlers::authorize_role(&auditor.0, &state.pool, "admin")
            .expect_err("client-auditor cannot admin");
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert!(crate::handlers::authorize_role(&auditor.0, &state.pool, "read").is_ok());
    }

    // ── the universal legal-hold fence ────────
    // Every erasure path — `/purge`, DSAR, `DELETE /memory/{id}`, the source
    // sweeps (single delete + reconcile), quarantine delete, domain delete —
    // runs one `refuse_if_held` inside its write tx and answers `409
    // legal_hold_active`. One test per bypass path (plan M1.2) + the tombstone
    // digest parity (M1.3).

    fn seed_global_chunk(state: &AppState, content: &str) -> i64 {
        let conn = state.pool.get().unwrap();
        conn.execute(
            "INSERT INTO knowledge(content, content_hash, owner, document_id)
             VALUES (?1, ?2, 'o', 'doc-1')",
            rusqlite::params![content, format!("h{content}")],
        )
        .expect("seed global chunk");
        conn.last_insert_rowid()
    }

    fn hold(domain_pool: &r2d2::Pool<crate::pool::SqliteConnectionManager>, ids: &[i64]) {
        let mut conn = domain_pool.get().unwrap();
        let tx = conn.transaction().unwrap();
        crate::legal_hold::insert_holds(&tx, ids, "litigation 2026-118", Some("dpo"), 60).unwrap();
        tx.commit().unwrap();
    }

    fn seed_source_chunk(state: &AppState, uri: &str, kind: &str, content: &str) -> (i64, i64) {
        let conn = state.pool.get().unwrap();
        conn.execute(
            "INSERT INTO sources(uri, kind) VALUES (?1, ?2)",
            rusqlite::params![uri, kind],
        )
        .unwrap();
        let sid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO source_revisions(source_id, revision, content_hash, chunk_count,
                                           byte_size, state)
             VALUES (?1, 'r1', ?2, 1, ?3, 'active')",
            rusqlite::params![sid, format!("h{content}"), content.len() as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO knowledge(content, content_hash, owner, source_id, revision_id)
             VALUES (?1, ?2, 'o', ?3, ?4)",
            rusqlite::params![
                content,
                format!("h{content}"),
                sid,
                conn.last_insert_rowid()
            ],
        )
        .unwrap();
        (sid, conn.last_insert_rowid())
    }

    #[tokio::test]
    async fn delete_memory_refuses_held_id() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let id = seed_global_chunk(&state, "evidence under litigation");
        hold(&state.pool, &[id]);

        let err = crate::handlers::forget::forget(
            State(state.clone()),
            OptPrincipal(None),
            axum::extract::Query(crate::handlers::forget::ForgetQuery {
                scrub_proposals: false,
            }),
            Path(id),
        )
        .await
        .expect_err("a held id must refuse DELETE /memory/{id}");
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert_eq!(err.inner.code, "legal_hold_active");

        let free: i64 = state
            .pool
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM knowledge WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(free, 1, "the held row survives");

        // Release the hold → the same path erases it (the fence is per-id).
        let mut conn = state.pool.get().unwrap();
        let tx = conn.transaction().unwrap();
        crate::legal_hold::release(&tx, 1, 61).unwrap();
        tx.commit().unwrap();
        let resp = crate::handlers::forget::forget(
            State(state.clone()),
            OptPrincipal(None),
            axum::extract::Query(crate::handlers::forget::ForgetQuery {
                scrub_proposals: false,
            }),
            Path(id),
        )
        .await
        .expect("a released id deletes normally");
        assert_eq!(resp.0["deleted"], true);
    }

    #[tokio::test]
    async fn delete_memory_tombstone_carries_content_digest() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let id = seed_global_chunk(&state, "the deleted subject's evidence");

        let _ = crate::handlers::forget::forget(
            State(state.clone()),
            OptPrincipal(None),
            axum::extract::Query(crate::handlers::forget::ForgetQuery {
                scrub_proposals: false,
            }),
            Path(id),
        )
        .await
        .expect("forget runs");

        let (hash, doc): (Option<String>, Option<String>) = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT content_hash, document_id FROM tombstones WHERE knowledge_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            hash.as_deref(),
            Some(crate::handlers::gate::sha256_hex("the deleted subject's evidence").as_str()),
            "the tombstone carries the same SHA-256 evidence /purge writes"
        );
        assert_eq!(doc.as_deref(), Some("doc-1"));
    }

    #[tokio::test]
    async fn source_delete_refuses_held_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let (sid, cid) = seed_source_chunk(&state, "/v/legal.md", "vault", "held under hold");
        hold(&state.pool, &[cid]);

        let err = crate::handlers::sources::delete_source(
            State(state.clone()),
            OptPrincipal(None),
            Path(sid),
        )
        .await
        .expect_err("a source with a held chunk must refuse DELETE /sources/{id}");
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert_eq!(err.inner.code, "legal_hold_active");

        let (chunk, sstate): (i64, String) = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM knowledge WHERE id = ?1),
                        (SELECT state FROM sources WHERE id = ?2)",
                rusqlite::params![cid, sid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((chunk, sstate.as_str()), (1, "active"), "nothing erased");
    }

    #[tokio::test]
    async fn ump_hard_forget_refuses_held_chunk() {
        // S2-03 (CRITICAL): `POST /ump/forget {"hard":true}` reaches
        // `purge_chunk_ids` — the legal-hold fence that guards every other
        // erasure path must guard this one too (it is MCP-reachable at Write
        // scope via the `ump.forget` tool).
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let (_sid, cid) = seed_source_chunk(&state, "/v/hold.md", "vault", "litigation evidence");
        hold(&state.pool, &[cid]);
        let cid_s = cid.to_string();

        let err = crate::handlers::ump_ops::forget(
            State(state.clone()),
            OptPrincipal(None),
            crate::handlers::auth::OptCapability(None),
            Json(crate::handlers::ump_ops::ForgetRequest {
                id: cid_s.clone(),
                reason: Some("ump_forget".to_string()),
                hard: true,
            }),
        )
        .await
        .expect_err("a hard forget of a held chunk must 409");
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert_eq!(err.inner.code, "legal_hold_active");

        let chunks: i64 = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM knowledge WHERE id = ?1",
                rusqlite::params![cid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(chunks, 1, "held chunk survives the hard-forget attempt");

        // Release → the same request erases.
        let mut conn = state.pool.get().unwrap();
        let tx = conn.transaction().unwrap();
        crate::legal_hold::release(&tx, 1, 63).unwrap();
        tx.commit().unwrap();
        drop(conn);
        let _erased = crate::handlers::ump_ops::forget(
            State(state.clone()),
            OptPrincipal(None),
            crate::handlers::auth::OptCapability(None),
            Json(crate::handlers::ump_ops::ForgetRequest {
                id: cid_s,
                reason: Some("ump_forget".to_string()),
                hard: true,
            }),
        )
        .await
        .expect("after release the hard forget completes");
        let chunks: i64 = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM knowledge WHERE id = ?1",
                rusqlite::params![cid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(chunks, 0, "released chunk is erased");
    }

    #[tokio::test]
    async fn ump_forget_soft_flags_but_not_held_chunks() {
        // S2-03 complement (v1.27.27 M2): the SOFT branch is not an erasure —
        // it flags (quarantine-style) + tombstones, so a held chunk may be
        // soft-forgotten (still retrievable with include_flagged) but is
        // NEVER purged by it. The hold freezes erasure, not flagging.
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let (_sid, cid) = seed_source_chunk(&state, "/v/hold.md", "vault", "litigation evidence");
        hold(&state.pool, &[cid]);
        let cid_s = cid.to_string();

        let resp = crate::handlers::ump_ops::forget(
            State(state.clone()),
            OptPrincipal(None),
            crate::handlers::auth::OptCapability(None),
            Json(crate::handlers::ump_ops::ForgetRequest {
                id: cid_s,
                reason: Some("ump_forget".to_string()),
                hard: false,
            }),
        )
        .await
        .expect("soft forget of a held chunk proceeds (it is not an erasure)");
        assert_eq!(resp.0["result"], "tombstoned");

        let (chunks, flagged): (i64, i64) = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT COUNT(*), MAX(flagged) FROM knowledge WHERE id = ?1",
                rusqlite::params![cid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (chunks, flagged),
            (1, 1),
            "the held chunk survives soft forget (no purge) and is flagged"
        );
    }

    #[tokio::test]
    async fn empty_live_set_requires_explicit_allow_empty() {
        // S2/N1: an empty live_uris retires EVERY active source of the kind —
        // indistinguishable on the wire from a caller whose listing failed, so
        // it must be an explicit decision, not a default.
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let (sid, _cid) = seed_source_chunk(&state, "/v/a.md", "vault", "content");

        let err = crate::handlers::sources::reconcile(
            State(state.clone()),
            OptPrincipal(None),
            Json(crate::handlers::sources::ReconcileRequest {
                kind: "vault".to_string(),
                live_uris: vec![],
                allow_empty: false,
            }),
        )
        .await
        .expect_err("an unconfirmed empty live set must be refused");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(err.inner.code, "live_set_empty");

        let sstate: String = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT state FROM sources WHERE id = ?1",
                rusqlite::params![sid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sstate, "active", "nothing retired by the refused request");

        // The explicit confirmation retires it.
        let resp = crate::handlers::sources::reconcile(
            State(state.clone()),
            OptPrincipal(None),
            Json(crate::handlers::sources::ReconcileRequest {
                kind: "vault".to_string(),
                live_uris: vec![],
                allow_empty: true,
            }),
        )
        .await
        .expect("confirmed empty set proceeds");
        assert_eq!(resp.deleted_sources, 1);
    }

    #[tokio::test]
    async fn source_reconcile_refuses_held_chunks() {
        // §F-02 adversarial replay: hold a chunk, then reconcile with an empty
        // live set — the sweep must refuse (409) and the chunk must survive.
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let (sid, cid) = seed_source_chunk(&state, "/v/legal.md", "vault", "held under hold");
        hold(&state.pool, &[cid]);

        let err = crate::handlers::sources::reconcile(
            State(state.clone()),
            OptPrincipal(None),
            Json(crate::handlers::sources::ReconcileRequest {
                kind: "vault".to_string(),
                live_uris: vec![],
                allow_empty: true,
            }),
        )
        .await
        .expect_err("a reconcile that would erase a held chunk must 409");
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert_eq!(err.inner.code, "legal_hold_active");

        let (chunk, sstate): (i64, String) = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM knowledge WHERE id = ?1),
                        (SELECT state FROM sources WHERE id = ?2)",
                rusqlite::params![cid, sid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((chunk, sstate.as_str()), (1, "active"), "erasure deferred");

        // Release the hold → the same reconcile retires the source.
        let mut conn = state.pool.get().unwrap();
        let tx = conn.transaction().unwrap();
        crate::legal_hold::release(&tx, 1, 62).unwrap();
        tx.commit().unwrap();
        let resp = crate::handlers::sources::reconcile(
            State(state.clone()),
            OptPrincipal(None),
            Json(crate::handlers::sources::ReconcileRequest {
                kind: "vault".to_string(),
                live_uris: vec![],
                allow_empty: true,
            }),
        )
        .await
        .expect("after release the reconcile completes");
        assert_eq!(resp.deleted_sources, 1);
        assert_eq!(resp.deleted_chunks, 1);
    }

    // ── the deletion certificate discloses the
    // honest physical-purge posture — secure_delete+checkpoint for a
    // strict-posture domain, the disclosed logical posture otherwise.

    #[tokio::test]
    async fn dsar_certificate_states_remanence_posture() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        // Strict-posture domain: bind a pii_mode=strict profile.
        register_client(&state, "beta", "beta-eu", "eu");
        seed_subject(&state, "beta-eu", "alice@beta");
        {
            let conn = state.registry.register("beta-eu").unwrap().get().unwrap();
            let p = crate::profile::Profile {
                name: "strict-holdall".into(),
                pii_mode: Some("strict".into()),
                ..Default::default()
            };
            crate::profile::upsert(&conn, &p).unwrap();
            crate::profile::bind(&conn, "beta-eu", Some("strict-holdall")).unwrap();
        }
        // Default-posture domain (no bound profile).
        register_client(&state, "acme", "acme-us", "us");
        seed_subject(&state, "acme-us", "bob@acme");

        let strict = crate::handlers::observe::run_dsar_subject(
            state.clone(),
            OptPrincipal(None),
            state.registry.register("beta-eu").unwrap(),
            "beta-eu",
            "alice@beta",
            "purge",
            false,
            Some("eu".to_string()),
            None,
            false,
            now,
        )
        .await
        .expect("strict dsar runs");
        assert_eq!(
            strict.certificate.as_ref().unwrap()["physical_purge"],
            "secure_delete+checkpoint (backup files, audit-chain rows and log files excepted)",
            "a strict domain's certificate states the strict posture"
        );

        let logical = crate::handlers::observe::run_dsar_subject(
            state.clone(),
            OptPrincipal(None),
            state.registry.register("acme-us").unwrap(),
            "acme-us",
            "bob@acme",
            "purge",
            false,
            Some("us".to_string()),
            None,
            false,
            now + 1,
        )
        .await
        .expect("default dsar runs");
        assert_eq!(
            logical.certificate.as_ref().unwrap()["physical_purge"],
            "logical (secure_delete off; WAL/freelist/backup copies, audit-chain rows and log files may persist)",
            "an unbound domain honestly discloses the logical posture"
        );

        // The strict domain's purge actually happened; the erasure completed.
        assert_eq!(count_knowledge(&state, "beta-eu"), 0);
        assert_eq!(count_knowledge(&state, "acme-us"), 0);
    }

    // ── releasing a legal hold unfreezes erasure
    // mid-litigation — the same DPO/admin dual gate a breach close carries.
    // A `dpo`-role principal releases; a role bundle without the dpo role OR
    // an admin capability is refused even when its SCOPES grant admin.

    fn gated_principal(roles: &[&str]) -> OptPrincipal {
        OptPrincipal(Some(crate::auth::Principal {
            sub: format!("{}@ops", roles.join("-")),
            tenant: "ops".to_string(),
            scopes: vec![crate::auth::Scope::parse("admin:ops/*").unwrap()],
            jti: "m3".to_string(),
            roles: roles.iter().map(|r| r.to_string()).collect(),
            manages: vec![],
            kind: crate::auth::PrincipalKind::Jwt,
        }))
    }

    #[tokio::test]
    async fn hold_release_requires_dpo() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let id = seed_global_chunk(&state, "evidence in two holds");
        hold(&state.pool, &[id]);

        let release = |pid: i64, principal: OptPrincipal| {
            crate::handlers::holds::release_legal_hold(
                State(state.clone()),
                principal,
                Path(pid),
                axum::extract::Query(crate::handlers::holds::ReleaseQuery { domain: None }),
            )
        };

        let _ = release(1, gated_principal(&["dpo"]))
            .await
            .expect("a dpo-role principal releases the hold");
        let freed: i64 = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM legal_holds WHERE id = 1 AND released_at IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(freed, 1, "the dpo release sticks");

        hold(&state.pool, &[id]);
        let err = release(2, gated_principal(&["qa"]))
            .await
            .expect_err("a qa-role principal cannot unfreeze erasure");
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        let still_held: i64 = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM legal_holds WHERE id = 2 AND released_at IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(still_held, 1, "the refused hold stays frozen");
    }

    #[tokio::test]
    async fn non_dpo_admin_cannot_release_hold() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);
        let id = seed_global_chunk(&state, "the controller's contested evidence");
        hold(&state.pool, &[id]);

        // An admin-SCOPED principal whose resolved role (`controller`) has
        // purge but not the admin capability is refused by the dual gate —
        // scope grant alone is not a release.
        let err = crate::handlers::holds::release_legal_hold(
            State(state.clone()),
            gated_principal(&["controller"]),
            Path(1),
            axum::extract::Query(crate::handlers::holds::ReleaseQuery { domain: None }),
        )
        .await
        .expect_err("an admin-scoped controller cannot release a hold");
        assert_eq!(err.status, StatusCode::FORBIDDEN);

        // The `admin` role (its can list carries the admin capability) passes
        // the same gate — breach parity, verified by name.
        let resp = crate::handlers::holds::release_legal_hold(
            State(state.clone()),
            gated_principal(&["admin"]),
            Path(1),
            axum::extract::Query(crate::handlers::holds::ReleaseQuery { domain: None }),
        )
        .await
        .expect("the admin-capability role releases through the dual gate");
        assert!(resp["released"].as_bool().unwrap_or(false));
    }

    // ── the Art-30 register row + its audit row
    // are ONE transaction — a crash between commit and audit cannot leave an
    // unmirrored register entry (and a rollback erases both).

    #[tokio::test]
    async fn transfer_registration_audited_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let state = app_state(&dir);

        // Positive: the handler commits the register row AND its audit row
        // in one transaction.
        let resp = crate::handlers::transfers::register_transfer(
            State(state.clone()),
            OptPrincipal(None),
            Json(crate::handlers::transfers::TransferRequest {
                dataset: "hr".into(),
                origin_jurisdiction: "eu".into(),
                destination_jurisdiction: "us".into(),
                mechanism: "scc-eu-2021".into(),
                counterparty: "acme-us".into(),
                lawful_basis: Some("contract".into()),
                purpose: "payroll".into(),
                signed_at: None,
                expires_at: None,
            }),
        )
        .await
        .expect("transfer registers");
        let id = resp["id"].as_i64().unwrap();
        let (t, a): (i64, i64) = state
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM transfers WHERE id = ?1),
                        (SELECT COUNT(*) FROM audit_events
                          WHERE target_hash = ?2)",
                rusqlite::params![id, crate::audit::hash(&format!("transfer_register:{id}"))],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((t, a), (1, 1), "register row + audit row commit together");

        // Crash-injection fixture: the SAME two writes inside one rolled-back
        // transaction → neither survives the rollback.
        {
            let mut conn = state.pool.get().unwrap();
            let tx = conn.transaction().unwrap();
            let id2 = crate::transfers::register(
                &tx,
                "hr",
                "eu",
                "us",
                "scc-eu-2021",
                "acme-us",
                Some("contract"),
                "payroll",
                None,
                None,
            )
            .unwrap();
            let _ = crate::audit::record(
                &tx,
                crate::audit::AuditKind::Transfer,
                "api",
                &format!("transfer_register:{id2}"),
                crate::audit::AuditStatus::Ok,
                "hr:eu->us:scc-eu-2021",
            );
            tx.rollback().unwrap();
            let (t2, a2): (i64, i64) = state
                .pool
                .get()
                .unwrap()
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM transfers WHERE id = ?1),
                            (SELECT COUNT(*) FROM audit_events
                              WHERE target_hash = ?2)",
                    rusqlite::params![id2, crate::audit::hash(&format!("transfer_register:{id2}"))],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(
                (t2, a2),
                (0, 0),
                "a rollback erases BOTH the register row and its audit row"
            );
        }
    }
}
