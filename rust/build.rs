// SPDX-License-Identifier: AGPL-3.0-only

use std::{env, ffi::OsStr, fmt::Write, fs, path::Path};

const CONSOLE: &str = "../console";
const DIST: &str = "../console/dist";

fn main() {
    embed_console();
    println!("cargo:rerun-if-env-changed=APP_VERSION");
    println!("cargo:rerun-if-env-changed=APP_BUILD_ID");
    let injected = env::var("APP_VERSION").unwrap_or_default();
    let injected = injected.trim();
    let fallback = env::var("CARGO_PKG_VERSION").expect("Cargo package version");
    let version = if valid_version(injected) {
        injected
    } else {
        &fallback
    };
    println!("cargo:rustc-env=TWT_CAST_BUILD_VERSION={version}");
    let injected_id = env::var("APP_BUILD_ID").unwrap_or_default();
    let commit = injected_id.len() == 40
        && injected_id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    let build_id = if commit { &injected_id } else { version };
    println!("cargo:rustc-env=TWT_CAST_BUILD_ID={build_id}");
    let mut source = env::var("CARGO_PKG_REPOSITORY").expect("Cargo package repository");
    if commit {
        source = format!("{source}/tree/{injected_id}");
    }
    println!("cargo:rustc-env=TWT_CAST_SOURCE_URL={source}");
}

/// Embeds the web console built in `console/dist`, when there is one.
fn embed_console() {
    let built = Path::new(DIST).join("index.html").is_file();
    assert!(
        built || env::var("TWT_CAST_REQUIRE_CONSOLE").as_deref() != Ok("1"),
        "console/dist is missing: run `npm ci && npm run build` in console/"
    );
    // Cargo reruns this script on every build while a watched path is missing: watch the closest
    // directory that exists. The packaged sources may not contain the console at all.
    if built {
        println!("cargo:rerun-if-changed={DIST}");
    } else if Path::new(CONSOLE).is_dir() {
        println!("cargo:rerun-if-changed={CONSOLE}");
    }
    println!("cargo:rerun-if-env-changed=TWT_CAST_REQUIRE_CONSOLE");
    let console = if built {
        console_files()
    } else {
        "None".to_owned()
    };
    let output = env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo");
    fs::write(Path::new(&output).join("console.rs"), console).expect("write the embedded files");
}

fn console_files() -> String {
    let mut names: Vec<_> = fs::read_dir(Path::new(DIST).join("assets"))
        .expect("read console/dist/assets")
        .map(|entry| entry.expect("read console/dist/assets").file_name())
        .collect();
    names.sort();
    let mut console = format!(
        "Some(Console {{ page: {}, assets: &[",
        include("index.html")
    );
    for name in names {
        let name = name.to_str().expect("file name in UTF-8");
        let kind = match Path::new(name).extension().and_then(OsStr::to_str) {
            Some("css") => "text/css; charset=utf-8",
            Some("js") => "text/javascript; charset=utf-8",
            Some("svg") => "image/svg+xml",
            Some("woff2") => "font/woff2",
            _ => panic!("console/dist/assets/{name}: add the media type of this file to build.rs"),
        };
        let data = include(&format!("assets/{name}"));
        write!(console, "({name:?}, {kind:?}, {data}),").expect("write to String");
    }
    console + "] })"
}

fn include(file: &str) -> String {
    let path = format!("/{DIST}/{file}");
    format!(r#"include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), {path:?}))"#)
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
