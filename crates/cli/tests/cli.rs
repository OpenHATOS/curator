//! Runs the `curator` binary against a real server spawned by the `testing`
//! harness. Each test has its own database and its own HOME, so no test sees
//! another's config file.

use std::{net::TcpListener, path::Path};

use assert_cmd::Command;
use curator_client::Client;
use curator_core::{
    api::{CreateToken, Repo},
    scope::Scope,
};
use curator_server::{
    auth::{Role, tokens, users},
    testing::{TestApp, insert_github_user, publish, spawn, spawn_with, spawn_with_github},
};
use sqlx::PgPool;
use tempfile::TempDir;
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

struct Harness {
    app: TestApp,
    home: TempDir,
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Harness {
    async fn new(pool: PgPool) -> Self {
        Self {
            app: spawn(pool).await,
            home: tempfile::tempdir().expect("temp home"),
        }
    }

    /// Runs `curator` against the test server with its admin token.
    async fn run(&self, args: &[&str]) -> Out {
        self.exec(&self.app.base, Some(&self.app.admin_token), args, &[])
            .await
    }

    /// Runs `curator` with an explicit URL and token. `None` for the token
    /// removes `CURATOR_TOKEN`, so only the config file can supply one.
    async fn exec(
        &self,
        url: &str,
        token: Option<&str>,
        args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> Out {
        let home = self.home.path().to_path_buf();
        let url = url.to_owned();
        let token = token.map(str::to_owned);
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let extra_env: Vec<(String, String)> = extra_env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        tokio::task::spawn_blocking(move || {
            let mut cmd = Command::cargo_bin("curator").expect("curator binary");
            cmd.env("CURATOR_URL", &url)
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env_remove("CURATOR_TOKEN")
                .env_remove("CURATOR_PASSWORD")
                .args(&args)
                .write_stdin("");
            if let Some(token) = token {
                cmd.env("CURATOR_TOKEN", token);
            }
            for (key, value) in &extra_env {
                cmd.env(key, value);
            }
            let output = cmd.output().expect("run curator");
            Out {
                code: output.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            }
        })
        .await
        .expect("curator task")
    }

    fn config_file(&self) -> std::path::PathBuf {
        self.home.path().join(".config/curator/config.toml")
    }
}

/// The members of a virtual repo, in order, read through the JSON output.
async fn members_of(harness: &Harness, name: &str) -> Vec<String> {
    let out = harness.run(&["--json", "virtual", "members", name]).await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    let repo: Repo = serde_json::from_str(&out.stdout).expect("repo JSON");
    repo.members
}

#[sqlx::test(migrations = "../server/migrations")]
async fn repo_list_table(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness.run(&["repo", "list"]).await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("crates-io"), "{}", out.stdout);
    assert!(out.stdout.contains("virtual"), "{}", out.stdout);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn repo_list_json_parses(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness.run(&["--json", "repo", "list"]).await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    let repos: Vec<Repo> = serde_json::from_str(&out.stdout).expect("Vec<Repo> JSON");
    assert!(repos.iter().any(|repo| repo.name == "rust"));
}

#[sqlx::test(migrations = "../server/migrations")]
async fn virtual_order_and_warning(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness
        .run(&["virtual", "order", "rust", "crates-io", "private"])
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        out.stdout
            .contains("warning: remote \"crates-io\" ranks above local \"private\""),
        "{}",
        out.stdout
    );
    assert_eq!(members_of(&harness, "rust").await, ["crates-io", "private"]);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn virtual_order_unknown_member(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness.run(&["virtual", "order", "rust", "nope"]).await;

    assert_eq!(out.code, 1, "{}", out.stdout);
    assert!(out.stderr.starts_with("error: "), "{}", out.stderr);
    assert!(out.stderr.contains("does not exist"), "{}", out.stderr);
    assert!(out.stderr.contains("nope"), "{}", out.stderr);
    // The rejected order was not applied.
    assert_eq!(members_of(&harness, "rust").await, ["private", "crates-io"]);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn crate_versions_is_an_alias_for_show(pool: PgPool) {
    let harness = Harness::new(pool).await;
    let token = harness.app.admin_token.clone();
    let published = publish(&harness.app, "private", "demo", "0.1.0", "[]", &token).await;
    assert!(published.status().is_success(), "publish failed");

    let out = harness.run(&["crate", "versions", "private", "demo"]).await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("0.1.0"), "{}", out.stdout);
}

/// Serves one crate, `serde` 1.0.0, from the fake upstream.
async fn mount_serde_index(app: &TestApp) {
    let line = serde_json::json!({
        "name": "serde",
        "vers": "1.0.0",
        "deps": [],
        "cksum": "00",
        "features": {},
        "yanked": false,
    });
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!("{line}\n")))
        .mount(&app.upstream)
        .await;
}

