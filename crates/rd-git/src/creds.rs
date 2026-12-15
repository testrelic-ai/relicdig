// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Where credentials come from, first match wins:
//!
//! 1. `RELICDIG_<PROVIDER>_TOKEN` (Bitbucket: plus `RELICDIG_BITBUCKET_EMAIL`
//!    for an API token sent with Basic auth);
//! 2. the CI's own token: `GITHUB_TOKEN`, `CI_JOB_TOKEN` (clone only),
//!    `SYSTEM_ACCESSTOKEN`;
//! 3. the OS keychain: service `relicdig`, account `<provider>:<host>:<login>`,
//!    holding the tokens and expiry as JSON;
//! 4. `credentials.toml` in the config folder (mode 0600), written only by
//!    `auth login --insecure-storage`.
//!
//! `accounts.json` in the config folder lists what is stored where (no
//! secrets), because a keychain cannot be searched.

use std::path::{Path, PathBuf};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

use crate::paths::Dirs;
use crate::{Credential, Error, Origin, ProviderKind, Result, TokenType};

/// The keychain service name.
pub const SERVICE: &str = "relicdig";

/// Where a stored credential lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Storage {
    Keychain,
    File,
}

impl Storage {
    pub fn as_str(self) -> &'static str {
        match self {
            Storage::Keychain => "OS keychain",
            Storage::File => "credentials file",
        }
    }
}

/// One stored login, without its secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountEntry {
    pub provider: ProviderKind,
    pub host: String,
    pub login: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    pub storage: Storage,
    #[serde(default)]
    pub saved_at: i64,
}

#[derive(Serialize, Deserialize, Default)]
struct Index {
    #[serde(default)]
    accounts: Vec<AccountEntry>,
}

/// A credential as stored (keychain JSON or a `[[credential]]` table).
/// Not `Debug`: it holds tokens as plain text.
#[derive(Serialize, Deserialize, Clone)]
struct Stored {
    provider: ProviderKind,
    host: String,
    login: String,
    /// Left out when the keychain cannot hold it (Windows caps a secret at
    /// 2,560 bytes); the refresh token then gets a new one on next use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<i64>,
    token_type: TokenType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
}

impl Stored {
    fn from_cred(c: &Credential, login: &str) -> Stored {
        Stored {
            provider: c.kind,
            host: c.host.clone(),
            login: login.into(),
            token: Some(c.token.expose_secret().to_string()),
            refresh_token: c
                .refresh_token
                .as_ref()
                .map(|t| t.expose_secret().to_string()),
            expires_at: c.expires_at,
            token_type: c.token_type,
            username: c.username.clone(),
            scopes: c.scopes.clone(),
            client_id: c.client_id.clone(),
        }
    }

