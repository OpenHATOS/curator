//! Runs the `curator-mcp` binary on the startup paths that need no server.

use std::{fs, path::Path};

use assert_cmd::Command;
use tempfile::TempDir;

/// A `curator-mcp` run whose config directory lives in `home`, with no URL
/// or token in the environment.
fn curator_mcp(home: &Path) -> Command {
    let mut cmd = Command::cargo_bin("curator-mcp").expect("curator-mcp binary");
    cmd.env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env_remove("CURATOR_URL")
        .env_remove("CURATOR_TOKEN");
    cmd
}

#[test]
fn startup_error_shows_the_whole_cause_chain() {
    let home = TempDir::new().expect("temp home");
    let config_dir = home.path().join(".config").join("curator");
    fs::create_dir_all(&config_dir).expect("config dir");
    fs::write(config_dir.join("config.toml"), "this is = = toml").expect("broken config");

    let out = curator_mcp(home.path()).output().expect("run curator-mcp");

    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("error: invalid config file "),
        "{stderr}"
    );
    // The parser's message is the cause, and it must reach the user too.
    assert!(stderr.contains("TOML"), "{stderr}");
}

#[test]
fn help_says_read_only_unless_allow_writes() {
    let home = TempDir::new().expect("temp home");

    let out = curator_mcp(home.path())
        .arg("--help")
        .output()
        .expect("run curator-mcp --help");

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("read-only unless --allow-writes"),
        "{stdout}"
    );
}
