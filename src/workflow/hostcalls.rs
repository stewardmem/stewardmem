//! The server's one `HostCallContext` assembly: which capabilities an engine
//! gets here, and what each kind actually runs. The confused-deputy posture
//! lives in the SDK dispatcher; this module only supplies fail-closed
//! handlers — notably secret mediation, where resolution happens host-side
//! and ONLY status metadata crosses the boundary (never the material).

use brain_engine_sdk::host::{AuditKind, AuditStatus, WorkflowHost};
use brain_engine_sdk::hostcall::{HostCallContext, exec_mediation};
use brain_engine_sdk::trust::{EngineOverride, ExtensionPolicy, HostCallKind};
use std::collections::HashMap;
use std::net::ToSocketAddrs;
use std::sync::{Arc, Mutex, OnceLock};

use crate::workflow::host::SqliteWorkflowHost;

/// Hard cap on captured exec stdout/stderr and HTTP bodies (each stream).
pub(crate) const EFFECT_OUTPUT_CAP: usize = 64 * 1024;
/// The unrooted exec's wall-clock bound, a test-only path (hardening B6):
/// production exec is always rooted ([`build_rooted`]) and takes its
/// budget from [`ExecRoot`]. It sits below the loop's 30 s tool timeout,
/// so the mediation pins' kill-and-reap ends a slow child first.
#[cfg(test)]
const EXEC_TIMEOUT_SECS: u64 = 25;

/// Operator env: whitespace-separated argv0 prefixes an engine may execute.
/// Empty/absent = deny ALL engine exec (fail-closed).
pub(crate) fn exec_allowlist() -> Vec<String> {
    word_list(&std::env::var("BRAIN_ENGINE_EXEC_ALLOWLIST").unwrap_or_default())
}

/// Operator env: host names an engine may reach over HTTPS (loopback may use
/// plain http). Empty/absent = no egress (fail-closed).
pub(crate) fn http_allowlist() -> Vec<String> {
    let raw = std::env::var("BRAIN_ENGINE_HTTP_ALLOWLIST").unwrap_or_default();
    word_list(&raw)
}

/// Working directory of the unrooted exec, a test-only path: production
/// exec runs in the [`ExecRoot`] its caller pins. Defaults to the
/// server's current directory.
#[cfg(test)]
fn workdir() -> std::path::PathBuf {
    std::env::var("BRAIN_ENGINE_WORKDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
        })
}

fn word_list(raw: &str) -> Vec<String> {
    raw.split_whitespace()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// The base PATH every exec child gets: never the server's own.
const CHILD_PATH_BASE: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// NixOS's system profile: almost nothing lives under `/usr/bin` there.
const NIXOS_PROFILE_BIN: &str = "/run/current-system/sw/bin";

/// The exec child's PATH (hardening 9.2): the system profile's bin dir
/// first when the host has one, then the base. Nothing comes from the
/// server's environment. An absolute argv[0] never needs it; a tool that
/// calls another by name (`cargo` calling `cc`) does.
pub(crate) fn child_path_for(profile_bin: Option<&std::path::Path>) -> String {
    match profile_bin {
        Some(bin) => format!("{}:{CHILD_PATH_BASE}", bin.to_string_lossy()),
        None => CHILD_PATH_BASE.to_string(),
    }
}

/// [`child_path_for`] for this host.
pub(crate) fn child_path() -> String {
    let nix = std::path::Path::new(NIXOS_PROFILE_BIN);
    child_path_for(nix.is_dir().then_some(nix))
}

/// argv0 admission: exact match, or a trailing-`/` entry acting as a
/// directory prefix (`/usr/bin/` admits `/usr/bin/ls`). No entry, no exec.
/// The pins' shorthand; production reads the reason.
#[cfg(test)]
fn argv0_allowed(argv0: &str, allowlist: &[String]) -> bool {
    argv0_admission(argv0, allowlist).is_ok()
}

/// [`argv0_allowed`] with the reason. One refusal is named apart from the
/// rest: a directory entry whose program resolves outside it. That is
/// what a symlink farm does (NixOS's `/run/current-system/sw/bin/cargo`
/// is a link into `/nix/store`), and an operator who listed the farm's
/// directory needs to know to list each program by its exact path.
fn argv0_admission(argv0: &str, allowlist: &[String]) -> Result<(), String> {
    const NOT_LISTED: &str = "argv0 not in exec allowlist";
    // Prefix admission is only sound on a normalized path: a `..` component
    // could let `/usr/bin/../sbin/evil` masquerade under the `/usr/bin/`
    // prefix — refuse.
    if argv0.split('/').any(|c| c == "..") {
        return Err(NOT_LISTED.into());
    }
    let textual = allowlist
        .iter()
        .any(|e| e == argv0 || (e.ends_with('/') && argv0.starts_with(e.as_str())));
    if !textual {
        return Err(NOT_LISTED.into());
    }
    // Symlink-masquerade closure (the preflight line's hardening): the
    // RESOLVED file must still match the allowlist. BOTH sides resolve:
    // OS-level directory aliases (/bin -> /usr/bin on merged-usr distros)
    // must not turn an honest allowlist entry into a refusal, and a symlink
    // planted under an allowlisted prefix pointing OUTSIDE it must not slip
    // through. An entry that cannot be canonicalized (not on disk) falls
    // back to its textual form against the resolved argv0.
    // Bare names (`ls`) would resolve through PATH search at spawn — refuse:
    // allowlisted programs are named by path, never by PATH lookup.
    if !argv0.contains('/') {
        return Err(NOT_LISTED.into());
    }
    let Ok(resolved) = std::fs::canonicalize(argv0) else {
        // Not on disk: the spawn fails by name later.
        return Ok(());
    };
    let admitted = allowlist.iter().any(|e| match std::fs::canonicalize(e) {
        Ok(entry_resolved) => {
            entry_resolved == resolved
                || (e.ends_with('/') && resolved.starts_with(&entry_resolved))
        }
        Err(_) => {
            let r = resolved.to_string_lossy();
            e == &r || (e.ends_with('/') && resolved.starts_with(e.as_str()))
        }
    });
    if admitted {
        return Ok(());
    }
    Err(allowlist
        .iter()
        .find(|e| e.ends_with('/') && argv0.starts_with(e.as_str()))
        .map_or_else(
            || NOT_LISTED.into(),
            |dir| {
                format!(
                    "argv0 {argv0} resolves to {}, outside the allowlisted directory {dir}; \
                     on a symlink farm (NixOS's {NIXOS_PROFILE_BIN}) list each program by its \
                     exact path",
                    resolved.display()
                )
            },
        ))
}

fn loopback_host(host: &str) -> bool {
    let h = host.trim();
    // Bracketed IPv6 literal, optionally with a port (`[::1]:8080`).
    let bare = h
        .strip_prefix('[')
        .and_then(|r| r.split_once(']'))
        .map(|(inner, _)| inner)
        .unwrap_or_else(|| {
            // Plain host with at most ONE port separator (`127.0.0.1:8080`);
            // an IPv6 literal carries many colons and is kept whole.
            if h.matches(':').count() == 1 {
                h.split(':').next().unwrap_or(h)
            } else {
                h
            }
        });
    matches!(bare, "localhost" | "127.0.0.1" | "::1")
}

/// Audit-and-refuse for paths that have no resolved run yet (global tenant).
fn deny_simple(
    host: &SqliteWorkflowHost,
    engine: &str,
    who: &str,
    reason: &str,
) -> Result<String, String> {
    host.audit(
        AuditKind::Workflow,
        engine,
        who,
        AuditStatus::Denied,
        reason,
    )
    .map_err(|e| e.to_string())?;
    Err(reason.to_string())
}

/// URL construction for mediated egress: remote = HTTPS only; loopback may
/// speak plain http. Pure seam (the scheme law is pinned directly).
fn build_url(host_name: &str, path: &str) -> String {
    let scheme = if loopback_host(host_name) {
        "http"
    } else {
        "https"
    };
    format!("{scheme}://{host_name}{path}")
}

// ── Deadbolt (X-E3, the hostcall half) ─────────────────────────────────────
//
// The operator allowlist is the trust anchor here — loopback stays a legal
// mediated target (that feature is pinned), so the public-only table does
// NOT apply to this path. What closes is DNS REBINDING: a host resolves
// ONCE (validate-on-first-use) and the per-host client cache pins that
// address set for the process lifetime. The cache is insert-only, and its
// bound IS the allowlist: `pinned_hostcall_client` re-checks allowlist
// membership before anything else, so no host outside the allowlist can
// ever occupy a cache slot — the cache can never exceed the allowlist size.
// (ponytail: no eviction machinery — the bound is structural.)

static HOSTCALL_CLIENTS: OnceLock<Mutex<HashMap<String, reqwest::Client>>> = OnceLock::new();

fn hostcall_clients() -> &'static Mutex<HashMap<String, reqwest::Client>> {
    HOSTCALL_CLIENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Test observability for the bound pin.
#[cfg(test)]
pub(crate) fn hostcall_cache_len() -> usize {
    hostcall_clients()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len()
}

/// Split a mediated host name into (bare host, resolution port hint). ONE
/// colon reads as `host:port` (bare IPv6 is not expressible — the admission
/// charset carries no brackets — and multi-colon names never resolve).
fn mediated_host_port(host_name: &str) -> Result<(String, u16), String> {
    match host_name.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
            let port: u16 = p
                .parse()
                .map_err(|_| format!("invalid port in mediated host '{host_name}'"))?;
            Ok((h.to_ascii_lowercase(), port))
        }
        _ => {
            let scheme_default = if loopback_host(host_name) { 80 } else { 443 };
            Ok((host_name.to_ascii_lowercase(), scheme_default))
        }
    }
}

