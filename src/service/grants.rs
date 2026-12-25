use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};

use crate::audit::{AuditKind, AuditWriteError};
use crate::service::chat_route::RegisteredProject;
use crate::service::chat_sessions::OwnerScope;
use crate::service::jobs::{Caller, evidence, immediately, one_of};

pub const MAX_ROOT_BYTES: usize = 4_096;
pub const MAX_LIVE_GRANTS: usize = 200;
pub const MAX_REFUSED_PATHS: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantKind {
    Workspace,
    Export,
    Coding,
}

impl GrantKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GrantKind::Workspace => "workspace",
            GrantKind::Export => "export",
            GrantKind::Coding => "coding",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        [GrantKind::Workspace, GrantKind::Export, GrantKind::Coding]
            .into_iter()
            .find(|kind| kind.as_str() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantVia {
    Panel,
    LegacyWorkspace,
    Env,
}

impl GrantVia {
    pub fn as_str(self) -> &'static str {
        match self {
            GrantVia::Panel => "panel",
            GrantVia::LegacyWorkspace => "legacy_workspace",
            GrantVia::Env => "env",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        [GrantVia::Panel, GrantVia::LegacyWorkspace, GrantVia::Env]
            .into_iter()
            .find(|via| via.as_str() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    Unread,
    Reading,
    Asking,
    Blocked,
}

impl Light {
    pub fn as_str(self) -> &'static str {
        match self {
            Light::Unread => "",
            Light::Reading => "reading",
            Light::Asking => "asking",
            Light::Blocked => "blocked",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        [Light::Unread, Light::Reading, Light::Asking, Light::Blocked]
            .into_iter()
            .find(|light| light.as_str() == raw)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub id: String,
    pub root: String,
    pub kind: GrantKind,
    pub via: GrantVia,
    pub owner: String,
    pub light: Light,
    pub light_errno: Option<i64>,
    pub light_at: Option<i64>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefusedPath<'a> {
    pub path: &'a str,
    pub errno: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sighting<'a> {
    pub light: Light,
    pub errno: Option<i64>,
    pub refused: &'a [RefusedPath<'a>],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodingRoot {
    pub project: RegisteredProject,
    pub grant: Option<Grant>,
}

#[derive(Debug)]
pub enum GrantError {
    RootNotAbsolute,
    RootNotCanonical,
    RootTooWide,
    RootTooLong(usize),
    Unknown,
    AlreadyHeld,
    TooMany,
    LightInvalid,
    ReportInvalid,
    Storage(String),
    Audit(AuditWriteError),
}

impl GrantError {
    pub fn code(&self) -> &'static str {
        match self {
            GrantError::RootNotAbsolute => "grant_root_not_absolute",
            GrantError::RootNotCanonical => "grant_root_not_canonical",
            GrantError::RootTooWide => "grant_root_too_wide",
            GrantError::RootTooLong(_) => "grant_root_too_long",
            GrantError::Unknown => "grant_unknown",
            GrantError::AlreadyHeld => "grant_already_held",
            GrantError::TooMany => "grant_limit_reached",
            GrantError::LightInvalid => "grant_light_invalid",
            GrantError::ReportInvalid => "grant_report_invalid",
            GrantError::Storage(_) | GrantError::Audit(_) => "internal",
        }
    }
}

impl std::fmt::Display for GrantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GrantError::RootNotAbsolute => write!(f, "the folder is not a full path"),
            GrantError::RootNotCanonical => write!(
                f,
                "the folder's path has a `.`, a `..`, a doubled or a trailing slash; send it resolved"
            ),
            GrantError::RootTooWide => write!(f, "the whole disk is never granted; pick a folder"),
            GrantError::RootTooLong(len) => write!(
                f,
                "the folder's path is {len} bytes; the ceiling is {MAX_ROOT_BYTES}"
            ),
            GrantError::Unknown => write!(f, "no grant of yours has this id"),
            GrantError::AlreadyHeld => write!(f, "this folder is already granted for this use"),
            GrantError::TooMany => write!(
                f,
                "{MAX_LIVE_GRANTS} folders are granted; remove one before adding another"
            ),
            GrantError::LightInvalid => write!(
                f,
                "the light is reading, asking or blocked, and reading carries no errno"
            ),
            GrantError::ReportInvalid => write!(
                f,
                "a report names at most {MAX_REFUSED_PATHS} paths, each inside the granted folder"
            ),
            GrantError::Storage(e) => write!(f, "database error: {e}"),
            GrantError::Audit(e) => write!(f, "audit row failed: {e}"),
        }
    }
}

