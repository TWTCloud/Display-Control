// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use axum::http::{
    HeaderMap, HeaderValue,
    header::{
        CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, REFERRER_POLICY, SET_COOKIE,
        STRICT_TRANSPORT_SECURITY, VARY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
    },
};
use axum::response::Response;
use serde_json::{Map, Value};
use subtle::ConstantTimeEq;

use crate::auth::flask_cookie::FlaskCookie;
use crate::storage::sessions::SHARED_PASSWORD_ACCOUNT;

use super::{App, WebError, api_tokens, epoch_seconds, token};

const COOKIE_NAME: &str = "__Host-session";
const COOKIE_ATTRIBUTES: &str = "Secure; HttpOnly; Path=/; SameSite=Lax";

#[derive(Default)]
pub(super) struct Session {
    values: Map<String, Value>,
    accessed: AtomicBool,
    modified: bool,
    /// The page asked on its own: the session and its cookie keep their expiry.
    pub(super) background: bool,
    /// Presented instead of the cookie, which is then neither read nor written.
    pub(super) api_token: Option<String>,
}

impl Session {
    pub(super) fn read(app: &App, headers: &HeaderMap) -> Self {
        if let Some(token) = api_tokens::presented(headers) {
            return Self {
                api_token: Some(token.to_owned()),
                ..Self::default()
            };
        }
        let Some(signed) = session_cookie(headers) else {
            return Self::default();
        };
        let Ok(max_age) = u64::try_from(app.session_seconds) else {
            return Self::default();
        };
        Self::from_signed(signed, app.secrets.session_key(), now(), max_age)
    }

    fn from_signed(signed: &str, key: [u8; 32], now: u64, max_age: u64) -> Self {
        let Ok(Value::Object(values)) = FlaskCookie::new(key).decode(signed, now, max_age) else {
            return Self::default();
        };
        Self {
            values,
            ..Self::default()
        }
    }

    pub(super) fn sid(&self) -> Option<&str> {
        self.get("sid").and_then(Value::as_str)
    }

    pub(super) fn challenge(&self) -> Option<&str> {
        self.get("challenge").and_then(Value::as_str)
    }

    pub(super) fn csrf(&mut self) -> Result<&str, WebError> {
        if self.values.get("csrf").and_then(Value::as_str).is_none() {
            self.insert("csrf", Value::String(token::<32>()?));
        }
        self.get("csrf")
            .and_then(Value::as_str)
            .ok_or_else(|| WebError::internal("invalid session CSRF value"))
    }

    pub(super) fn csrf_valid(&self, supplied: &str) -> bool {
        // A browser never adds an API token by itself, and the guard has already checked this one.
        if self.api_token.is_some() {
            return true;
        }
        self.get("csrf")
            .and_then(Value::as_str)
            .is_some_and(|expected| {
                !expected.is_empty() && bool::from(expected.as_bytes().ct_eq(supplied.as_bytes()))
            })
    }

    pub(super) fn get(&self, key: &str) -> Option<&Value> {
        self.accessed.store(true, Ordering::Relaxed);
        self.values.get(key)
    }

    pub(super) fn take(&mut self, key: &str) -> Option<Value> {
        let value = self.values.remove(key);
        if value.is_some() {
            self.mark_modified();
        }
        value
    }

    pub(super) fn insert(&mut self, key: &str, value: Value) {
        self.values.insert(key.to_owned(), value);
        self.mark_modified();
    }

    pub(super) fn fresh(&mut self) {
        self.values.retain(|key, _| {
            matches!(
                key.as_str(),
                "pair_prefill" | "claim_prefill" | "web_claim" | "console_return"
            )
        });
        self.mark_modified();
    }

    pub(super) fn clear(&mut self) {
        self.values.clear();
        self.mark_modified();
    }

    pub(super) fn open(&mut self, sid: String) {
        self.fresh();
        self.insert("_permanent", Value::Bool(true));
        self.insert("sid", Value::String(sid));
    }

    pub(super) fn begin_challenge(&mut self, challenge: String) {
        self.fresh();
        self.insert("challenge", Value::String(challenge));
    }

