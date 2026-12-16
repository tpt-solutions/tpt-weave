//! Capability-based access control (spec2 §4.4, Phase 21.4).
//!
//! A capability is written `domain:action` (for example `geo:load_cog`). A
//! [`SandboxPolicy`] issues tokens that carry a set of grants; every call into
//! the ecosystem is checked against the token before any verification or
//! execution happens. Grants may use `*` for a whole domain (`geo:*`) or for
//! everything (`*:*`).
//!
//! Tokens are opaque identifiers looked up in the policy that issued them. The
//! identifiers are not cryptographic bearer secrets: a process that can read the
//! policy can use any token, so a token must not leave the process that holds
//! the policy unless it is wrapped by a keyed MAC. That is a follow-up item.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// A `domain:action` capability.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Capability {
    pub domain: String,
    pub action: String,
}

impl Capability {
    /// Parses `domain:action`. Both parts must be non-empty; each may be `*`.
    pub fn parse(text: &str) -> Result<Self, SandboxError> {
        let (domain, action) = text
            .split_once(':')
            .ok_or_else(|| SandboxError::InvalidCapability(text.to_string()))?;
        let valid = |part: &str| {
            !part.is_empty()
                && (part == "*"
                    || (part.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                        && part
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')))
        };
        if !valid(domain) || !valid(action) {
            return Err(SandboxError::InvalidCapability(text.to_string()));
        }
        Ok(Self {
            domain: domain.to_string(),
            action: action.to_string(),
        })
    }

    /// Whether this grant covers `required`.
    pub fn covers(&self, required: &Capability) -> bool {
        (self.domain == "*" || self.domain == required.domain)
            && (self.action == "*" || self.action == required.action)
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.domain, self.action)
    }
}

/// Errors from issuing or checking capabilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxError {
    InvalidCapability(String),
    /// The token is unknown, revoked, or was never issued by this policy.
    UnknownToken,
    /// The token is valid but does not grant the required capability.
    Denied {
        required: String,
        subject: String,
    },
}

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SandboxError::InvalidCapability(text) => {
                write!(f, "invalid capability `{text}`; expected domain:action")
            }
            SandboxError::UnknownToken => f.write_str("unknown or revoked capability token"),
            SandboxError::Denied { required, subject } => {
                write!(f, "capability `{required}` not granted to `{subject}`")
            }
        }
    }
}

impl std::error::Error for SandboxError {}

/// An issued token and its grants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityToken {
    pub id: String,
    /// Who the token was issued to (an MCP client name or an FFI caller label).
    pub subject: String,
    pub grants: BTreeSet<Capability>,
}

impl CapabilityToken {
    /// Whether any grant covers `required`.
    pub fn allows(&self, required: &Capability) -> bool {
        self.grants.iter().any(|grant| grant.covers(required))
    }
}

/// The token registry for one host process.
#[derive(Debug, Default)]
pub struct SandboxPolicy {
    tokens: Mutex<HashMap<String, CapabilityToken>>,
    counter: AtomicU64,
}

impl SandboxPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    /// Issues a token with the given grants (`domain:action` strings).
    pub fn issue<'a>(
        &self,
        subject: &str,
        grants: impl IntoIterator<Item = &'a str>,
    ) -> Result<String, SandboxError> {
        let grants = grants
            .into_iter()
            .map(Capability::parse)
            .collect::<Result<BTreeSet<_>, _>>()?;
        let serial = self.counter.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let seed = format!("{subject}|{serial}|{nanos}|{}", std::process::id());
        let id = format!("wt_{:016x}{:016x}", fnv(seed.as_bytes()), serial);
        let token = CapabilityToken {
            id: id.clone(),
            subject: subject.to_string(),
            grants,
        };
        self.tokens
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(id.clone(), token);
        Ok(id)
    }

    /// Revokes a token. Returns whether it existed.
    pub fn revoke(&self, id: &str) -> bool {
        self.tokens
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(id)
            .is_some()
    }

    /// Checks that `token_id` grants `required`. Fails closed for unknown tokens.
    pub fn authorize(
        &self,
        token_id: &str,
        required: &Capability,
    ) -> Result<CapabilityToken, SandboxError> {
        let tokens = self
            .tokens
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let token = tokens.get(token_id).ok_or(SandboxError::UnknownToken)?;
        if token.allows(required) {
            Ok(token.clone())
        } else {
            Err(SandboxError::Denied {
                required: required.to_string(),
                subject: token.subject.clone(),
            })
        }
    }

    /// Number of live tokens.
    pub fn len(&self) -> usize {
        self.tokens
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    tpt_weave_core::hash::fnv1a64(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_cover_exact_and_wildcard_capabilities() {
        let policy = SandboxPolicy::new();
        let token = policy.issue("agent", ["geo:load_cog", "media:*"]).unwrap();
        assert!(
            policy
                .authorize(&token, &Capability::parse("geo:load_cog").unwrap())
                .is_ok()
        );
        assert!(
            policy
                .authorize(&token, &Capability::parse("media:transcode").unwrap())
                .is_ok()
        );
        assert_eq!(
            policy.authorize(&token, &Capability::parse("geo:write").unwrap()),
            Err(SandboxError::Denied {
                required: "geo:write".to_string(),
                subject: "agent".to_string(),
            })
        );
    }

    #[test]
    fn unknown_and_revoked_tokens_fail_closed() {
        let policy = SandboxPolicy::new();
        let required = Capability::parse("geo:load_cog").unwrap();
        assert_eq!(
            policy.authorize("wt_forged", &required),
            Err(SandboxError::UnknownToken)
        );
        let token = policy.issue("agent", ["*:*"]).unwrap();
        assert!(policy.revoke(&token));
        assert_eq!(
            policy.authorize(&token, &required),
            Err(SandboxError::UnknownToken)
        );
    }

    #[test]
    fn invalid_capabilities_are_rejected() {
        assert!(Capability::parse("geo").is_err());
        assert!(Capability::parse("Geo:load").is_err());
        assert!(Capability::parse(":load").is_err());
        assert!(SandboxPolicy::new().issue("a", ["geo read"]).is_err());
    }
}
