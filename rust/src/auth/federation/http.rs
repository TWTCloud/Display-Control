// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;
use std::time::Duration;

use one_auth::{HttpRequest, HttpResponse};
use reqwest::redirect::Policy;
use thiserror::Error;

use super::FederationError;

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE: usize = 1024 * 1024;

pub(super) fn client() -> Result<reqwest::Client, FederationError> {
    let certificates = rustls_native_certs::load_native_certs();
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(certificates.certs);
    if roots.is_empty() {
        return Err(FederationError::ClientConfiguration);
    }
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| FederationError::ClientConfiguration)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(Policy::none())
        .referer(false)
        .no_proxy()
        .retry(reqwest::retry::never())
        .connect_timeout(TIMEOUT)
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| FederationError::ClientConfiguration)
}

#[derive(Debug, Error)]
pub(super) enum FetchError {
    #[error("could not exchange a request with the identity provider")]
    Transport,
    #[error("the identity provider response exceeded one MiB")]
    TooLarge,
}

pub(super) async fn fetch(
    client: reqwest::Client,
    request: HttpRequest,
) -> Result<HttpResponse, FetchError> {
    let request = reqwest::Request::try_from(request).map_err(|_| FetchError::Transport)?;
    let mut response = client
        .execute(request)
        .await
        .map_err(|_| FetchError::Transport)?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE as u64)
    {
        return Err(FetchError::TooLarge);
    }
    let mut answer = one_auth::http::Response::new(Vec::new());
    *answer.status_mut() = response.status();
    *answer.headers_mut() = response.headers().clone();
    while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Transport)? {
        let body = answer.body_mut();
        if chunk.len() > MAX_RESPONSE - body.len() {
            return Err(FetchError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(answer)
}
