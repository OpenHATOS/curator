//! Where the server is and which token to send.
//!
//! Precedence, highest first: command-line flags, the `CURATOR_URL` and
//! `CURATOR_TOKEN` environment variables, then `config.toml` in the user's
//! config directory. Each value is taken from the first source that sets it.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use url::Url;

const URL_VAR: &str = "CURATOR_URL";
const TOKEN_VAR: &str = "CURATOR_TOKEN";

/// The keys of `config.toml`. Unknown keys are ignored.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct FileConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
}

/// Where `config.toml` lives, or `None` if the platform has no home directory.
#[must_use]
pub fn config_path() -> Option<PathBuf> {
    ProjectDirs::from("", "", "curator").map(|dirs| dirs.config_dir().join("config.toml"))
}

/// The server URL and token to use. The token is `None` when no source sets one.
///
/// # Errors
///
/// Fails if no source sets a URL, if the URL does not parse, or if the config
/// file exists but is not valid TOML.
pub fn load(
    url_flag: Option<&str>,
    token_flag: Option<&str>,
) -> anyhow::Result<(Url, Option<String>)> {
    resolve(
        url_flag,
        token_flag,
        |key| std::env::var(key).ok(),
        config_path().as_deref(),
    )
}

/// The server URL alone, for `curator login`. The config file is read only
/// when no flag or variable gives a URL. Login overwrites the file, so a broken
/// file must not block it when the URL is given elsewhere.
///
/// # Errors
///
/// Fails if no source sets a URL, if the URL does not parse, or if the file
/// is needed for the URL and is not valid TOML.
pub fn load_url(url_flag: Option<&str>) -> anyhow::Result<Url> {
    load_url_from(
        url_flag,
        |key| std::env::var(key).ok(),
        config_path().as_deref(),
    )
}

/// Writes the URL and token (if any) to the config file, creating it with mode
/// 0600 on Unix. Returns the path written.
///
/// # Errors
///
/// Fails if there is no home directory or the file cannot be written.
pub fn save(url: &Url, token: Option<&str>) -> anyhow::Result<PathBuf> {
    let path = config_path().context("no home directory, so no config file location")?;
    save_to(&path, url, token)?;
    Ok(path)
}

fn resolve(
    url_flag: Option<&str>,
    token_flag: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
    file: Option<&Path>,
) -> anyhow::Result<(Url, Option<String>)> {
    let from_flag_or_env = |flag: Option<&str>, var: &str| {
        flag.map(str::to_owned)
            .or_else(|| env(var))
            .filter(|value| !value.is_empty())
    };
    let mut url = from_flag_or_env(url_flag, URL_VAR);
    let mut token = from_flag_or_env(token_flag, TOKEN_VAR);

    // Read the file only when a value is still missing, so a broken file does
    // not block a command that gets everything from flags or the environment.
    if url.is_none() || token.is_none() {
        let stored = match file {
            Some(path) => read_file(path)?,
            None => FileConfig::default(),
        };
        url = url.or(stored.url).filter(|value| !value.is_empty());
        token = token.or(stored.token).filter(|value| !value.is_empty());
    }

    Ok((parse_url(url)?, token))
}

fn load_url_from(
    url_flag: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
    file: Option<&Path>,
) -> anyhow::Result<Url> {
    let url = url_flag
        .map(str::to_owned)
        .or_else(|| env(URL_VAR))
        .filter(|value| !value.is_empty());
    let url = match url {
        Some(url) => Some(url),
        None => match file {
            Some(path) => read_file(path)?.url.filter(|value| !value.is_empty()),
            None => None,
        },
    };
    parse_url(url)
}

/// Parses the URL text from the first source that set one.
fn parse_url(url: Option<String>) -> anyhow::Result<Url> {
    let Some(url) = url else {
        bail!("no curator server URL: pass --url, set CURATOR_URL, or run `curator login`");
    };
    Url::parse(&url).with_context(|| format!("invalid curator URL {url:?}"))
}

