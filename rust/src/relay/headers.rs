// SPDX-License-Identifier: AGPL-3.0-only

//! HTTP header policy at the relay boundary. Validation precedes filtering.

use std::collections::{HashMap, HashSet};

use thiserror::Error;

pub const MAX_HEADERS: usize = 40;
pub const MAX_HEADER_BYTES: usize = 8 * 1024;
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TARGET_COOKIES: usize = 20;
pub const MAX_TARGET_COOKIE_BYTES: usize = 4 * 1024;
pub const RELAY_COOKIE: &str = "__Host-relay";

const TOKEN_PUNCTUATION: &[u8] = b"!#$%&'*+.^_`|~-";
const REQUEST: &[&str] = &[
    "Accept",
    "Accept-Encoding",
    "Accept-Language",
    "Cache-Control",
    "If-Match",
    "If-None-Match",
    "If-Modified-Since",
    "Range",
    "User-Agent",
    "Authorization",
    "Cookie",
    "Origin",
];
const RESPONSE: &[&str] = &[
    "Content-Type",
    "Content-Encoding",
    "Content-Language",
    "ETag",
    "Last-Modified",
    "Accept-Ranges",
    "Content-Range",
    "Content-Disposition",
    "Location",
    "Set-Cookie",
    "Vary",
    "Content-Security-Policy",
    "Content-Security-Policy-Report-Only",
    "X-Frame-Options",
    "Permissions-Policy",
    "Cross-Origin-Opener-Policy",
    "Cross-Origin-Embedder-Policy",
    "Cross-Origin-Resource-Policy",
    "WWW-Authenticate",
];

pub type Header = (String, String);

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("{reason}")]
pub struct HeaderPolicyError {
    pub status: u16,
    pub reason: &'static str,
}

impl HeaderPolicyError {
    pub const fn new(status: u16, reason: &'static str) -> Self {
        Self { status, reason }
    }
}

const BAD_REQUEST: HeaderPolicyError = HeaderPolicyError::new(400, "bad_request");
const BAD_RESPONSE: HeaderPolicyError = HeaderPolicyError::new(502, "bad_response");
const TOO_LARGE: HeaderPolicyError = HeaderPolicyError::new(502, "too_large");
const REDIRECT_REFUSED: HeaderPolicyError = HeaderPolicyError::new(502, "redirect_refused");

pub struct ResponsePolicy {
    pub headers: Vec<Header>,
    /// A limit for the body consumer. It must not be forwarded to the browser.
    pub content_length: Option<usize>,
}

struct Field<'a> {
    key: String,
    value: &'a str,
}

pub fn valid_header_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || TOKEN_PUNCTUATION.contains(&byte))
}

pub fn valid_header_value(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| matches!(byte, b'\t' | 0x20..=0x7e))
}

fn fields(pairs: &[Header], response: bool) -> Result<Vec<Field<'_>>, HeaderPolicyError> {
    let (malformed, too_large) = if response {
        (BAD_RESPONSE, TOO_LARGE)
    } else {
        (BAD_REQUEST, BAD_REQUEST)
    };
    if pairs.len() > MAX_HEADERS {
        return Err(too_large);
    }
    let mut size = 0_usize;
    let mut fields = Vec::with_capacity(pairs.len());
    for (name, value) in pairs {
        if !valid_header_name(name) || !valid_header_value(value) {
            return Err(malformed);
        }
        size = size
            .saturating_add(name.len())
            .saturating_add(value.len())
            .saturating_add(4);
        if size > MAX_HEADER_BYTES {
            return Err(too_large);
        }
        fields.push(Field {
            key: name.to_ascii_lowercase(),
            value,
        });
    }
    Ok(fields)
}

fn connection_fields(
    fields: &[Field<'_>],
    malformed: HeaderPolicyError,
) -> Result<HashSet<String>, HeaderPolicyError> {
    let tokens = fields
        .iter()
        .filter(|field| field.key == "connection")
        .flat_map(|field| field.value.split(','))
        .map(|part| part.trim_matches([' ', '\t']))
        .filter(|token| !token.is_empty());
    let mut nominations = HashSet::new();
    for token in tokens {
        if !valid_header_name(token) {
            return Err(malformed);
        }
        nominations.insert(token.to_ascii_lowercase());
    }
    Ok(nominations)
}

pub(crate) fn request_header_name(key: &str) -> Option<&'static str> {
    allowed_name(key, REQUEST)
}

pub(crate) fn response_header_name(key: &str) -> Option<&'static str> {
    allowed_name(key, RESPONSE)
}

