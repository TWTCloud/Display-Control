// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use data_encoding::HEXLOWER;
use rustix::fd::OwnedFd;
use rustix::fs::{Dir, Mode, OFlags, open, openat};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::storage::displays::UpdateChannel;
use crate::updates::{
    CandidateReceipt, DebianReceipt, InstallBlocked, InstallDecision, VerifiedDowngrade,
    decide_installation,
};

mod install;

const USAGE: &str = concat!(
    "usage: display-control update plan <installation-id> <stable|test>\n",
    "                                   <installed-receipt.json> <candidate-receipt.json>\n",
    "                                   <debian-directory>\n",
    "                                   [--authorize-downgrade <installed-sha256> <candidate-sha256>]\n",
    "       display-control update apply <installation-id> <stable|test>\n",
    "                                    <candidate-receipt.json> <debian-directory>\n",
    "                                    [--agent-channel <absolute-path> --agent-uid <uid>]\n",
    "                                    [--qualified-receipt-sha256 <expected-sha256>] [--dry-run]\n",
    "                                    [--authorize-downgrade <installed-sha256> <candidate-sha256>]\n",
    "       display-control update fetch <stable|test> <new-directory>",
);
const MAX_RECEIPT_BYTES: u64 = 64 * 1024;
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MANIFEST: &str = "build-manifest.json";
const INPUT_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