/// Reads the config file. A missing file is an empty config.
fn read_file(path: &Path) -> anyhow::Result<FileConfig> {
    match fs::read_to_string(path) {
        Ok(text) => {
            toml::from_str(&text).with_context(|| format!("invalid config file {}", path.display()))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(FileConfig::default()),
        Err(err) => Err(err).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn save_to(path: &Path, url: &Url, token: Option<&str>) -> anyhow::Result<()> {
    let file = FileConfig {
        url: Some(url.to_string()),
        token: token.map(str::to_owned),
    };
    let text = toml::to_string(&file).context("cannot encode the config file")?;
    let dir = path.parent().context("config path has no directory")?;
    create_private_dir(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    write_atomically(dir, path, text.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

/// Creates the directory, and its missing parents, for only its owner to
/// use. The mode applies to directories this call creates, not to existing ones.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Writes `contents` to a temporary file in `dir`, then renames it over
/// `path`. A reader sees the old file or the new one, never a partial write.
/// The temporary file is created with mode 0600 on Unix.
fn write_atomically(dir: &Path, path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |key| map.get(key).cloned()
    }

    fn write_config(dir: &Path, text: &str) -> PathBuf {
        let path = dir.join("config.toml");
        fs::write(&path, text).expect("write config");
        path
    }

    #[test]
    fn flags_beat_environment_beats_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = write_config(
            dir.path(),
            "url = \"http://file.example\"\ntoken = \"file-token\"\n",
        );
        let env = env_of(&[
            ("CURATOR_URL", "http://env.example"),
            ("CURATOR_TOKEN", "env-token"),
        ]);

        let (url, token) = resolve(
            Some("http://flag.example"),
            Some("flag-token"),
            &env,
            Some(file.as_path()),
        )
        .expect("resolve");
        assert_eq!(url.as_str(), "http://flag.example/");
        assert_eq!(token.as_deref(), Some("flag-token"));

        let (url, token) = resolve(None, None, &env, Some(file.as_path())).expect("resolve");
        assert_eq!(url.as_str(), "http://env.example/");
        assert_eq!(token.as_deref(), Some("env-token"));

        let (url, token) = resolve(None, None, env_of(&[]), Some(file.as_path())).expect("resolve");
        assert_eq!(url.as_str(), "http://file.example/");
        assert_eq!(token.as_deref(), Some("file-token"));
    }

    #[test]
    fn each_value_resolves_from_its_own_source() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = write_config(dir.path(), "url = \"http://file.example\"\n");
        let env = env_of(&[("CURATOR_TOKEN", "env-token")]);

        let (url, token) = resolve(None, None, &env, Some(file.as_path())).expect("resolve");

        assert_eq!(url.as_str(), "http://file.example/");
        assert_eq!(token.as_deref(), Some("env-token"));
    }

    #[test]
    fn missing_token_is_none() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = write_config(dir.path(), "url = \"http://file.example\"\n");

        let (_, token) = resolve(None, None, env_of(&[]), Some(file.as_path())).expect("resolve");

        assert_eq!(token, None);
    }

    #[test]
    fn missing_url_everywhere_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let absent = dir.path().join("absent.toml");

        let err = resolve(None, Some("token"), env_of(&[]), Some(absent.as_path()))
            .expect_err("no URL anywhere");

        assert!(err.to_string().contains("no curator server URL"), "{err}");
    }

    #[test]
    fn empty_environment_value_counts_as_unset() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = write_config(dir.path(), "url = \"http://file.example\"\n");
        let env = env_of(&[("CURATOR_URL", "")]);

        let (url, _) = resolve(None, None, env, Some(file.as_path())).expect("resolve");

        assert_eq!(url.as_str(), "http://file.example/");
    }

    #[test]
    fn file_is_not_read_when_flags_and_environment_cover_everything() {
        let dir = tempfile::tempdir().expect("temp dir");
        let broken = write_config(dir.path(), "this is not = = toml");

        let (url, token) = resolve(
            Some("http://flag.example"),
            Some("flag-token"),
            env_of(&[]),
            Some(broken.as_path()),
        )
        .expect("resolve without reading the file");

        assert_eq!(url.as_str(), "http://flag.example/");
        assert_eq!(token.as_deref(), Some("flag-token"));
    }

    #[test]
    fn login_url_ignores_a_broken_file_when_the_flag_gives_the_url() {
        let dir = tempfile::tempdir().expect("temp dir");
        let broken = write_config(dir.path(), "this is not = = toml");

        let url = load_url_from(
            Some("http://flag.example"),
            env_of(&[]),
            Some(broken.as_path()),
        )
        .expect("the file is not needed for the URL");

        assert_eq!(url.as_str(), "http://flag.example/");
    }

    #[test]
    fn login_url_reads_the_file_when_nothing_else_gives_one() {
        let dir = tempfile::tempdir().expect("temp dir");
        let broken = write_config(dir.path(), "this is not = = toml");

        let err = load_url_from(None, env_of(&[]), Some(broken.as_path()))
            .expect_err("the broken file is the only URL source");

        assert!(err.to_string().contains("invalid config file"), "{err}");
    }

    #[test]
    fn save_then_load_round_trips_with_private_mode() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nested").join("config.toml");
        let url = Url::parse("https://curator.example/").expect("url");

        save_to(&path, &url, Some("secret-token")).expect("save");
        let (loaded_url, token) =
            resolve(None, None, env_of(&[]), Some(path.as_path())).expect("load");
        assert_eq!(loaded_url, url);
        assert_eq!(token.as_deref(), Some("secret-token"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_creates_a_private_directory_and_leaves_no_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let config_dir = dir.path().join("curator");
        let path = config_dir.join("config.toml");
        let url = Url::parse("https://curator.example/").expect("url");

        save_to(&path, &url, Some("secret-token")).expect("save");

        let mode = fs::metadata(&config_dir)
            .expect("directory metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700, "{}", config_dir.display());
        let mut names: Vec<String> = fs::read_dir(&config_dir)
            .expect("read directory")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["config.toml"],
            "no temporary file may be left behind"
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_replaces_a_loose_file_with_a_private_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let path = write_config(dir.path(), "url = \"http://old.example\"\n");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("loosen");
        let url = Url::parse("https://new.example/").expect("url");

        save_to(&path, &url, Some("new-token")).expect("save");

        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let (loaded, token) = resolve(None, None, env_of(&[]), Some(path.as_path())).expect("load");
        assert_eq!(loaded, url);
        assert_eq!(token.as_deref(), Some("new-token"));
    }

    #[test]
    fn save_without_token_omits_the_key() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.toml");
        let url = Url::parse("http://127.0.0.1:8080/").expect("url");

        save_to(&path, &url, None).expect("save");

        let text = fs::read_to_string(&path).expect("read back");
        assert!(!text.contains("token"), "{text}");
    }

    #[test]
    fn config_path_is_named_for_curator() {
        let path = config_path().expect("a home directory in tests");
        assert!(path.ends_with("curator/config.toml"), "{}", path.display());
    }
}