impl From<rusqlite::Error> for GrantError {
    fn from(e: rusqlite::Error) -> Self {
        GrantError::Storage(e.to_string())
    }
}

impl From<AuditWriteError> for GrantError {
    fn from(e: AuditWriteError) -> Self {
        GrantError::Audit(e)
    }
}

const GRANT_COLUMNS: &str = "id, root, kind, via, owner, light, light_errno, light_at, \
                             created_at, last_used_at, revoked_at";

fn read_grant(r: &Row<'_>) -> rusqlite::Result<Grant> {
    Ok(Grant {
        id: r.get(0)?,
        root: r.get(1)?,
        kind: one_of(r, 2, GrantKind::parse)?,
        via: one_of(r, 3, GrantVia::parse)?,
        owner: r.get(4)?,
        light: one_of(r, 5, Light::parse)?,
        light_errno: r.get(6)?,
        light_at: r.get(7)?,
        created_at: r.get(8)?,
        last_used_at: r.get(9)?,
        revoked_at: r.get(10)?,
    })
}

fn is_plain(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
}

pub fn is_inside(root: &Path, path: &Path) -> bool {
    root.is_absolute() && is_plain(root) && is_plain(path) && path.starts_with(root)
}

fn admitted_root(root: &str) -> Result<&str, GrantError> {
    let path = Path::new(root);
    if root.len() > MAX_ROOT_BYTES {
        return Err(GrantError::RootTooLong(root.len()));
    }
    if !path.is_absolute() {
        return Err(GrantError::RootNotAbsolute);
    }
    if !is_plain(path) || root.contains('\0') {
        return Err(GrantError::RootNotCanonical);
    }
    if path.parent().is_none() {
        return Err(GrantError::RootTooWide);
    }
    Ok(root)
}

fn live_of(conn: &Connection, kind: Option<GrantKind>) -> rusqlite::Result<Vec<Grant>> {
    let live = conn
        .prepare(&format!(
            "SELECT {GRANT_COLUMNS} FROM folder_grants WHERE revoked_at IS NULL
              ORDER BY created_at, rowid"
        ))?
        .query_map([], read_grant)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(live
        .into_iter()
        .filter(|grant| kind.is_none_or(|kind| grant.kind == kind))
        .collect())
}

pub fn live_grants(
    conn: &Connection,
    scope: &OwnerScope,
    kind: Option<GrantKind>,
) -> rusqlite::Result<Vec<Grant>> {
    let mut live = live_of(conn, kind)?;
    live.retain(|grant| scope.admits(&grant.owner));
    Ok(live)
}

pub fn find_grant(conn: &Connection, scope: &OwnerScope, id: &str) -> Result<Grant, GrantError> {
    conn.query_row(
        &format!("SELECT {GRANT_COLUMNS} FROM folder_grants WHERE id = ?1"),
        [id],
        read_grant,
    )
    .optional()?
    .filter(|grant| grant.revoked_at.is_none() && scope.admits(&grant.owner))
    .ok_or(GrantError::Unknown)
}

pub fn is_granted(conn: &Connection, path: &Path, kind: GrantKind) -> rusqlite::Result<bool> {
    Ok(live_of(conn, Some(kind))?
        .iter()
        .any(|grant| is_inside(Path::new(&grant.root), path)))
}

