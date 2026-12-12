//! A Drive profile's access token: read from the vault, renewed with the
//! refresh token under the CLI's refresh lock, so two processes never spend
//! one refresh twice.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use pk_cli_auth::oauth::{ClientAuth, OAuthClient, TokenRequest, TokenSet};
use pk_cli_auth::refresh_lock::{RefreshLock, Renewing};
use pk_cli_auth::token::DEFAULT_SKEW_SECS;
use pk_cli_auth::vault::{Vault, KEY_UNUSABLE};
use pk_cli_config::profile::ProfileName;
use pk_cli_core::{block_on, CliError, Reason};
use pk_cli_secrets::Secret;

use super::api::Tokens;
use super::client::{DesktopClient, StoredClient};
use super::endpoints::Endpoints;
use super::profiles::{client_entry, token_entry, ProfileStore};

/// One Drive profile's sign-in, as the Drive API's token source.
pub struct Account {
    pub(crate) bin: String,
    pub(crate) version: String,
    /// How the CLI mounts the Drive commands (`medrec drive`), for remedies.
    pub(crate) command: String,
    /// The flag naming a Drive profile on those commands (`--profile`).
    pub(crate) profile_flag: String,
    pub(crate) profile: ProfileName,
    pub(crate) vault: Arc<Vault>,
    pub(crate) lock: RefreshLock,
    pub(crate) endpoints: Endpoints,
    /// The CLI's `drive.json`, for the commands a lost key's remedy names.
    pub(crate) profiles: PathBuf,
    /// The Google account every request is for: the profile's when this was made,
    /// or, where its record named none, the first one whose tokens were read.
    pub(crate) account: OnceLock<String>,
}

/// The member of a token entry naming the Google account the tokens are of,
/// written with them in one write. It is one of the answer's other members
/// ([`TokenSet::extra`]), so a release from before it reads the entry and carries
/// it through a refresh, and a sign-in by one leaves it out.
const TOKEN_ACCOUNT: &str = "google_account";

/// The Google account `tokens` are of, when their entry says.
pub(crate) fn token_account(tokens: &TokenSet) -> Option<&str> {
    tokens.extra.get(TOKEN_ACCOUNT)?.as_str()
}

/// `tokens`, naming the account `email` in the entry they are stored in.
pub(crate) fn of_account(mut tokens: TokenSet, email: &str) -> TokenSet {
    tokens.extra.insert(TOKEN_ACCOUNT.into(), email.into());
    tokens
}

impl Account {
    pub fn profile(&self) -> &ProfileName {
        &self.profile
    }

    /// `<cli> drive login --profile <name>`.
    pub fn login_command(&self) -> String {
        format!(
            "{} login {} {}",
            self.command, self.profile_flag, self.profile
        )
    }

    /// The profile's OAuth client; exit 2 (`no_client`) when none is stored.
    pub fn client(&self) -> Result<DesktopClient, CliError> {
        match self
            .vault
            .get_json::<StoredClient>(&client_entry(&self.profile))
            .map_err(|e| self.in_commands(e))?
        {
            Some(stored) => Ok(DesktopClient::from_stored(&stored)),
            None => Err(CliError::Usage(format!(
                "Drive profile `{}` has no OAuth client",
                self.profile
            ))
            .because(crate::reason::NO_CLIENT)
            .with_remedy(format!(
                "import the Desktop app client's JSON with `{} client import {} {} --file <PATH>`, then `{}`",
                self.command,
                self.profile_flag,
                self.profile,
                self.login_command()
            ))),
        }
    }

    /// The stored token set; exit 3 when the profile is not signed in.
    pub fn stored(&self) -> Result<TokenSet, CliError> {
        self.vault
            .get_json::<TokenSet>(&token_entry(&self.profile))
            .map_err(|e| self.in_commands(e))?
            .ok_or_else(|| {
                CliError::Auth(format!("Drive profile `{}` is not signed in", self.profile))
                    .because(Reason::NoCredential)
                    .with_remedy(format!("sign in with `{}`", self.login_command()))
            })
    }

    /// Whether `tokens` are of the account this was made for, by what their own
    /// entry says ([`TOKEN_ACCOUNT`]). An entry from before v0.56.0 does not say,
    /// and the profile's record is asked for it.
    ///
    /// A sign-in writes the tokens, then the record. Where the second write
    /// failed or is yet to come, the two name different accounts, and running the
    /// command again gets no further: that is an error naming the sign-in.
    fn same_account(&self, tokens: &TokenSet) -> Result<bool, CliError> {
        let recorded = ProfileStore::at(&self.profiles)
            .get(&self.profile)?
            .and_then(|record| record.account);
        let Some(theirs) = token_account(tokens)
            .map(str::to_string)
            .or(recorded.clone())
        else {
            return Ok(true);
        };
        let same = |a: &str| a.eq_ignore_ascii_case(&theirs);
        if recorded.as_deref().is_some_and(|recorded| !same(recorded)) {
            return Err(CliError::Auth(format!(
                "Drive profile `{}` is recorded as {} and its stored sign-in is {theirs}'s, so a \
                 sign-in was cut off or is being stored; nothing was sent",
                self.profile,
                recorded.unwrap_or_default(),
            ))
            .because(Reason::AccountMismatch)
            .with_remedy(format!(
                "run the command again; if it says this again, sign the profile in with `{} \
                 --account <EMAIL>`",
                self.login_command()
            )));
        }
        Ok(same(self.account.get_or_init(|| theirs.clone())))
    }

