//! Repo CRUD and virtual-repo membership.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use std::collections::HashSet;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use curator_core::{
    api::{CreateRepo, Repo, RepoKind, SetMembers, UpdateRepo},
    scope::Scope,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use url::Url;

use super::{admin_actor, internal, is_unique_violation, repo_by_name};
use crate::{
    audit,
    auth::{MaybePrincipal, ReadPrincipal, require},
    error::AppError,
    repos::model::{self, RepoRow, default_remote_settings, kind_str, virtual_settings_json},
    state::AppState,
};

/// `^[a-z0-9][a-z0-9-]{0,62}$`: a repo name is safe in a URL path.
fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() <= 63
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// The upstream index must be an http or https URL.
fn check_upstream_url(text: &str) -> Result<(), AppError> {
    match Url::parse(text) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => Ok(()),
        _ => Err(AppError::BadRequest(format!(
            "upstream_index_url {text:?} must be an http or https URL"
        ))),
    }
}

/// Strips username and password from an HTTP(S) URL. Non-HTTP or unparsable
/// values are hidden entirely so a credential in a legacy row cannot leak.
fn redact_url_userinfo(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(mut url) if matches!(url.scheme(), "http" | "https") => {
            if !url.username().is_empty() || url.password().is_some() {
                let _ = url.set_username("");
                let _ = url.set_password(None);
            }
            url.to_string()
        }
        _ => "<redacted>".to_owned(),
    }
}

/// Removes HTTP(S) userinfo from any URL embedded in diagnostic text (such as
/// pre-existing stored reqwest errors).
pub(crate) fn scrub_url_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = find_http_scheme(rest) {
        out.push_str(&rest[..pos]);
        let after_scheme = &rest[pos..];
        let scheme_len = if after_scheme.starts_with("https://") {
            8
        } else {
            7
        };
        let ws_end = after_scheme
            .find(char::is_whitespace)
            .unwrap_or(after_scheme.len());
        let next_scheme_end = find_http_scheme(&after_scheme[scheme_len..ws_end])
            .map_or(ws_end, |offset| scheme_len + offset);
        let chunk_end = ws_end.min(next_scheme_end);
        let chunk = &after_scheme[..chunk_end];
        let candidate = chunk.trim_end_matches([':', ';', ',', '.', ')', ']', '>', '"', '\'']);
        let suffix = &chunk[candidate.len()..];
        if let Ok(mut url) = Url::parse(candidate)
            && matches!(url.scheme(), "http" | "https")
        {
            if !url.username().is_empty() || url.password().is_some() {
                let _ = url.set_username("");
                let _ = url.set_password(None);
                out.push_str(url.as_str());
            } else {
                out.push_str(candidate);
            }
        } else if let Some(scheme_end) = candidate.find("://") {
            let authority_and_path = &candidate[scheme_end + 3..];
            let authority_end = authority_and_path
                .find(['/', '?', '#'])
                .unwrap_or(authority_and_path.len());
            if let Some(at) = authority_and_path[..authority_end].rfind('@') {
                out.push_str(&candidate[..scheme_end + 3]);
                out.push_str(&authority_and_path[at + 1..]);
            } else {
                out.push_str(candidate);
            }
        } else {
            out.push_str(candidate);
        }
        out.push_str(suffix);
        rest = &after_scheme[chunk_end..];
    }
    out.push_str(rest);
    out
}

