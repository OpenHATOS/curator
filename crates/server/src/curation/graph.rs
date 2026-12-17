//! Dependency graph: the edges from each cached version to the crates it
//! requires, and the queries that walk them.
//!
//! Edges are stored by crate name and requirement, as Cargo's index records
//! them. A requirement resolves to the highest cached, non-yanked version that
//! Cargo's semver rules accept, so every answer is approximate: it is not a
//! lockfile resolution. Semver matching cannot run in SQL, so each walk makes
//! one query per level. A version is expanded at most once, which cuts cycles,
//! and walks stop at [`MAX_DEPTH`]. Dev dependencies are stored but not
//! followed, because Cargo does not build them for a consumer.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use curator_core::name::CrateName;
use semver::{Version, VersionReq};
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgPool, Postgres, Transaction};

use super::advisory::{Advisory, AdvisoryKind};

/// Depth used when a query does not give one.
pub const DEFAULT_DEPTH: u32 = 3;
/// Deepest walk any query makes.
pub const MAX_DEPTH: u8 = 10;
/// Versions loaded per transaction by [`backfill`].
const BACKFILL_BATCH: i64 = 500;

/// Clamps a requested depth to `1..=MAX_DEPTH`.
#[must_use]
pub fn clamp_depth(depth: u32) -> u8 {
    u8::try_from(depth.clamp(1, u32::from(MAX_DEPTH))).unwrap_or(MAX_DEPTH)
}

/// A version that depends on the target, one level per `depth`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct DependentNode {
    pub depth: u8,
    pub crate_name: String,
    pub version: String,
    /// The requirement this version places on the node it depends on.
    pub req: String,
    pub kind: String,
    pub optional: bool,
    /// The node this version depends on, one level closer to the query.
    pub depends_on_crate: String,
    pub depends_on_version: Option<String>,
    /// Always true. An edge counts only when its requirement resolves to the
    /// node it points at: the highest cached non-yanked version it matches. A
    /// yanked version therefore has no dependents. This is not a lockfile pick.
    pub approximate: bool,
}

/// One dependency edge of a version, with the version it resolves to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct DependencyNode {
    pub depth: u8,
    pub from_crate: String,
    pub from_version: String,
    /// The dependency's crate name, lowercased as the requirement names it.
    pub crate_name: String,
    pub req: String,
    pub kind: String,
    pub optional: bool,
    pub target: Option<String>,
    /// The highest cached non-yanked match, or `None` when the crate is not
    /// cached or no cached version matches.
    pub resolved_version: Option<String>,
    /// Always true. See [`DependentNode::approximate`].
    pub approximate: bool,
}

/// An affected cached version and the versions that depend on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct ImpactNode {
    pub repo: String,
    pub crate_name: String,
    pub version: String,
    pub yanked: bool,
    pub dependents: Vec<DependentNode>,
}

/// The key a crate is stored under in `crates.normalized_name`. `None` when
/// the text is not a valid crate name, which means nothing can be cached
/// under it.
fn key_of(name: &str) -> Option<String> {
    CrateName::parse(name).ok().map(|name| name.normalized())
}