    /// Spend the refresh token for a new access token and store the set.
    fn refresh(&self, latest: TokenSet) -> Result<TokenSet, CliError> {
        let refresh = latest.refresh_token().ok_or_else(|| {
            CliError::Auth(format!(
                "Drive profile `{}` has no refresh token",
                self.profile
            ))
            .because(Reason::NoCredential)
            .with_remedy(format!("sign in again with `{}`", self.login_command()))
        })?;
        let client = self.client()?;
        let auth: ClientAuth = client.auth();
        let oauth = OAuthClient::new(
            pk_cli_http::BlockingTransport::new()?,
            self.bin.clone(),
            self.version.clone(),
        );
        let answer = block_on(oauth.token(
            &self.endpoints.token,
            &auth,
            &TokenRequest::refresh(&refresh),
        ))
        .map_err(|e| {
            if e.is_auth() {
                e.with_remedy(format!(
                    "Google refused the stored sign-in (revoked, or unused for six months): sign in again with `{}`",
                    self.login_command()
                ))
            } else {
                e
            }
        })?;
        let fresh = TokenSet::from_response(answer, now(), Some(&latest));
        self.vault
            .put_json(&token_entry(&self.profile), &fresh)
            .map_err(|e| self.in_commands(e))?;
        Ok(fresh)
    }

    /// A vault error with its remedy in this CLI's commands. A lost or
    /// damaged key ([`KEY_UNUSABLE`]) leaves nothing in the vault readable,
    /// and no new key can be made while entries remain: the remedy names the
    /// logout that removes each Drive profile's entries, then the sign-in
    /// that stores a new client and token under a new key. Any other error
    /// is returned as it is; a keychain this process cannot reach is never
    /// this one, and its error advises no logout.
    pub fn in_commands(&self, e: CliError) -> CliError {
        if e.reason() != Some(KEY_UNUSABLE) {
            return e;
        }
        let holding: Vec<ProfileName> = ProfileStore::at(&self.profiles)
            .load()
            .map(|p| p.names().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|name| {
                [client_entry(name), token_entry(name)]
                    .iter()
                    .any(|entry| self.vault.contains(entry).unwrap_or(false))
            })
            .collect();
        if holding.is_empty() {
            // The entries are not Drive profiles': the CLI's own remedy.
            return e;
        }
        let logouts: Vec<String> = holding
            .iter()
            .map(|name| {
                format!(
                    "`{} logout {} {name} --forget`",
                    self.command, self.profile_flag
                )
            })
            .collect();
        let (flag, me, cmd) = (&self.profile_flag, &self.profile, &self.command);
        e.with_remedy(format!(
            "no entry of the vault can be read without its key, and no new key is made while \
             any remain, so remove them: {}; then sign in again with `{cmd} login {flag} {me} \
             --client-file <PATH>` (the Desktop app client's JSON from the Google Cloud \
             console), or copy the client another family CLI holds first with `{cmd} client \
             import {flag} {me} --from-cli <CLI>`",
            logouts.join(", then ")
        ))
    }
}

impl Tokens for Account {
    fn access(&self) -> Result<Secret, CliError> {
        let stored = self.stored()?;
        Renewing::For(&|tokens| self.same_account(tokens)).check(&stored)?;
        if !stored.is_expired(now(), DEFAULT_SKEW_SECS) {
            return Ok(Secret::new(stored.access_token.as_str()));
        }
        let fresh = self.lock.renew(
            Renewing::For(&|tokens| self.same_account(tokens)),
            || self.stored(),
            |latest| latest.is_expired(now(), DEFAULT_SKEW_SECS),
            |latest| self.refresh(latest),
        )?;
        Ok(Secret::new(fresh.access_token.as_str()))
    }

    fn renew(&self, refused: &Secret) -> Result<Secret, CliError> {
        let fresh = self.lock.renew(
            Renewing::For(&|tokens| self.same_account(tokens)),
            || self.stored(),
            |latest| latest.access_token == refused.expose(),
            |latest| self.refresh(latest),
        )?;
        Ok(Secret::new(fresh.access_token.as_str()))
    }

    fn relogin(&self) -> String {
        self.login_command()
    }
}

/// A fixed token, for a test against the fake server or a one-off script.
pub(crate) struct FixedToken(pub String);

impl Tokens for FixedToken {
    fn access(&self) -> Result<Secret, CliError> {
        Ok(Secret::new(self.0.as_str()))
    }
    fn renew(&self, _refused: &Secret) -> Result<Secret, CliError> {
        Err(CliError::Auth("the fixed token was refused".into()))
    }
    fn relogin(&self) -> String {
        "(a fixed token)".into()
    }
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
