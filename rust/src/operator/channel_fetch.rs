// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use data_encoding::HEXLOWER;
use reqwest::header::{ACCEPT, LOCATION};
use reqwest::{Client, Response, Url};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::storage::displays::UpdateChannel;
use crate::updates::{CandidateReceipt, DebianArchive};

const USAGE: &str = "usage: display-control update fetch <stable|test> <new-directory>";
const REGISTRY: &str = "https://ghcr.io";
const REPOSITORY: &str = "twtcloud/display-control";
const SOURCE: &str = "https://github.com/TWTCloud/Display-Control";
const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
const BUNDLE: &str = "application/vnd.twtcloud.display-control.debian-bundle.v1";
const NAME: &str = "org.opencontainers.image.title";
const REVISION: &str = "org.opencontainers.image.revision";
const IMAGE_DIGEST: &str = "io.twtcloud.display-control.image.digest";
const DEBIAN_MANIFEST_DIGEST: &str = "io.twtcloud.display-control.debian.build-manifest.digest";
const CANDIDATE_ORDINAL: &str = "io.twtcloud.display-control.candidate.ordinal";
const SOURCE_ANNOTATION: &str = "org.opencontainers.image.source";
const RECEIPT: &str = "receipt.json";
const ADMISSION: &str = "admission.json";
const BUILD_MANIFEST: &str = "debian/build-manifest.json";
const JSON_MEDIA: &str = "application/json";
const DEBIAN_MEDIA: &str = "application/vnd.debian.binary-package";
const MAX_METADATA: u64 = 4 * 1024 * 1024;
const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;

pub async fn dispatch(args: &[OsString]) -> u8 {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let [channel, directory] = args else {
        eprintln!("{USAGE}");
        return 2;
    };
    let Some(channel) = channel.to_str().and_then(UpdateChannel::parse) else {
        eprintln!("{USAGE}");
        return 2;
    };
    match fetch(channel, Path::new(directory)).await {
        Ok(digest) => {
            println!("{digest}");
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn transport() -> Result<Client, String> {
    let certificates = rustls_native_certs::load_native_certs();
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(certificates.certs);
    if roots.is_empty() {
        return Err("No system CA certificates".to_owned());
    }
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|error| error.without_url().to_string())
}

struct Registry {
    client: Client,
    token: String,
}

impl Registry {
    async fn connect() -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Token {
            token: String,
        }

        let client = transport()?;
        let mut token_url =
            Url::parse(&format!("{REGISTRY}/token")).map_err(|error| error.to_string())?;
        token_url.query_pairs_mut().extend_pairs([
            ("service", "ghcr.io"),
            ("scope", "repository:twtcloud/display-control:pull"),
        ]);
        let response = client
            .get(token_url)
            .send()
            .await
            .map_err(|error| error.without_url().to_string())?;
        let token: Token = serde_json::from_slice(&metadata(response).await?)
            .map_err(|_| "Invalid registry token response".to_owned())?;
        Ok(Self {
            client,
            token: token.token,
        })
    }

    async fn manifest(&self, reference: &str, media: &str) -> Result<Vec<u8>, String> {
        let response = self
            .client
            .get(format!("{REGISTRY}/v2/{REPOSITORY}/manifests/{reference}"))
            .header(ACCEPT, media)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|error| error.without_url().to_string())?;
        metadata(response).await
    }

    async fn blob(&self, entry: &Descriptor) -> Result<Response, String> {
        let mut response = self
            .client
            .get(format!("{REGISTRY}/v2/{REPOSITORY}/blobs/{}", entry.digest))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|error| error.without_url().to_string())?;
        // The registry can send a signed URL for object storage. Do not send
        // the registry token to the storage host or use the URL in diagnostics.
        for _ in 0..3 {
            if !response.status().is_redirection() {
                break;
            }
            let url = response
                .headers()
                .get(LOCATION)
                .and_then(|location| location.to_str().ok())
                .and_then(|location| response.url().join(location).ok())
                .filter(safe_redirect)
                .ok_or_else(|| "Invalid registry blob redirect".to_owned())?;
            response = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|error| error.without_url().to_string())?;
        }
        check_status(&response)?;
        Ok(response)
    }

    async fn read_metadata(&self, file: &Descriptor) -> Result<Vec<u8>, String> {
        let mut contents = Vec::new();
        copy_blob(self.blob(file).await?, file, &mut contents).await?;
        Ok(contents)
    }

    async fn download(&self, entry: &Descriptor, path: &Path) -> Result<(), String> {
        let mut file = File::create_new(path).map_err(|error| error.to_string())?;
        copy_blob(self.blob(entry).await?, entry, &mut file).await?;
        file.sync_all().map_err(|error| error.to_string())
    }
}