fn allowed_name(key: &str, names: &[&'static str]) -> Option<&'static str> {
    names
        .iter()
        .copied()
        .find(|name| name.eq_ignore_ascii_case(key))
}

fn is_relay_cookie(pair: &str) -> bool {
    pair.split('=')
        .next()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case(RELAY_COOKIE)
}

pub fn without_relay_cookie(value: &str) -> String {
    value
        .split(';')
        .map(str::trim)
        .filter(|pair| !pair.is_empty() && !is_relay_cookie(pair))
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn target_cookie(value: &str) -> Option<String> {
    let mut attributes = value.split(';');
    let pair = attributes.next()?;
    if is_relay_cookie(pair) {
        return None;
    }
    let mut cookie = pair.to_owned();
    for attribute in attributes {
        let name = attribute.split('=').next().unwrap_or_default().trim();
        if !name.eq_ignore_ascii_case("domain") {
            cookie.push(';');
            cookie.push_str(attribute);
        }
    }
    Some(cookie)
}

pub fn request_headers(
    pairs: &[Header],
    method: &str,
    relay_origin: &str,
    target_origin: &str,
) -> Result<Vec<Header>, HeaderPolicyError> {
    if !matches!(method, "GET" | "HEAD") {
        return Err(HeaderPolicyError::new(405, "method_not_allowed"));
    }
    let fields = fields(pairs, false)?;
    let mut received = HashMap::with_capacity(fields.len());
    for field in &fields {
        if received.insert(field.key.as_str(), field.value).is_some() {
            return Err(BAD_REQUEST);
        }
    }
    // Check the browser context before applying hop-by-hop header nominations.
    let origin_refused = received
        .get("origin")
        .is_some_and(|&origin| origin != relay_origin);
    let other_site = received
        .get("sec-fetch-site")
        .is_some_and(|&site| !matches!(site, "same-origin" | "none"));
    let navigation = matches!(
        received.get("sec-fetch-dest").copied(),
        Some("document" | "iframe" | "frame")
    );
    // A service worker would outlive the page it came with. Ordinary workers are untouched.
    let service_worker = received.contains_key("service-worker");
    if origin_refused || (other_site && !navigation) || service_worker {
        return Err(HeaderPolicyError::new(403, "forbidden"));
    }

    let nominated = connection_fields(&fields, BAD_REQUEST)?;
    let mut kept = Vec::new();
    for field in &fields {
        if nominated.contains(&field.key) {
            continue;
        }
        let Some(name) = allowed_name(&field.key, REQUEST) else {
            continue;
        };
        let value = match name {
            "Origin" => target_origin.to_owned(),
            "Cookie" => {
                let cookie = without_relay_cookie(field.value);
                if cookie.is_empty() {
                    continue;
                }
                cookie
            }
            _ => field.value.to_owned(),
        };
        kept.push((name.to_owned(), value));
    }
    Ok(kept)
}

pub const fn security_headers() -> [(&'static str, &'static str); 4] {
    [
        ("Cache-Control", "private, no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("Referrer-Policy", "no-referrer"),
        ("Strict-Transport-Security", "max-age=31536000"),
    ]
}

fn content_length(fields: &[Field<'_>]) -> Result<Option<usize>, HeaderPolicyError> {
    let mut values = fields
        .iter()
        .filter(|field| field.key == "content-length")
        .map(|field| field.value);
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some()
        || value.is_empty()
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(BAD_RESPONSE);
    }
    let number = value.trim_start_matches('0');
    let length = if number.is_empty() {
        0
    } else {
        number.parse::<usize>().map_err(|_| TOO_LARGE)?
    };
    if length > MAX_BODY_BYTES {
        return Err(TOO_LARGE);
    }
    Ok(Some(length))
}

fn check_locations(fields: &[Field<'_>]) -> Result<(), HeaderPolicyError> {
    let mut values = fields
        .iter()
        .filter(|field| field.key == "location")
        .map(|field| field.value);
    if let Some(value) = values.next()
        && (values.next().is_some()
            || !value.starts_with('/')
            || value.starts_with("//")
            || value.contains(['\\', ' ', '\t']))
    {
        return Err(REDIRECT_REFUSED);
    }
    Ok(())
}

fn frame_ancestors(value: &str) -> bool {
    value.split([';', ',']).any(|directive| {
        directive
            .trim_start_matches([' ', '\t'])
            .split([' ', '\t'])
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("frame-ancestors"))
    })
}

pub fn response_headers(pairs: &[Header]) -> Result<ResponsePolicy, HeaderPolicyError> {
    let fields = fields(pairs, true)?;
    let content_length = content_length(&fields)?;
    check_locations(&fields)?;
    let mut cookie_count = 0;
    for field in fields.iter().filter(|field| field.key == "set-cookie") {
        cookie_count += 1;
        if cookie_count > MAX_TARGET_COOKIES || field.value.len() > MAX_TARGET_COOKIE_BYTES {
            return Err(TOO_LARGE);
        }
    }
    let nominated = connection_fields(&fields, BAD_RESPONSE)?;
    let mut headers = Vec::new();
    for field in fields {
        if nominated.contains(&field.key) {
            continue;
        }
        let Some(name) = allowed_name(&field.key, RESPONSE) else {
            continue;
        };
        let value = if name == "Set-Cookie" {
            let Some(cookie) = target_cookie(field.value) else {
                continue;
            };
            cookie
        } else {
            field.value.to_owned()
        };
        headers.push((name.to_owned(), value));
    }

    let has_ancestors = headers
        .iter()
        .any(|(name, value)| name == "Content-Security-Policy" && frame_ancestors(value));
    headers.extend(
        security_headers()
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned())),
    );
    if !has_ancestors {
        headers.push((
            "Content-Security-Policy".to_owned(),
            "frame-ancestors 'self'".to_owned(),
        ));
    }
    Ok(ResponsePolicy {
        headers,
        content_length,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELAY_ORIGIN: &str = "https://abcdefghijklmnop.relay.example.test";
    const TARGET_ORIGIN: &str = "https://target.example.test";

    fn headers(pairs: &[(&str, &str)]) -> Vec<Header> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn request_rebuilds_allowed_headers_and_keeps_relay_credentials_local() {
        let fields = headers(&[
            ("accept", "text/html"),
            ("Host", "abcdefghijklmnop.relay.example.test"),
            ("X-Forwarded-For", "192.0.2.20"),
            ("Cookie", "sample=1; __HOST-Relay = fixture"),
            ("Origin", RELAY_ORIGIN),
        ]);
        let request = request_headers(&fields, "GET", RELAY_ORIGIN, TARGET_ORIGIN).unwrap();
        assert_eq!(
            request,
            headers(&[
                ("Accept", "text/html"),
                ("Cookie", "sample=1"),
                ("Origin", TARGET_ORIGIN),
            ])
        );
    }

    #[test]
    fn response_keeps_only_scoped_target_cookies_and_length_metadata() {
        let fields = headers(&[
            ("Content-Length", "0020"),
            ("Set-Cookie", "sample=1; Domain=example.test; Secure"),
            ("Set-Cookie", "__Host-relay=fixture; Path=/"),
            (
                "Content-Security-Policy-Report-Only",
                "frame-ancestors 'none'",
            ),
        ]);
        let response = response_headers(&fields).unwrap();
        assert_eq!(response.content_length, Some(20));
        assert_eq!(
            response.headers[0],
            ("Set-Cookie".to_owned(), "sample=1; Secure".to_owned())
        );
        assert_eq!(response.headers[1], fields[3]);
        assert!(response.headers.iter().any(|(name, value)| {
            name == "Content-Security-Policy" && value == "frame-ancestors 'self'"
        }));
        assert!(
            !response
                .headers
                .iter()
                .any(|(name, _)| name == "Content-Length")
        );
    }

    #[test]
    fn a_page_can_start_a_worker_but_not_a_service_worker() {
        let script = |fields: &[(&str, &str)]| {
            request_headers(&headers(fields), "GET", RELAY_ORIGIN, TARGET_ORIGIN)
        };
        let site = ("Sec-Fetch-Site", "same-origin");
        assert!(script(&[site, ("Sec-Fetch-Dest", "worker")]).is_ok());
        for fields in [
            [site, ("Service-Worker", "script")],
            [
                ("Connection", "Service-Worker"),
                ("Service-Worker", "script"),
            ],
        ] {
            assert_eq!(
                script(&fields).err(),
                Some(HeaderPolicyError::new(403, "forbidden"))
            );
        }
    }

    #[test]
    fn raw_limits_and_origin_checks_precede_filtering() {
        let fields = headers(&[
            ("Content-Length", "16777217"),
            ("Connection", "Content-Length"),
        ]);
        assert_eq!(response_headers(&fields).err(), Some(TOO_LARGE));
        let fields = headers(&[("Origin", TARGET_ORIGIN), ("Connection", "Origin")]);
        assert_eq!(
            request_headers(&fields, "GET", RELAY_ORIGIN, TARGET_ORIGIN).err(),
            Some(HeaderPolicyError::new(403, "forbidden"))
        );
    }
}
