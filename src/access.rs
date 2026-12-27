//! Checks that Cloudflare Access let a request through, and for whom.
//!
//! Access does the signing in. It puts a signed token on every request it lets
//! through, and this checks that token again, so that a request which got here
//! some other way is refused. Only one email address is ever accepted.

use crate::{Error, Result};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The header that Access puts its token in.
pub const HEADER: &str = "cf-access-jwt-assertion";

/// Cloudflare replaces its keys now and then, and drops ones it no longer trusts.
const KEYS_LAST: Duration = Duration::from_secs(60 * 60);
/// So that made-up tokens can't make this ask Cloudflare over and over.
const ASK_AGAIN: Duration = Duration::from_secs(30);
/// How far two clocks may be apart.
const LEEWAY_SECONDS: u64 = 30;

#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// No good token: missing, forged, expired, or for something else.
    NotSignedIn(String),
    /// Signed in as somebody else.
    NotTheOwner,
    /// Cloudflare's keys can't be had right now, so nothing can be checked.
    CannotCheck(String),
}

pub struct Access {
    keys_url: String,
    owner: String,
    rules: Validation,
    keys: Mutex<Keys>,
    web: ureq::Agent,
}

#[derive(Default)]
struct Keys {
    by_id: HashMap<String, DecodingKey>,
    fetched: Option<Instant>,
    asked: Option<Instant>,
}

#[derive(Deserialize)]
struct Claims {
    /// Missing when a program signed in with a service token.
    #[serde(default)]
    email: String,
}

impl Access {
    pub fn cloudflare(team: &str, audience: &str, owner: &str) -> Result<Self> {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if team.is_empty() || !team.chars().all(plain) {
            return Err(Error::Invalid(format!(
                "\"{team}\" is not a team name; give the first part of NAME.cloudflareaccess.com"
            )));
        }
        let issuer = format!("https://{team}.cloudflareaccess.com");
        let keys_url = format!("{issuer}/cdn-cgi/access/certs");
        Self::new(&issuer, &keys_url, audience, owner)
    }

    pub fn new(issuer: &str, keys_url: &str, audience: &str, owner: &str) -> Result<Self> {
        for (name, value) in [("audience", audience), ("owner", owner)] {
            if value.trim().is_empty() {
                return Err(Error::Invalid(format!("the {name} is empty")));
            }
        }
        let mut rules = Validation::new(Algorithm::RS256);
        rules.set_issuer(&[issuer]);
        rules.set_audience(&[audience.trim()]);
        rules.set_required_spec_claims(&["exp", "iss", "aud"]);
        rules.validate_nbf = true;
        rules.leeway = LEEWAY_SECONDS;
        let web = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(5)))
            .build();
        Ok(Self {
            keys_url: keys_url.into(),
            owner: owner.trim().to_lowercase(),
            rules,
            keys: Mutex::default(),
            web: web.into(),
        })
    }

    pub fn check(&self, token: Option<&str>) -> std::result::Result<(), Refusal> {
        let refuse = |why: &str| Refusal::NotSignedIn(why.into());
        let token = token.ok_or_else(|| refuse("no token"))?;
        let header = decode_header(token).map_err(|e| refuse(&e.to_string()))?;
        let id = header.kid.ok_or_else(|| refuse("the token names no key"))?;
        let key = self.key(&id)?;
        // This holds the token to RS256 as well, whatever its header says.
        let claims = decode::<Claims>(token, &key, &self.rules)
            .map_err(|e| refuse(&e.to_string()))?
            .claims;
        if claims.email.to_lowercase() != self.owner {
            return Err(Refusal::NotTheOwner);
        }
        Ok(())
    }

    fn key(&self, id: &str) -> std::result::Result<DecodingKey, Refusal> {
        let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        let old = keys.fetched.is_none_or(|at| at.elapsed() > KEYS_LAST);
        let may_ask = keys.asked.is_none_or(|at| at.elapsed() > ASK_AGAIN);
        if (old || !keys.by_id.contains_key(id)) && may_ask {
            keys.asked = Some(Instant::now());
            match self.fetch() {
                Ok(by_id) => {
                    keys.by_id = by_id;
                    keys.fetched = Some(Instant::now());
                }
                Err(e) => eprintln!("can't get Cloudflare's keys: {e}"),
            }
        }
        // Keys that are out of date are not used, even if no new ones can be had.
        if keys.fetched.is_none_or(|at| at.elapsed() > KEYS_LAST) {
            return Err(Refusal::CannotCheck("no current keys".into()));
        }
        let key = keys.by_id.get(id).cloned();
        key.ok_or_else(|| Refusal::NotSignedIn("signed with an unknown key".into()))
    }

    fn fetch(
        &self,
    ) -> std::result::Result<HashMap<String, DecodingKey>, Box<dyn std::error::Error>> {
        let set: JwkSet = self
            .web
            .get(&self.keys_url)
            .call()?
            .body_mut()
            .read_json()?;
        let mut by_id = HashMap::new();
        for key in &set.keys {
            if let Some(id) = &key.common.key_id {
                by_id.insert(id.clone(), DecodingKey::from_jwk(key)?);
            }
        }
        if by_id.is_empty() {
            return Err("the answer held no keys".into());
        }
        Ok(by_id)
    }
}