fn safe_redirect(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && matches!(
            url.host_str(),
            Some("ghcr.io" | "pkg-containers.githubusercontent.com")
        )
        && url.username().is_empty()
        && url.password().is_none()
}

fn check_status(response: &Response) -> Result<(), String> {
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("Registry HTTP {}", response.status().as_u16()))
    }
}

fn private_write(path: &Path, contents: &[u8]) -> Result<(), String> {
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| error.to_string())?;
    file.write_all(contents).map_err(|error| error.to_string())
}

async fn metadata(mut response: Response) -> Result<Vec<u8>, String> {
    check_status(&response)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| error.without_url().to_string())?
    {
        if (bytes.len() + chunk.len()) as u64 > MAX_METADATA {
            return Err("Registry metadata exceeds the size limit".to_owned());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn copy_blob(
    mut response: Response,
    entry: &Descriptor,
    mut output: impl Write,
) -> Result<(), String> {
    let mut size = 0;
    let mut sha = Sha256::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| error.without_url().to_string())?
    {
        size += chunk.len() as u64;
        if size > entry.size {
            return Err("Registry blob exceeds the declared size".to_owned());
        }
        sha.update(&chunk);
        output
            .write_all(&chunk)
            .map_err(|error| error.to_string())?;
    }
    if size != entry.size || format!("sha256:{}", HEXLOWER.encode(&sha.finalize())) != entry.digest
    {
        return Err("Registry blob differs from its OCI descriptor".to_owned());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    digest: String,
    media_type: String,
    size: u64,
    #[serde(default)]
    annotations: std::collections::BTreeMap<String, String>,
}

fn valid_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Image {
    schema_version: u32,
    media_type: String,
    config: Descriptor,
    #[serde(default)]
    annotations: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct BuildManifest {
    source_repository: String,
    source_commit: String,
    debian_version: String,
    packages: [DebianArchive; 3],
}

impl BuildManifest {
    fn admit(mut self, receipt: &CandidateReceipt) -> Result<(), String> {
        self.packages
            .sort_unstable_by(|left, right| left.file.cmp(&right.file));
        if self.source_repository != SOURCE
            || self.source_commit != receipt.source_commit()
            || self.debian_version != receipt.debian().version
            || self.packages != receipt.debian().packages
        {
            return Err(
                "The build manifest and qualification receipt describe different packages"
                    .to_owned(),
            );
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bundle {
    schema_version: u32,
    media_type: String,
    artifact_type: String,
    annotations: std::collections::BTreeMap<String, String>,
    layers: [Descriptor; 5],
}

impl Bundle {
    fn parse(bytes: &[u8], digest: &str) -> Result<Self, String> {
        let bundle: Self = serde_json::from_slice(bytes)
            .map_err(|_| "Invalid Debian bundle manifest".to_owned())?;
        if bundle.schema_version != 2
            || bundle.media_type != MANIFEST
            || bundle.artifact_type != BUNDLE
            || bundle
                .annotations
                .get(SOURCE_ANNOTATION)
                .map(String::as_str)
                != Some(SOURCE)
            || bundle.annotations.get(IMAGE_DIGEST).map(String::as_str) != Some(digest)
        {
            return Err("Debian bundle does not describe the selected image".to_owned());
        }
        Ok(bundle)
    }

    fn file(&self, name: &str, media: &str, max_size: u64) -> Result<&Descriptor, String> {
        let mut matches = self.layers.iter().filter(|layer| {
            layer
                .annotations
                .get(NAME)
                .is_some_and(|title| title == name)
        });
        let file = matches
            .next()
            .filter(|entry| {
                entry.media_type == media
                    && (1..=max_size).contains(&entry.size)
                    && valid_digest(&entry.digest)
            })
            .filter(|_| matches.next().is_none());
        file.ok_or_else(|| format!("Invalid or missing Debian bundle member {name}"))
    }

    fn admit(
        &self,
        receipt: &CandidateReceipt,
        image_digest: &str,
        image: &Image,
    ) -> Result<(), String> {
        if self.annotations.get(REVISION).map(String::as_str) != Some(receipt.source_commit())
            || image_digest != receipt.image().manifest_digest
            || image.config.digest != receipt.image().config_digest
            || image.annotations.get(CANDIDATE_ORDINAL) != Some(&receipt.ordinal().to_string())
        {
            return Err("Qualification receipt does not match the selected image".to_owned());
        }
        let debian = receipt.debian();
        let manifest = self.file(BUILD_MANIFEST, JSON_MEDIA, MAX_METADATA)?;
        if manifest.digest != format!("sha256:{}", debian.build_manifest_sha256)
            || image.annotations.get(DEBIAN_MANIFEST_DIGEST) != Some(&manifest.digest)
        {
            return Err("Package build manifest differs from the qualification receipt".to_owned());
        }
        for archive in &debian.packages {
            let entry = self.file(
                &format!("debian/{}", archive.file),
                DEBIAN_MEDIA,
                MAX_ARCHIVE,
            )?;
            if entry.digest != format!("sha256:{}", archive.sha256) || entry.size != archive.size {
                return Err("Debian archive differs from the qualification receipt".to_owned());
            }
        }
        Ok(())
    }
}

async fn fetch(channel: UpdateChannel, destination: &Path) -> Result<String, String> {
    if destination.file_name().is_none() || destination.symlink_metadata().is_ok() {
        return Err("Expected a new output directory".to_owned());
    }
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stage = tempfile::Builder::new()
        .prefix(".display-control-download-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .map_err(|error| error.to_string())?;
    fs::create_dir(stage.path().join("debian")).map_err(|error| error.to_string())?;

    let registry = Registry::connect().await?;
    let image_bytes = registry
        .manifest(channel.as_str(), &format!("{MANIFEST}, {DOCKER_MANIFEST}"))
        .await?;
    let image: Image = serde_json::from_slice(&image_bytes)
        .map_err(|_| "Invalid channel image manifest".to_owned())?;
    if image.schema_version != 2
        || !matches!(image.media_type.as_str(), MANIFEST | DOCKER_MANIFEST)
        || !valid_digest(&image.config.digest)
    {
        return Err("Unsupported channel image manifest".to_owned());
    }
    let hex = HEXLOWER.encode(&Sha256::digest(&image_bytes));
    let image_digest = format!("sha256:{hex}");
    let bundle_bytes = registry
        .manifest(&format!("debian-{hex}"), MANIFEST)
        .await?;
    let bundle = Bundle::parse(&bundle_bytes, &image_digest)?;
    let receipt_entry = bundle.file(RECEIPT, JSON_MEDIA, MAX_METADATA)?;
    let receipt_bytes = registry.read_metadata(receipt_entry).await?;
    let receipt: CandidateReceipt = serde_json::from_slice(&receipt_bytes)
        .map_err(|_| "Invalid qualification receipt".to_owned())?;
    bundle.admit(&receipt, &image_digest, &image)?;
    let manifest = registry
        .read_metadata(bundle.file(BUILD_MANIFEST, JSON_MEDIA, MAX_METADATA)?)
        .await?;
    let package_metadata: BuildManifest = serde_json::from_slice(&manifest)
        .map_err(|_| "Invalid Debian build manifest".to_owned())?;
    package_metadata.admit(&receipt)?;
    for archive in &receipt.debian().packages {
        let name = format!("debian/{}", archive.file);
        registry
            .download(
                bundle.file(&name, DEBIAN_MEDIA, MAX_ARCHIVE)?,
                &stage.path().join(&name),
            )
            .await?;
    }
    fs::write(stage.path().join(BUILD_MANIFEST), manifest).map_err(|error| error.to_string())?;
    private_write(&stage.path().join(RECEIPT), &receipt_bytes)?;
    let admission = serde_json::json!({
        "channel": channel,
        "receipt_sha256": &receipt_entry.digest["sha256:".len()..],
    });
    let admission = serde_json::to_vec(&admission).map_err(|error| error.to_string())?;
    private_write(&stage.path().join(ADMISSION), &admission)?;
    renameat_with(CWD, stage.path(), CWD, destination, RenameFlags::NOREPLACE)
        .map_err(|error| error.to_string())?;
    Ok(image_digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_redirects_stay_with_the_registry_and_its_cdn() {
        assert!(safe_redirect(
            &Url::parse("https://pkg-containers.githubusercontent.com/ghcr1/blobs/object").unwrap()
        ));
        for value in [
            "http://ghcr.io/blob",
            "https://ghcr.io:8443/blob",
            "https://ghcr.io.example.invalid/blob",
            "https://ghcr.io@127.0.0.1/blob",
            "https://name:password@ghcr.io/blob",
        ] {
            assert!(!safe_redirect(&Url::parse(value).unwrap()));
        }
    }
}