/// The pinned client for one allowlisted host — cache hit returns as-is;
/// first use resolves + pins, and the miss path is SINGLE-FLIGHT: the
/// write lock is held across check-resolve-insert, so the FIRST resolution
/// wins for every caller — the old check-then-resolve shape let
/// concurrent first calls each resolve DNS and each return their own
/// client, so a caller could hold a pin the map never recorded). Refusals
/// are deny strings the caller audits.
fn pinned_hostcall_client(host_name: &str) -> Result<reqwest::Client, String> {
    pinned_hostcall_client_with(host_name, resolve_host_addrs)
}

/// Real DNS resolution for the seam below (split out so the single-flight
/// pin can count resolutions without touching the network).
fn resolve_host_addrs(host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, String> {
    let resolved: Vec<std::net::SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("egress_unresolved: '{host}': {e}"))?
        .collect();
    Ok(resolved)
}

fn pinned_hostcall_client_with(
    host_name: &str,
    resolve: fn(&str, u16) -> Result<Vec<std::net::SocketAddr>, String>,
) -> Result<reqwest::Client, String> {
    // The cache's structural bound: membership is re-checked HERE, so the
    // cache keyset is always a subset of the allowlist.
    if !http_allowlist()
        .iter()
        .any(|e| e.eq_ignore_ascii_case(host_name))
    {
        return Err("host not in http allowlist".to_string());
    }
    // ONE guard for the whole miss path (check, resolve, insert): holding
    // it across resolution is the single-flight property. It serializes
    // first calls per process, not steady-state traffic — cache hits
    // return under the same lock immediately, and a DNS stall delays only
    // first uses of OTHER hosts' clients (the availability trade the pin's
    // correctness requires; steady-state sends never re-enter this path).
    let mut clients = hostcall_clients().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(client) = clients.get(host_name) {
        return Ok(client.clone());
    }
    let (host, port) = mediated_host_port(host_name)?;
    let ip = host.parse::<std::net::IpAddr>().ok();
    let addrs: Vec<std::net::SocketAddr> = match ip {
        Some(ip) => vec![std::net::SocketAddr::new(ip, port)],
        None => resolve(&host, port)?,
    };
    if addrs.is_empty() {
        return Err(format!(
            "egress_unresolved: '{host}' resolved to no addresses"
        ));
    }
    if ip.is_some() {
        // An IP-literal host needs no pin (the address IS the name) — the
        // shared egress client serves it, uncached, exactly as before the
        // single-flight change.
        return Ok(crate::webhook::egress_client());
    }
    let pinned = crate::webhook::egress_client_pinned_to(&host, &addrs);
    clients.insert(host_name.to_string(), pinned.clone());
    Ok(pinned)
}

/// The unprivileged read principal handlers sanitize through — an engine's
/// mediated view is what the most restricted reader would see.
fn unprivileged() -> Option<crate::auth::Principal> {
    Some(crate::auth::Principal {
        sub: "workflow-extension".into(),
        tenant: "global".into(),
        scopes: Vec::new(),
        jti: String::new(),
        roles: Vec::new(),
        manages: Vec::new(),
        kind: crate::auth::PrincipalKind::Jwt,
    })
}

fn sanitized(json: &str) -> Result<String, String> {
    Ok(crate::gate::sanitize_read(json, true, &unprivileged()))
}

/// Production posture: Standard plus the two always-mediated classes
/// (`tools` runs only the built-in fail-closed handlers; `log` is a
/// structured emit). exec/env stay denied UNLESS the operator configured a
/// non-empty exec allowlist — then THIS engine gets the explicit per-engine
/// allow (global-deny removal + per-engine grant; every other engine still
/// falls through to Prompt, which server-side reads as Denied — there is no
/// interactive prompt without a human; Prompt == Denied until Witness wires
/// the GUI prompt path). ui prompts and therefore never runs; its handler
/// refuses with a named reason for exhaustiveness.
pub(crate) fn production_policy(engine: &str) -> ExtensionPolicy {
    let mut policy = ExtensionPolicy::standard();
    policy.default_caps.push("tools".into());
    policy.default_caps.push("log".into());
    if !exec_allowlist().is_empty() {
        policy.deny_caps.retain(|c| c != "exec");
        policy.per_engine.insert(
            engine.to_string(),
            EngineOverride {
                allow_caps: vec!["exec".into()],
                deny_caps: vec![],
            },
        );
    }
    policy
}

/// Build the dispatch context for one engine against the shared host,
/// exec in the engine default directory (the pins' form; production uses
/// [`build_rooted`]).
#[cfg(test)]
pub(crate) fn build(
    host: Arc<SqliteWorkflowHost>,
    engine: &str,
) -> HostCallContext<SqliteWorkflowHost> {
    let ctx = HostCallContext::new(host.clone(), production_policy(engine), engine);
    register_handlers(&ctx, &host, engine, None);
    ctx
}

/// Where and how long one context's exec runs: the host picks both, never
/// the payload. A coding run's commands run in its own workspace (the
/// detached worktree), not the server's directory.
#[derive(Clone)]
pub(crate) struct ExecRoot {
    pub(crate) cwd: std::path::PathBuf,
    /// The per-call exec timeout.
    pub(crate) budget: std::time::Duration,
    /// The run's cancel: polled while a command runs, so a cancelled run
    /// does not wait out a call (hardening A2).
    pub(crate) stop: Option<crate::workflow::sandbox::Stop>,
    /// The run's wall deadline: a call's budget is the smaller of
    /// `budget` and the wall time left, so the wall cap bounds a call.
    pub(crate) deadline: Option<std::time::Instant>,
}

/// [`build`] with exec pinned to `root`: the same policy, the same
/// mediation and audit; only the working directory and the time budget
/// differ.
pub(crate) fn build_rooted(
    host: Arc<SqliteWorkflowHost>,
    engine: &str,
    root: ExecRoot,
) -> HostCallContext<SqliteWorkflowHost> {
    let ctx = HostCallContext::new(host.clone(), production_policy(engine), engine);
    register_handlers(&ctx, &host, engine, Some(root));
    ctx
}