/// Replaces the edges of one version from its index line. The `deps` array
/// is read as Cargo writes it. `package`, when present, is the real crate
/// name, so the lookup key is taken from it. Entries without a name or a
/// requirement are skipped.
///
/// # Errors
///
/// Returns an error if a query fails.
pub async fn write_edges(
    tx: &mut Transaction<'_, Postgres>,
    version_id: i64,
    index_line: &Value,
) -> Result<()> {
    sqlx::query("DELETE FROM version_deps WHERE version_id = $1")
        .bind(version_id)
        .execute(&mut **tx)
        .await?;
    let Some(deps) = index_line.get("deps").and_then(Value::as_array) else {
        return Ok(());
    };
    for dep in deps {
        let (Some(name), Some(req)) = (
            dep.get("name").and_then(Value::as_str),
            dep.get("req").and_then(Value::as_str),
        ) else {
            continue;
        };
        let package = dep.get("package").and_then(Value::as_str);
        sqlx::query(
            "INSERT INTO version_deps \
             (version_id, dep_name_lower, req, kind, optional, target, registry, rename) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(version_id)
        .bind(package.unwrap_or(name).to_ascii_lowercase())
        .bind(req)
        .bind(dep.get("kind").and_then(Value::as_str).unwrap_or("normal"))
        .bind(
            dep.get("optional")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        )
        .bind(dep.get("target").and_then(Value::as_str))
        .bind(dep.get("registry").and_then(Value::as_str))
        .bind(package)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Fills edges for every version that has none and has dependencies to
/// record, in batches of 500, each batch in its own transaction. Returns the
/// number of versions filled. Idempotent: a second run fills nothing.
///
/// # Errors
///
/// Returns an error if a query fails. Batches already committed stay.
pub async fn backfill(pool: &PgPool) -> Result<u64> {
    let mut after = 0_i64;
    let mut filled = 0_u64;
    loop {
        let batch: Vec<(i64, Value)> = sqlx::query_as(
            "SELECT cv.id, cv.index_line FROM crate_versions cv \
             WHERE cv.id > $1 \
               AND CASE WHEN jsonb_typeof(cv.index_line -> 'deps') = 'array' \
                        THEN jsonb_array_length(cv.index_line -> 'deps') ELSE 0 END > 0 \
               AND NOT EXISTS (SELECT 1 FROM version_deps vd WHERE vd.version_id = cv.id) \
             ORDER BY cv.id LIMIT $2",
        )
        .bind(after)
        .bind(BACKFILL_BATCH)
        .fetch_all(pool)
        .await?;
        let Some(last) = batch.last().map(|(id, _)| *id) else {
            return Ok(filled);
        };
        let mut tx = pool.begin().await?;
        for (version_id, index_line) in &batch {
            write_edges(&mut tx, *version_id, index_line).await?;
        }
        tx.commit().await?;
        filled += u64::try_from(batch.len()).unwrap_or(u64::MAX);
        after = last;
    }
}

/// The id of a cached version, or `None` when the repo does not cache it.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn version_id(
    pool: &PgPool,
    repo_id: i64,
    crate_lower: &str,
    version: &str,
) -> Result<Option<i64>> {
    Ok(find_node(pool, repo_id, crate_lower, version)
        .await?
        .map(|node| node.id))
}

/// Whether an advisory with this id is stored.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn advisory_exists(pool: &PgPool, advisory_id: &str) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM advisories WHERE id = $1)")
            .bind(advisory_id)
            .fetch_one(pool)
            .await?,
    )
}

/// Versions in `repo_id` that depend on `crate_lower`, walking up to `depth`
/// levels. With a version, an edge counts only when its requirement resolves to
/// that version (see [`DependentNode::approximate`]). Without one, every edge to
/// the crate counts. Each dependent version is listed once, at the shallowest
/// level it appears.
///
/// # Errors
///
/// Returns an error if a query fails.
pub async fn dependents(
    pool: &PgPool,
    repo_id: i64,
    crate_lower: &str,
    version: Option<&str>,
    depth: u8,
) -> Result<Vec<DependentNode>> {
    let depth = depth.clamp(1, MAX_DEPTH);
    let Some(key) = key_of(crate_lower) else {
        return Ok(Vec::new());
    };
    let root = match version {
        None => Target {
            id: None,
            key,
            name: crate_lower.to_owned(),
            version: None,
        },
        Some(text) => {
            let Some(node) = find_node(pool, repo_id, crate_lower, text).await? else {
                return Ok(Vec::new());
            };
            Target {
                id: Some(node.id),
                key,
                name: node.name,
                version: Some(node.version),
            }
        }
    };

    let mut expanded: HashSet<i64> = root.id.into_iter().collect();
    let mut seen: HashSet<i64> = HashSet::new();
    let mut frontier = vec![root];
    let mut out = Vec::new();
    for level in 1..=depth {
        if frontier.is_empty() {
            break;
        }
        let mut keys: Vec<String> = frontier.iter().map(|target| target.key.clone()).collect();
        keys.sort();
        keys.dedup();
        let rows = dependent_rows(pool, repo_id, keys.clone()).await?;
        let known = candidates(pool, repo_id, keys).await?;

        let mut next = Vec::new();
        for row in rows {
            if seen.contains(&row.version_id) {
                continue;
            }
            let Some(dep_key) = key_of(&row.dep_name_lower) else {
                continue;
            };
            // The edge points at the version its requirement resolves to, the
            // same rule `dependencies` applies. It counts only if that version
            // is one of the targets.
            let resolved = resolve(&known, &row.dep_name_lower, &row.req).map(|found| found.id);
            let Some(target) = frontier
                .iter()
                .find(|target| target.key == dep_key && target.accepts(resolved))
            else {
                continue;
            };
            seen.insert(row.version_id);
            out.push(DependentNode {
                depth: level,
                crate_name: row.crate_name.clone(),
                version: row.version.clone(),
                req: row.req,
                kind: row.kind,
                optional: row.optional,
                depends_on_crate: target.name.clone(),
                depends_on_version: target.version.clone(),
                approximate: true,
            });
            if level < depth && expanded.insert(row.version_id) {
                next.push(Target {
                    id: Some(row.version_id),
                    key: row.normalized_name,
                    name: row.crate_name,
                    version: Some(row.version),
                });
            }
        }
        frontier = next;
    }
    Ok(out)
}