fn find_http_scheme(text: &str) -> Option<usize> {
    let http = text.find("http://");
    let https = text.find("https://");
    match (http, https) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// The API view of a repo row. Members come in precedence order and are
/// only listed for virtual repos. Non-admin readers get credential-bearing
/// upstream URL userinfo stripped.
async fn repo_view(pool: &PgPool, row: &RepoRow, redact_upstream: bool) -> Result<Repo, AppError> {
    let members = if row.kind == RepoKind::Virtual {
        model::members(pool, row.id)
            .await
            .map_err(internal)?
            .into_iter()
            .map(|member| member.name)
            .collect()
    } else {
        Vec::new()
    };
    let remote = (row.kind == RepoKind::Remote).then(|| {
        let mut settings = row.remote_settings();
        if redact_upstream {
            settings.upstream_index_url = redact_url_userinfo(&settings.upstream_index_url);
        }
        settings
    });
    Ok(Repo {
        name: row.name.clone(),
        kind: row.kind,
        remote,
        virtual_: (row.kind == RepoKind::Virtual).then(|| row.virtual_settings()),
        members,
        created_at: row.created_at,
    })
}

/// The settings JSON for a new repo. Settings of another kind are refused.
fn creation_settings(body: &CreateRepo) -> Result<Value, AppError> {
    let stray = |what: &str| {
        Err(AppError::BadRequest(format!(
            "{} repos take no {what} settings",
            kind_str(body.kind)
        )))
    };
    match body.kind {
        RepoKind::Remote => {
            if body.virtual_.is_some() {
                return stray("virtual");
            }
            let settings = body.remote.clone().unwrap_or_else(default_remote_settings);
            check_upstream_url(&settings.upstream_index_url)?;
            serde_json::to_value(settings).map_err(internal)
        }
        RepoKind::Local => {
            if body.remote.is_some() || body.virtual_.is_some() {
                return stray("remote or virtual");
            }
            Ok(json!({}))
        }
        RepoKind::Virtual => {
            if body.remote.is_some() {
                return stray("remote");
            }
            let target = body
                .virtual_
                .as_ref()
                .and_then(|settings| settings.default_publish_target.as_deref());
            if target.is_some() {
                return Err(AppError::BadRequest(
                    "default_publish_target must be a member; set members first".into(),
                ));
            }
            Ok(virtual_settings_json(None))
        }
    }
}

/// A publish target must be a local repo that is a current member.
async fn check_publish_target(
    pool: &PgPool,
    virtual_row: &RepoRow,
    target: &str,
) -> Result<(), AppError> {
    let members = model::members(pool, virtual_row.id)
        .await
        .map_err(internal)?;
    if members
        .iter()
        .any(|member| member.name == target && member.kind == RepoKind::Local)
    {
        Ok(())
    } else {
        Err(AppError::BadRequest(format!(
            "default_publish_target {target:?} must be a local member of {:?}",
            virtual_row.name
        )))
    }
}

/// `GET /api/v1/admin/repos`: every repo, by name.
#[utoipa::path(
    get,
    path = "/api/v1/admin/repos",
    tag = "repos",
    responses(
        (status = 200, description = "Every repo, ordered by name", body = Vec<Repo>),
        (status = 401, description = "No credentials"),
        (status = 403, description = "The caller lacks the read scope"),
    )
)]
pub async fn list_repos(
    State(state): State<AppState>,
    principal: ReadPrincipal,
) -> Result<Json<Vec<Repo>>, AppError> {
    let caller = require(&principal.0, Scope::Read)?;
    let redact = !Scope::satisfies(&caller.scopes, Scope::Admin);
    let rows = model::list_repos(&state.pool).await.map_err(internal)?;
    let mut repos = Vec::with_capacity(rows.len());
    for row in &rows {
        repos.push(repo_view(&state.pool, row, redact).await?);
    }
    Ok(Json(repos))
}

/// `POST /api/v1/admin/repos`: create a remote, local or virtual repo.
#[utoipa::path(
    post,
    path = "/api/v1/admin/repos",
    tag = "repos",
    request_body = CreateRepo,
    responses(
        (status = 201, description = "The repo was created", body = Repo),
        (status = 400, description = "Invalid name or settings"),
        (status = 409, description = "A repo with this name exists"),
    )
)]
pub async fn create_repo(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Json(body): Json<CreateRepo>,
) -> Result<(StatusCode, Json<Repo>), AppError> {
    let actor = admin_actor(&principal)?;
    if !valid_name(&body.name) {
        return Err(AppError::BadRequest(format!(
            "invalid repo name {:?}: use 1 to 63 lowercase letters, digits or '-', starting with a letter or digit",
            body.name
        )));
    }
    let settings = creation_settings(&body)?;
    let row = model::create_repo(&state.pool, &body.name, body.kind, settings)
        .await
        .map_err(|err| {
            if is_unique_violation(&err) {
                AppError::Conflict(format!("repository {:?} already exists", body.name))
            } else {
                internal(err)
            }
        })?;
    audit::record(
        &state.pool,
        &actor,
        "repo.create",
        &row.name,
        json!({ "kind": kind_str(row.kind) }),
    )
    .await
    .map_err(internal)?;
    Ok((
        StatusCode::CREATED,
        Json(repo_view(&state.pool, &row, false).await?),
    ))
}