    fn into_cred(self, origin: Origin) -> Credential {
        // No access token stored: mark it expired so it is refreshed first.
        let (token, expires_at) = match self.token {
            Some(t) => (t, self.expires_at),
            None => (String::new(), Some(0)),
        };
        Credential {
            kind: self.provider,
            host: self.host,
            token: SecretString::from(token),
            refresh_token: self.refresh_token.map(SecretString::from),
            expires_at,
            token_type: self.token_type,
            username: self.username,
            login: Some(self.login),
            scopes: self.scopes,
            client_id: self.client_id,
            origin,
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct CredFile {
    #[serde(default)]
    credential: Vec<Stored>,
}

/// The keychain account name: `<provider>:<host>:<login>`.
pub fn account_name(kind: ProviderKind, host: &str, login: &str) -> String {
    format!("{kind}:{host}:{login}")
}

/// Run a keychain call on its own thread: the Secret Service client blocks
/// on its own executor, which must not run inside the async runtime.
fn on_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    std::thread::spawn(f)
        .join()
        .map_err(|_| Error::Store("the OS keychain call failed unexpectedly".into()))
}

fn keychain_err(e: keyring::Error) -> Error {
    Error::Store(format!(
        "the OS keychain is not available ({e}); use `--insecure-storage` to keep the token in a file readable only by you, or set the RELICDIG_<PROVIDER>_TOKEN variable instead"
    ))
}

fn host_of(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
}

/// The credential the environment provides for `kind` at `host`, if any.
pub fn from_environment(
    kind: ProviderKind,
    host: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Option<Credential> {
    let get = |k: &str| {
        lookup(k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let own = format!("RELICDIG_{}_TOKEN", kind.env_name());
    if let Some(t) = get(&own) {
        let token_type = match kind {
            ProviderKind::Azure if crate::azure::is_jwt(&t) => TokenType::Ci,
            _ => TokenType::Pat,
        };
        let mut c = Credential::from_token(
            kind,
            host,
            SecretString::from(t),
            token_type,
            Origin::Env(own),
        );
        if kind == ProviderKind::Bitbucket {
            c.username = get("RELICDIG_BITBUCKET_EMAIL");
        }
        return Some(c);
    }
    let ci = match kind {
        ProviderKind::Github => {
            let server = get("GITHUB_SERVER_URL")
                .and_then(|u| host_of(&u))
                .unwrap_or_else(|| "github.com".into());
            (server == host)
                .then(|| get("GITHUB_TOKEN").map(|t| ("GITHUB_TOKEN", t, TokenType::Ci)))
                .flatten()
        }
        ProviderKind::Gitlab => {
            let server =
                get("CI_SERVER_HOST").or_else(|| get("CI_SERVER_URL").and_then(|u| host_of(&u)));
            (server.as_deref() == Some(host))
                .then(|| get("CI_JOB_TOKEN").map(|t| ("CI_JOB_TOKEN", t, TokenType::CiJob)))
                .flatten()
        }
        ProviderKind::Azure => (host == kind.default_host())
            .then(|| get("SYSTEM_ACCESSTOKEN").map(|t| ("SYSTEM_ACCESSTOKEN", t, TokenType::Ci)))
            .flatten(),
        ProviderKind::Bitbucket => None,
    };
    ci.map(|(var, t, tt)| {
        Credential::from_token(
            kind,
            host,
            SecretString::from(t),
            tt,
            Origin::Ci(var.into()),
        )
    })
}

/// Stored credentials: the keychain, the opt-in file and the account index.
#[derive(Debug, Clone)]
pub struct Store {
    dirs: Dirs,
    keychain: bool,
}

impl Store {
    /// `keychain: false` never touches the OS keychain (tests, containers:
    /// `RELICDIG_NO_KEYRING=1`).
    pub fn new(dirs: Dirs, keychain: bool) -> Store {
        Store { dirs, keychain }
    }

    pub fn from_env(lookup: &dyn Fn(&str) -> Option<String>) -> Result<Store> {
        let keychain =
            lookup("RELICDIG_NO_KEYRING").is_none_or(|v| v.trim().is_empty() || v.trim() == "0");
        Ok(Store::new(Dirs::from_env(lookup)?, keychain))
    }

    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }

    pub fn keychain_enabled(&self) -> bool {
        self.keychain
    }

    fn index_path(&self) -> PathBuf {
        self.dirs.config.join("accounts.json")
    }

    /// `credentials.toml` in the config folder.
    pub fn file_path(&self) -> PathBuf {
        self.dirs.config.join("credentials.toml")
    }

    fn read_index(&self) -> Result<Index> {
        let p = self.index_path();
        match std::fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b)
                .map_err(|e| Error::Store(format!("{} is damaged: {e}", p.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Index::default()),
            Err(e) => Err(Error::io(&p, e)),
        }
    }

    fn write_index(&self, idx: &Index) -> Result<()> {
        let text = serde_json::to_vec_pretty(idx)
            .map_err(|e| Error::Store(format!("cannot write the account index: {e}")))?;
        write_private(&self.index_path(), &text)
    }

    fn read_file(&self) -> Result<CredFile> {
        let p = self.file_path();
        match std::fs::read_to_string(&p) {
            Ok(t) => toml::from_str(&t)
                .map_err(|e| Error::Store(format!("{} is damaged: {e}", p.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(CredFile::default()),
            Err(e) => Err(Error::io(&p, e)),
        }
    }

    fn write_file(&self, f: &CredFile) -> Result<()> {
        let p = self.file_path();
        if f.credential.is_empty() {
            return match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::io(&p, e)),
                _ => Ok(()),
            };
        }
        let text = toml::to_string(f)
            .map_err(|e| Error::Store(format!("cannot write the credentials file: {e}")))?;
        let header = "# RelicDig credentials, written by `relicdig auth login --insecure-storage`.\n# Keep this file private (mode 0600). `relicdig auth logout` removes entries.\n\n";
        write_private(&p, format!("{header}{text}").as_bytes())
    }

    /// Every stored login (no secrets).
    pub fn accounts(&self) -> Result<Vec<AccountEntry>> {
        let mut v = self.read_index()?.accounts;
        v.sort_by(|a, b| (a.provider, &a.host, &a.login).cmp(&(b.provider, &b.host, &b.login)));
        Ok(v)
    }

    /// The credential for `kind` at `host`: environment, CI, keychain, file.
    pub fn find(
        &self,
        kind: ProviderKind,
        host: &str,
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Option<Credential>> {
        if let Some(c) = from_environment(kind, host, lookup) {
            return Ok(Some(c));
        }
        self.find_stored(kind, host)
    }

    /// The most recently saved stored login for `kind` at `host`.
    pub fn find_stored(&self, kind: ProviderKind, host: &str) -> Result<Option<Credential>> {
        let mut entries: Vec<AccountEntry> = self
            .read_index()?
            .accounts
            .into_iter()
            .filter(|a| a.provider == kind && a.host == host)
            .collect();
        entries.sort_by_key(|a| std::cmp::Reverse(a.saved_at));
        // Keychain entries first, as the order of precedence says.
        entries.sort_by_key(|a| a.storage != Storage::Keychain);
        for a in entries {
            let found = match a.storage {
                Storage::Keychain if self.keychain => self.keychain_get(kind, host, &a.login)?,
                Storage::Keychain => None,
                Storage::File => self
                    .read_file()?
                    .credential
                    .into_iter()
                    .find(|s| s.provider == kind && s.host == host && s.login == a.login)
                    .map(|s| s.into_cred(Origin::File)),
            };
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    fn keychain_get(
        &self,
        kind: ProviderKind,
        host: &str,
        login: &str,
    ) -> Result<Option<Credential>> {
        let account = account_name(kind, host, login);
        let got = on_thread(move || -> std::result::Result<Vec<u8>, keyring::Error> {
            keyring::Entry::new(SERVICE, &account)?.get_secret()
        })?;
        match got {
            Ok(bytes) => {
                let s: Stored = serde_json::from_slice(&bytes).map_err(|e| {
                    Error::Store(format!(
                        "the keychain entry for {kind}:{host}:{login} is damaged ({e}); run `relicdig auth logout {kind}` and log in again"
                    ))
                })?;
                Ok(Some(s.into_cred(Origin::Keychain)))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keychain_err(e)),
        }
    }

    fn keychain_set(&self, s: &Stored) -> Result<()> {
        let account = account_name(s.provider, &s.host, &s.login);
        let full = serde_json::to_vec(s)
            .map_err(|e| Error::Store(format!("cannot encode the credential: {e}")))?;
        let mut slim = s.clone();
        slim.token = None;
        let slim = (s.refresh_token.is_some())
            .then(|| serde_json::to_vec(&slim).ok())
            .flatten();
        let res = on_thread(move || -> std::result::Result<(), keyring::Error> {
            let entry = keyring::Entry::new(SERVICE, &account)?;
            match entry.set_secret(&full) {
                Err(keyring::Error::TooLong(..)) if slim.is_some() => {
                    entry.set_secret(slim.as_deref().unwrap_or_default())
                }
                other => other,
            }
        })?;
        res.map_err(|e| match e {
            keyring::Error::TooLong(..) => Error::Store(
                "the token is too large for this OS keychain; use `--insecure-storage`, or set RELICDIG_<PROVIDER>_TOKEN".into(),
            ),
            e => keychain_err(e),
        })
    }

    fn keychain_delete(&self, kind: ProviderKind, host: &str, login: &str) -> Result<()> {
        let account = account_name(kind, host, login);
        let res = on_thread(move || -> std::result::Result<(), keyring::Error> {
            keyring::Entry::new(SERVICE, &account)?.delete_credential()
        })?;
        match res {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keychain_err(e)),
        }
    }

    /// Store a logged-in credential (its `login` must be known).
    pub fn save(&self, cred: &Credential, storage: Storage) -> Result<()> {
        let login = cred
            .login
            .clone()
            .ok_or_else(|| Error::Store("cannot store a credential without its login".into()))?;
        let stored = Stored::from_cred(cred, &login);
        let mut file = self.read_file()?;
        file.credential
            .retain(|s| !(s.provider == cred.kind && s.host == cred.host && s.login == login));
        match storage {
            Storage::Keychain => {
                if !self.keychain {
                    return Err(Error::Store(
                        "the OS keychain is switched off (RELICDIG_NO_KEYRING); use `--insecure-storage`".into(),
                    ));
                }
                self.keychain_set(&stored)?;
            }
            Storage::File => {
                file.credential.push(stored);
                if self.keychain {
                    // A login moved to the file leaves no copy in the keychain.
                    let _ = self.keychain_delete(cred.kind, &cred.host, &login);
                }
            }
        }
        self.write_file(&file)?;
        let mut idx = self.read_index()?;
        idx.accounts
            .retain(|a| !(a.provider == cred.kind && a.host == cred.host && a.login == login));
        idx.accounts.push(AccountEntry {
            provider: cred.kind,
            host: cred.host.clone(),
            login,
            scopes: cred.scopes.clone(),
            expires_at: cred.expires_at,
            storage,
            saved_at: crate::now_unix(),
        });
        self.write_index(&idx)
    }

    /// Store a refreshed credential where it came from (no-op for tokens
    /// from the environment).
    pub fn update(&self, cred: &Credential) -> Result<()> {
        match cred.origin {
            Origin::Keychain => self.save(cred, Storage::Keychain),
            Origin::File => self.save(cred, Storage::File),
            _ => Ok(()),
        }
    }

    /// Remove every stored login for `kind` at `host`.
    pub fn remove(&self, kind: ProviderKind, host: &str) -> Result<Vec<AccountEntry>> {
        let mut idx = self.read_index()?;
        let (gone, keep): (Vec<_>, Vec<_>) = idx
            .accounts
            .drain(..)
            .partition(|a| a.provider == kind && a.host == host);
        idx.accounts = keep;
        for a in &gone {
            if a.storage == Storage::Keychain && self.keychain {
                self.keychain_delete(kind, host, &a.login)?;
            }
        }
        let mut file = self.read_file()?;
        let before = file.credential.len();
        file.credential
            .retain(|s| !(s.provider == kind && s.host == host));
        if file.credential.len() != before {
            self.write_file(&file)?;
        }
        self.write_index(&idx)?;
        Ok(gone)
    }
}

/// Write a file only its owner can read: mode 0600 in a 0700 folder on
/// Unix. On Windows the folder sits in the user's profile, whose default
/// permissions already keep other users out; std cannot set ACLs.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| Error::io(&tmp, e))?;
        f.write_all(bytes).map_err(|e| Error::io(&tmp, e))?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| Error::io(&tmp, e))?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, bytes).map_err(|e| Error::io(&tmp, e))?;
    std::fs::rename(&tmp, path).map_err(|e| Error::io(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> Store {
        Store::new(
            Dirs {
                config: dir.join("config"),
                cache: dir.join("cache"),
            },
            false,
        )
    }

    fn cred(login: &str, token: &str) -> Credential {
        let mut c = Credential::from_token(
            ProviderKind::Github,
            "github.com",
            SecretString::from(token.to_string()),
            TokenType::Oauth,
            Origin::Login,
        );
        c.login = Some(login.into());
        c.refresh_token = Some(SecretString::from("ghr_refresh".to_string()));
        c.expires_at = Some(2_000_000_000);
        c.scopes = vec!["repo".into()];
        c.client_id = Some("Iv1.abc".into());
        c
    }

    #[test]
    fn env_beats_ci_and_ci_matches_its_host() {
        let lookup = |k: &str| match k {
            "GITHUB_TOKEN" => Some("ghs_ci".to_string()),
            _ => None,
        };
        let c = from_environment(ProviderKind::Github, "github.com", &lookup).unwrap();
        assert_eq!(c.origin, Origin::Ci("GITHUB_TOKEN".into()));
        assert!(from_environment(ProviderKind::Github, "ghe.acme.io", &lookup).is_none());
        let lookup2 = |k: &str| match k {
            "GITHUB_TOKEN" => Some("ghs_ci".to_string()),
            "RELICDIG_GITHUB_TOKEN" => Some("ghp_own".to_string()),
            _ => None,
        };
        let c = from_environment(ProviderKind::Github, "github.com", &lookup2).unwrap();
        assert_eq!(c.token.expose_secret(), "ghp_own");
        let gl = |k: &str| match k {
            "CI_JOB_TOKEN" => Some("job".to_string()),
            "CI_SERVER_URL" => Some("https://gitlab.acme.io".to_string()),
            _ => None,
        };
        let c = from_environment(ProviderKind::Gitlab, "gitlab.acme.io", &gl).unwrap();
        assert_eq!(c.token_type, TokenType::CiJob);
        assert!(!c.can_call_api());
        let az = |k: &str| match k {
            "RELICDIG_AZURE_TOKEN" => {
                Some("abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnop".to_string())
            }
            _ => None,
        };
        let c = from_environment(ProviderKind::Azure, "dev.azure.com", &az).unwrap();
        assert_eq!(c.token_type, TokenType::Pat, "a PAT goes as Basic");
        let bb = |k: &str| match k {
            "RELICDIG_BITBUCKET_TOKEN" => Some("ATATTabc".to_string()),
            "RELICDIG_BITBUCKET_EMAIL" => Some("me@acme.io".to_string()),
            _ => None,
        };
        let c = from_environment(ProviderKind::Bitbucket, "bitbucket.org", &bb).unwrap();
        assert_eq!(c.username.as_deref(), Some("me@acme.io"));
    }

    #[test]
    fn file_storage_round_trip_and_logout() {
        let tmp = tempfile::tempdir().unwrap();
        let s = store(tmp.path());
        let none = |_: &str| None;
        assert!(
            s.find(ProviderKind::Github, "github.com", &none)
                .unwrap()
                .is_none()
        );
        s.save(&cred("octocat", "ghu_first"), Storage::File)
            .unwrap();
        s.save(&cred("octocat", "ghu_second"), Storage::File)
            .unwrap();
        let c = s
            .find(ProviderKind::Github, "github.com", &none)
            .unwrap()
            .unwrap();
        assert_eq!(c.token.expose_secret(), "ghu_second");
        assert_eq!(c.origin, Origin::File);
        assert_eq!(c.login.as_deref(), Some("octocat"));
        assert_eq!(c.client_id.as_deref(), Some("Iv1.abc"));
        let accounts = s.accounts().unwrap();
        assert_eq!(accounts.len(), 1);
        let index = std::fs::read_to_string(tmp.path().join("config/accounts.json")).unwrap();
        assert!(!index.contains("ghu_"), "the index holds no secrets");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(s.file_path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let gone = s.remove(ProviderKind::Github, "github.com").unwrap();
        assert_eq!(gone.len(), 1);
        assert!(
            s.find(ProviderKind::Github, "github.com", &none)
                .unwrap()
                .is_none()
        );
        assert!(!s.file_path().exists());
    }

    #[test]
    fn keychain_switched_off_refuses_to_store() {
        let tmp = tempfile::tempdir().unwrap();
        let s = store(tmp.path());
        let e = s
            .save(&cred("octocat", "ghu_x"), Storage::Keychain)
            .unwrap_err();
        assert!(e.to_string().contains("--insecure-storage"), "{e}");
    }

    #[test]
    fn a_stored_credential_without_its_access_token_refreshes_first() {
        let mut st = Stored::from_cred(&cred("u", "t"), "u");
        st.token = None;
        let c = st.into_cred(Origin::Keychain);
        assert!(c.needs_refresh(crate::now_unix()));
    }
}