pub(super) fn dispatch(args: &[OsString]) -> u8 {
    let args = match args {
        [argument] if argument == "--help" || argument == "-h" => return help(),
        [command, argument]
            if (command == "plan" || command == "apply")
                && (argument == "--help" || argument == "-h") =>
        {
            return help();
        }
        [command, args @ ..] if command == "apply" => return install::dispatch(args),
        [command, args @ ..] if command == "plan" => args,
        _ => return invalid_usage(),
    };
    let Some(options) = Options::parse(args) else {
        return invalid_usage();
    };
    match prepare_plan(options) {
        Ok((decision, output)) => {
            println!("{output}");
            decision.exit_code()
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn help() -> u8 {
    println!(
        "{USAGE}\n\nCompare two receipts admitted by the local operator and verify the candidate's \
         Debian files. The operator supplies the channel of the candidate. \
         SHA-256 values for downgrade authorization refer to the original receipt files. \
         Plan only outputs JSON. Apply checks the installed Debian packages as root and verifies \
         the selected channel in the admission next to the candidate receipt. When a qualified \
         bundle has no admission, the privileged operator must attest its receipt SHA-256 and \
         channel. The client channel file controls selection. Apply --dry-run verifies without calling apt."
    );
    0
}

fn invalid_usage() -> u8 {
    eprintln!("{USAGE}");
    2
}

struct Options<'a> {
    installation_id: &'a str,
    channel: UpdateChannel,
    installed: &'a Path,
    candidate: &'a Path,
    debian_dir: &'a Path,
    downgrade_receipts: Option<(&'a str, &'a str)>,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [OsString]) -> Option<Self> {
        let [
            installation_id,
            channel,
            installed,
            candidate,
            debian_dir,
            tail @ ..,
        ] = args
        else {
            return None;
        };
        let installation_id = installation_id.to_str()?;
        if installation_id.trim().is_empty() {
            return None;
        }
        let downgrade_receipts = match tail {
            [] => None,
            [flag, installed, candidate] if flag == "--authorize-downgrade" => {
                Some((installed.to_str()?, candidate.to_str()?))
            }
            _ => return None,
        };
        Some(Self {
            installation_id,
            channel: UpdateChannel::parse(channel.to_str()?)?,
            installed: Path::new(installed),
            candidate: Path::new(candidate),
            debian_dir: Path::new(debian_dir),
            downgrade_receipts,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Install,
    Keep,
    Finalize,
    RejectDowngrade,
    RejectOrdinalConflict,
}

impl Decision {
    fn exit_code(self) -> u8 {
        match self {
            Self::Install | Self::Keep | Self::Finalize => 0,
            Self::RejectDowngrade | Self::RejectOrdinalConflict => 1,
        }
    }
}

#[derive(Serialize)]
struct Plan<'a> {
    dry_run: bool,
    installation_id: &'a str,
    channel: UpdateChannel,
    decision: Decision,
    installed: ReceiptIdentity<'a>,
    candidate: ReceiptIdentity<'a>,
    debian: &'a DebianReceipt,
}

#[derive(Serialize)]
struct ReceiptIdentity<'a> {
    receipt_sha256: &'a str,
    source_commit: &'a str,
    candidate_ordinal: u64,
    image_manifest_digest: &'a str,
    debian_version: &'a str,
}

struct LocalReceipt {
    parsed: CandidateReceipt,
    sha256: String,
    bytes: Vec<u8>,
}

impl LocalReceipt {
    fn read(path: &Path) -> Result<Self, String> {
        let descriptor =
            open(path, INPUT_FLAGS, Mode::empty()).map_err(|error| error.to_string())?;
        Self::read_descriptor(descriptor).map_err(|error| error.to_string())
    }

    fn read_descriptor(descriptor: OwnedFd) -> io::Result<Self> {
        let (file, length) = regular_file(descriptor)?;
        if length > MAX_RECEIPT_BYTES {
            return Err(io::Error::other("receipt exceeds the supported size"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_RECEIPT_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_RECEIPT_BYTES {
            return Err(io::Error::other("receipt exceeds the supported size"));
        }
        let parsed = serde_json::from_slice(&bytes)?;
        Ok(Self {
            parsed,
            sha256: HEXLOWER.encode(&Sha256::digest(&bytes)),
            bytes,
        })
    }

    fn identity(&self) -> ReceiptIdentity<'_> {
        ReceiptIdentity {
            receipt_sha256: &self.sha256,
            source_commit: self.parsed.source_commit(),
            candidate_ordinal: self.parsed.ordinal(),
            image_manifest_digest: &self.parsed.image().manifest_digest,
            debian_version: &self.parsed.debian().version,
        }
    }
}

fn prepare_plan(options: Options<'_>) -> Result<(Decision, String), String> {
    let installed = LocalReceipt::read(options.installed)
        .map_err(|error| format!("Installed receipt: {error}"))?;
    let candidate = LocalReceipt::read(options.candidate)
        .map_err(|error| format!("Candidate receipt: {error}"))?;
    let debian = candidate.parsed.debian();
    verify_archives(options.debian_dir, debian)?;

    // The local operator authorizes these two original receipt files for the
    // installation named in the same invocation.
    let downgrade = options
        .downgrade_receipts
        .filter(|&(current, proposed)| {
            current == installed.sha256.as_str() && proposed == candidate.sha256.as_str()
        })
        .map(|_| VerifiedDowngrade {
            installation_id: options.installation_id,
            installed: &installed.parsed,
            target: &candidate.parsed,
        });
    let decision = match decide_installation(
        options.installation_id,
        Some(&installed.parsed),
        &candidate.parsed,
        downgrade.as_ref(),
    ) {
        Ok(InstallDecision::Install) => Decision::Install,
        Ok(InstallDecision::AlreadyInstalled) => Decision::Keep,
        Err(InstallBlocked::DowngradeNotAuthorized) => Decision::RejectDowngrade,
        Err(InstallBlocked::OrdinalConflict) => Decision::RejectOrdinalConflict,
        Err(error) => return Err(error.to_string()),
    };
    let plan = Plan {
        dry_run: true,
        installation_id: options.installation_id,
        channel: options.channel,
        decision,
        installed: installed.identity(),
        candidate: candidate.identity(),
        debian,
    };
    let output = serde_json::to_string_pretty(&plan).map_err(|error| error.to_string())?;
    Ok((decision, output))
}

fn verify_archives(directory: &Path, debian: &DebianReceipt) -> Result<(), String> {
    let directory = open(
        directory,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| format!("Debian directory: {error}"))?;
    checked_archives(&directory, debian, None, None)
}

fn checked_archives(
    directory: &OwnedFd,
    debian: &DebianReceipt,
    staging: Option<&Path>,
    expected_owner: Option<u32>,
) -> Result<(), String> {
    let entries =
        Dir::read_from(directory).map_err(|error| format!("Debian directory: {error}"))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("Debian directory: {error}"))?;
        let name = entry.file_name().to_bytes();
        if name.ends_with(b".deb")
            && !debian
                .packages
                .iter()
                .any(|archive| archive.file.as_bytes() == name)
        {
            return Err("Unexpected Debian archive in the candidate directory".to_owned());
        }
    }
    for archive in &debian.packages {
        check_file(
            directory,
            &archive.file,
            &archive.sha256,
            Some(archive.size),
            staging,
            expected_owner,
        )
        .map_err(|error| format!("{}: {error}", archive.file))?;
    }
    check_file(
        directory,
        MANIFEST,
        &debian.build_manifest_sha256,
        None,
        staging,
        expected_owner,
    )
    .map_err(|error| format!("{MANIFEST}: {error}"))
}

fn regular_file(descriptor: OwnedFd) -> io::Result<(File, u64)> {
    let file = File::from(descriptor);
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    Ok((file, metadata.len()))
}

fn check_file(
    directory: &OwnedFd,
    name: &str,
    expected_sha256: &str,
    expected_size: Option<u64>,
    staging: Option<&Path>,
    expected_owner: Option<u32>,
) -> io::Result<()> {
    let (file, metadata_size) = regular_file(openat(directory, name, INPUT_FLAGS, Mode::empty())?)?;
    if let Some(owner) = expected_owner {
        let metadata = file.metadata()?;
        if metadata.uid() != owner || metadata.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "archive source can be modified by a third party",
            ));
        }
    }
    if expected_size.is_some_and(|size| size != metadata_size) {
        return Err(io::Error::other("size differs from the receipt"));
    }
    let maximum = expected_size.unwrap_or(MAX_MANIFEST_BYTES);
    if metadata_size > maximum {
        return Err(io::Error::other("file exceeds the supported size"));
    }
    let mut file = file.take(maximum + 1);
    let mut staged = staging
        .map(|path| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path.join(name))
        })
        .transpose()?;
    let mut digest = Sha256::new();
    let mut size = 0;
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        if size > maximum {
            return Err(io::Error::other("file exceeds the supported size"));
        }
        digest.update(&buffer[..count]);
        if let Some(staged) = &mut staged {
            staged.write_all(&buffer[..count])?;
        }
    }
    if expected_size.is_some_and(|expected| size != expected) {
        return Err(io::Error::other("size differs from the receipt"));
    }
    if HEXLOWER.encode(&digest.finalize()) != expected_sha256 {
        return Err(io::Error::other("SHA-256 differs from the receipt"));
    }
    if let Some(staged) = staged {
        staged.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use serde_json::{Value, json};
    use tempfile::tempdir;

    use super::*;

    pub(super) struct Fixture {
        pub(super) receipt: PathBuf,
        pub(super) debian: PathBuf,
        pub(super) archive: PathBuf,
        pub(super) receipt_sha256: String,
    }

    pub(super) fn fixture(root: &Path, ordinal: u64, label: &str) -> Fixture {
        let version = format!("0.8.3~beta1+ci{ordinal}-1");
        let debian = root.join(label);
        fs::create_dir(&debian).unwrap();
        let packages = [
            ("display-control", "amd64"),
            ("display-control-client", "amd64"),
            ("display-control-server", "all"),
        ]
        .map(|(name, architecture)| {
            let file = format!("{name}_{version}_{architecture}.deb");
            let bytes = format!("Fictional package {name} for {label}");
            fs::write(debian.join(&file), bytes.as_bytes()).unwrap();
            json!({
                "file": file,
                "architecture": architecture,
                "size": bytes.len(),
                "sha256": HEXLOWER.encode(&Sha256::digest(bytes.as_bytes())),
            })
        });
        let archive = debian.join(packages[0]["file"].as_str().unwrap());
        let manifest = serde_json::to_vec(&json!({"packages": packages})).unwrap();
        fs::write(debian.join(MANIFEST), &manifest).unwrap();
        fs::write(debian.join("SHA256SUMS"), b"fictional ancillary file").unwrap();
        let receipt = root.join(format!("{label}.json"));
        let bytes = serde_json::to_vec(&json!({
            "schema_version": 1,
            "source_repository": "https://github.com/TWTCloud/Display-Control",
            "source_commit": format!("{ordinal:040x}"),
            "candidate_ordinal": ordinal,
            "image": {
                "platform": "linux/amd64",
                "manifest_digest": format!("sha256:{ordinal:064x}"),
                "config_digest": format!("sha256:{}", "a".repeat(64)),
            },
            "debian": {
                "version": version,
                "build_manifest_sha256": HEXLOWER.encode(&Sha256::digest(&manifest)),
                "packages": packages,
            },
        }))
        .unwrap();
        fs::write(&receipt, &bytes).unwrap();
        Fixture {
            receipt,
            debian,
            archive,
            receipt_sha256: HEXLOWER.encode(&Sha256::digest(&bytes)),
        }
    }

    fn options<'a>(installed: &'a Fixture, candidate: &'a Fixture) -> Options<'a> {
        Options {
            installation_id: "fictional-kiosk",
            channel: UpdateChannel::Test,
            installed: &installed.receipt,
            candidate: &candidate.receipt,
            debian_dir: &candidate.debian,
            downgrade_receipts: None,
        }
    }

    #[test]
    fn plan_exposes_the_verified_candidate_and_keeps_identical_content() {
        let root = tempdir().unwrap();
        let installed = fixture(root.path(), 3, "installed");
        let candidate = fixture(root.path(), 4, "candidate");
        let (decision, output) = prepare_plan(options(&installed, &candidate)).unwrap();
        assert_eq!(decision, Decision::Install);
        assert_eq!(decision.exit_code(), 0);
        let plan: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(plan["decision"], "install");
        assert_eq!(plan["dry_run"], true);
        assert_eq!(plan["channel"], "test");
        assert_eq!(plan["installation_id"], "fictional-kiosk");
        assert_eq!(
            plan["candidate"]["receipt_sha256"],
            candidate.receipt_sha256
        );
        assert_eq!(plan["debian"]["packages"].as_array().unwrap().len(), 3);

        assert_eq!(
            prepare_plan(options(&installed, &installed)).unwrap().0,
            Decision::Keep
        );
        let conflicting = fixture(root.path(), 3, "conflicting");
        let result = prepare_plan(options(&installed, &conflicting)).unwrap();
        assert_eq!(result.0, Decision::RejectOrdinalConflict);
        assert_eq!(result.0.exit_code(), 1);
    }

    #[test]
    fn downgrade_requires_both_original_receipts_in_the_local_invocation() {
        let root = tempdir().unwrap();
        let installed = fixture(root.path(), 4, "installed");
        let candidate = fixture(root.path(), 3, "candidate");
        let result = prepare_plan(options(&installed, &candidate)).unwrap();
        assert_eq!(result.0, Decision::RejectDowngrade);
        assert_eq!(result.0.exit_code(), 1);

        let args = [
            "fictional-kiosk".into(),
            "stable".into(),
            installed.receipt.clone().into_os_string(),
            candidate.receipt.clone().into_os_string(),
            candidate.debian.clone().into_os_string(),
            "--authorize-downgrade".into(),
            installed.receipt_sha256.clone().into(),
            candidate.receipt_sha256.clone().into(),
        ];
        let result = prepare_plan(Options::parse(&args).unwrap()).unwrap();
        assert_eq!(result.0, Decision::Install);

        for path in [&installed.receipt, &candidate.receipt] {
            let original = fs::read(path).unwrap();
            let mut reformatted = original.clone();
            reformatted.push(b'\n');
            fs::write(path, reformatted).unwrap();
            let result = prepare_plan(Options::parse(&args).unwrap()).unwrap();
            assert_eq!(result.0, Decision::RejectDowngrade);
            fs::write(path, original).unwrap();
        }
    }

    #[test]
    fn candidate_checks_archive_sizes_digests_and_regular_files() {
        let root = tempdir().unwrap();
        let candidate = fixture(root.path(), 3, "candidate");
        let original = fs::read(&candidate.archive).unwrap();
        fs::write(&candidate.archive, b"wrong size").unwrap();
        let error = prepare_plan(options(&candidate, &candidate)).unwrap_err();
        assert!(error.ends_with("size differs from the receipt"));

        fs::write(&candidate.archive, vec![b'x'; original.len()]).unwrap();
        let error = prepare_plan(options(&candidate, &candidate)).unwrap_err();
        assert!(error.ends_with("SHA-256 differs from the receipt"));

        let other = root.path().join("regular-archive");
        fs::write(&other, original).unwrap();
        fs::remove_file(&candidate.archive).unwrap();
        symlink(&other, &candidate.archive).unwrap();
        assert!(prepare_plan(options(&candidate, &candidate)).is_err());
    }

    #[test]
    fn candidate_checks_the_archive_set_and_manifest() {
        let root = tempdir().unwrap();
        let candidate = fixture(root.path(), 3, "candidate");
        let extra = candidate.debian.join("extra.deb");
        fs::write(&extra, b"fictional unlisted archive").unwrap();
        let error = prepare_plan(options(&candidate, &candidate)).unwrap_err();
        assert_eq!(
            error,
            "Unexpected Debian archive in the candidate directory"
        );
        fs::remove_file(extra).unwrap();

        fs::write(candidate.debian.join(MANIFEST), b"{}").unwrap();
        let error = prepare_plan(options(&candidate, &candidate)).unwrap_err();
        assert_eq!(
            error,
            "build-manifest.json: SHA-256 differs from the receipt"
        );
    }
}