    pub(super) fn apply(&self, app: &App, response: &mut Response) -> Result<(), WebError> {
        if self.api_token.is_some() {
            return Ok(());
        }
        let max_age = u64::try_from(app.session_seconds).map_err(WebError::internal)?;
        self.apply_at(
            app.secrets.session_key(),
            now(),
            max_age,
            response.headers_mut(),
        )
    }

    fn apply_at(
        &self,
        key: [u8; 32],
        now: u64,
        max_age: u64,
        headers: &mut HeaderMap,
    ) -> Result<(), WebError> {
        if self.accessed.load(Ordering::Relaxed) {
            vary_cookie(headers);
        }
        if self.values.is_empty() {
            if self.modified {
                let expired = format!(
                    "{COOKIE_NAME}=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; {COOKIE_ATTRIBUTES}"
                );
                append_cookie(headers, &expired)?;
            }
            return Ok(());
        }

        let permanent = self.values.get("_permanent").and_then(Value::as_bool) == Some(true);
        if !self.modified && (!permanent || self.background) {
            return Ok(());
        }

        let signed = FlaskCookie::new(key)
            .encode(&Value::Object(self.values.clone()), now)
            .map_err(WebError::internal)?;
        if permanent {
            let expiry = now
                .checked_add(max_age)
                .and_then(|seconds| UNIX_EPOCH.checked_add(Duration::from_secs(seconds)))
                .ok_or_else(|| WebError::internal("session expiry is out of range"))?;
            let expiry = httpdate::fmt_http_date(expiry);
            return append_cookie(
                headers,
                &format!("{COOKIE_NAME}={signed}; Expires={expiry}; {COOKIE_ATTRIBUTES}"),
            );
        }
        append_cookie(
            headers,
            &format!("{COOKIE_NAME}={signed}; {COOKIE_ATTRIBUTES}"),
        )
    }

    fn mark_modified(&mut self) {
        self.accessed.store(true, Ordering::Relaxed);
        self.modified = true;
    }
}

pub(super) struct Principal {
    pub(super) account: String,
    pub(super) workspace_id: String,
}

pub(super) fn principal_for_sid(
    app: &App,
    sid: Option<&str>,
    background: bool,
) -> Result<Option<Principal>, WebError> {
    let Some(sid) = sid.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let now = epoch_seconds();
    let account = if background {
        app.sessions.session_account_in_background(sid, now)
    } else {
        app.sessions.session_account(sid, app.session_seconds, now)
    };
    let Some(account) = account.map_err(WebError::internal)? else {
        return Ok(None);
    };
    let workspace_id = if app.shared_password.is_some() {
        if account != SHARED_PASSWORD_ACCOUNT {
            return Ok(None);
        }
        Some(
            app.accounts
                .origin_workspace()
                .map_err(WebError::internal)?,
        )
    } else {
        app.accounts
            .account_workspace(&account)
            .map_err(WebError::internal)?
    };
    Ok(workspace_id.map(|workspace_id| Principal {
        account,
        workspace_id,
    }))
}

pub(super) fn secure_response(
    response: &mut Response,
    nonce: Option<&str>,
) -> Result<(), WebError> {
    let headers = response.headers_mut();
    headers.insert(
        STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static("max-age=31536000"),
    );
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));

    let html = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/html"));
    if html {
        let generated;
        let nonce = match nonce {
            Some(nonce) => nonce,
            None => {
                generated = token::<16>()?;
                generated.as_str()
            }
        };
        let policy = format!(
            "default-src 'none'; style-src 'unsafe-inline'; img-src 'self' data:; \
             font-src data:; form-action 'self'; base-uri 'none'; frame-ancestors 'none'; \
             script-src 'nonce-{nonce}'; connect-src 'self'"
        );
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_str(&policy).map_err(WebError::internal)?,
        );
    }
    Ok(())
}

fn now() -> u64 {
    u64::try_from(epoch_seconds()).unwrap_or_default()
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    let value = headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(name, value)| (name.trim() == COOKIE_NAME).then(|| value.trim()))?;
    Some(
        value
            .strip_prefix('"')
            .and_then(|quoted| quoted.strip_suffix('"'))
            .unwrap_or(value),
    )
}

fn append_cookie(headers: &mut HeaderMap, cookie: &str) -> Result<(), WebError> {
    let mut value = HeaderValue::from_str(cookie).map_err(WebError::internal)?;
    value.set_sensitive(true);
    headers.append(SET_COOKIE, value);
    vary_cookie(headers);
    Ok(())
}