/// `GET /api/v1/admin/repos/{name}`: one repo.
#[utoipa::path(
    get,
    path = "/api/v1/admin/repos/{name}",
    tag = "repos",
    params(("name" = String, Path, description = "Repo name")),
    responses(
        (status = 200, description = "The repo", body = Repo),
        (status = 404, description = "No such repo"),
    )
)]
pub async fn show_repo(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Path(name): Path<String>,
) -> Result<Json<Repo>, AppError> {
    let caller = require(&principal.0, Scope::Read)?;
    let redact = !Scope::satisfies(&caller.scopes, Scope::Admin);
    let row = repo_by_name(&state, &name).await?;
    Ok(Json(repo_view(&state.pool, &row, redact).await?))
}

/// `PATCH /api/v1/admin/repos/{name}`: replace the settings of the repo's kind.
#[utoipa::path(
    patch,
    path = "/api/v1/admin/repos/{name}",
    tag = "repos",
    params(("name" = String, Path, description = "Repo name")),
    request_body = UpdateRepo,
    responses(
        (status = 200, description = "The updated repo", body = Repo),
        (status = 400, description = "Settings of another kind, or an invalid value"),
        (status = 404, description = "No such repo"),
    )
)]
pub async fn update_repo(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path(name): Path<String>,
    Json(body): Json<UpdateRepo>,
) -> Result<Json<Repo>, AppError> {
    let actor = admin_actor(&principal)?;
    let row = repo_by_name(&state, &name).await?;
    let stray = || {
        Err(AppError::BadRequest(format!(
            "{} repos do not accept these settings",
            kind_str(row.kind)
        )))
    };
    let next = match row.kind {
        RepoKind::Remote => {
            if body.virtual_.is_some() {
                return stray();
            }
            match body.remote {
                Some(remote) => {
                    check_upstream_url(&remote.upstream_index_url)?;
                    serde_json::to_value(remote).map_err(internal)?
                }
                None => row.settings.clone(),
            }
        }
        RepoKind::Local => {
            if body.remote.is_some() || body.virtual_.is_some() {
                return stray();
            }
            row.settings.clone()
        }
        RepoKind::Virtual => {
            if body.remote.is_some() {
                return stray();
            }
            match body.virtual_ {
                Some(settings) => {
                    if let Some(target) = &settings.default_publish_target {
                        check_publish_target(&state.pool, &row, target).await?;
                    }
                    virtual_settings_json(settings.default_publish_target.as_deref())
                }
                None => row.settings.clone(),
            }
        }
    };
    model::update_settings(&state.pool, row.id, next.clone())
        .await
        .map_err(internal)?;
    audit::record(
        &state.pool,
        &actor,
        "repo.update",
        &row.name,
        json!({ "before": row.settings, "after": next }),
    )
    .await
    .map_err(internal)?;
    let row = repo_by_name(&state, &name).await?;
    Ok(Json(repo_view(&state.pool, &row, false).await?))
}