/// Register every mediated kind handler. Exhaustive over the closed
/// [`HostCallKind`] vocabulary — pinned by `hostcall_table_is_exhaustive`.
fn register_handlers(
    ctx: &HostCallContext<SqliteWorkflowHost>,
    host: &Arc<SqliteWorkflowHost>,
    engine: &str,
    exec_root: Option<ExecRoot>,
) {
    // log → structured emit (host-side tracing, no raw payload echo).
    ctx.set_handler(HostCallKind::Log, |name, body| {
        tracing::info!(target: "brain::workflow", engine_call = %name, "hostcall log");
        Ok(format!("logged:{name}:{}", body.len()))
    });

    // session → sanitized state view through the SDK session seam; the raw
    // state_json stays host-private.
    let h2 = host.clone();
    ctx.set_handler(HostCallKind::Session, move |name, _body| {
        let run_id: i64 = name.parse().map_err(|_| "invalid run key".to_string())?;
        let raw = h2
            .load_state(run_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "run not found".to_string())?
            .0;
        Ok(crate::gate::sanitize_read(&raw, true, &unprivileged()))
    });

    // exec → the SDK's exec_mediation contract behind an operator allowlist.
    let h_exec = host.clone();
    let engine_exec = engine.to_string();
    ctx.set_handler(HostCallKind::Exec, move |name, body| {
        run_mediated_exec(&h_exec, &engine_exec, name, body, exec_root.as_ref())
    });

    // http → deny-by-default egress mediation on the shared hardened client.
    let h_http = host.clone();
    let engine_http = engine.to_string();
    ctx.set_handler(HostCallKind::Http, move |_name, body| {
        run_mediated_http(&h_http, &engine_http, body)
    });

    // events → the outbox is the only event door; topics outside the
    // `workflow/*` namespace are refused (the alert bus stays server-owned).
    let h_events = host.clone();
    let engine_events = engine.to_string();
    ctx.set_handler(HostCallKind::Events, move |name, body| {
        run_mediated_event(&h_events, &engine_events, name, body)
    });

    // ui → an EXPLICIT refusal, not an absence. Unreachable under policy
    // today (Prompt == Denied server-side); registered so the dispatch table
    // is exhaustive over the closed vocabulary and any future policy change
    // fails loudly instead of Internal-erroring.
    ctx.set_handler(HostCallKind::Ui, |_name, _body| {
        Err("reserved: lands with Cockpit".to_string())
    });

    // tool → the built-in mediated tools. Everything else fails closed.
    let h3 = host.clone();
    ctx.set_handler(HostCallKind::Tool, move |name, body| match name {
        "secret_status" => {
            // Secret mediation: resolve host-side, publish STATUS only.
            let target = body.trim();
            if target.is_empty()
                || !target
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Err("invalid secret name".into());
            }
            let configured = crate::secrets::resolve(target).is_ok();
            Ok(format!(r#"{{"configured":{configured}}}"#))
        }
        "mediated_exec" => {
            // Even where tools are granted, destructive commands are refused
            // before any process seam could exist.
            exec_mediation(body).map(|_| format!("accepted:{}", body.len()))
        }
        "knowledge_suggest" => run_knowledge_suggest(&h3, body),
        other => Err(format!("unknown tool `{other}`")),
    });
}

/// Exec mediation handler. Body shape: `{"argv": ["prog", "--flag", ...]}` —
/// argv only, never a shell line. Refusal paths audit `denied`; success
/// audits `ok`. Output is sanitized before it crosses back.
fn run_mediated_exec(
    host: &SqliteWorkflowHost,
    engine: &str,
    run: &str,
    body: &str,
    root: Option<&ExecRoot>,
) -> Result<String, String> {
    // `run:<id>`-shaped targets let the host chain resolve the run's domain
    // as the audit tenant (the substrate convention).
    let who = format!("workflow/hostcall/exec/run:{run}");
    let effect = match root {
        Some(root) => exec_effect_in(body, root),
        #[cfg(test)]
        None => exec_effect(body),
        // Production builds every context rooted; an unrooted exec has no
        // directory or budget the host chose, so it refuses.
        #[cfg(not(test))]
        None => Err("exec refused: this context has no working directory".to_owned()),
    };
    match effect {
        Ok(out) => {
            let payload = serde_json::json!({
                "exit_code": out.exit_code,
                "stdout": String::from_utf8_lossy(&out.stdout),
                "stderr": String::from_utf8_lossy(&out.stderr),
            })
            .to_string();
            let result = sanitized(&payload)?;
            host.audit(
                AuditKind::Workflow,
                engine,
                &who,
                AuditStatus::Ok,
                &format!("mediated exec: {}", argv_for_audit(body)),
            )
            .map_err(|e| e.to_string())?;
            Ok(result)
        }
        Err(reason) => {
            // The reason first, then what was asked (hardening B4).
            host.audit(
                AuditKind::Workflow,
                engine,
                &who,
                AuditStatus::Denied,
                &format!("{reason}; argv {}", argv_for_audit(body)),
            )
            .map_err(|e| e.to_string())?;
            Err(reason)
        }
    }
}

/// The most of an exec's argv its audit row carries, in bytes.
pub(crate) const EXEC_AUDIT_ARGV_CAP: usize = 512;

/// The argv an exec row names (hardening B4): the elements joined with
/// spaces, control characters made spaces, cut at the cap on a char
/// boundary, through `sanitize_read`. `?` when the body has no argv.
pub(crate) fn argv_for_audit(body: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let Some(argv) = value.get("argv").and_then(|a| a.as_array()) else {
        return "?".into();
    };
    let joined: String = argv
        .iter()
        .map(|a| a.as_str().unwrap_or("?"))
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cut = &joined[..joined.floor_char_boundary(EXEC_AUDIT_ARGV_CAP)];
    let shown = crate::gate::sanitize_read(cut, true, &unprivileged());
    // Redaction can lengthen the text; the cap holds on what is stored.
    shown[..shown.floor_char_boundary(EXEC_AUDIT_ARGV_CAP)].to_string()
}

#[derive(Debug)]
pub(crate) struct ExecOutput {
    pub(crate) exit_code: i64,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

/// Validate + run one allowlisted command. Pure-ish seam so tests hit the
/// refusal logic without spawning processes where possible.
#[cfg(test)]
fn exec_effect(body: &str) -> Result<ExecOutput, String> {
    exec_effect_for(body, std::time::Duration::from_secs(EXEC_TIMEOUT_SECS))
}

/// [`exec_effect`] with an injectable budget — the seam the deadline pin
/// drives (the honest re-pin; the old string-contains pin could never
/// fail: its target literal occurred only inside the assertion itself).
#[cfg(test)]
pub(crate) fn exec_effect_for(
    body: &str,
    budget: std::time::Duration,
) -> Result<ExecOutput, String> {
    exec_effect_in(
        body,
        &ExecRoot {
            cwd: workdir(),
            budget,
            stop: None,
            deadline: None,
        },
    )
}

/// One command in the working directory and budget the host chose: the
/// one process path.
pub(crate) fn exec_effect_in(body: &str, root: &ExecRoot) -> Result<ExecOutput, String> {
    let cwd = root.cwd.as_path();
    // The budget is the smaller of the call's timeout and the run's wall
    // time left (hardening A2): the wall cap bounds a call, not a turn.
    let budget = match root.deadline {
        None => root.budget,
        Some(deadline) => {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err("exec refused: the run's wall time is spent".into());
            }
            root.budget.min(left)
        }
    };
    let stopped = || root.stop.as_ref().is_some_and(|stop| stop());
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|_| "invalid exec payload".to_string())?;
    let mut argv: Vec<String> = v
        .get("argv")
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .map(|x| x.as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default();
    if argv.is_empty() || argv.iter().any(String::is_empty) {
        return Err("exec requires a non-empty argv".into());
    }
    let argv0 = argv.remove(0);
    argv0_admission(&argv0, &exec_allowlist())?;
    // Danger-screen runs per argv element — a file argument containing
    // shell metacharacters must not evade (or falsely trip) heuristics that
    // reason about tokenization of a re-joined command line.
    for arg in std::iter::once(&argv0).chain(argv.iter()) {
        exec_mediation(arg).map_err(|e| format!("dangerous command refused: {e}"))?;
    }

    let cwd = cwd.to_path_buf();
    if !cwd.is_dir() {
        return Err("workdir does not exist".into());
    }

    // The OS boundary wraps INSIDE the one process path: the selected
    // backend (by default the platform's) runs the same screened argv;
    // only an explicit `inherited` takes the plain spawn below.
    let backend = crate::workflow::sandbox::selected_backend_for_exec()?;
    if backend != brain_engine_sdk::sandbox::Backend::Inherited {
        use brain_engine_sdk::sandbox::{KillReason, SandboxStatus};
        let mut full_argv = Vec::with_capacity(argv.len() + 1);
        full_argv.push(argv0.clone());
        full_argv.extend(argv.iter().cloned());
        let outcome = crate::workflow::sandbox::exec_sandboxed(
            brain_engine_sdk::sandbox::SandboxSpec {
                argv: full_argv,
                workdir: cwd.clone(),
                budget,
            },
            backend,
            root.stop.clone(),
        );
        return match outcome.status {
            SandboxStatus::Exited { code } => Ok(ExecOutput {
                exit_code: code as i64,
                stdout: outcome.stdout,
                stderr: outcome.stderr,
            }),
            SandboxStatus::Killed {
                reason: KillReason::Deadline,
            } => Err("exec exceeded time budget".into()),
            SandboxStatus::Killed {
                reason: KillReason::Cancelled,
            } => Err("exec cancelled: the run was stopped".into()),
            SandboxStatus::Killed { reason } => Err(format!("exec terminated: {reason:?}")),
            SandboxStatus::Refused { reason } => Err(reason),
        };
    }

    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new(&argv0);
    // Its own process group (hardening A2): the kill below reaches what
    // the command leaves behind, and never the server.
    cmd.process_group(0);
    cmd.args(&argv)
        .current_dir(&cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // The child gets a MINIMAL environment, never the server's: env_clear
    // then re-add only what a sane tool needs. Secrets (audit-chain key,
    // bearer tokens, JWT keys) and configuration must not be exfiltratable
    // by any allowlisted program that prints its environment.
    cmd.env_clear();
    cmd.env("PATH", child_path());
    cmd.env("HOME", &cwd);
    cmd.env("TMPDIR", std::env::temp_dir());
    let mut child = cmd.spawn().map_err(|e| format!("spawn failed: {e}"))?;
    // Drain stdout/stderr on threads so a chatty child can never wedge on a
    // full pipe while we poll for exit; each stream is capped at 64 KiB.
    use std::io::Read;
    fn drain<R: Read + Send + 'static>(
        pipe: Option<R>,
        cap: usize,
    ) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let mut chunk = [0u8; 8192];
                loop {
                    match p.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let take = n.min(cap.saturating_sub(buf.len()));
                            buf.extend_from_slice(&chunk[..take]);
                            // Past the cap: keep draining (discard) so the
                            // child cannot block, but record nothing more.
                        }
                    }
                }
            }
            buf
        })
    }
    let out_reader = drain(child.stdout.take(), EFFECT_OUTPUT_CAP);
    let err_reader = drain(child.stderr.take(), EFFECT_OUTPUT_CAP);
    let deadline = std::time::Instant::now() + budget;
    use crate::workflow::sandbox::{end_group, join_bounded, kill_group};
    loop {
        // Deadbolt (X-M5): every exit from this loop kills the child's
        // group and reaps the child, and no pipe reader can hold the call
        // past its bound.
        let failure = match child.try_wait() {
            Ok(Some(status)) => {
                // Done: anything it left in its group dies with the call.
                if let Err(e) = kill_group(child.id()) {
                    tracing::warn!(error = %e, "exec: the leftover-group kill failed");
                }
                return Ok(ExecOutput {
                    exit_code: status.code().unwrap_or(-1) as i64,
                    stdout: join_bounded(out_reader),
                    stderr: join_bounded(err_reader),
                });
            }
            Ok(None) if stopped() => "exec cancelled: the run was stopped".to_string(),
            Ok(None) if std::time::Instant::now() >= deadline => {
                "exec exceeded time budget".to_string()
            }
            Ok(None) => {
                std::thread::sleep(std::time::Duration::from_millis(25));
                continue;
            }
            Err(e) => format!("wait failed: {e}"),
        };
        end_group(&mut child, &failure);
        join_bounded(out_reader);
        join_bounded(err_reader);
        return Err(failure);
    }
}