/// The dependency tree of one cached version, walking up to `depth` levels.
/// Each requirement resolves to the highest cached non-yanked version it
/// matches. A requirement with no match, or a crate that is not cached, gives
/// `resolved_version: None`. One node per edge, so two edges from one version
/// to the same crate give two nodes. Each version's edges are expanded once.
/// Dev dependencies are not listed.
///
/// # Errors
///
/// Returns an error if a query fails.
pub async fn dependencies(
    pool: &PgPool,
    repo_id: i64,
    crate_lower: &str,
    version: &str,
    depth: u8,
) -> Result<Vec<DependencyNode>> {
    let depth = depth.clamp(1, MAX_DEPTH);
    let Some(root) = find_node(pool, repo_id, crate_lower, version).await? else {
        return Ok(Vec::new());
    };
    let mut expanded: HashSet<i64> = HashSet::from([root.id]);
    let mut frontier = vec![root];
    let mut out = Vec::new();
    for level in 1..=depth {
        if frontier.is_empty() {
            break;
        }
        let ids: Vec<i64> = frontier.iter().map(|node| node.id).collect();
        let mut edges = edges_from(pool, ids).await?;
        let mut keys: Vec<String> = edges
            .values()
            .flatten()
            .filter_map(|edge| key_of(&edge.dep_name_lower))
            .collect();
        keys.sort();
        keys.dedup();
        let candidates = candidates(pool, repo_id, keys).await?;

        let mut next = Vec::new();
        for parent in &frontier {
            for edge in edges.remove(&parent.id).unwrap_or_default() {
                let resolved = resolve(&candidates, &edge.dep_name_lower, &edge.req);
                out.push(DependencyNode {
                    depth: level,
                    from_crate: parent.name.clone(),
                    from_version: parent.version.clone(),
                    crate_name: edge.dep_name_lower.clone(),
                    req: edge.req.clone(),
                    kind: edge.kind.clone(),
                    optional: edge.optional,
                    target: edge.target.clone(),
                    resolved_version: resolved.map(|candidate| candidate.text.clone()),
                    approximate: true,
                });
                if let Some(found) = resolved
                    && level < depth
                    && expanded.insert(found.id)
                {
                    next.push(Node {
                        id: found.id,
                        name: found.name.clone(),
                        version: found.text.clone(),
                    });
                }
            }
        }
        frontier = next;
    }
    Ok(out)
}

/// Every cached remote version that advisory `advisory_id` affects, with the
/// versions that depend on each one, three levels deep. Empty when the
/// advisory is unknown or withdrawn.
///
/// # Errors
///
/// Returns an error if a query fails, or if a stored advisory is malformed.
pub async fn impact(pool: &PgPool, advisory_id: &str) -> Result<Vec<ImpactNode>> {
    let Some(advisory) = load_advisory(pool, advisory_id).await? else {
        return Ok(Vec::new());
    };
    let Some(key) = key_of(&advisory.crate_name_lower) else {
        return Ok(Vec::new());
    };
    let rows: Vec<CachedRow> = sqlx::query_as(
        "SELECT r.id AS repo_id, r.name AS repo, c.name AS crate_name, cv.version, \
                cv.version_key, COALESCE(cv.yank_override, cv.upstream_yanked) AS yanked \
         FROM crate_versions cv \
         JOIN crates c ON c.id = cv.crate_id \
         JOIN repositories r ON r.id = c.repo_id \
         WHERE r.kind = 'remote' AND c.normalized_name = $1 \
         ORDER BY r.id, cv.id",
    )
    .bind(&key)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::new();
    for row in rows {
        let Ok(version) = Version::parse(&row.version_key) else {
            continue;
        };
        if !advisory.affects(&version) {
            continue;
        }
        let dependents = dependents(
            pool,
            row.repo_id,
            &key,
            Some(row.version.as_str()),
            clamp_depth(DEFAULT_DEPTH),
        )
        .await?;
        out.push(ImpactNode {
            repo: row.repo,
            crate_name: row.crate_name,
            version: row.version,
            yanked: row.yanked,
            dependents,
        });
    }
    Ok(out)
}

