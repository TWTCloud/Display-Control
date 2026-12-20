// SPDX-License-Identifier: AGPL-3.0-only

fn main() {
    println!("cargo:rerun-if-env-changed=APP_VERSION");
    println!("cargo:rerun-if-env-changed=APP_BUILD_ID");
    let injected = std::env::var("APP_VERSION").unwrap_or_default();
    let injected = injected.trim();
    let fallback = std::env::var("CARGO_PKG_VERSION").expect("Cargo package version");
    let version = if valid_version(injected) {
        injected
    } else {
        &fallback
    };
    println!("cargo:rustc-env=DISPLAY_CONTROL_BUILD_VERSION={version}");
    let injected_id = std::env::var("APP_BUILD_ID").unwrap_or_default();
    let build_id = if injected_id.len() == 40
        && injected_id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        &injected_id
    } else {
        version
    };
    println!("cargo:rustc-env=DISPLAY_CONTROL_BUILD_ID={build_id}");
}

fn valid_version(value: &str) -> bool {
    let (release, suffix) = match value.split_once('-') {
        Some((release, suffix)) => (release, Some(suffix)),
        None => (value, None),
    };
    let mut parts = release.split('.');
    for _ in 0..3 {
        let Some(part) = parts.next() else {
            return false;
        };
        if part.is_empty()
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|byte| byte.is_ascii_digit())
        {
            return false;
        }
    }
    parts.next().is_none()
        && suffix.is_none_or(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        })
}