/// `DELETE /api/v1/admin/repos/{name}`: delete a repo and its crate rows.
/// Blobs stay on disk. A repo that belongs to a virtual repo cannot be deleted.
#[utoipa::path(
    delete,
    path = "/api/v1/admin/repos/{name}",
    tag = "repos",
    params(("name" = String, Path, description = "Repo name")),
    responses(
        (status = 204, description = "The repo was deleted"),
        (status = 404, description = "No such repo"),
        (status = 409, description = "The repo is a member of a virtual repo"),
    )
)]
pub async fn delete_repo(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path(name): Path<String>,
) -> Result<StatusCode, AppError> {
    let actor = admin_actor(&principal)?;
    let row = repo_by_name(&state, &name).await?;
    let parent: Option<String> = sqlx::query_scalar(
        "SELECT v.name FROM virtual_members vm JOIN repositories v ON v.id = vm.virtual_id \
         WHERE vm.member_id = $1 ORDER BY v.name LIMIT 1",
    )
    .bind(row.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(internal)?;
    if let Some(virtual_name) = parent {
        return Err(AppError::Conflict(format!(
            "repository \"{}\" is a member of virtual \"{virtual_name}\"",
            row.name
        )));
    }

    let mut tx = state.pool.begin().await.map_err(internal)?;
    sqlx::query("DELETE FROM repositories WHERE id = $1")
        .bind(row.id)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    audit::record(
        &mut *tx,
        &actor,
        "repo.delete",
        &row.name,
        json!({ "kind": kind_str(row.kind) }),
    )
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /api/v1/admin/repos/{name}/members`: replace the ordered members of a
/// virtual repo. A publish target that is no longer a member is cleared.
#[utoipa::path(
    put,
    path = "/api/v1/admin/repos/{name}/members",
    tag = "repos",
    params(("name" = String, Path, description = "Virtual repo name")),
    request_body = SetMembers,
    responses(
        (status = 200, description = "The updated virtual repo", body = Repo),
        (status = 400, description = "Not virtual, or an invalid member list"),
        (status = 404, description = "No such repo"),
    )
)]
pub async fn set_members(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path(name): Path<String>,
    Json(body): Json<SetMembers>,
) -> Result<Json<Repo>, AppError> {
    let actor = admin_actor(&principal)?;
    let virtual_row = repo_by_name(&state, &name).await?;
    if virtual_row.kind != RepoKind::Virtual {
        return Err(AppError::BadRequest(format!(
            "repository {name:?} is not virtual; only virtual repos have members"
        )));
    }

    let mut seen = HashSet::new();
    let mut member_ids = Vec::with_capacity(body.members.len());
    for member_name in &body.members {
        if !seen.insert(member_name.as_str()) {
            return Err(AppError::BadRequest(format!(
                "member {member_name:?} is listed more than once"
            )));
        }
        let member = model::get_repo(&state.pool, member_name)
            .await
            .map_err(internal)?
            .ok_or_else(|| {
                AppError::BadRequest(format!("member {member_name:?} does not exist"))
            })?;
        if member.kind == RepoKind::Virtual {
            return Err(AppError::BadRequest(format!(
                "member {member_name:?} is virtual; members must be local or remote"
            )));
        }
        member_ids.push(member.id);
    }

    let before: Vec<String> = model::members(&state.pool, virtual_row.id)
        .await
        .map_err(internal)?
        .into_iter()
        .map(|member| member.name)
        .collect();
    // The member list, the publish-target clear and the audit row commit together.
    let mut tx = state.pool.begin().await.map_err(internal)?;
    model::set_members_tx(&mut tx, virtual_row.id, &member_ids)
        .await
        .map_err(internal)?;
    if let Some(target) = virtual_row.virtual_settings().default_publish_target
        && !body.members.contains(&target)
    {
        model::update_settings(&mut *tx, virtual_row.id, virtual_settings_json(None))
            .await
            .map_err(internal)?;
    }
    audit::record(
        &mut *tx,
        &actor,
        "virtual.members",
        &virtual_row.name,
        json!({ "before": before, "after": body.members }),
    )
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;

    let row = repo_by_name(&state, &name).await?;
    Ok(Json(repo_view(&state.pool, &row, false).await?))
}

#[cfg(test)]
mod tests {
    use super::scrub_url_credentials;

    #[test]
    fn scrub_url_credentials_handles_legal_userinfo_punctuation() {
        let cases = [
            (
                "error sending request for url (https://user:p@ss;w,rd@upstream.example/index/se/rd/serde): connection refused",
                "error sending request for url (https://upstream.example/index/se/rd/serde): connection refused",
            ),
            (
                "error sending request for url (https://user%40org:p%21ss%3A1@upstream.example:8443/index/): timeout",
                "error sending request for url (https://upstream.example:8443/index/): timeout",
            ),
            (
                "failed fetching \"http://bot:p'a)s,s!word:2@upstream.example/index/\"",
                "failed fetching \"http://upstream.example/index/\"",
            ),
            (
                "https://user:p!$&'*+,;=@upstream.example",
                "https://upstream.example/",
            ),
            (
                "error sending request for url (https://upstream.example/index/serde): 502 Bad Gateway",
                "error sending request for url (https://upstream.example/index/serde): 502 Bad Gateway",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(scrub_url_credentials(input), expected, "input: {input}");
        }

        let malformed = scrub_url_credentials(
            "error sending request for url (https://user:p@ss;w,rd@[::invalid/path): failed",
        );
        assert!(!malformed.contains("p@ss"), "{malformed}");
        assert!(!malformed.contains("w,rd"), "{malformed}");
        assert!(!malformed.contains("user:"), "{malformed}");
    }
}