/// A cached version reached by a walk. `version` is the stored text.
#[derive(Debug, Clone, FromRow)]
struct Node {
    id: i64,
    name: String,
    version: String,
}

/// A cached version that a walk may resolve a requirement to.
#[derive(Debug, Clone)]
struct Candidate {
    id: i64,
    name: String,
    version: Version,
    text: String,
}

/// An edge out of a version, as stored.
#[derive(Debug, Clone, FromRow)]
struct EdgeRow {
    version_id: i64,
    dep_name_lower: String,
    req: String,
    kind: String,
    optional: bool,
    target: Option<String>,
}

/// An edge into a version, with the dependent version it belongs to.
#[derive(Debug, FromRow)]
struct DependentRow {
    version_id: i64,
    dep_name_lower: String,
    req: String,
    kind: String,
    optional: bool,
    crate_name: String,
    normalized_name: String,
    version: String,
}

/// A cached version in a remote repo, for the impact query.
#[derive(Debug, FromRow)]
struct CachedRow {
    repo_id: i64,
    repo: String,
    crate_name: String,
    version: String,
    version_key: String,
    yanked: bool,
}

/// A version the reverse walk starts from or expands into. `id` is `None`
/// for a crate-wide query, which has no version to expand.
struct Target {
    id: Option<i64>,
    key: String,
    name: String,
    version: Option<String>,
}

impl Target {
    /// Whether an edge that resolves to the cached version `resolved` points at
    /// this target. A crate-wide target takes every edge to its crate.
    fn accepts(&self, resolved: Option<i64>) -> bool {
        self.id.is_none_or(|id| resolved == Some(id))
    }
}

/// The cached version with this crate name and version text, if any.
async fn find_node(
    pool: &PgPool,
    repo_id: i64,
    crate_lower: &str,
    version: &str,
) -> Result<Option<Node>> {
    let Some(key) = key_of(crate_lower) else {
        return Ok(None);
    };
    Ok(sqlx::query_as(
        "SELECT cv.id, c.name, cv.version FROM crate_versions cv \
         JOIN crates c ON c.id = cv.crate_id \
         WHERE c.repo_id = $1 AND c.normalized_name = $2 AND cv.version = $3",
    )
    .bind(repo_id)
    .bind(key)
    .bind(version)
    .fetch_optional(pool)
    .await?)
}

/// The edges of each version in `version_ids`, grouped by version id. Dev
/// dependencies are left out.
async fn edges_from(pool: &PgPool, version_ids: Vec<i64>) -> Result<HashMap<i64, Vec<EdgeRow>>> {
    let rows: Vec<EdgeRow> = sqlx::query_as(
        "SELECT version_id, dep_name_lower, req, kind, optional, target \
         FROM version_deps \
         WHERE version_id = ANY($1) AND kind <> 'dev' \
         ORDER BY version_id, dep_name_lower, req",
    )
    .bind(version_ids)
    .fetch_all(pool)
    .await?;
    let mut grouped: HashMap<i64, Vec<EdgeRow>> = HashMap::new();
    for row in rows {
        grouped.entry(row.version_id).or_default().push(row);
    }
    Ok(grouped)
}