pub fn grant_root(
    conn: &Connection,
    root: &str,
    kind: GrantKind,
    via: GrantVia,
    owner: &str,
    now: i64,
) -> Result<Grant, GrantError> {
    let root = admitted_root(root)?;
    immediately(conn, |tx| {
        let live = live_of(tx, None)?;
        if live.iter().any(|g| g.root == root && g.kind == kind) {
            return Err(GrantError::AlreadyHeld);
        }
        if live.len() >= MAX_LIVE_GRANTS {
            return Err(GrantError::TooMany);
        }
        let grant = Grant {
            id: uuid::Uuid::new_v4().to_string(),
            root: root.to_owned(),
            kind,
            via,
            owner: owner.to_owned(),
            light: Light::Unread,
            light_errno: None,
            light_at: None,
            created_at: now,
            last_used_at: None,
            revoked_at: None,
        };
        tx.execute(
            "INSERT INTO folder_grants(id, root, kind, via, owner, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![grant.id, root, kind.as_str(), via.as_str(), owner, now],
        )?;
        let act = format!("grant_create {} {}", kind.as_str(), via.as_str());
        evidence(tx, AuditKind::Grant, owner, &grant.id, &act)?;
        Ok(grant)
    })
}

pub fn revoke_root(
    conn: &Connection,
    by: &Caller<'_>,
    id: &str,
    now: i64,
) -> Result<Grant, GrantError> {
    immediately(conn, |tx| {
        let grant = Grant {
            revoked_at: Some(now),
            ..find_grant(tx, by.scope, id)?
        };
        tx.execute(
            "UPDATE folder_grants SET revoked_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        let act = format!("grant_revoke {}", grant.kind.as_str());
        evidence(tx, AuditKind::Grant, by.actor, id, &act)?;
        Ok(grant)
    })
}

pub fn touch_root(
    conn: &Connection,
    root: &str,
    kind: GrantKind,
    actor: &str,
    now: i64,
) -> Result<(), GrantError> {
    immediately(conn, |tx| {
        let held = live_of(tx, Some(kind))?;
        let Some(grant) = held.iter().find(|grant| grant.root == root) else {
            return Ok(());
        };
        tx.execute(
            "UPDATE folder_grants SET last_used_at = ?2 WHERE id = ?1",
            params![grant.id, now],
        )?;
        let act = format!("grant_use {}", kind.as_str());
        evidence(tx, AuditKind::Grant, actor, &grant.id, &act)?;
        Ok(())
    })
}

pub fn report_light(
    conn: &Connection,
    by: &Caller<'_>,
    id: &str,
    seen: &Sighting<'_>,
    now: i64,
) -> Result<Grant, GrantError> {
    if seen.light == Light::Unread || (seen.light == Light::Reading && seen.errno.is_some()) {
        return Err(GrantError::LightInvalid);
    }
    if seen.refused.len() > MAX_REFUSED_PATHS {
        return Err(GrantError::ReportInvalid);
    }
    immediately(conn, |tx| {
        let before = find_grant(tx, by.scope, id)?;
        let root = PathBuf::from(&before.root);
        let used = (seen.light == Light::Reading).then_some(now);
        let grant = Grant {
            light: seen.light,
            light_errno: seen.errno,
            light_at: Some(now),
            last_used_at: used.or(before.last_used_at),
            ..before
        };
        tx.execute(
            "UPDATE folder_grants
                SET light = ?2, light_errno = ?3, light_at = ?4, last_used_at = ?5
              WHERE id = ?1",
            params![
                id,
                grant.light.as_str(),
                grant.light_errno,
                grant.light_at,
                grant.last_used_at
            ],
        )?;
        let act = format!("grant_report {}", grant.light.as_str());
        evidence(tx, AuditKind::Grant, by.actor, id, &act)?;
        for refused in seen.refused {
            audit_refusal(tx, by.actor, id, &root, refused)?;
        }
        Ok(grant)
    })
}

fn audit_refusal(
    tx: &Transaction<'_>,
    actor: &str,
    id: &str,
    root: &Path,
    refused: &RefusedPath<'_>,
) -> Result<(), GrantError> {
    let path = Path::new(refused.path);
    if refused.path.len() > MAX_ROOT_BYTES || !is_inside(root, path) {
        return Err(GrantError::ReportInvalid);
    }
    let within = path.strip_prefix(root).unwrap_or(path).display();
    let act = format!("grant_refused errno {} {within}", refused.errno);
    evidence(tx, AuditKind::Grant, actor, id, &act)?;
    Ok(())
}

pub(crate) fn erase_grants(tx: &Transaction<'_>, subject: &str) -> rusqlite::Result<usize> {
    let named = crate::workflow::kcs::like_contains_pattern(subject);
    tx.execute(
        "DELETE FROM folder_grants WHERE owner = ?1 OR root LIKE ?2 ESCAPE '\\'",
        params![subject, named],
    )
}

fn project_name(root: &str, taken: &[CodingRoot]) -> String {
    let parts: Vec<&str> = root.split('/').filter(|part| !part.is_empty()).collect();
    (1..=parts.len())
        .map(|deep| parts[parts.len() - deep..].join("/"))
        .find(|name| {
            !taken
                .iter()
                .any(|held| held.project.name.eq_ignore_ascii_case(name))
        })
        .unwrap_or_else(|| root.to_owned())
}

pub fn coding_roots(conn: &Connection) -> rusqlite::Result<Vec<CodingRoot>> {
    let mut roots: Vec<CodingRoot> = crate::config::coding_projects()
        .into_iter()
        .map(|project| CodingRoot {
            project,
            grant: None,
        })
        .collect();
    for grant in live_of(conn, Some(GrantKind::Coding))? {
        if roots.iter().any(|held| held.project.root == grant.root) {
            continue;
        }
        let project = RegisteredProject {
            name: project_name(&grant.root, &roots),
            root: grant.root.clone(),
        };
        roots.push(CodingRoot {
            project,
            grant: Some(grant),
        });
    }
    Ok(roots)
}

pub fn registered_projects(conn: &Connection) -> rusqlite::Result<Vec<RegisteredProject>> {
    Ok(coding_roots(conn)?
        .into_iter()
        .map(|held| held.project)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn ledger() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("memory store");
        crate::migration::run_migration(&mut conn, 0).expect("migration");
        conn
    }

    fn held(conn: &Connection, root: &str, kind: GrantKind) -> Grant {
        grant_root(conn, root, kind, GrantVia::Panel, "ada", NOW).expect("grant")
    }

    fn refusal<T: std::fmt::Debug>(outcome: Result<T, GrantError>) -> &'static str {
        outcome.expect_err("refused").code()
    }

    fn acts(conn: &Connection) -> Vec<String> {
        conn.prepare("SELECT detail_hash FROM audit_events WHERE kind = 'grant' ORDER BY id")
            .expect("prepare")
            .query_map([], |r| r.get(0))
            .expect("query")
            .collect::<rusqlite::Result<_>>()
            .expect("rows")
    }

    fn hashed(details: &[&str]) -> Vec<String> {
        details
            .iter()
            .map(|text| crate::audit::hash(text))
            .collect()
    }

    #[test]
    fn a_grant_is_recorded_listed_and_revoked_with_its_audit_rows() {
        let conn = ledger();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let notes = held(&conn, "/Users/ada/Notes", GrantKind::Workspace);
        let out = held(&conn, "/Users/ada/Notes", GrantKind::Export);
        assert_eq!(
            live_grants(&conn, &all, None).expect("list"),
            [notes.clone(), out.clone()]
        );
        assert_eq!(
            live_grants(&conn, &all, Some(GrantKind::Export)).expect("list"),
            [out]
        );
        let file = Path::new("/Users/ada/Notes/a.md");
        assert!(is_granted(&conn, file, GrantKind::Workspace).expect("granted"));
        assert!(!is_granted(&conn, file, GrantKind::Coding).expect("granted"));
        let gone = revoke_root(&conn, &by, &notes.id, NOW + 5).expect("revoke");
        assert_eq!(gone.revoked_at, Some(NOW + 5));
        assert!(!is_granted(&conn, file, GrantKind::Workspace).expect("granted"));
        assert_eq!(
            refusal(revoke_root(&conn, &by, &notes.id, NOW + 6)),
            "grant_unknown"
        );
        assert_eq!(
            acts(&conn),
            hashed(&[
                "grant_create workspace panel",
                "grant_create export panel",
                "grant_revoke workspace"
            ])
        );
        let again = held(&conn, "/Users/ada/Notes", GrantKind::Workspace);
        assert_ne!(again.id, notes.id);
        assert!(crate::audit::verify_chain(&conn));
    }

    #[test]
    fn a_root_is_a_plain_full_path_and_never_the_whole_disk() {
        let conn = ledger();
        let long = format!("/{}", "a".repeat(MAX_ROOT_BYTES));
        for (root, code) in [
            ("", "grant_root_not_absolute"),
            ("Notes", "grant_root_not_absolute"),
            ("~/Notes", "grant_root_not_absolute"),
            ("/a/../b", "grant_root_not_canonical"),
            ("/a/./b", "grant_root_not_canonical"),
            ("/a//b", "grant_root_not_canonical"),
            ("/a/b/", "grant_root_not_canonical"),
            ("/a\0b", "grant_root_not_canonical"),
            ("/", "grant_root_too_wide"),
            (long.as_str(), "grant_root_too_long"),
        ] {
            let refused = grant_root(
                &conn,
                root,
                GrantKind::Workspace,
                GrantVia::Panel,
                "ada",
                NOW,
            );
            assert_eq!(refusal(refused), code, "{root:?}");
        }
        assert!(
            live_grants(&conn, &OwnerScope::unrestricted(), None)
                .expect("list")
                .is_empty()
        );
    }

    #[test]
    fn inside_compares_components_never_text() {
        for (root, path, inside) in [
            ("/a/secret", "/a/secret", true),
            ("/a/secret", "/a/secret/b/c", true),
            ("/a/secret", "/a/secret2", false),
            ("/a/secret", "/a", false),
            ("/a/secret", "/a/secret/../other", false),
            ("/a/secret", "a/secret", false),
            ("a/secret", "a/secret/b", false),
        ] {
            assert_eq!(
                is_inside(Path::new(root), Path::new(path)),
                inside,
                "{root} {path}"
            );
        }
    }

    #[test]
    fn one_live_grant_per_folder_and_use_and_a_ceiling_on_all() {
        let conn = ledger();
        held(&conn, "/Users/ada/Notes", GrantKind::Workspace);
        for owner in ["ada", "bob"] {
            let twice = grant_root(
                &conn,
                "/Users/ada/Notes",
                GrantKind::Workspace,
                GrantVia::Panel,
                owner,
                NOW,
            );
            assert_eq!(refusal(twice), "grant_already_held");
        }
        for n in 1..MAX_LIVE_GRANTS {
            held(&conn, &format!("/f/{n}"), GrantKind::Export);
        }
        let over = grant_root(
            &conn,
            "/f/over",
            GrantKind::Export,
            GrantVia::Panel,
            "ada",
            NOW,
        );
        assert_eq!(refusal(over), "grant_limit_reached");
    }

    #[test]
    fn another_owners_grant_is_unknown() {
        let conn = ledger();
        let bob = OwnerScope::narrowed(vec!["bob".to_owned()]);
        let by = Caller {
            scope: &bob,
            actor: "bob",
        };
        let id = held(&conn, "/Users/ada/Notes", GrantKind::Workspace).id;
        let seen = Sighting {
            light: Light::Reading,
            errno: None,
            refused: &[],
        };
        assert_eq!(refusal(find_grant(&conn, &bob, &id)), "grant_unknown");
        assert_eq!(refusal(revoke_root(&conn, &by, &id, NOW)), "grant_unknown");
        assert_eq!(
            refusal(report_light(&conn, &by, &id, &seen, NOW)),
            "grant_unknown"
        );
        assert!(live_grants(&conn, &bob, None).expect("list").is_empty());
    }

    #[test]
    fn a_report_sets_the_light_and_audits_each_refused_path() {
        let conn = ledger();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let id = held(&conn, "/Users/ada/Notes", GrantKind::Workspace).id;
        let refused = [
            RefusedPath {
                path: "/Users/ada/Notes/a.md",
                errno: 13,
            },
            RefusedPath {
                path: "/Users/ada/Notes/b/c.md",
                errno: 1,
            },
        ];
        let seen = Sighting {
            light: Light::Blocked,
            errno: Some(13),
            refused: &refused,
        };
        let grant = report_light(&conn, &by, &id, &seen, NOW + 1).expect("report");
        assert_eq!(
            (
                grant.light,
                grant.light_errno,
                grant.light_at,
                grant.last_used_at
            ),
            (Light::Blocked, Some(13), Some(NOW + 1), None)
        );
        assert_eq!(find_grant(&conn, &all, &id).expect("find"), grant);
        assert_eq!(
            acts(&conn)[1..],
            hashed(&[
                "grant_report blocked",
                "grant_refused errno 13 a.md",
                "grant_refused errno 1 b/c.md"
            ])
        );
        let read = Sighting {
            light: Light::Reading,
            errno: None,
            refused: &[],
        };
        let grant = report_light(&conn, &by, &id, &read, NOW + 2).expect("report");
        assert_eq!(
            (grant.light_errno, grant.last_used_at),
            (None, Some(NOW + 2))
        );
        assert!(crate::audit::verify_chain(&conn));
    }

    #[test]
    fn a_report_that_does_not_fit_changes_nothing() {
        let conn = ledger();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let before = held(&conn, "/Users/ada/Notes", GrantKind::Workspace);
        let outside = [RefusedPath {
            path: "/Users/ada/Notes2/a.md",
            errno: 13,
        }];
        let inside = RefusedPath {
            path: "/Users/ada/Notes/a.md",
            errno: 13,
        };
        let many = vec![inside; MAX_REFUSED_PATHS + 1];
        for (light, errno, refused, code) in [
            (Light::Unread, None, &[][..], "grant_light_invalid"),
            (Light::Reading, Some(13), &[][..], "grant_light_invalid"),
            (
                Light::Blocked,
                Some(13),
                &outside[..],
                "grant_report_invalid",
            ),
            (Light::Blocked, Some(13), &many[..], "grant_report_invalid"),
        ] {
            let seen = Sighting {
                light,
                errno,
                refused,
            };
            assert_eq!(
                refusal(report_light(&conn, &by, &before.id, &seen, NOW)),
                code
            );
        }
        assert_eq!(find_grant(&conn, &all, &before.id).expect("find"), before);
        assert_eq!(acts(&conn).len(), 1);
    }

    #[test]
    fn the_table_refuses_a_row_outside_each_list() {
        let conn = ledger();
        for (kind, via, light) in [
            ("disk", "panel", ""),
            ("workspace", "guess", ""),
            ("workspace", "panel", "green"),
        ] {
            conn.execute(
                "INSERT INTO folder_grants(id, root, kind, via, owner, light, created_at)
                 VALUES ('x', '/a', ?1, ?2, 'ada', ?3, 1)",
                params![kind, via, light],
            )
            .expect_err("outside the list");
        }
    }

    #[test]
    fn a_use_is_stamped_and_audited_and_an_ungranted_folder_is_left_alone() {
        let conn = ledger();
        let all = OwnerScope::unrestricted();
        let id = held(&conn, "/code/app", GrantKind::Coding).id;
        touch_root(&conn, "/code/app", GrantKind::Coding, "ada", NOW + 9).expect("touch");
        touch_root(&conn, "/code/other", GrantKind::Coding, "ada", NOW + 9).expect("touch");
        let grant = find_grant(&conn, &all, &id).expect("find");
        assert_eq!(grant.last_used_at, Some(NOW + 9));
        assert_eq!(
            acts(&conn),
            hashed(&["grant_create coding panel", "grant_use coding"])
        );
    }

    #[test]
    fn a_granted_project_takes_the_shortest_free_name() {
        let root = |name: &str, root: &str| CodingRoot {
            project: RegisteredProject {
                name: name.to_owned(),
                root: root.to_owned(),
            },
            grant: None,
        };
        let taken = [root("App", "/x/app"), root("web/site", "/y/site")];
        assert_eq!(project_name("/code/garden", &taken), "garden");
        assert_eq!(project_name("/code/app", &taken), "code/app");
        assert_eq!(project_name("/app", &taken), "/app");
    }

    #[test]
    fn erasing_a_person_takes_their_grants_and_the_folders_that_name_them() {
        let mut conn = ledger();
        grant_root(
            &conn,
            "/srv/notes",
            GrantKind::Workspace,
            GrantVia::Panel,
            "jane_doe",
            NOW,
        )
        .expect("grant");
        held(&conn, "/clients/jane_doe/mail", GrantKind::Workspace);
        let kept = held(&conn, "/clients/janeXdoe", GrantKind::Workspace);
        let tx = conn.transaction().expect("tx");
        assert_eq!(erase_grants(&tx, "jane_doe").expect("erase"), 2);
        tx.commit().expect("commit");
        let left = live_grants(&conn, &OwnerScope::unrestricted(), None).expect("list");
        assert_eq!(left, [kept]);
    }
}