#[sqlx::test(migrations = "../server/migrations")]
async fn yank_override_says_what_it_changed(pool: PgPool) {
    let harness = Harness::new(pool).await;
    mount_serde_index(&harness.app).await;
    // Overrides apply to remote repos, and `crate show` fills the cache first.
    let shown = harness.run(&["crate", "show", "crates-io", "serde"]).await;
    assert_eq!(shown.code, 0, "{}", shown.stderr);

    let cases = [
        (
            "true",
            "set yank override on crates-io/serde@1.0.0 to yanked",
        ),
        (
            "false",
            "set yank override on crates-io/serde@1.0.0 to not yanked",
        ),
        ("clear", "cleared yank override on crates-io/serde@1.0.0"),
    ];
    for (set, expected) in cases {
        let out = harness
            .run(&[
                "crate",
                "yank-override",
                "crates-io",
                "serde",
                "1.0.0",
                "--set",
                set,
            ])
            .await;
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert_eq!(out.stdout.trim(), expected, "--set {set}");
    }
}

/// Publishes `demo` at each of `versions` to the local `private` repo.
async fn publish_demo(harness: &Harness, versions: &[&str]) {
    let token = harness.app.admin_token.clone();
    for vers in versions {
        let published = publish(&harness.app, "private", "demo", vers, "[]", &token).await;
        assert!(published.status().is_success(), "publish {vers} failed");
    }
}

/// The version numbers of `private/demo`, read through the JSON output.
async fn demo_versions(harness: &Harness) -> Vec<String> {
    let out = harness
        .run(&["--json", "crate", "show", "private", "demo"])
        .await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    let detail: serde_json::Value = serde_json::from_str(&out.stdout).expect("crate JSON");
    detail["versions"]
        .as_array()
        .expect("versions array")
        .iter()
        .filter_map(|version| version["version"].as_str().map(str::to_owned))
        .collect()
}