/// The edges into the crates named by `keys`, from versions of any crate in
/// `repo_id`. The comparison ignores `-` against `_`, as the crate key does.
/// Dev dependencies are left out.
async fn dependent_rows(
    pool: &PgPool,
    repo_id: i64,
    keys: Vec<String>,
) -> Result<Vec<DependentRow>> {
    Ok(sqlx::query_as(
        "SELECT vd.version_id, vd.dep_name_lower, vd.req, vd.kind, vd.optional, \
                c.name AS crate_name, c.normalized_name, cv.version \
         FROM version_deps vd \
         JOIN crate_versions cv ON cv.id = vd.version_id \
         JOIN crates c ON c.id = cv.crate_id \
         WHERE c.repo_id = $1 AND replace(vd.dep_name_lower, '-', '_') = ANY($2) \
           AND vd.kind <> 'dev' \
         ORDER BY vd.version_id, vd.kind, vd.dep_name_lower",
    )
    .bind(repo_id)
    .bind(keys)
    .fetch_all(pool)
    .await?)
}

/// The cached, non-yanked versions of the crates whose keys are `keys`,
/// grouped by key. A version whose text is not valid semver is left out.
async fn candidates(
    pool: &PgPool,
    repo_id: i64,
    keys: Vec<String>,
) -> Result<HashMap<String, Vec<Candidate>>> {
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, i64, String, String, String)> = sqlx::query_as(
        "SELECT c.normalized_name, cv.id, c.name, cv.version, cv.version_key \
         FROM crates c JOIN crate_versions cv ON cv.crate_id = c.id \
         WHERE c.repo_id = $1 AND c.normalized_name = ANY($2) \
           AND NOT COALESCE(cv.yank_override, cv.upstream_yanked)",
    )
    .bind(repo_id)
    .bind(keys)
    .fetch_all(pool)
    .await?;
    let mut grouped: HashMap<String, Vec<Candidate>> = HashMap::new();
    for (key, id, name, text, version_key) in rows {
        let Ok(version) = Version::parse(&version_key) else {
            continue;
        };
        grouped.entry(key).or_default().push(Candidate {
            id,
            name,
            version,
            text,
        });
    }
    Ok(grouped)
}

/// The highest candidate that `dep` at `req` resolves to, if any.
fn resolve<'a>(
    candidates: &'a HashMap<String, Vec<Candidate>>,
    dep: &str,
    req: &str,
) -> Option<&'a Candidate> {
    let key = key_of(dep)?;
    let req = VersionReq::parse(req).ok()?;
    candidates
        .get(&key)?
        .iter()
        .filter(|candidate| req.matches(&candidate.version))
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// Loads one advisory in the shape [`Advisory::affects`] needs.
async fn load_advisory(pool: &PgPool, advisory_id: &str) -> Result<Option<Advisory>> {
    let row: Option<AdvisoryRow> = sqlx::query_as(
        "SELECT id, crate_name_lower, normalized_name, kind, aliases, title, description, \
                date, withdrawn, cvss, cvss_score, patched, unaffected, url \
         FROM advisories WHERE id = $1",
    )
    .bind(advisory_id)
    .fetch_optional(pool)
    .await?;
    row.map(advisory_from_row).transpose()
}

#[derive(Debug, FromRow)]
struct AdvisoryRow {
    id: String,
    crate_name_lower: String,
    normalized_name: String,
    kind: String,
    aliases: Vec<String>,
    title: String,
    description: String,
    date: String,
    withdrawn: bool,
    cvss: Option<String>,
    cvss_score: Option<f32>,
    patched: Vec<String>,
    unaffected: Vec<String>,
    url: Option<String>,
}

fn advisory_from_row(row: AdvisoryRow) -> Result<Advisory> {
    let kind = match row.kind.as_str() {
        "vulnerability" => AdvisoryKind::Vulnerability,
        "unmaintained" => AdvisoryKind::Unmaintained,
        "unsound" => AdvisoryKind::Unsound,
        "notice" => AdvisoryKind::Notice,
        other => anyhow::bail!("unknown advisory kind {other:?} in advisories"),
    };
    Ok(Advisory {
        id: row.id,
        crate_name_lower: row.crate_name_lower,
        normalized_name: row.normalized_name,
        kind,
        aliases: row.aliases,
        title: row.title,
        description: row.description,
        date: row.date,
        withdrawn: row.withdrawn,
        cvss: row.cvss,
        cvss_score: row.cvss_score,
        patched: row.patched,
        unaffected: row.unaffected,
        url: row.url,
    })
}