/// Http mediation handler. Body shape: `{"host": "...", "path": "/..."}`.
/// Remote = HTTPS only; loopback hosts may use plain http. The client is the
/// shared hardened egress client (redirects refused, 5 s / 15 s bounds).
fn run_mediated_http(
    host: &SqliteWorkflowHost,
    engine: &str,
    body: &str,
) -> Result<String, String> {
    const WHO: &str = "workflow/hostcall/http";
    let deny = |reason: String| {
        if let Err(e) = host.audit(
            AuditKind::Workflow,
            engine,
            WHO,
            AuditStatus::Denied,
            &reason,
        ) {
            return Err(e.to_string());
        }
        Err(reason)
    };
    let v: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return deny("invalid http payload".into()),
    };
    let host_name = v
        .get("host")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let path = v.get("path").and_then(|x| x.as_str()).unwrap_or("/");
    if host_name.is_empty()
        || !host_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':')
    {
        return deny("invalid host".into());
    }
    if !http_allowlist()
        .iter()
        .any(|e| e.eq_ignore_ascii_case(&host_name))
    {
        return deny("host not in http allowlist".into());
    }
    if !path.starts_with('/') {
        return deny("path must start with '/'".into());
    }
    let url = build_url(&host_name, path);
    // Deadbolt: the client for an allowlisted host is the PINNED one (first
    // resolution wins for the process lifetime — rebinding closed). A host
    // that never resolves refuses here (`egress_unresolved`), audited.
    let client = match pinned_hostcall_client(&host_name) {
        Ok(c) => c,
        Err(e) => return deny(format!("egress refused: {e}")),
    };
    // The handler seam is sync; egress rides a throwaway current-thread
    // runtime (the webhook drain worker's posture).
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    let sent = rt.block_on(async { client.get(&url).send().await });
    match sent {
        Ok(resp) => {
            // Refuse declared-oversized bodies BEFORE buffering them — a cap
            // applied after `bytes()` would still have read it all (memory
            // amplification via an allowlisted host). Bodies without a length
            // are caught by the post-read truncate instead.
            if resp
                .content_length()
                .is_some_and(|n| n as usize > EFFECT_OUTPUT_CAP)
            {
                return deny("body exceeds 64 KiB".into());
            }
            let status = resp.status().as_u16();
            match rt.block_on(resp.bytes()) {
                Ok(b) => {
                    let mut text = b.to_vec();
                    text.truncate(EFFECT_OUTPUT_CAP);
                    let payload =
                        serde_json::json!({"status": status, "body": String::from_utf8_lossy(&text)})
                            .to_string();
                    let result = sanitized(&payload)?;
                    host.audit(
                        AuditKind::Workflow,
                        engine,
                        WHO,
                        AuditStatus::Ok,
                        &host_name,
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(result)
                }
                Err(e) => deny(format!("read failed: {e}")),
            }
        }
        Err(e) => deny(format!("request failed: {e}")),
    }
}

/// Events mediation handler: the outbox is the ONLY event door. Name carries
/// the run id; body is `{topic, payload, idempotency_key}`. Non-`workflow/*`
/// topics are refused (the alert bus stays server-owned).
fn run_mediated_event(
    host: &SqliteWorkflowHost,
    engine: &str,
    run: &str,
    body: &str,
) -> Result<String, String> {
    let run_id: i64 = match run.parse() {
        Ok(id) => id,
        Err(_) => return deny_simple(host, engine, "workflow/hostcall/events", "invalid run key"),
    };
    let who = format!("workflow/hostcall/events/run:{run_id}");
    let deny = |reason: String| {
        if let Err(e) = host.audit(
            AuditKind::Workflow,
            engine,
            &who,
            AuditStatus::Denied,
            &reason,
        ) {
            return Err(e.to_string());
        }
        Err(reason)
    };
    let v: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return deny("invalid events payload".into()),
    };
    let topic = v.get("topic").and_then(|x| x.as_str()).unwrap_or_default();
    let payload = v.get("payload").and_then(|x| x.as_str()).unwrap_or("");
    let key = v
        .get("idempotency_key")
        .and_then(|x| x.as_str())
        .unwrap_or_default();
    let parent = v.get("parent_event_id").and_then(|x| x.as_i64());
    if !topic.starts_with("workflow/") || topic.len() > 128 {
        return deny("topic must be under workflow/*".into());
    }
    if payload.len() > EFFECT_OUTPUT_CAP {
        return deny("payload exceeds 64 KiB".into());
    }
    if key.is_empty() || key.len() > 256 {
        return deny("idempotency_key out of bounds".into());
    }
    match host.enqueue_with_parent(run_id, parent, topic, payload, key) {
        Ok((created, event_id)) => {
            host.audit(AuditKind::Workflow, engine, &who, AuditStatus::Ok, topic)
                .map_err(|e| e.to_string())?;
            // The id rides the receipt so the engine can parent its NEXT
            // emission without a second read.
            Ok(format!("enqueued:{created}:{event_id}"))
        }
        Err(e) => deny(format!("enqueue failed: {e}")),
    }
}