#[sqlx::test(migrations = "../server/migrations")]
async fn delete_version_with_yes_removes_that_version(pool: PgPool) {
    let harness = Harness::new(pool).await;
    publish_demo(&harness, &["0.1.0", "0.2.0"]).await;

    let out = harness
        .run(&[
            "crate",
            "delete-version",
            "private",
            "demo",
            "0.1.0",
            "--yes",
        ])
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        out.stdout.contains("deleted demo 0.1.0 from private"),
        "{}",
        out.stdout
    );
    assert_eq!(demo_versions(&harness).await, ["0.2.0"]);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn destructive_crate_commands_refuse_without_yes(pool: PgPool) {
    let harness = Harness::new(pool).await;
    publish_demo(&harness, &["0.1.0", "0.2.0"]).await;

    let delete = harness
        .run(&["crate", "delete-version", "private", "demo", "0.1.0"])
        .await;
    assert_eq!(delete.code, 1, "{}", delete.stdout);
    assert!(
        delete
            .stderr
            .contains("error: refusing without --yes (stdin is not a terminal)"),
        "{}",
        delete.stderr
    );

    let release = harness
        .run(&["crate", "release-name", "private", "demo"])
        .await;
    assert_eq!(release.code, 1, "{}", release.stdout);
    assert!(
        release
            .stderr
            .contains("error: refusing without --yes (stdin is not a terminal)"),
        "{}",
        release.stderr
    );
    // Neither command changed anything.
    assert_eq!(demo_versions(&harness).await, ["0.1.0", "0.2.0"]);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn token_create_prints_token_once(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness
        .run(&["token", "create", "ci", "--scope", "read"])
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    let secrets: Vec<&str> = out
        .stdout
        .split_whitespace()
        .filter(|word| word.starts_with("cur_"))
        .collect();
    assert_eq!(secrets.len(), 1, "{}", out.stdout);
    let body = &secrets[0]["cur_".len()..];
    assert!(
        body.len() == 40 && body.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        "{}",
        secrets[0]
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn setup_snippet(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness.run(&["setup", "rust"]).await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    let base = &harness.app.base;
    assert!(
        out.stdout.contains(&format!("sparse+{base}/r/rust/index/")),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("replace-with = \"curator\""),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("--registry"), "{}", out.stdout);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn unreachable_server_message(pool: PgPool) {
    let harness = Harness::new(pool).await;
    // Bind and drop a port so nothing listens on it.
    let port = TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let url = format!("http://127.0.0.1:{port}");

    let out = harness
        .exec(&url, Some(&harness.app.admin_token), &["status"], &[])
        .await;

    assert_eq!(out.code, 1, "{}", out.stdout);
    assert!(out.stdout.is_empty(), "{}", out.stdout);
    assert!(
        out.stderr
            .starts_with(&format!("error: cannot reach curator at {url}/: ")),
        "{}",
        out.stderr
    );
    assert!(!out.stderr.contains("panicked"), "{}", out.stderr);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn unreachable_message_hides_the_password(pool: PgPool) {
    let harness = Harness::new(pool).await;
    let port = TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let url = format!("http://user:hunter2@127.0.0.1:{port}");

    let out = harness
        .exec(&url, Some(&harness.app.admin_token), &["status"], &[])
        .await;

    assert_eq!(out.code, 1, "{}", out.stdout);
    assert!(
        out.stderr.starts_with(&format!(
            "error: cannot reach curator at http://127.0.0.1:{port}/: "
        )),
        "{}",
        out.stderr
    );
    assert!(!out.stderr.contains("hunter2"), "{}", out.stderr);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn unauthorized_hint(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness
        .exec(&harness.app.base, None, &["repo", "list"], &[])
        .await;

    assert_eq!(out.code, 1, "{}", out.stdout);
    assert!(
        out.stderr
            .contains("error: unauthorized (run `curator login`)"),
        "{}",
        out.stderr
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn forbidden_hint(pool: PgPool) {
    let harness = Harness::new(pool).await;
    let admin = Client::new(
        Url::parse(&harness.app.base).expect("base URL"),
        Some(harness.app.admin_token.clone()),
    );
    let reader = admin
        .create_token(&CreateToken {
            name: "reader".into(),
            scopes: vec![Scope::Read],
            expires_at: None,
        })
        .await
        .expect("read token");

    // Reads are allowed with a read token, so the hint comes from a write.
    let out = harness
        .exec(
            &harness.app.base,
            Some(&reader.token),
            &["repo", "create", "nope", "--kind", "local"],
            &[],
        )
        .await;

    assert_eq!(out.code, 1, "{}", out.stdout);
    assert!(
        out.stderr.contains("error: token lacks admin scope"),
        "{}",
        out.stderr
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn login_writes_config(pool: PgPool) {
    let harness = Harness::new(pool).await;
    let base = harness.app.base.clone();

    let out = harness
        .exec(
            &base,
            None,
            &["login"],
            &[("CURATOR_PASSWORD", "test-pass")],
        )
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("logged in to"), "{}", out.stdout);
    assert_private(&harness.config_file());

    // The stored token is enough on its own.
    let status = harness.exec(&base, None, &["status"], &[]).await;
    assert_eq!(status.code, 0, "{}", status.stderr);
    assert!(status.stdout.contains("repos:"), "{}", status.stdout);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn login_with_url_flag_ignores_a_broken_config(pool: PgPool) {
    let harness = Harness::new(pool).await;
    let base = harness.app.base.clone();
    std::fs::create_dir_all(harness.config_file().parent().expect("config dir"))
        .expect("create config dir");
    std::fs::write(harness.config_file(), "this is = = toml").expect("broken config");

    let out = harness
        .exec(
            &base,
            None,
            &["--url", &base, "login"],
            &[("CURATOR_PASSWORD", "test-pass")],
        )
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("logged in to"), "{}", out.stdout);
    // The login overwrote the broken file, so the stored token works now.
    let status = harness.exec(&base, None, &["status"], &[]).await;
    assert_eq!(status.code, 0, "{}", status.stderr);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn login_wrong_password(pool: PgPool) {
    let harness = Harness::new(pool).await;
    let base = harness.app.base.clone();

    let out = harness
        .exec(&base, None, &["login"], &[("CURATOR_PASSWORD", "wrong")])
        .await;

    assert_eq!(out.code, 1, "{}", out.stdout);
    assert!(
        out.stderr.contains("error: invalid username or password"),
        "{}",
        out.stderr
    );
    assert!(!harness.config_file().exists());
}

/// A new API token with `scopes`, made through the admin API. Returns its secret.
async fn new_token(harness: &Harness, name: &str, scopes: Vec<Scope>) -> String {
    let admin = Client::new(
        Url::parse(&harness.app.base).expect("base URL"),
        Some(harness.app.admin_token.clone()),
    );
    admin
        .create_token(&CreateToken {
            name: name.into(),
            scopes,
            expires_at: None,
        })
        .await
        .expect("create token")
        .token
}

#[sqlx::test(migrations = "../server/migrations")]
async fn login_with_token_saves_config(pool: PgPool) {
    let harness = Harness::new(pool).await;
    let base = harness.app.base.clone();
    let token = new_token(&harness, "laptop", vec![Scope::Admin]).await;

    let out = harness
        .exec(&base, None, &["--token", &token, "login"], &[])
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_private(&harness.config_file());
    let saved = std::fs::read_to_string(harness.config_file()).expect("read config");
    assert!(saved.contains(&token), "{saved}");
    // The saved token is enough on its own.
    let status = harness.exec(&base, None, &["status"], &[]).await;
    assert_eq!(status.code, 0, "{}", status.stderr);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn login_with_bad_token_fails_without_saving(pool: PgPool) {
    let harness = Harness::new(pool).await;
    let base = harness.app.base.clone();

    let out = harness
        .exec(
            &base,
            None,
            &["--token", "cur_not-a-real-token", "login"],
            &[],
        )
        .await;

    assert_eq!(out.code, 1, "{}", out.stdout);
    assert!(
        out.stderr.starts_with("error: invalid token"),
        "{}",
        out.stderr
    );
    assert!(!harness.config_file().exists());
}

#[sqlx::test(migrations = "../server/migrations")]
async fn login_with_blocked_creators_token_fails_without_overwriting_config(pool: PgPool) {
    let harness = Harness {
        app: spawn_with_github(pool.clone(), "acme").await,
        home: tempfile::tempdir().expect("temp home"),
    };
    let base = harness.app.base.clone();
    let good_token = new_token(&harness, "laptop", vec![Scope::Read]).await;
    let first = harness
        .exec(&base, None, &["--token", &good_token, "login"], &[])
        .await;
    assert_eq!(first.code, 0, "{}", first.stderr);
    let saved_before = std::fs::read_to_string(harness.config_file()).expect("read config");

    // Create a GitHub user and token, then revoke the user's access.
    let (user_id, _) = insert_github_user(&harness.app, "mona", Role::Member).await;
    let (_, blocked_token) = tokens::create(&pool, Some(user_id), "ci", &[Scope::Read], None)
        .await
        .expect("token");
    users::lose_access(&pool, user_id, "auth.role_lost", "removed")
        .await
        .expect("lose access");

    let refused = harness
        .exec(&base, None, &["--token", &blocked_token, "login"], &[])
        .await;
    assert_eq!(refused.code, 1, "{}", refused.stdout);
    let saved_after = std::fs::read_to_string(harness.config_file()).expect("read config");
    assert_eq!(
        saved_after, saved_before,
        "refused token login must leave existing config intact"
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn login_without_password_method_explains(pool: PgPool) {
    let harness = Harness {
        app: spawn_with(pool, |config| config.admin_password = None).await,
        home: tempfile::tempdir().expect("temp home"),
    };
    let base = harness.app.base.clone();

    let out = harness.exec(&base, None, &["login"], &[]).await;

    assert_eq!(out.code, 1, "{}", out.stdout);
    assert!(
        out.stderr.starts_with(
            "error: password login is disabled. Create a token in the web UI \
             and run `curator login --token <token>`."
        ),
        "{}",
        out.stderr
    );
    assert!(!harness.config_file().exists());
}

#[sqlx::test(migrations = "../server/migrations")]
async fn status_shows_role(pool: PgPool) {
    let harness = Harness::new(pool).await;
    let base = harness.app.base.clone();
    let token = new_token(&harness, "owner-check", vec![Scope::Read]).await;
    let login = harness
        .exec(&base, None, &["--token", &token, "login"], &[])
        .await;
    assert_eq!(login.code, 0, "{}", login.stderr);

    let out = harness.exec(&base, None, &["status"], &[]).await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("role: owner"), "{}", out.stdout);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn repo_delete_refuses_without_yes(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness.run(&["repo", "delete", "private"]).await;

    assert_eq!(out.code, 1, "{}", out.stdout);
    assert!(
        out.stderr
            .contains("error: refusing without --yes (stdin is not a terminal)"),
        "{}",
        out.stderr
    );
    // Nothing was deleted.
    let repos = harness.run(&["repo", "list"]).await;
    assert!(repos.stdout.contains("private"), "{}", repos.stdout);
}

/// The remote repo's `mirror_upstream_yanks`, read through the JSON output.
async fn mirror_yanks_of(harness: &Harness, name: &str) -> bool {
    let out = harness.run(&["--json", "repo", "show", name]).await;
    assert_eq!(out.code, 0, "{}", out.stderr);
    let repo: Repo = serde_json::from_str(&out.stdout).expect("repo JSON");
    repo.remote.expect("remote settings").mirror_upstream_yanks
}

#[sqlx::test(migrations = "../server/migrations")]
async fn repo_mirror_yanks_round_trips(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let created = harness
        .run(&["repo", "create", "mirror", "--kind", "remote"])
        .await;
    assert_eq!(created.code, 0, "{}", created.stderr);
    assert!(mirror_yanks_of(&harness, "mirror").await, "default is true");

    let off = harness
        .run(&["repo", "update", "mirror", "--mirror-yanks", "false"])
        .await;
    assert_eq!(off.code, 0, "{}", off.stderr);
    assert!(!mirror_yanks_of(&harness, "mirror").await);

    let on = harness
        .run(&["repo", "update", "mirror", "--mirror-yanks", "true"])
        .await;
    assert_eq!(on.code, 0, "{}", on.stderr);
    assert!(mirror_yanks_of(&harness, "mirror").await);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn repo_create_virtual_applies_members_then_target(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness
        .run(&[
            "repo",
            "create",
            "team",
            "--kind",
            "virtual",
            "--members",
            "private,crates-io",
            "--publish-target",
            "private",
        ])
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(members_of(&harness, "team").await, ["private", "crates-io"]);
    let shown = harness.run(&["--json", "repo", "show", "team"]).await;
    let repo: Repo = serde_json::from_str(&shown.stdout).expect("repo JSON");
    let target = repo
        .virtual_
        .and_then(|settings| settings.default_publish_target);
    assert_eq!(target.as_deref(), Some("private"));
}

/// Serves `name` at `vers` from the fake upstream, with the given `deps`.
/// The index path is lowercase, as the sparse index is, whatever the name's case.
async fn mount_crate(app: &TestApp, name: &str, vers: &str, deps: serde_json::Value) {
    let line = serde_json::json!({
        "name": name,
        "vers": vers,
        "deps": deps,
        "cksum": "00",
        "features": {},
        "yanked": false,
    });
    let lower = name.to_ascii_lowercase();
    let index = format!("/{}/{}/{lower}", &lower[..2], &lower[2..4]);
    Mock::given(method("GET"))
        .and(path(index))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!("{line}\n")))
        .mount(&app.upstream)
        .await;
}

#[sqlx::test(migrations = "../server/migrations")]
async fn rules_command_prints_five_rules(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness.run(&["curation", "rules"]).await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    for rule in [
        "vulnerable",
        "unmaintained",
        "stale",
        "single_version",
        "immature",
    ] {
        assert!(out.stdout.contains(rule), "{rule} missing: {}", out.stdout);
    }
}

#[sqlx::test(migrations = "../server/migrations")]
async fn rule_set_changes_only_the_options_given(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let set = harness
        .run(&[
            "curation",
            "rule",
            "set",
            "immature",
            "--mode",
            "dry-run",
            "--param",
            "min_age_days=5",
        ])
        .await;

    assert_eq!(set.code, 0, "{}", set.stderr);
    let out = harness.run(&["--json", "curation", "rules"]).await;
    let rules: Vec<curator_core::api::RuleView> =
        serde_json::from_str(&out.stdout).expect("rules JSON");
    let immature = rules
        .iter()
        .find(|rule| rule.rule == "immature")
        .expect("immature rule");
    assert_eq!(immature.mode, "dry_run");
    assert!(immature.enabled, "enabled was not given, so it stays on");
    assert_eq!(immature.params["min_age_days"], 5);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn evaluate_prints_reason_for_blocked_version(pool: PgPool) {
    let harness = Harness::new(pool).await;
    mount_serde_index(&harness.app).await;
    // Evaluation answers from the cache, so the crate is fetched first. Its
    // only version makes the single_version rule block it.
    let shown = harness.run(&["crate", "show", "crates-io", "serde"]).await;
    assert_eq!(shown.code, 0, "{}", shown.stderr);

    let out = harness
        .run(&["curation", "evaluate", "crates-io", "serde", "1.0.0"])
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("blocked"), "{}", out.stdout);
    assert!(out.stdout.contains("single_version"), "{}", out.stdout);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn waiver_add_then_list_shows_it(pool: PgPool) {
    let harness = Harness::new(pool).await;
    mount_serde_index(&harness.app).await;
    // A waiver needs the crate cached in its repo.
    let shown = harness.run(&["crate", "show", "crates-io", "serde"]).await;
    assert_eq!(shown.code, 0, "{}", shown.stderr);

    let added = harness
        .run(&[
            "curation",
            "waiver",
            "add",
            "--repo",
            "crates-io",
            "--crate",
            "serde",
            "--reason",
            "reviewed by the security team",
        ])
        .await;
    assert_eq!(added.code, 0, "{}", added.stderr);
    let listed = harness.run(&["curation", "waiver", "list"]).await;

    assert_eq!(listed.code, 0, "{}", listed.stderr);
    assert!(listed.stdout.contains("serde"), "{}", listed.stdout);
    assert!(
        listed.stdout.contains("reviewed by the security team"),
        "{}",
        listed.stdout
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn waiver_remove_takes_it_out_of_the_list(pool: PgPool) {
    let harness = Harness::new(pool).await;
    mount_serde_index(&harness.app).await;
    let shown = harness.run(&["crate", "show", "crates-io", "serde"]).await;
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    let added = harness
        .run(&[
            "--json",
            "curation",
            "waiver",
            "add",
            "--repo",
            "crates-io",
            "--crate",
            "serde",
            "--reason",
            "temporary exemption",
        ])
        .await;
    assert_eq!(added.code, 0, "{}", added.stderr);
    let waiver: curator_core::api::WaiverView =
        serde_json::from_str(&added.stdout).expect("waiver JSON");

    let removed = harness
        .run(&["curation", "waiver", "remove", &waiver.id.to_string()])
        .await;

    assert_eq!(removed.code, 0, "{}", removed.stderr);
    let listed = harness.run(&["curation", "waiver", "list"]).await;
    assert!(
        !listed.stdout.contains("temporary exemption"),
        "{}",
        listed.stdout
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn advisory_status_before_any_sync_says_never(pool: PgPool) {
    let harness = Harness::new(pool).await;

    let out = harness.run(&["curation", "advisories", "status"]).await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("never"), "{}", out.stdout);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn dependents_prints_tree(pool: PgPool) {
    let harness = Harness::new(pool).await;
    mount_crate(&harness.app, "tree-leaf", "1.0.0", serde_json::json!([])).await;
    mount_crate(
        &harness.app,
        "tree-root",
        "1.0.0",
        serde_json::json!([{
            "name": "tree-leaf",
            "req": "^1.0",
            "kind": "normal",
            "optional": false,
            "target": null,
            "package": null,
            "registry": null,
        }]),
    )
    .await;
    // Edges are stored when a version is cached, so both crates are fetched first.
    for name in ["tree-leaf", "tree-root"] {
        let shown = harness.run(&["crate", "show", "crates-io", name]).await;
        assert_eq!(shown.code, 0, "{}", shown.stderr);
    }

    let out = harness
        .run(&["crate", "dependents", "crates-io", "tree-leaf", "1.0.0"])
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.starts_with("tree-leaf 1.0.0"), "{}", out.stdout);
    assert!(out.stdout.contains("└── tree-root 1.0.0"), "{}", out.stdout);
}

/// One dependency edge for `serde_json` deps arrays, as Cargo's index writes it.
fn dep_on(name: &str) -> serde_json::Value {
    serde_json::json!([{
        "name": name,
        "req": "^1.0",
        "kind": "normal",
        "optional": false,
        "target": null,
        "package": null,
        "registry": null,
    }])
}

/// The tree lines of a human `crate dependents|dependencies` run: everything
/// before the approximation footnote.
fn tree_lines(stdout: &str) -> Vec<&str> {
    assert!(stdout.contains("approximate:"), "{stdout}");
    stdout
        .lines()
        .take_while(|line| !line.starts_with("approximate:"))
        .collect()
}

/// Three levels: `tree-root` requires `tree_mid`, which is stored as
/// `Tree-Mid` and requires `tree-leaf`. The requirement spells the middle
/// crate differently from its stored name, so the two must still link.
#[sqlx::test(migrations = "../server/migrations")]
async fn dependents_prints_three_level_tree(pool: PgPool) {
    let harness = Harness::new(pool).await;
    mount_crate(&harness.app, "tree-leaf", "1.0.0", serde_json::json!([])).await;
    mount_crate(&harness.app, "Tree-Mid", "1.0.0", dep_on("tree-leaf")).await;
    mount_crate(&harness.app, "tree-root", "1.0.0", dep_on("tree_mid")).await;
    for name in ["tree-leaf", "Tree-Mid", "tree-root"] {
        let shown = harness.run(&["crate", "show", "crates-io", name]).await;
        assert_eq!(shown.code, 0, "{}", shown.stderr);
    }

    let out = harness
        .run(&[
            "crate",
            "dependents",
            "crates-io",
            "tree-leaf",
            "1.0.0",
            "--depth",
            "3",
        ])
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        tree_lines(&out.stdout),
        [
            "tree-leaf 1.0.0",
            "└── Tree-Mid 1.0.0  requires ^1.0 (normal)",
            "    └── tree-root 1.0.0  requires ^1.0 (normal)",
        ]
    );
}

/// Three levels, the same chain read from the top: `tree-root` requires
/// `tree_mid`, stored as `Tree-Mid`, which requires `tree-leaf`.
#[sqlx::test(migrations = "../server/migrations")]
async fn dependencies_prints_three_level_tree(pool: PgPool) {
    let harness = Harness::new(pool).await;
    mount_crate(&harness.app, "tree-leaf", "1.0.0", serde_json::json!([])).await;
    mount_crate(&harness.app, "Tree-Mid", "1.0.0", dep_on("tree-leaf")).await;
    mount_crate(&harness.app, "tree-root", "1.0.0", dep_on("tree_mid")).await;
    for name in ["tree-leaf", "Tree-Mid", "tree-root"] {
        let shown = harness.run(&["crate", "show", "crates-io", name]).await;
        assert_eq!(shown.code, 0, "{}", shown.stderr);
    }

    let out = harness
        .run(&[
            "crate",
            "dependencies",
            "crates-io",
            "tree-root",
            "1.0.0",
            "--depth",
            "3",
        ])
        .await;

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        tree_lines(&out.stdout),
        [
            "tree-root 1.0.0",
            "└── tree_mid 1.0.0  requires ^1.0 (normal)",
            "    └── tree-leaf 1.0.0  requires ^1.0 (normal)",
        ]
    );
}

/// The file holds a token, so only its owner may read it.
#[cfg(unix)]
fn assert_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    assert!(path.exists(), "{} missing", path.display());
    let mode = std::fs::metadata(path)
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "{}", path.display());
}

#[cfg(not(unix))]
fn assert_private(path: &Path) {
    assert!(path.exists(), "{} missing", path.display());
}