fn vary_cookie(headers: &mut HeaderMap) {
    let varied = headers
        .get_all(VARY)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(','))
        .any(|field| field.trim().eq_ignore_ascii_case("Cookie"));
    if !varied {
        headers.append(VARY, HeaderValue::from_static("Cookie"));
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use serde_json::json;

    use super::*;

    const KEY: [u8; 32] = [b'F'; 32];
    const TTL: u64 = 3600;

    #[test]
    fn permanent_session_renews_and_logout_removes_the_cookie() {
        let mut session = Session::default();
        session.open("fixture-sid".to_owned());
        let mut headers = HeaderMap::new();
        assert!(session.apply_at(KEY, 0, TTL, &mut headers).is_ok());
        let cookie = headers[SET_COOKIE].to_str().unwrap();
        let (pair, attributes) = cookie.split_once("; ").unwrap();
        assert_eq!(
            attributes,
            "Expires=Thu, 01 Jan 1970 01:00:00 GMT; Secure; HttpOnly; Path=/; SameSite=Lax"
        );
        assert_eq!(headers[VARY], "Cookie");
        let mut request = HeaderMap::new();
        request.insert(COOKIE, HeaderValue::from_str(pair).unwrap());
        let signed = session_cookie(&request).unwrap();
        let mut session = Session::from_signed(signed, KEY, 0, TTL);

        let mut renewed = HeaderMap::new();
        assert!(session.apply_at(KEY, 30, TTL, &mut renewed).is_ok());
        assert!(
            renewed[SET_COOKIE]
                .to_str()
                .unwrap()
                .contains("; Expires=Thu, 01 Jan 1970 01:00:30 GMT; ")
        );
        assert_eq!(session.sid(), Some("fixture-sid"));

        session.clear();
        let mut expired = HeaderMap::new();
        assert!(session.apply_at(KEY, 30, TTL, &mut expired).is_ok());
        assert_eq!(
            expired[SET_COOKIE],
            "__Host-session=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; Secure; HttpOnly; Path=/; SameSite=Lax"
        );
        assert_eq!(expired[VARY], "Cookie");
    }

    #[test]
    fn challenge_rotates_the_session_and_has_browser_lifetime() {
        let mut session = Session::default();
        session.open("fixture-sid".to_owned());
        session.insert("csrf", json!("fixture-csrf"));
        session.insert("web_claim", json!({"code": "fixture"}));
        session.insert("console_return", json!(true));
        assert!(session.csrf_valid("fixture-csrf"));
        session.begin_challenge("fixture-challenge".to_owned());

        assert_eq!(session.challenge(), Some("fixture-challenge"));
        assert_eq!(session.sid(), None);
        assert!(!session.csrf_valid("fixture-csrf"));
        assert_eq!(session.get("web_claim"), Some(&json!({"code": "fixture"})));
        assert_eq!(session.get("console_return"), Some(&json!(true)));
        let mut headers = HeaderMap::new();
        assert!(session.apply_at(KEY, 0, TTL, &mut headers).is_ok());
        let (_, attributes) = headers[SET_COOKIE]
            .to_str()
            .unwrap()
            .split_once("; ")
            .unwrap();
        assert_eq!(attributes, COOKIE_ATTRIBUTES);
    }

    #[test]
    fn html_security_headers_use_the_rendered_nonce() {
        let mut response = Response::new(Body::empty());
        response.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        assert!(secure_response(&mut response, Some("fixture-nonce")).is_ok());
        let headers = response.headers();
        assert_eq!(headers[STRICT_TRANSPORT_SECURITY], "max-age=31536000");
        assert_eq!(headers[X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[REFERRER_POLICY], "no-referrer");
        assert_eq!(headers[CACHE_CONTROL], "no-store");
        assert_eq!(
            headers[CONTENT_SECURITY_POLICY],
            "default-src 'none'; style-src 'unsafe-inline'; img-src 'self' data:; font-src data:; form-action 'self'; base-uri 'none'; frame-ancestors 'none'; script-src 'nonce-fixture-nonce'; connect-src 'self'"
        );
    }
}