/// knowledge_suggest tool: the domain-scoped, quarantine-clean suggestion
/// read for `run_id`'s domain, sanitized. Body shape:
/// `{"run_id": <id>, "query": "..."}`.
fn run_knowledge_suggest(host: &SqliteWorkflowHost, body: &str) -> Result<String, String> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|_| "invalid suggest payload".to_string())?;
    let run_id = v
        .get("run_id")
        .and_then(|x| x.as_i64())
        .ok_or_else(|| "run_id required".to_string())?;
    let q = v
        .get("query")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .trim();
    if q.is_empty() || q.len() > 512 {
        host.audit(
            AuditKind::Workflow,
            "engine",
            &format!("workflow/hostcall/tool/knowledge_suggest/run:{run_id}"),
            AuditStatus::Denied,
            "query out of bounds",
        )
        .map_err(|e| e.to_string())?;
        return Err("query out of bounds".into());
    }
    // The LIKE pattern escapes `%`/`_`/`\` so the query cannot inject
    // wildcards (data-shape class, same posture as the HTTP handler).
    let mut pattern = String::with_capacity(q.len() * 2);
    for c in q.chars() {
        match c {
            '%' | '_' | '\\' => {
                pattern.push('\\');
                pattern.push(c);
            }
            _ => pattern.push(c),
        }
    }
    // Substring match on both ends.
    pattern.insert(0, '%');
    pattern.push('%');
    let who = format!("workflow/hostcall/tool/knowledge_suggest/run:{run_id}");
    let hits = host.with_conn(|conn| {
        // Fail closed on an unknown run: a deleted run must not read as an
        // empty (ok) answer — resolve the domain explicitly first.
        let domain: String = conn
            .query_row(
                "SELECT domain FROM workflow_runs WHERE id = ?1",
                rusqlite::params![run_id],
                |r| r.get(0),
            )
            .map_err(|_| "run not found".to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT k.id, k.title, k.content FROM knowledge k \
                 WHERE k.domain = ?1 \
                   AND k.flagged = 0 \
                   AND (k.expires_at IS NULL OR k.expires_at >= ?2) \
                   AND k.content LIKE ?3 ESCAPE '\\' LIMIT 5",
            )
            .map_err(|e| e.to_string())?;
        let now = jiff::Timestamp::now().as_second();
        let rows = stmt
            .query_map(rusqlite::params![domain, now, pattern], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, i64>(0)?,
                    "title": r.get::<_, String>(1)?,
                    "snippet": r.get::<_, String>(2)?.chars().take(200).collect::<String>(),
                }))
            })
            .map_err(|e| e.to_string())?
            .filter_map(|r| r.ok())
            .collect::<Vec<_>>();
        Ok(rows)
    })?;
    let payload = serde_json::Value::Array(hits).to_string();
    let result = sanitized(&payload)?;
    host.audit(
        AuditKind::Workflow,
        "engine",
        &who,
        AuditStatus::Ok,
        "suggest",
    )
    .map_err(|e| e.to_string())?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    /// The exec bound sits BELOW the loop's tool timeout (loops-harden
    /// audit K5): at equal bounds the tool timeout fires first, abandons
    /// the blocking call and leaves the child to be killed later, so the
    /// exec's own kill-and-reap never gets to be the bound that ends it.
    #[test]
    fn the_exec_bound_sits_below_the_tool_timeout() {
        assert!(
            std::time::Duration::from_secs(EXEC_TIMEOUT_SECS)
                < crate::agentloop::run_loop::TOOL_TIMEOUT,
            "exec {EXEC_TIMEOUT_SECS}s must end before the tool timeout"
        );
    }

    use super::*;
    use crate::config;
    use crate::migration::run_migration;
    use crate::register_sqlite_vec::register_sqlite_vec;
    use brain_engine_sdk::hostcall::DispatchError;
    use brain_engine_sdk::trust::{Decision, EngineOverride, PolicyMode};

    /// Env-mutating tests serialize on the GLOBAL env lock (lib.rs
    /// test_support): env reads are process-global, and the agent loop's
    /// exec-bridge tests mutate the same vars from another module — a
    /// module-local lock would race them exactly the way the standby
    /// proptest once flaked on CI.
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        crate::test_support::lock_env()
    }

    fn host() -> Arc<SqliteWorkflowHost> {
        register_sqlite_vec();
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let mgr = crate::pool::SqliteConnectionManager::file(tmp.path());
        let pool = r2d2::Pool::builder().max_size(2).build(mgr).unwrap();
        run_migration(&mut pool.get().unwrap(), config::DB_MMAP_SIZE_MIB).unwrap();
        pool.get()
            .unwrap()
            .execute(
                "INSERT INTO workflow_runs(domain, kind, state_json, status, created_at, updated_at)
                 VALUES ('acme', 'interview', '{\"note\":\"mail jane@example.com\"}', 'active', 1, 1)",
                [],
            )
            .unwrap();
        Arc::new(SqliteWorkflowHost::new(pool))
    }

    /// The preflight line's symlink closure: a symlink planted inside an
    /// allowlisted prefix pointing OUTSIDE it is refused — the RESOLVED
    /// path must still match the allowlist. An honest binary inside the
    /// prefix stays admitted.
    #[test]
    fn symlink_prefix_masquerade_refused() {
        let dir = tempfile::TempDir::new().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let honest = bin.join("honest-tool");
        std::fs::write(&honest, b"#!/bin/sh\n").unwrap();
        // the outside target
        let outside = dir.path().join("evil-real");
        std::fs::write(&outside, b"#!/bin/sh\n").unwrap();
        let planted = bin.join("planted");
        std::os::unix::fs::symlink(&outside, &planted).unwrap();
        // macOS /tmp is itself a symlink (/tmp → /private/var/...): build
        // the allowlist from the CANONICAL prefix so the honest case tests
        // the admission law, not the OS temp-dir aliasing.
        let bin_canon = std::fs::canonicalize(&bin).unwrap();
        let allowlist = vec![format!("{}/", bin_canon.display())];
        // Paths as the operator would invoke them (same convention as the
        // allowlist) — the honest tool: admitted (canonicalize stays in).
        let honest_path = bin_canon.join("honest-tool");
        assert!(argv0_allowed(&honest_path.to_string_lossy(), &allowlist));
        // The planted symlink: textual match under the prefix, RESOLVED
        // path outside it → refuse.
        let planted_path = bin_canon.join("planted");
        assert!(
            !argv0_allowed(&planted_path.to_string_lossy(), &allowlist),
            "a symlink masquerading under the prefix must refuse"
        );
        // The merged-usr alias (Ubuntu: /bin -> /usr/bin): an allowlist
        // entry whose directory is itself a symlink must still admit the
        // honest binary — canonical(entry) == canonical(argv0).
        let alias = dir.path().join("alias-bin");
        std::os::unix::fs::symlink(&bin_canon, &alias).unwrap();
        let alias_tool = alias.join("honest-tool");
        let alias_allow = vec![format!("{}", alias.join("honest-tool").display())];
        assert!(
            argv0_allowed(&alias_tool.to_string_lossy(), &alias_allow),
            "an allowlist entry through a symlinked DIRECTORY admits the honest binary"
        );
        // ...but the same alias trick cannot smuggle a DIFFERENT binary:
        // allowlisting alias-bin/honest-tool does not admit bin/planted.
        assert!(
            !argv0_allowed(&planted_path.to_string_lossy(), &alias_allow),
            "an alias-entry allowlist must not admit a sibling the operator never named"
        );
        // Bare names resolve through PATH search at spawn — never admitted,
        // even when textually allowlisted.
        assert!(
            !argv0_allowed("ls", &["ls".to_string()]),
            "bare names must refuse (no PATH lookup)"
        );
    }

    /// The LIVE-mediation pin (the Loop line's exec bridge deleted the
    /// dormancy pin BY DESIGN in the same commit it wired this): the
    /// hardened mediation now has EXACTLY ONE production wiring — the
    /// agent loop's exec bridge — and no other. The contract now counts
    /// from files to OCCURRENCES: a second build call inside the same
    /// file is the same scattered-wiring rot the file count already
    /// refuses, and a file-count pin alone would pass it silently. Any
    /// additional call site under `src/` fails here first. (The needle and
    /// the failure messages below are built by concatenation so THIS
    /// test's own source — which the walk also scans — never self-matches.)
    #[test]
    fn hostcalls_build_wiring_stays_exactly_the_loop_bridge() {
        fn walk(
            dir: &std::path::Path,
            hits: &mut Vec<std::path::PathBuf>,
            occurrences: &mut usize,
            files: &mut usize,
        ) {
            // Built by concatenation so THIS test's own source (which names
            // the needle to scan for) never self-matches — the recursion
            // reaches this file too, where the literal would live.
            let needle = concat!("hostcalls::bu", "ild(");
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    walk(&path, hits, occurrences, files);
                    continue;
                }
                *files += 1;
                let body = std::fs::read_to_string(&path).unwrap();
                let count = body.matches(needle).count();
                if count > 0 {
                    hits.push(path);
                    *occurrences += count;
                }
            }
        }
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut hits: Vec<std::path::PathBuf> = Vec::new();
        let mut occurrences = 0usize;
        let mut files = 0usize;
        walk(
            &manifest.join("src"),
            &mut hits,
            &mut occurrences,
            &mut files,
        );
        assert!(files > 100, "sanity: the walk scanned {files} files");
        assert_eq!(
            hits.len(),
            1,
            "exactly ONE production wiring of the mediation — the loop's exec bridge"
        );
        assert_eq!(
            occurrences,
            1,
            "the wiring contract counts OCCURRENCES, not files — a second {} \
             inside the same file is the same rot",
            concat!("hostcalls::bu", "ild(")
        );
        assert!(
            hits[0].starts_with(manifest.join("src/agentloop")),
            "the wiring lives in the agent loop's exec bridge, not {:?}",
            hits[0]
        );
    }

    /// THE deadline pin, rewritten honest (v1.28.76): the .75
    /// `exec_spawn_carries_kill_on_drop` asserted a source string whose only
    /// occurrence was the assertion itself — it could never fail, and the
    /// exec spawn is `std::process::Command` (no drop-kill exists). What
    /// this seam owns is the DEADLINE branch, and the branch's kill + wait +
    /// join are the same block that returns the error — so a child that was
    /// NOT killed would keep `wait()`/the pipe readers blocked for its full
    /// runtime and blow the elapsed bound. A 30 s `sleep` budgeted at 250 ms
    /// must return the deadline refusal in seconds.
    #[test]
    fn exec_deadline_kills_child() {
        let _g = env_lock();
        unsafe {
            std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/bin/sleep");
        }
        let started = std::time::Instant::now();
        let err = exec_effect_for(
            r#"{"argv":["/bin/sleep","30"]}"#,
            std::time::Duration::from_millis(250),
        )
        .expect_err("the deadline must fire");
        assert_eq!(err, "exec exceeded time budget");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "the child must be killed + reaped at the deadline, not awaited: {:?}",
            started.elapsed()
        );
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
    }

    #[test]
    fn exec_and_env_are_denied_under_production_policy() {
        let _g = env_lock();
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
        let ctx = build(host(), "engine-a");
        assert!(matches!(
            ctx.dispatch("exec", "sh", "ls"),
            Err(DispatchError::Denied(_))
        ));
    }

    #[test]
    fn log_dispatch_runs_and_audits() {
        let ctx = build(host(), "engine-a");
        let out = ctx.dispatch("log", "boot", "hello").unwrap();
        assert!(out.starts_with("logged:boot:"));
        drop(ctx);
    }

    #[test]
    fn secret_mediation_never_publishes_material() {
        unsafe { std::env::set_var("BRAIN_BROKER_HC_TEST_KEY", "supersecret") }
        let ctx = build(host(), "engine-a");
        let out = ctx
            .dispatch("tool", "secret_status", "broker_hc_test")
            .unwrap();
        unsafe { std::env::remove_var("BRAIN_BROKER_HC_TEST_KEY") }
        assert_eq!(out, r#"{"configured":true}"#);
        assert!(!out.contains("supersecret"));

        let miss = ctx
            .dispatch("tool", "secret_status", "never_configured")
            .unwrap();
        assert_eq!(miss, r#"{"configured":false}"#);

        // Name-shape validation refuses injection-ish payloads.
        assert!(
            ctx.dispatch("tool", "secret_status", "bad name; rm -rf")
                .is_err()
        );
    }

    #[test]
    fn mediated_exec_refuses_destructive_commands() {
        let ctx = build(host(), "engine-a");
        assert!(ctx.dispatch("tool", "mediated_exec", "ls -l").is_ok());
        assert!(matches!(
            ctx.dispatch("tool", "mediated_exec", "rm -rf / --no-preserve-root"),
            Err(DispatchError::Internal(_))
        ));
    }

    #[test]
    fn session_view_is_sanitized() {
        let ctx = build(host(), "engine-a");
        let view = ctx.dispatch("session", "1", "").unwrap();
        assert!(!view.contains("jane@example.com"));
        assert!(view.contains("[redacted:"));
        assert_eq!(
            ctx.dispatch("session", "999", "").unwrap_err(),
            DispatchError::Internal("run not found".into())
        );
    }

    #[test]
    fn http_denied_by_default_and_allowlisted_host_passes() {
        let _g = env_lock();
        unsafe { std::env::remove_var("BRAIN_ENGINE_HTTP_ALLOWLIST") }
        let ctx = build(host(), "engine-a");
        assert!(
            ctx.dispatch("http", "fetch", r#"{"host":"example.com","path":"/"}"#)
                .is_err(),
            "deny-by-default: no allowlist, no egress"
        );

        // Allowlisted loopback host against a one-shot local HTTP server.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Write};
            let (stream, _) = listener.accept().unwrap();
            // Read the request to its header terminator BEFORE responding —
            // writing while the client is still sending races hyper into a
            // connection reset.
            let mut r = BufReader::new(stream);
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let mut w = r.into_inner();
            let _ =
                w.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nhi");
        });
        unsafe { std::env::set_var("BRAIN_ENGINE_HTTP_ALLOWLIST", format!("127.0.0.1:{port}")) }
        let ctx = build(host(), "engine-a");
        let out = ctx
            .dispatch(
                "http",
                "fetch",
                &format!(r#"{{"host":"127.0.0.1:{port}","path":"/x"}}"#),
            )
            .unwrap();
        assert!(out.contains("\"status\":200"), "got: {out}");
        server.join().unwrap();
        unsafe { std::env::remove_var("BRAIN_ENGINE_HTTP_ALLOWLIST") }
    }

    #[test]
    fn http_refuses_redirects_and_non_https_remote() {
        // The scheme law is structural: remote hosts are forced onto https,
        // loopback may speak plain http; redirects are refused by the shared
        // egress client (pinned in webhook tests) — this pins the URL law.
        assert_eq!(build_url("example.com", "/a"), "https://example.com/a");
        assert_eq!(build_url("localhost", "/a"), "http://localhost/a");
        assert_eq!(build_url("127.0.0.1:8080", "/b"), "http://127.0.0.1:8080/b");

        // Host-shape validation refuses injection-ish payloads outright, and
        // a non-allowlisted remote host is denied even when configured.
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_HTTP_ALLOWLIST", "example.com") }
        let ctx = build(host(), "engine-a");
        for bad in [
            r#"{"host":"ex ample.com","path":"/"}"#,
            r#"{"host":"","path":"/"}"#,
            r#"{"host":"example.com","path":"no-slash"}"#,
            r#"{"host":"evil.com","path":"/"}"#,
        ] {
            assert!(ctx.dispatch("http", "f", bad).is_err(), "refused: {bad}");
        }
        unsafe { std::env::remove_var("BRAIN_ENGINE_HTTP_ALLOWLIST") }
    }

    #[test]
    fn events_handler_enforces_workflow_topic_prefix_and_size() {
        let h = host();
        let ctx = build(h.clone(), "engine-a");
        let ok = ctx
            .dispatch(
                "events",
                "1",
                r#"{"topic":"workflow/log","payload":"{\"a\":1}","idempotency_key":"k-ev-1"}"#,
            )
            .unwrap();
        assert_eq!(ok, "enqueued:true:1", "receipt carries the event id");
        // Replay by key is an idempotent no-op receipt (same id resolved).
        let replay = ctx
            .dispatch(
                "events",
                "1",
                r#"{"topic":"workflow/log","payload":"{}","idempotency_key":"k-ev-1"}"#,
            )
            .unwrap();
        assert_eq!(replay, "enqueued:false:1");

        // Non-workflow topics are refused — the alert bus stays server-owned.
        for bad_topic in ["alerts/page", "workflow", "", "../secrets"] {
            let body =
                format!(r#"{{"topic":"{bad_topic}","payload":"{{}}","idempotency_key":"k-x"}}"#);
            assert!(
                ctx.dispatch("events", "1", &body).is_err(),
                "topic refused: {bad_topic}"
            );
        }

        // Payloads over 64 KiB and missing keys are refused.
        let big_payload = "y".repeat(64 * 1024 + 1);
        let body = format!(
            r#"{{"topic":"workflow/log","payload":"{big_payload}","idempotency_key":"k-big"}}"#
        );
        assert!(ctx.dispatch("events", "1", &body).is_err());
        assert!(
            ctx.dispatch("events", "1", r#"{"topic":"workflow/x","payload":"{}"}"#)
                .is_err()
        );
    }

    #[test]
    fn ui_denied_with_named_reason() {
        // Under production policy ui prompts → server-side Denied (Prompt ==
        // Denied until Witness wires the GUI).
        let ctx = build(host(), "engine-a");
        let err = ctx.dispatch("ui", "dialog", "{}").unwrap_err();
        assert!(matches!(err, DispatchError::Denied(_)));

        // And even where policy would admit it, the handler names its refusal
        // (an explicit refusal, not an absence).
        let h = host();
        let open_ctx = HostCallContext::new(h.clone(), ExtensionPolicy::permissive(), "engine-a");
        register_handlers(&open_ctx, &h, "engine-a", None);
        let err = open_ctx.dispatch("ui", "dialog", "{}").unwrap_err();
        assert_eq!(err.to_string(), "internal: reserved: lands with Cockpit");
    }

    #[test]
    fn hostcall_table_is_exhaustive() {
        let ctx = build(host(), "engine-a");
        for wire in ["tool", "exec", "http", "session", "events", "ui", "log"] {
            assert!(
                ctx.has_handler(HostCallKind::parse(wire).unwrap()),
                "kind `{wire}` must have a registered handler"
            );
        }
    }

    #[test]
    fn dispatch_counter_increments_per_kind_and_report_carries_it() {
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "") }
        let ctx = build(host(), "engine-a");
        ctx.dispatch("log", "boot", "hello").unwrap();
        ctx.dispatch("log", "boot", "again").unwrap();
        assert!(ctx.dispatch("exec", "sh", "ls").is_err()); // denied counts too
        ctx.dispatch("tool", "secret_status", "nope_missing")
            .unwrap();
        let counters = ctx.counters();
        assert_eq!(
            counters.get(&("boot".to_string(), "log".to_string())),
            Some(&2)
        );
        assert_eq!(
            counters.get(&("sh".to_string(), "exec".to_string())),
            Some(&1),
            "denials tally"
        );
        assert!(counters.contains_key(&("secret_status".to_string(), "tool".to_string())));
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") }
    }

    #[test]
    fn knowledge_suggest_is_domain_scoped_and_sanitized() {
        let h = host();
        // Seed knowledge in TWO domains; only the run's domain may answer.
        h.with_conn(|c| -> Result<(), String> {
            c.execute(
                "INSERT INTO knowledge(domain, title, content, flagged, source) VALUES ('acme','Acme runbook','mail jane@example.com for access',0,'manual')",
                [],
            )
            .map_err(|e| e.to_string())?;
            c.execute(
                "INSERT INTO knowledge(domain, title, content, flagged, source) VALUES ('other','Other runbook','mail boss@other.example for help',0,'manual')",
                [],
            )
            .map_err(|e| e.to_string())?;
            c.execute(
                "INSERT INTO knowledge(domain, title, content, flagged, source) VALUES ('acme','Flagged acme','runbook secret sauce',1,'manual')",
                [],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
        .unwrap();

        let ctx = build(h.clone(), "engine-a");
        let body = serde_json::json!({"run_id": 1, "query": "access"}).to_string();
        let out = ctx.dispatch("tool", "knowledge_suggest", &body).unwrap();
        assert!(out.contains("[redacted:"), "PII sanitized: {out}");
        assert!(!out.contains("jane@example.com"), "raw PII crossed: {out}");
        assert!(
            !out.contains("boss@other.example"),
            "cross-domain row leaked: {out}"
        );
        assert!(
            !out.contains("secret sauce"),
            "flagged (quarantined) row leaked: {out}"
        );

        // Query bounds fail closed.
        assert!(
            ctx.dispatch("tool", "knowledge_suggest", r#"{"run_id":1,"query":""}"#)
                .is_err()
        );
        let too_long = serde_json::json!({"run_id": 1, "query": "x".repeat(513)}).to_string();
        assert!(
            ctx.dispatch("tool", "knowledge_suggest", &too_long)
                .is_err()
        );

        // A missing run fails closed — never an empty (ok) answer.
        let missing = serde_json::json!({"run_id": 999, "query": "access"}).to_string();
        assert!(
            ctx.dispatch("tool", "knowledge_suggest", &missing)
                .unwrap_err()
                .to_string()
                .contains("run not found")
        );
    }

    /// A rooted context runs exec in the directory the host chose (a
    /// coding run's worktree), not the engine default directory; the
    /// payload cannot move it.
    #[test]
    fn a_rooted_context_runs_exec_in_its_root() {
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/bin/pwd") };
        let root = tempfile::tempdir().unwrap();
        let ctx = build_rooted(
            host(),
            "engine-a",
            ExecRoot {
                cwd: root.path().to_path_buf(),
                budget: std::time::Duration::from_secs(10),
                stop: None,
                deadline: None,
            },
        );
        let out = ctx
            .dispatch("exec", "coding-exec", r#"{"argv":["/bin/pwd"],"cwd":"/"}"#)
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let printed = std::path::PathBuf::from(v["stdout"].as_str().unwrap().trim());
        assert_eq!(
            printed.canonicalize().unwrap(),
            root.path().canonicalize().unwrap(),
            "exec ran in the root: {out}"
        );
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
    }

    /// The rooted budget is the one the host gave, not the 25 s default.
    #[test]
    fn a_rooted_context_keeps_its_own_budget() {
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/bin/sleep") };
        let root = tempfile::tempdir().unwrap();
        let ctx = build_rooted(
            host(),
            "engine-a",
            ExecRoot {
                cwd: root.path().to_path_buf(),
                budget: std::time::Duration::from_millis(300),
                stop: None,
                deadline: None,
            },
        );
        let started = std::time::Instant::now();
        let err = ctx
            .dispatch("exec", "coding-exec", r#"{"argv":["/bin/sleep","5"]}"#)
            .unwrap_err();
        assert!(err.to_string().contains("time budget"), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
    }

    /// A2 helper: an executable script in `dir`, allowlisted alone.
    fn allow_script(dir: &std::path::Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = path.canonicalize().unwrap().to_string_lossy().into_owned();
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", &path) };
        path
    }

    fn rooted(cwd: &std::path::Path, budget: std::time::Duration) -> ExecRoot {
        ExecRoot {
            cwd: cwd.to_path_buf(),
            budget,
            stop: None,
            deadline: None,
        }
    }

    fn alive(pid: &str) -> bool {
        std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// Hardening A2: a command that leaves a child holding its stdout and
    /// exits returns promptly, and the child does not outlive the call
    /// (its process group is killed). Before the fix the reader join
    /// waited for the grandchild's pipe: 30 s.
    #[test]
    fn exec_kills_the_group_a_command_leaves_behind() {
        let _g = env_lock();
        let root = tempfile::tempdir().unwrap();
        let script = allow_script(root.path(), "fork.sh", "/bin/sleep 30 &\necho $!");
        let started = std::time::Instant::now();
        let out = exec_effect_in(
            &serde_json::json!({ "argv": [script] }).to_string(),
            &rooted(root.path(), std::time::Duration::from_secs(3)),
        )
        .expect("the script exits 0");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "returned at most 2 s past the 3 s budget: {:?}",
            started.elapsed()
        );
        let pid = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert!(!pid.is_empty(), "the script printed its child's pid");
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!alive(&pid), "the left-behind child {pid} was killed");
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
    }

    /// Hardening A2: the run's cancel reaches a running exec; the call
    /// ends within 250 ms of it.
    #[test]
    fn exec_ends_when_the_run_is_cancelled() {
        let _g = env_lock();
        let root = tempfile::tempdir().unwrap();
        let script = allow_script(root.path(), "slow.sh", "/bin/sleep 30");
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut r = rooted(root.path(), std::time::Duration::from_secs(20));
        let seen = Arc::clone(&flag);
        r.stop = Some(Arc::new(move || {
            seen.load(std::sync::atomic::Ordering::SeqCst)
        }));
        let setter = Arc::clone(&flag);
        let cancelled_at = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            setter.store(true, std::sync::atomic::Ordering::SeqCst);
            std::time::Instant::now()
        });
        let err = exec_effect_in(&serde_json::json!({ "argv": [script] }).to_string(), &r)
            .expect_err("a cancelled exec is an error");
        let ended = std::time::Instant::now();
        let cancelled_at = cancelled_at.join().unwrap();
        assert!(err.contains("cancelled"), "{err}");
        assert!(
            ended.duration_since(cancelled_at) < std::time::Duration::from_millis(250),
            "ended {:?} after the cancel",
            ended.duration_since(cancelled_at)
        );
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
    }

    /// Hardening A2: the budget is the smaller of the exec timeout and
    /// the run's wall time left, so the wall cap bounds a call.
    #[test]
    fn exec_stops_at_the_run_wall_deadline() {
        let _g = env_lock();
        let root = tempfile::tempdir().unwrap();
        let script = allow_script(root.path(), "slow.sh", "/bin/sleep 30");
        let mut r = rooted(root.path(), std::time::Duration::from_secs(300));
        r.deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(500));
        let started = std::time::Instant::now();
        let err = exec_effect_in(&serde_json::json!({ "argv": [script] }).to_string(), &r)
            .expect_err("the wall deadline fires");
        assert!(err.contains("time budget"), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // A call that starts after the wall is spent never spawns.
        r.deadline = Some(std::time::Instant::now());
        let err = exec_effect_in(&serde_json::json!({ "argv": [script] }).to_string(), &r)
            .expect_err("no wall time left");
        assert!(err.contains("wall time"), "{err}");
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
    }

    /// Hardening A2: the child leads its own process group, never the
    /// server's (so a group kill can never reach the server). Run on the
    /// inherited path: `/bin/ps` is setuid and an OS sandbox refuses it.
    /// The sandboxed path's group is proven by the group-kill pin above,
    /// which can only pass if the child leads its group.
    #[test]
    fn exec_child_leads_its_own_process_group() {
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_SANDBOX_BACKEND", "inherited") };
        let root = tempfile::tempdir().unwrap();
        let script = allow_script(root.path(), "pg.sh", "/bin/ps -o pgid= -p $$");
        let out = exec_effect_in(
            &serde_json::json!({ "argv": [script] }).to_string(),
            &rooted(root.path(), std::time::Duration::from_secs(10)),
        )
        .expect("ps runs");
        let child_group = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let ours = std::process::Command::new("/bin/ps")
            .args(["-o", "pgid=", "-p", &std::process::id().to_string()])
            .output()
            .unwrap();
        let ours = String::from_utf8_lossy(&ours.stdout).trim().to_string();
        assert!(!child_group.is_empty(), "ps printed: {out:?}");
        assert_ne!(child_group, ours, "the child is not in the server's group");
        unsafe {
            std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST");
            std::env::remove_var("BRAIN_ENGINE_SANDBOX_BACKEND");
        }
    }

    /// Hardening 9.2 (NixOS), on planted symlinks: a program in a symlink
    /// farm (`/run/current-system/sw/bin/cargo` -> `/nix/store/...`) is
    /// admitted by its exact path, and a directory-prefix entry for the
    /// farm is refused by name with the reason, not silently.
    #[test]
    fn a_symlink_farm_admits_exact_paths_and_names_the_prefix_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store/abc-cargo/bin");
        let farm = dir.path().join("farm/bin");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(&farm).unwrap();
        std::fs::write(store.join("cargo"), "#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink(store.join("cargo"), farm.join("cargo")).unwrap();
        let argv0 = farm.join("cargo").to_string_lossy().into_owned();

        assert_eq!(
            argv0_admission(&argv0, std::slice::from_ref(&argv0)),
            Ok(())
        );
        let prefix = format!("{}/", farm.to_string_lossy());
        let err = argv0_admission(&argv0, &[prefix]).expect_err("prefix refused");
        assert!(err.contains("outside the allowlisted directory"), "{err}");
        assert!(err.contains("list each program by its exact path"), "{err}");
        assert_eq!(
            argv0_admission("/nowhere/cargo", &["/elsewhere/".to_string()]),
            Err("argv0 not in exec allowlist".to_string())
        );
    }

    /// Hardening 9.2 (NixOS): the exec child's PATH carries the system
    /// profile's bin dir when one exists, and nothing from the server's
    /// own environment.
    #[test]
    fn the_child_path_adds_the_system_profile_and_nothing_else() {
        let _g = env_lock();
        let saved = std::env::var_os("PATH");
        unsafe { std::env::set_var("PATH", "/server/only/bin") };
        let without = child_path_for(None);
        let with = child_path_for(Some(std::path::Path::new("/run/current-system/sw/bin")));
        // SAFETY: the crate-wide env lock is held.
        unsafe {
            if let Some(p) = saved {
                std::env::set_var("PATH", p);
            } else {
                std::env::remove_var("PATH");
            }
        }
        assert_eq!(without, "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin");
        assert_eq!(
            with,
            "/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        );
        assert!(!with.contains("/server/only"));
    }

    /// The statuses of the exec rows whose detail is `detail`.
    fn exec_rows(h: &SqliteWorkflowHost, detail: &str) -> Vec<String> {
        let want = crate::audit::hash(detail);
        h.with_conn(|c| -> Result<Vec<String>, String> {
            let mut stmt = c
                .prepare("SELECT status FROM audit_events WHERE detail_hash = ?1 ORDER BY id")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([&want], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
        .unwrap()
    }

    /// Hardening B4: an exec row says which command ran, and a denied one
    /// says why and what was asked, so a forensics reader can answer
    /// "which command" for the one tool that runs commands.
    #[test]
    fn exec_rows_name_the_argv() {
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/bin/echo") };
        let h = host();
        let ctx = build(h.clone(), "engine-a");
        ctx.dispatch("exec", "1", r#"{"argv":["/bin/echo","hi"]}"#)
            .expect("echo runs");
        assert!(
            ctx.dispatch("exec", "1", r#"{"argv":["/bin/cat","x"]}"#)
                .is_err()
        );
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
        assert_eq!(exec_rows(&h, "mediated exec: /bin/echo hi"), vec!["ok"]);
        assert_eq!(
            exec_rows(&h, "argv0 not in exec allowlist; argv /bin/cat x"),
            vec!["denied"]
        );
    }

    /// Hardening B4: an exec row's argv is cut at its cap.
    #[test]
    fn exec_row_argv_is_capped() {
        let long = vec!["x".repeat(400), "y".repeat(400)];
        let shown = argv_for_audit(&serde_json::json!({ "argv": long }).to_string());
        assert!(shown.len() <= EXEC_AUDIT_ARGV_CAP, "{}", shown.len());
        assert!(shown.starts_with("xxx"));
    }

    #[test]
    fn hostcall_audits_resolve_the_run_domain_tenant() {
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/bin/echo") };
        let h = host();
        let ctx = build(h.clone(), "engine-a");
        assert!(
            ctx.dispatch("exec", "1", r#"{"argv":["/bin/cat","x"]}"#)
                .is_err()
        );
        // Audit targets are stored hashed; assert via the resolved tenant.
        let rows: Vec<(String, String)> = h
            .with_conn(|c| -> Result<Vec<(String, String)>, String> {
                let mut stmt = c
                    .prepare(
                        "SELECT detail_hash, status FROM audit_events \
                         WHERE kind='workflow' AND tenant_id = 'acme' ORDER BY id",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(|e| e.to_string())?
                    .filter_map(|r| r.ok())
                    .collect();
                Ok(rows)
            })
            .unwrap();
        // The dispatch gate audit (target `exec/1`, global tenant) plus the
        // handler's run-scoped denial — only the latter lands on `acme`.
        let acme_denials = rows.iter().filter(|(_, s)| s == "denied").count();
        assert_eq!(acme_denials, 1, "exactly one run-scoped denial audited");
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
    }

    #[test]
    fn exec_child_gets_minimal_environment_not_the_servers() {
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/usr/bin/env") };
        // A canary the child must NOT see: the server's own configuration.
        unsafe { std::env::set_var("BRAIN_ENGINE_WORKDIR", std::env::temp_dir()) };
        let ctx = build(host(), "engine-a");
        let out = ctx
            .dispatch("exec", "1", r#"{"argv":["/usr/bin/env"]}"#)
            .unwrap_or_else(|e| panic!("env exec should run: {e}"));
        let text = String::from_utf8_lossy(out.as_bytes());
        assert!(
            !text.contains("BRAIN_ENGINE_EXEC_ALLOWLIST"),
            "allowlist config leaked into the child env"
        );
        assert!(
            !text.contains("AUDIT_CHAIN_KEY"),
            "audit key must never reach a child"
        );
        assert!(text.contains("PATH="), "minimal PATH is provided");
        assert!(text.contains("TMPDIR="), "TMPDIR is provided");
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") };
    }

    #[test]
    fn unknown_tool_fails_closed() {
        let ctx = build(host(), "engine-a");
        assert!(matches!(
            ctx.dispatch("tool", "wild_tool", "{}"),
            Err(DispatchError::Internal(_))
        ));
    }

    #[test]
    fn per_engine_allow_cannot_reinstate_denied_exec() {
        let _g = env_lock();
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") }
        let mut policy = production_policy("locked-engine");
        policy.per_engine.insert(
            "locked-engine".into(),
            EngineOverride {
                allow_caps: vec!["exec".into(), "env".into()],
                deny_caps: vec![],
            },
        );
        // The global deny outranks a per-engine allow — always.
        assert_eq!(policy.decide("locked-engine", "exec"), Decision::Denied);
        assert_eq!(policy.decide("locked-engine", "env"), Decision::Denied);
        assert_eq!(policy.mode, PolicyMode::Prompt);
    }

    #[test]
    fn exec_denied_when_allowlist_empty() {
        let _g = env_lock();
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") }
        assert!(exec_allowlist().is_empty());
        let ctx = build(host(), "engine-a");
        let err = ctx.dispatch("exec", "1", r#"{"argv":["ls"]}"#).unwrap_err();
        assert!(matches!(err, DispatchError::Denied(_)));
        // An explicit empty string keeps the same posture.
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "") }
        let ctx = build(host(), "engine-a");
        assert!(matches!(
            ctx.dispatch("exec", "1", r#"{"argv":["ls"]}"#),
            Err(DispatchError::Denied(_))
        ));
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") }
    }

    #[test]
    fn exec_runs_only_allowlisted_argv0_with_cwd_and_timeout() {
        let _g = env_lock();
        let tmp = tempfile::tempdir().unwrap();
        unsafe { std::env::set_var("BRAIN_ENGINE_WORKDIR", tmp.path()) }
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/bin/echo /bin/ls") }
        let ctx = build(host(), "engine-a");

        // Allowlisted argv0 runs (cwd pinned — `ls` lists the empty tempdir).
        let out = ctx
            .dispatch("exec", "1", r#"{"argv":["/bin/ls","-a"]}"#)
            .unwrap();
        assert!(out.contains("\"exit_code\":0"), "got: {out}");

        // Un-allowlisted argv0 is refused.
        let err = ctx
            .dispatch("exec", "1", r#"{"argv":["/bin/cat","/etc/hostname"]}"#)
            .unwrap_err();
        assert!(err.to_string().contains("not in exec allowlist"));

        // Destructive content is refused even when allowlisted.
        let err = ctx
            .dispatch("exec", "1", r#"{"argv":["/bin/echo","rm -rf /"]}"#)
            .unwrap_err();
        assert!(err.to_string().contains("dangerous command refused"));

        // Malformed payloads fail loudly.
        assert!(ctx.dispatch("exec", "1", "not json").is_err());
        assert!(
            ctx.dispatch("exec", "1", r#"{"argv":[]}"#).is_err(),
            "empty argv refused"
        );
        unsafe { std::env::remove_var("BRAIN_ENGINE_WORKDIR") }
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") }
    }

    #[test]
    fn exec_output_is_sanitized_and_capped() {
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/bin/echo") }
        let ctx = build(host(), "engine-a");
        // An email address in the output must cross the boundary redacted.
        let out = ctx
            .dispatch(
                "exec",
                "1",
                r#"{"argv":["/bin/echo","mail jane@example.com now"]}"#,
            )
            .unwrap();
        assert!(!out.contains("jane@example.com"), "PII crossed raw: {out}");
        assert!(out.contains("[redacted:"), "sanitized form: {out}");

        // Oversized output is capped at the 64 KiB bound per stream. The
        // volume comes from STDOUT (`cat` on a big file), never from argv —
        // Linux rejects a single argument over ~128 KiB with E2BIG, which
        // made this test platform-dependent rather than a real cap probe.
        let big_file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(big_file.path(), vec![b'x'; 200_000]).unwrap();
        unsafe { std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/bin/echo /bin/cat") }
        let ctx = build(host(), "engine-a");
        let body = serde_json::json!({
            "argv": ["/bin/cat", big_file.path().to_str().unwrap()],
        })
        .to_string();
        let out = ctx.dispatch("exec", "1", &body).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let stdout_len = v["stdout"].as_str().map(|s| s.len()).unwrap_or(0);
        assert!(stdout_len <= 64 * 1024, "stdout not capped: {stdout_len}");
        unsafe { std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST") }
    }

    /// `hostcall_host_cache_bounded_by_allowlist` — the pinned per-host
    /// client cache (Deadbolt): an allowlisted host pins ONCE (cache hit on
    /// the second call, len stays 1) and a non-allowlisted host is refused
    /// BEFORE any resolution or insertion — the cache keyset can never
    /// exceed the allowlist. `localhost` resolves offline (/etc/hosts), so
    /// the pin path needs no network.
    #[test]
    fn hostcall_host_cache_bounded_by_allowlist() {
        let _g = env_lock();
        unsafe {
            std::env::set_var("BRAIN_ENGINE_HTTP_ALLOWLIST", "localhost");
        }
        let before = hostcall_cache_len();
        let client = pinned_hostcall_client("localhost").expect("allowlisted host pins");
        let _ = client;
        assert_eq!(
            hostcall_cache_len(),
            before + 1,
            "first use inserts exactly one pinned client"
        );
        let again = pinned_hostcall_client("localhost").expect("cache hit");
        let _ = again;
        assert_eq!(
            hostcall_cache_len(),
            before + 1,
            "the second call rides the cache — no re-resolution, no second slot"
        );
        // Not on the allowlist → refused before the cache, structurally.
        let refused = pinned_hostcall_client("not-allowlisted.invalid")
            .expect_err("non-allowlisted host must refuse");
        assert_eq!(refused, "host not in http allowlist");
        assert_eq!(
            hostcall_cache_len(),
            before + 1,
            "the refusal never touches the cache"
        );
        unsafe { std::env::remove_var("BRAIN_ENGINE_HTTP_ALLOWLIST") }
    }

    /// F9-S-02 (ninth pass): the miss path is SINGLE-FLIGHT — the write
    /// lock is held across check-resolve-insert, so the FIRST resolution
    /// wins for every concurrent caller. The old check-then-resolve shape
    /// let N concurrent first calls each resolve DNS and each return their
    /// own client, so a caller could hold a pin the map never recorded
    /// ("first resolution wins" was not enforced by the lock scope). The
    /// counting resolver sleeps so all four callers are provably IN the
    /// miss simultaneously against the racy shape — the race cannot slip
    /// through on scheduler luck.
    #[test]
    fn pinned_hostcall_client_is_single_flight() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let _g = env_lock();
        const HOST_KEY: &str = "single-flight.test";
        unsafe { std::env::set_var("BRAIN_ENGINE_HTTP_ALLOWLIST", HOST_KEY) }
        hostcall_clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(HOST_KEY);

        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn counting_resolve(_host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, String> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            // Long enough that all four callers are inside the miss path
            // before the first one finishes — the racy shape resolves 4×,
            // deterministically, not by luck.
            std::thread::sleep(std::time::Duration::from_millis(150));
            Ok(vec![std::net::SocketAddr::new(
                std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1)),
                port,
            )])
        }

        let handles: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    pinned_hostcall_client_with(
                        HOST_KEY,
                        counting_resolve
                            as fn(&str, u16) -> Result<Vec<std::net::SocketAddr>, String>,
                    )
                    .is_ok()
                })
            })
            .collect();
        let oks: usize = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|ok| *ok)
            .count();
        assert_eq!(oks, 4, "every concurrent caller succeeds");
        assert_eq!(
            CALLS.load(Ordering::SeqCst),
            1,
            "exactly ONE resolution serves all callers — the first wins, the rest hit the pin"
        );
        let mut clients = hostcall_clients().lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            clients.contains_key(HOST_KEY),
            "the winning pin landed in the map"
        );
        clients.remove(HOST_KEY);
        unsafe { std::env::remove_var("BRAIN_ENGINE_HTTP_ALLOWLIST") }
    }
}
