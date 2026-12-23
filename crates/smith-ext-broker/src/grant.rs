//! Host-owned capability scopes and their validation against manifest requests.
use smith_module::ModuleCapability;

use crate::bounds::{BoundsError, identifier};

/// Host-owned capability scopes. Alias and host lists never come from extension claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityGrant {
    /// Granted authority category.
    pub capability: ModuleCapability,
    /// Opaque root aliases (`workspace`, `plugin-data`, `session-history`).
    pub roots: Vec<String>,
    /// Exact canonical DNS hosts, or exact `http://` origins when `allow_http` is set.
    pub hosts: Vec<String>,
    /// Explicit user permission to use HTTP instead of HTTPS.
    pub allow_http: bool,
}

impl CapabilityGrant {
    /// Whether this grant's host list admits `url`: an exact HTTPS host, or an
    /// exact HTTP origin when the user allowed plain HTTP.
    pub fn permits_url(&self, url: &url::Url) -> bool {
        self.hosts.iter().any(|allowed| {
            (url.scheme() == "https" && url.host_str() == Some(allowed.as_str()))
                || (self.allow_http
                    && url.scheme() == "http"
                    && url.origin().ascii_serialization() == *allowed)
        })
    }
}

/// Capabilities no extension tier is ever granted, whatever its manifest requests.
pub const NEVER_GRANTED: [ModuleCapability; 4] = [
    ModuleCapability::Process,
    ModuleCapability::Credential,
    ModuleCapability::Approval,
    ModuleCapability::Provider,
];

/// Why an effective grant set was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GrantError {
    /// A grant listed more than 32 roots or hosts.
    #[error("grant scopes exceed 32 entries")]
    ScopesTooLarge,
    /// A root alias is not a protocol identifier.
    #[error(transparent)]
    Root(BoundsError),
    /// A host is neither an exact lowercase DNS name nor an allowed HTTP origin.
    #[error("invalid exact host or HTTP origin")]
    InvalidHost,
    /// The capability is reserved to the host.
    #[error("{0:?} is never granted")]
    NeverGranted(ModuleCapability),
    /// A grant is wider than every manifest request for its capability.
    #[error("grant exceeds manifest request")]
    ExceedsRequest,
}

/// Checks scope syntax for every grant and that each effective grant is
/// covered by a manifest request. Grants can only narrow requests.
pub fn validate_grants(
    requested: &[CapabilityGrant],
    granted: &[CapabilityGrant],
) -> Result<(), GrantError> {
    for grant in requested.iter().chain(granted) {
        if grant.roots.len() > 32 || grant.hosts.len() > 32 {
            return Err(GrantError::ScopesTooLarge);
        }
        for root in &grant.roots {
            identifier(root).map_err(GrantError::Root)?;
        }
        for host in &grant.hosts {
            let http_origin = url::Url::parse(host).ok().is_some_and(|url| {
                grant.allow_http
                    && host.len() <= 253
                    && url.scheme() == "http"
                    && url.origin().ascii_serialization() == *host
                    && url.username().is_empty()
                    && url.password().is_none()
            });
            if !http_origin
                && (host.len() > 253
                    || host.is_empty()
                    || host != &host.to_ascii_lowercase()
                    || !host.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b".-".contains(&b)
                    }))
            {
                return Err(GrantError::InvalidHost);
            }
        }
    }
    for grant in granted {
        if NEVER_GRANTED.contains(&grant.capability) {
            return Err(GrantError::NeverGranted(grant.capability));
        }
        if !requested.iter().any(|r| {
            r.capability == grant.capability
                && grant.roots.iter().all(|v| r.roots.contains(v))
                && grant.hosts.iter().all(|v| r.hosts.contains(v))
                && (!grant.allow_http || r.allow_http)
        }) {
            return Err(GrantError::ExceedsRequest);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ModuleCapability as C;

    fn grant(capability: C, roots: &[&str], hosts: &[&str], allow_http: bool) -> CapabilityGrant {
        CapabilityGrant {
            capability,
            roots: roots.iter().map(|r| (*r).into()).collect(),
            hosts: hosts.iter().map(|h| (*h).into()).collect(),
            allow_http,
        }
    }

    #[test]
    fn grants_can_narrow_but_never_widen_requests() {
        let requested = [grant(
            C::Network,
            &[],
            &["api.example.com", "cdn.example.com"],
            false,
        )];
        assert_eq!(
            validate_grants(
                &requested,
                &[grant(C::Network, &[], &["api.example.com"], false)]
            ),
            Ok(())
        );
        assert_eq!(
            validate_grants(
                &requested,
                &[grant(C::Network, &[], &["evil.example.com"], false)]
            ),
            Err(GrantError::ExceedsRequest)
        );
        assert_eq!(
            validate_grants(&requested, &[grant(C::DataEgress, &[], &[], false)]),
            Err(GrantError::ExceedsRequest)
        );
        assert_eq!(
            validate_grants(
                &[grant(C::Network, &[], &["http://localhost:8080"], true)],
                &[grant(C::Network, &[], &["http://localhost:8080"], true)]
            ),
            Ok(())
        );
        assert_eq!(
            validate_grants(
                &[grant(C::Network, &[], &["localhost"], false)],
                &[grant(C::Network, &[], &["localhost"], true)]
            ),
            Err(GrantError::ExceedsRequest)
        );
    }

    #[test]
    fn host_reserved_capabilities_are_never_granted() {
        for capability in NEVER_GRANTED {
            let requested = [grant(capability, &[], &[], false)];
            assert_eq!(
                validate_grants(&requested, &requested),
                Err(GrantError::NeverGranted(capability))
            );
        }
    }

    #[test]
    fn scope_syntax_is_checked_for_requests_and_grants() {
        let wide = grant(
            C::WorkspaceRead,
            &(0..33).map(|_| "workspace").collect::<Vec<_>>(),
            &[],
            false,
        );
        assert_eq!(
            validate_grants(&[wide], &[]),
            Err(GrantError::ScopesTooLarge)
        );
        assert!(matches!(
            validate_grants(&[grant(C::WorkspaceRead, &["../up"], &[], false)], &[]),
            Err(GrantError::Root(_))
        ));
        for host in [
            "Upper.example.com",
            "",
            "host/path",
            "http://localhost:8080",
            "user@host",
        ] {
            assert_eq!(
                validate_grants(&[grant(C::Network, &[], &[host], false)], &[]),
                Err(GrantError::InvalidHost),
                "{host}"
            );
        }
        assert_eq!(
            validate_grants(
                &[grant(C::Network, &[], &["http://user@localhost"], true)],
                &[]
            ),
            Err(GrantError::InvalidHost)
        );
    }

    #[test]
    fn urls_match_exact_https_hosts_and_allowed_http_origins_only() {
        let https = grant(C::Network, &[], &["api.example.com"], false);
        let permits =
            |grant: &CapabilityGrant, url: &str| grant.permits_url(&url::Url::parse(url).unwrap());
        assert!(permits(&https, "https://api.example.com/v1"));
        assert!(!permits(&https, "https://sub.api.example.com/v1"));
        assert!(!permits(&https, "http://api.example.com/v1"));
        let http = grant(C::Network, &[], &["http://localhost:8080"], true);
        assert!(permits(&http, "http://localhost:8080/path"));
        assert!(!permits(&http, "http://localhost:9090/path"));
        let disallowed = grant(C::Network, &[], &["http://localhost:8080"], false);
        assert!(!permits(&disallowed, "http://localhost:8080/path"));
    }
}
