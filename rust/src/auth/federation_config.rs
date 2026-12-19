// SPDX-License-Identifier: AGPL-3.0-only

//! one-auth settings and the optional per-provider provisioning policy.

use std::collections::{BTreeMap, BTreeSet};
use std::env;

use one_auth::AuthSettings;
use thiserror::Error;
use url::{Host, Url};

pub(super) const HEADER_PROXY: &str = "proxy";
pub(super) const CLOUDFLARE_PROXY: &str = "cloudflare-access";

#[derive(Debug, Error)]
pub enum FederationConfigError {
    #[error(transparent)]
    Settings(#[from] one_auth::Error),
    #[error("OpenID Connect requires DISPLAY_PUBLIC_URL to be an HTTPS origin")]
    PublicOrigin,
    #[error("a provider uses a name reserved for proxy authentication")]
    ReservedProvider,
    #[error("AUTH_LOCAL_ENABLED is not valid UTF-8")]
    LocalSetting,
    #[error("invalid domain list in {0}")]
    ProvisionDomains(String),
}

pub struct FederationConfig {
    pub(super) settings: AuthSettings,
    pub(super) origin: String,
    pub(super) provision_domains: BTreeMap<String, BTreeSet<String>>,
}

impl FederationConfig {
    pub fn from_environment(public_url: &str) -> Result<Self, FederationConfigError> {
        if env::var_os("AUTH_LOCAL_ENABLED").is_some_and(|value| value.to_str().is_none()) {
            return Err(FederationConfigError::LocalSetting);
        }
        Self::from_settings(
            AuthSettings::from_env()?,
            public_url,
            |key| match env::var(key) {
                Ok(value) => Ok(Some(value)),
                Err(env::VarError::NotPresent) => Ok(None),
                Err(env::VarError::NotUnicode(_)) => {
                    Err(FederationConfigError::ProvisionDomains(key.to_owned()))
                }
            },
        )
    }

    pub fn local_enabled(&self) -> bool {
        self.settings.local.enabled
    }

    fn from_settings(
        settings: AuthSettings,
        public_url: &str,
        variable: impl Fn(&str) -> Result<Option<String>, FederationConfigError>,
    ) -> Result<Self, FederationConfigError> {
        let origin = if settings.oidc.providers.is_empty() {
            String::new()
        } else {
            public_origin(public_url).ok_or(FederationConfigError::PublicOrigin)?
        };
        let mut provision_domains = BTreeMap::new();
        for provider in &settings.oidc.providers {
            if matches!(provider.name.as_str(), HEADER_PROXY | CLOUDFLARE_PROXY) {
                return Err(FederationConfigError::ReservedProvider);
            }
            let prefix = provider.name.to_ascii_uppercase().replace('-', "_");
            let key = format!("AUTH_OIDC_{prefix}_PROVISION_DOMAINS");
            let Some(domains) = variable(&key)? else {
                continue;
            };
            if domains.trim().is_empty() {
                continue;
            }
            let domains = domains
                .split(',')
                .map(|domain| canonical_domain(domain.trim()))
                .collect::<Option<BTreeSet<_>>>()
                .ok_or(FederationConfigError::ProvisionDomains(key))?;
            provision_domains.insert(provider.name.clone(), domains);
        }
        Ok(Self {
            settings,
            origin,
            provision_domains,
        })
    }
}

fn public_origin(value: &str) -> Option<String> {
    let value = value.trim();
    let (_, authority) = value.split_once("://")?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    let parsed = Url::parse(value).ok()?;
    if parsed.scheme() != "https"
        || !parsed.has_host()
        || authority.contains(['/', '\\', '@', '?', '#'])
        || authority
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return None;
    }
    Some(format!("https://{authority}"))
}

pub(super) fn canonical_domain(value: &str) -> Option<String> {
    if value.contains(['%', '*', '/', '\\', '@', '?', '#', ':'])
        || value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return None;
    }
    let Host::Domain(domain) = Host::parse(value).ok()? else {
        return None;
    };
    if domain.len() > 253
        || !domain.split('.').all(|label| {
            let bytes = label.as_bytes();
            (1..=63).contains(&bytes.len())
                && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
                && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
                && bytes
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        })
    {
        return None;
    }
    Some(domain.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> AuthSettings {
        AuthSettings::from_vars(|key| match key {
            "AUTH_OIDC_PROVIDERS" => Some("company-idp".to_owned()),
            "AUTH_OIDC_COMPANY_IDP_ISSUER" => {
                Some("https://issuer.example.test/realms/example".to_owned())
            }
            "AUTH_OIDC_COMPANY_IDP_CLIENT_ID" => Some("fixture".to_owned()),
            "AUTH_OIDC_COMPANY_IDP_CLIENT_SECRET" => Some("fixture-secret".to_owned()),
            _ => None,
        })
        .unwrap()
    }

    #[test]
    fn provisioning_requires_an_explicit_provider_domain_list() {
        let origin = "https://display.example.test:443/";
        let config = FederationConfig::from_settings(settings(), origin, |_| Ok(None)).unwrap();
        assert!(config.local_enabled());
        assert!(config.provision_domains.is_empty());
        assert_eq!(config.origin, "https://display.example.test:443");

        let config = FederationConfig::from_settings(settings(), origin, |key| {
            assert_eq!(key, "AUTH_OIDC_COMPANY_IDP_PROVISION_DOMAINS");
            Ok(Some("EXAMPLE.Test, équipe.example.test".to_owned()))
        })
        .unwrap();
        let domains = &config.provision_domains["company-idp"];
        assert!(domains.contains("example.test"));
        assert!(domains.contains(&canonical_domain("équipe.example.test").unwrap()));
        assert!(!domains.contains("other.example.test"));
    }

    #[test]
    fn callback_origin_and_domain_lists_are_checked() {
        assert!(
            FederationConfig::from_settings(settings(), "https://host.example.test/path", |_| {
                Ok(None)
            })
            .is_err()
        );
        for domains in [
            "example.test,",
            "*.example.test",
            "192.0.2.1",
            "user@example.test",
        ] {
            assert!(matches!(
                FederationConfig::from_settings(settings(), "https://display.example.test", |_| {
                    Ok(Some(domains.to_owned()))
                }),
                Err(FederationConfigError::ProvisionDomains(_))
            ));
        }
    }
}
