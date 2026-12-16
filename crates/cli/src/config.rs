//! What a command needs: the server URL, an authenticated client, and whether
//! to print JSON. The URL and token come from `curator_client::config`.

use curator_client::Client;
use url::Url;

#[derive(Debug)]
pub struct Ctx {
    pub url: Url,
    pub client: Client,
    pub json: bool,
}

impl Ctx {
    /// What `curator login` needs: the URL, and no token. A broken config
    /// file blocks login only when it is the sole source of the URL.
    ///
    /// # Errors
    ///
    /// Fails if no URL is configured anywhere, or the config file is needed and unreadable.
    pub fn for_login(url: Option<&str>, json: bool) -> anyhow::Result<Self> {
        let url = curator_client::config::load_url(url)?;
        let client = Client::new(url.clone(), None);
        Ok(Self { url, client, json })
    }

    /// Resolves the URL and token from the flags, the environment and the config file.
    ///
    /// # Errors
    ///
    /// Fails if no URL is configured anywhere, or the config file is unreadable.
    pub fn from_flags(url: Option<&str>, token: Option<&str>, json: bool) -> anyhow::Result<Self> {
        let (url, token) = curator_client::config::load(url, token)?;
        let client = Client::new(url.clone(), token);
        Ok(Self { url, client, json })
    }
}
