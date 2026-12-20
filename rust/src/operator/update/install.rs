// SPDX-License-Identifier: AGPL-3.0-only

//! Apply a locally admitted Debian candidate to this installation.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use rustix::fd::OwnedFd;
use rustix::fs::{FlockOperation, Mode, OFlags, flock, fstat, open, openat};
use rustix::io::{Errno, dup};
use rustix::process::geteuid;
use serde::{Deserialize, Serialize};
use tempfile::{Builder, NamedTempFile};

use super::{Decision, INPUT_FLAGS, LocalReceipt, checked_archives, invalid_usage, regular_file};
use crate::storage::displays::UpdateChannel;
use crate::updates::{InstallDecision, VerifiedDowngrade, decide_installation};

const STATE_DIRECTORY: &str = "/var/lib/display-control-update";
const LOCK: &str = "lock";
const INSTALLED: &str = "installed-receipt.json";
const PENDING: &str = "pending.json";
const ADMISSION: &str = "admission.json";
const MAX_PENDING_BYTES: u64 = 16_384;
const MAX_SIDECAR_BYTES: u64 = 1_024;
const SIDECAR_LIFETIME: Duration = Duration::from_secs(45);
const SYSTEM_PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";

pub(super) fn dispatch(args: &[OsString]) -> u8 {
    let Some(options) = ApplyOptions::parse(args) else {
        return invalid_usage();
    };
    if !cfg!(target_os = "linux") || geteuid().as_raw() != 0 {
        eprintln!("Apply requires root on the Debian installation.");
        return 1;
    }
    let result = State::lock(Path::new(STATE_DIRECTORY), 0)
        .and_then(|state| execute(&state, &SystemDebian, &options));
    match result {
        Ok(report) => {
            println!("{report}");
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

struct ApplyOptions<'a> {
    installation_id: &'a str,
    channel: UpdateChannel,
    candidate: &'a Path,
    debian_dir: &'a Path,
    agent_channel: Option<&'a Path>,
    agent_uid: Option<u32>,
    qualified_receipt_sha256: Option<&'a str>,
    authorization: Option<(&'a str, &'a str)>,
    dry_run: bool,
}

impl<'a> ApplyOptions<'a> {
    fn parse(args: &'a [OsString]) -> Option<Self> {
        let [id, channel, candidate, debian_dir, tail @ ..] = args else {
            return None;
        };
        let id = id.to_str()?;
        if id.trim().is_empty() || id.len() > 256 {
            return None;
        }
        let mut options = Self {
            installation_id: id,
            channel: UpdateChannel::parse(channel.to_str()?)?,
            candidate: Path::new(candidate),
            debian_dir: Path::new(debian_dir),
            agent_channel: None,
            agent_uid: None,
            qualified_receipt_sha256: None,
            authorization: None,
            dry_run: false,
        };
        let mut flags = tail;
        while let Some((flag, rest)) = flags.split_first() {
            flags = match (flag.to_str()?, rest) {
                ("--dry-run", rest) if !options.dry_run => {
                    options.dry_run = true;
                    rest
                }
                ("--agent-channel", [path, rest @ ..]) if options.agent_channel.is_none() => {
                    let path = Path::new(path);
                    if !path.is_absolute() {
                        return None;
                    }
                    options.agent_channel = Some(path);
                    rest
                }
                ("--agent-uid", [uid, rest @ ..]) if options.agent_uid.is_none() => {
                    let uid = uid.to_str()?;
                    if !uid.bytes().all(|byte| byte.is_ascii_digit()) {
                        return None;
                    }
                    options.agent_uid = uid.parse::<u32>().ok().filter(|uid| *uid != 0);
                    options.agent_uid?;
                    rest
                }
                ("--qualified-receipt-sha256", [digest, rest @ ..])
                    if options.qualified_receipt_sha256.is_none() =>
                {
                    options.qualified_receipt_sha256 =
                        Some(digest.to_str().filter(|digest| sha256(digest))?);
                    rest
                }
                ("--authorize-downgrade", [current, target, rest @ ..])
                    if options.authorization.is_none() =>
                {
                    options.authorization = Some((current.to_str()?, target.to_str()?));
                    rest
                }
                _ => return None,
            };
        }
        if options.agent_channel.is_some() != options.agent_uid.is_some() {
            return None;
        }
        Some(options)
    }
}

struct State<'a> {
    path: &'a Path,
    directory: File,
    _lock: File,
    owner: u32,
}

impl<'a> State<'a> {
    fn lock(path: &'a Path, owner: u32) -> Result<Self, String> {
        match DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("Update state directory: {error}")),
        }
        let directory = File::from(
            open(path, INPUT_FLAGS | OFlags::DIRECTORY, Mode::empty())
                .map_err(|error| format!("Update state directory: {error}"))?,
        );
        require_private(&directory, owner, 0o700)?;
        let lock = File::from(
            openat(
                &directory,
                LOCK,
                OFlags::RDWR
                    | OFlags::CREATE
                    | OFlags::NOFOLLOW
                    | OFlags::NONBLOCK
                    | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|error| format!("Update lock: {error}"))?,
        );
        require_private(&lock, owner, 0o600)?;
        if !lock
            .metadata()
            .map_err(|error| error.to_string())?
            .is_file()
        {
            return Err("Update lock is not a regular file.".into());
        }
        flock(&lock, FlockOperation::NonBlockingLockExclusive)
            .map_err(|error| format!("Cannot acquire the update lock: {error}"))?;
        Ok(Self {
            path,
            directory,
            _lock: lock,
            owner,
        })
    }

    fn private_file(&self, name: &str) -> Result<Option<File>, String> {
        match openat(&self.directory, name, INPUT_FLAGS, Mode::empty()) {
            Ok(descriptor) => {
                let (file, _) = regular_file(descriptor)
                    .map_err(|error| format!("Update state {name}: {error}"))?;
                require_private(&file, self.owner, 0o600)?;
                Ok(Some(file))
            }
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(format!("Update state {name}: {error}")),
        }
    }

    fn installed(&self) -> Result<Option<LocalReceipt>, String> {
        self.private_file(INSTALLED)?
            .map(|file| LocalReceipt::read_descriptor(file.into()))
            .transpose()
            .map_err(|error| format!("Installed receipt: {error}"))
    }

    fn pending(&self) -> Result<Option<Pending>, String> {
        self.private_file(PENDING)?
            .map(|file| -> io::Result<Pending> {
                serde_json::from_slice(&read_bounded(file, MAX_PENDING_BYTES)?)
                    .map_err(io::Error::from)
            })
            .transpose()
            .map_err(|error| format!("Pending update: {error}"))
    }

    fn save(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let write = || -> io::Result<()> {
            let mut file = NamedTempFile::new_in(self.path)?;
            file.write_all(bytes)?;
            file.as_file().sync_all()?;
            file.persist(self.path.join(name))?;
            self.directory.sync_all()
        };
        write().map_err(|error| format!("Cannot store {name}: {error}"))
    }

    fn clear_pending(&self) -> Result<(), String> {
        fs::remove_file(self.path.join(PENDING))
            .and_then(|()| self.directory.sync_all())
            .map_err(|error| format!("Cannot clear pending update: {error}"))
    }
}

fn require_private(file: &File, owner: u32, mode: u32) -> Result<(), String> {
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if metadata.uid() != owner || metadata.mode() & 0o777 != mode {
        return Err("The update state has unexpected ownership or permissions.".into());
    }
    Ok(())
}

fn read_bounded(file: File, maximum: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(maximum + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum {
        return Err(io::Error::other("file exceeds the supported size"));
    }
    Ok(bytes)
}

fn sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn absolute_path(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn directory_at(path: &Path, protected_owner: Option<u32>) -> io::Result<OwnedFd> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::Error::other("expected an absolute path"));
    }
    let flags = INPUT_FLAGS | OFlags::DIRECTORY;
    let mut directory = open("/", flags, Mode::empty())?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(io::Error::other("path contains a parent component"));
        };
        directory = openat(&directory, name, flags, Mode::empty())?;
        if let Some(owner) = protected_owner {
            let metadata = fstat(&directory)?;
            // A root-owned sticky ancestor such as /tmp protects its root-owned
            // entries against replacement by other users.
            if (metadata.st_uid != 0 && metadata.st_uid != owner)
                || (metadata.st_mode & 0o022 != 0
                    && !(metadata.st_uid == 0 && metadata.st_mode & 0o1000 != 0))
            {
                return Err(io::Error::other(
                    "source directory can be modified by a third party",
                ));
            }
        }
    }
    Ok(directory)
}

fn parent_of(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other("expected a file path"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Admission {
    channel: UpdateChannel,
    receipt_sha256: String,
}

fn admitted_candidate(
    options: &ApplyOptions<'_>,
    owner: u32,
) -> Result<(LocalReceipt, OwnedFd), String> {
    let admit = || -> io::Result<(LocalReceipt, OwnedFd)> {
        let receipt = absolute_path(options.candidate)?;
        let parent = directory_at(parent_of(&receipt)?, Some(owner))?;
        let descriptor = openat(
            &parent,
            receipt
                .file_name()
                .ok_or_else(|| io::Error::other("expected a receipt filename"))?,
            INPUT_FLAGS,
            Mode::empty(),
        )?;
        let receipt_metadata = fstat(&descriptor)?;
        if receipt_metadata.st_uid != owner || receipt_metadata.st_mode & 0o022 != 0 {
            return Err(io::Error::other(
                "candidate receipt can be modified by a third party",
            ));
        }
        let candidate = LocalReceipt::read_descriptor(descriptor)?;
        if let Some(expected) = options.qualified_receipt_sha256
            && expected != candidate.sha256
        {
            return Err(io::Error::other(
                "candidate receipt does not match the operator's SHA-256",
            ));
        }
        match openat(&parent, ADMISSION, INPUT_FLAGS, Mode::empty()) {
            Ok(descriptor) => {
                let metadata = fstat(&parent)?;
                if metadata.st_uid != owner || metadata.st_mode & 0o777 != 0o700 {
                    return Err(io::Error::other("admission directory must be private"));
                }
                let (file, _) = regular_file(descriptor)?;
                require_private(&file, owner, 0o600).map_err(io::Error::other)?;
                let admission: Admission = serde_json::from_slice(&read_bounded(file, 1024)?)?;
                if admission.channel != options.channel
                    || !sha256(&admission.receipt_sha256)
                    || admission.receipt_sha256 != candidate.sha256
                {
                    return Err(io::Error::other(
                        "admission does not match the channel and receipt",
                    ));
                }
            }
            Err(Errno::NOENT) if options.qualified_receipt_sha256.is_some() => {}
            Err(Errno::NOENT) => {
                return Err(io::Error::other(
                    "expected admission.json or an explicit qualified receipt SHA-256",
                ));
            }
            Err(error) => return Err(error.into()),
        }
        let archives = directory_at(&absolute_path(options.debian_dir)?, Some(owner))?;
        let archives_metadata = fstat(&archives)?;
        if archives_metadata.st_uid != owner || archives_metadata.st_mode & 0o022 != 0 {
            return Err(io::Error::other(
                "Debian archive directory can be modified by a third party",
            ));
        }
        Ok((candidate, archives))
    };
    admit().map_err(|error| format!("Candidate source: {error}"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
enum Package {
    #[serde(rename = "display-control")]
    Base,
    #[serde(rename = "display-control-client")]
    Client,
    #[serde(rename = "display-control-server")]
    Server,
}

impl Package {
    const ALL: [Self; 3] = [Self::Base, Self::Client, Self::Server];

    fn name(self) -> &'static str {
        match self {
            Self::Base => "display-control",
            Self::Client => "display-control-client",
            Self::Server => "display-control-server",
        }
    }

    fn architecture(self) -> &'static str {
        match self {
            Self::Base | Self::Client => "amd64",
            Self::Server => "all",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstalledPackage {
    package: Package,
    version: String,
    configured: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sidecar {
    channel: UpdateChannel,
}

fn channel_file(path: &Path) -> io::Result<File> {
    let parent = directory_at(parent_of(path)?, None)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("expected a channel filename"))?;
    let (file, _) = regular_file(openat(&parent, name, INPUT_FLAGS, Mode::empty())?)?;
    Ok(file)
}

fn read_channel(path: &Path, agent_uid: u32) -> Result<UpdateChannel, String> {
    let read = || -> io::Result<Sidecar> {
        let file = channel_file(path)?;
        let before = file.metadata()?;
        require_private(&file, agent_uid, 0o600).map_err(io::Error::other)?;
        let bytes = read_bounded(file.try_clone()?, MAX_SIDECAR_BYTES)?;
        let after = file.metadata()?;
        let entry = channel_file(path)?.metadata()?;
        if !unchanged(&before, &after)? || !unchanged(&after, &entry)? {
            return Err(io::Error::other("channel file changed while it was read"));
        }
        if !after
            .modified()?
            .elapsed()
            .is_ok_and(|age| age <= SIDECAR_LIFETIME)
        {
            return Err(io::Error::other("channel file is stale or future-dated"));
        }
        serde_json::from_slice(&bytes).map_err(io::Error::from)
    };
    read()
        .map(|sidecar| sidecar.channel)
        .map_err(|error| format!("Agent channel: {error}"))
}

fn unchanged(first: &Metadata, second: &Metadata) -> io::Result<bool> {
    Ok(second.is_file()
        && first.dev() == second.dev()
        && first.ino() == second.ino()
        && first.len() == second.len()
        && first.modified()? == second.modified()?
        && first.ctime() == second.ctime()
        && first.ctime_nsec() == second.ctime_nsec())
}

fn validate_channel(
    options: &ApplyOptions<'_>,
    installed: &[InstalledPackage],
) -> Result<(), String> {
    let has = |role| installed.iter().any(|entry| entry.package == role);
    if has(Package::Server) && options.channel != UpdateChannel::Stable {
        return Err("An installation with the server role requires a stable candidate.".into());
    }
    match (
        has(Package::Client),
        options.agent_channel,
        options.agent_uid,
    ) {
        (true, Some(path), Some(uid)) if read_channel(path, uid)? == options.channel => Ok(()),
        (true, Some(_), Some(_)) => {
            Err("The candidate channel differs from the current agent channel.".into())
        }
        (true, _, _) => Err("The client role requires --agent-channel and --agent-uid.".into()),
        (false, None, None) => Ok(()),
        (false, _, _) => {
            Err("A server-only installation uses stable without agent options.".into())
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    installation_id: String,
    channel: UpdateChannel,
    previous_receipt_sha256: Option<String>,
    candidate_receipt_sha256: String,
    previous: Vec<InstalledPackage>,
}

impl Pending {
    fn previous_for<'a>(
        &'a self,
        options: &ApplyOptions<'_>,
        receipt: Option<&LocalReceipt>,
        candidate: &LocalReceipt,
        actual: &[InstalledPackage],
    ) -> Result<&'a [InstalledPackage], String> {
        let target_version = &candidate.parsed.debian().version;
        if self.installation_id != options.installation_id
            || self.channel != options.channel
            || self.previous_receipt_sha256.as_deref() != receipt.map(|r| r.sha256.as_str())
            || self.candidate_receipt_sha256 != candidate.sha256
            || self.previous.len() != actual.len()
            || !self.previous.iter().zip(actual).all(|(previous, actual)| {
                previous.package == actual.package
                    && (previous.version == actual.version || actual.version == *target_version)
            })
        {
            return Err(
                "A different update is pending, or the installed packages changed outside it."
                    .into(),
            );
        }
        Ok(&self.previous)
    }
}

fn installed_matches(packages: &[InstalledPackage], version: &str) -> bool {
    !packages.is_empty()
        && packages
            .iter()
            .all(|package| package.configured && package.version == version)
}

fn execute(
    state: &State<'_>,
    debian: &impl Debian,
    options: &ApplyOptions<'_>,
) -> Result<String, String> {
    let (candidate, archives) = admitted_candidate(options, state.owner)?;
    let receipt = state.installed()?;
    let actual = debian.installed()?;
    if !actual.iter().any(|entry| entry.package == Package::Base) || actual.len() < 2 {
        return Err(
            "Apply requires the installed base package and at least one installed role.".into(),
        );
    }
    let installed_hash = receipt.as_ref().map(|receipt| receipt.sha256.as_str());
    let mut pending = state.pending()?;
    if let Some(interrupted) = &pending
        && let Some(installed) = &receipt
        && interrupted.candidate_receipt_sha256 == installed.sha256
        && installed_matches(&actual, &installed.parsed.debian().version)
        && interrupted
            .previous
            .iter()
            .map(|item| item.package)
            .eq(actual.iter().map(|item| item.package))
    {
        if !options.dry_run {
            state.clear_pending()?;
        }
        pending = None;
    }
    let previous = pending.as_ref().map_or(Ok(actual.as_slice()), |pending| {
        pending.previous_for(options, receipt.as_ref(), &candidate, &actual)
    })?;
    if !previous.iter().all(|package| package.configured) {
        return Err("A Display Control package is not fully configured.".into());
    }

    let target_version = &candidate.parsed.debian().version;
    let finalize = pending.is_some() && installed_matches(&actual, target_version);
    if !finalize && let Err(error) = validate_channel(options, &actual) {
        return Err(if pending.is_some() {
            format!(
                "{error} The partial update stays pending until its channel is selected again or Debian is repaired by the operator."
            )
        } else {
            error
        });
    }
    let authorization = options.authorization.and_then(|(current, target)| {
        let receipt = receipt.as_ref()?;
        (current == receipt.sha256 && target == candidate.sha256).then_some(VerifiedDowngrade {
            installation_id: options.installation_id,
            installed: &receipt.parsed,
            target: &candidate.parsed,
        })
    });
    if !finalize && options.authorization.is_some() && authorization.is_none() {
        return Err("Downgrade authorization does not match the two original receipts.".into());
    }
    let decision = if finalize {
        Decision::Finalize
    } else if let Some(installed) = &receipt {
        if !installed_matches(previous, &installed.parsed.debian().version) {
            return Err("The installed Debian versions do not match the installed receipt.".into());
        }
        match decide_installation(
            options.installation_id,
            Some(&installed.parsed),
            &candidate.parsed,
            authorization.as_ref(),
        )
        .map_err(|error| error.to_string())?
        {
            InstallDecision::Install => Decision::Install,
            InstallDecision::AlreadyInstalled => Decision::Keep,
        }
    } else {
        // A pre-receipt installation has a Debian version but no channel ordinal.
        // It can adopt a qualified candidate only through an actual upgrade.
        for package in previous {
            if debian.compare_versions(target_version, &package.version)? != Ordering::Greater {
                return Err("Without an installed receipt the candidate must be newer than every installed Display Control package.".into());
            }
        }
        Decision::Install
    };
    if decision == Decision::Install && installed_matches(previous, target_version) {
        return Err("A different receipt must identify a different Debian version.".into());
    }
    let mut downgrade = false;
    for package in &actual {
        if debian.compare_versions(target_version, &package.version)? == Ordering::Less {
            if authorization.is_none() {
                return Err("Debian package downgrade requires the two original receipts.".into());
            }
            downgrade = true;
        }
    }

    let staging = Builder::new()
        .prefix("candidate-")
        .tempdir_in(state.path)
        .map_err(|error| format!("Private candidate staging: {error}"))?;
    checked_archives(
        &archives,
        candidate.parsed.debian(),
        Some(staging.path()),
        Some(state.owner),
    )?;
    let selected = actual
        .iter()
        .map(|package| {
            let role = package.package;
            let archive = staging.path().join(format!(
                "{}_{target_version}_{}.deb",
                role.name(),
                role.architecture()
            ));
            debian.check_archive(&archive, role, target_version)?;
            Ok((role, archive))
        })
        .collect::<Result<Vec<_>, String>>()?;

    let apply = !options.dry_run && decision == Decision::Install;
    if apply {
        debian.check_transaction(&selected, downgrade)?;
    }
    if debian.installed()? != actual {
        return Err("The installed packages changed while the candidate was verified.".into());
    }
    if !finalize {
        validate_channel(options, &actual)?;
    }
    let mut after = actual.clone();
    if apply {
        let new_pending = pending.is_none();
        if new_pending {
            let entry = Pending {
                installation_id: options.installation_id.to_owned(),
                channel: options.channel,
                previous_receipt_sha256: installed_hash.map(str::to_owned),
                candidate_receipt_sha256: candidate.sha256.clone(),
                previous: actual.clone(),
            };
            let bytes = serde_json::to_vec(&entry).map_err(|error| error.to_string())?;
            state.save(PENDING, &bytes)?;
        }
        // Reread the agent-owned file after staging, immediately before apt.
        if let Err(error) = validate_channel(options, &actual) {
            if new_pending {
                state.clear_pending()?;
            }
            return Err(error);
        }
        debian.install(&selected, downgrade)?;
        after = debian.installed()?;
        if !installed_matches(&after, target_version)
            || !after
                .iter()
                .map(|entry| entry.package)
                .eq(actual.iter().map(|entry| entry.package))
        {
            return Err("Debian installation completed with unexpected roles or versions.".into());
        }
    }
    let record_candidate = apply || (finalize && !options.dry_run);
    if record_candidate {
        state.save(INSTALLED, &candidate.bytes)?;
        state.clear_pending()?;
    }
    let installed_after = if record_candidate {
        Some(&candidate)
    } else {
        receipt.as_ref()
    };

    serde_json::to_string_pretty(&serde_json::json!({
        "dry_run": options.dry_run,
        "installation_id": options.installation_id,
        "channel": options.channel,
        "decision": decision,
        "installed_before": receipt.as_ref().map(LocalReceipt::identity),
        "installed_after": installed_after.map(LocalReceipt::identity),
        "candidate": candidate.identity(),
        "packages": selected.iter().map(|(role, _)| role.name()).collect::<Vec<_>>(),
        "packages_before": previous,
        "packages_after": after,
    }))
    .map_err(|error| error.to_string())
}

trait Debian {
    fn installed(&self) -> Result<Vec<InstalledPackage>, String>;
    fn compare_versions(&self, candidate: &str, current: &str) -> Result<Ordering, String>;
    fn check_archive(&self, path: &Path, role: Package, version: &str) -> Result<(), String>;
    fn check_transaction(
        &self,
        selected: &[(Package, PathBuf)],
        downgrade: bool,
    ) -> Result<(), String>;
    fn install(&self, selected: &[(Package, PathBuf)], downgrade: bool) -> Result<(), String>;
}

struct SystemDebian;

fn system_command(executable: &str) -> Command {
    let mut command = Command::new(executable);
    command
        .env_clear()
        .env("PATH", SYSTEM_PATH)
        .env("LC_ALL", "C")
        .env("HOME", "/root")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .stdin(Stdio::null());
    command
}

impl Debian for SystemDebian {
    fn installed(&self) -> Result<Vec<InstalledPackage>, String> {
        let mut packages = Vec::with_capacity(Package::ALL.len());
        for package in Package::ALL {
            let result = system_command("/usr/bin/dpkg-query")
                .args([
                    "--show",
                    "--showformat=${db:Status-Status}\\t${Version}\\t${Architecture}\\n",
                    "--",
                    package.name(),
                ])
                .output()
                .map_err(|error| format!("dpkg-query: {error}"))?;
            if result.status.code() == Some(1) && result.stdout.is_empty() {
                continue;
            }
            if !result.status.success() {
                return Err(format!("dpkg-query failed for {}.", package.name()));
            }
            let output = std::str::from_utf8(&result.stdout)
                .map_err(|_| "dpkg-query returned an invalid package record.".to_owned())?;
            if let Some(entry) = parse_installed(package, output)? {
                packages.push(entry);
            }
        }
        Ok(packages)
    }

    fn compare_versions(&self, candidate: &str, current: &str) -> Result<Ordering, String> {
        for (relation, ordering) in [("lt", Ordering::Less), ("eq", Ordering::Equal)] {
            let result = system_command("/usr/bin/dpkg")
                .args(["--compare-versions", candidate, relation, current])
                .output()
                .map_err(|error| format!("dpkg version comparison: {error}"))?;
            match result.status.code() {
                Some(0) if result.stderr.is_empty() => return Ok(ordering),
                Some(1) if result.stderr.is_empty() => {}
                _ => return Err("dpkg could not compare the Debian package versions.".into()),
            }
        }
        Ok(Ordering::Greater)
    }

    fn check_archive(&self, path: &Path, role: Package, version: &str) -> Result<(), String> {
        let output = system_command("/usr/bin/dpkg-deb")
            .args([
                "--showformat=${Package}\\t${Version}\\t${Architecture}\\n",
                "--show",
                "--",
            ])
            .arg(path)
            .output()
            .map_err(|error| format!("dpkg-deb: {error}"))?;
        let expected = format!("{}\t{version}\t{}\n", role.name(), role.architecture());
        if !output.status.success() || output.stdout.as_slice() != expected.as_bytes() {
            return Err(format!(
                "Unexpected Debian metadata in the archive for {}.",
                role.name()
            ));
        }
        Ok(())
    }

    fn check_transaction(
        &self,
        selected: &[(Package, PathBuf)],
        downgrade: bool,
    ) -> Result<(), String> {
        let result = apt_command(selected, downgrade, true)
            .output()
            .map_err(|error| format!("APT simulation: {error}"))?;
        if !result.status.success() {
            let reason = String::from_utf8_lossy(&result.stderr);
            return Err(format!(
                "APT rejected the selected package set: {}",
                reason.trim()
            ));
        }
        let output = std::str::from_utf8(&result.stdout)
            .map_err(|_| "APT returned a malformed simulation.".to_owned())?;
        check_simulation(output, selected)
    }

    fn install(&self, selected: &[(Package, PathBuf)], downgrade: bool) -> Result<(), String> {
        let logs = dup(io::stderr()).map_err(|error| format!("APT output: {error}"))?;
        let status = apt_command(selected, downgrade, false)
            .stdout(Stdio::from(logs))
            .stderr(Stdio::inherit())
            .status()
            .map_err(|error| format!("APT installation: {error}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!(
                "APT failed ({status}). The same admitted candidate can resume the pending update."
            ))
        }
    }
}

fn parse_installed(package: Package, output: &str) -> Result<Option<InstalledPackage>, String> {
    let line = output
        .strip_suffix('\n')
        .ok_or_else(|| "dpkg-query returned a malformed package record.".to_owned())?;
    let fields = line.split('\t').collect::<Vec<_>>();
    let [status, version, architecture] = fields.as_slice() else {
        return Err("dpkg-query returned a malformed package record.".into());
    };
    if matches!(*status, "not-installed" | "config-files") {
        return Ok(None);
    }
    if !matches!(
        *status,
        "installed"
            | "unpacked"
            | "half-installed"
            | "half-configured"
            | "triggers-awaited"
            | "triggers-pending"
    ) || version.is_empty()
        || version.contains('\n')
        || *architecture != package.architecture()
    {
        return Err(format!(
            "Unexpected installed package metadata for {}.",
            package.name()
        ));
    }
    Ok(Some(InstalledPackage {
        package,
        version: (*version).to_owned(),
        configured: *status == "installed",
    }))
}

fn apt_command(selected: &[(Package, PathBuf)], downgrade: bool, simulate: bool) -> Command {
    let mut command = system_command("/usr/bin/apt-get");
    command.args([
        "--assume-yes",
        "--no-remove",
        "--no-install-recommends",
        "--reinstall",
        "-o",
        "Dpkg::Options::=--force-confold",
    ]);
    if downgrade {
        command.arg("--allow-downgrades");
    }
    if simulate {
        command.arg("--simulate");
    }
    command
        .arg("install")
        .args(selected.iter().map(|(_, path)| path));
    command
}

fn check_simulation(output: &str, selected: &[(Package, PathBuf)]) -> Result<(), String> {
    for line in output.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("Remv") => {
                return Err("APT must not remove packages during a Display Control update.".into());
            }
            Some("Inst" | "Conf") => {
                let name = words
                    .next()
                    .unwrap_or_default()
                    .split(':')
                    .next()
                    .unwrap_or_default();
                if Package::ALL.iter().any(|role| role.name() == name)
                    && !selected.iter().any(|(role, _)| role.name() == name)
                {
                    return Err(format!(
                        "APT tried to change an unselected Display Control role: {name}."
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::fs::FileTimes;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::SystemTime;

    use super::*;
    use crate::operator::update::tests::{Fixture, fixture};

    const LEGACY: &str = "0.8.3~beta1-1";
    const NEW: &str = "0.8.3~beta1+ci4-1";

    struct FakeDebian {
        packages: RefCell<Vec<InstalledPackage>>,
        simulations: Cell<usize>,
        installs: Cell<usize>,
        interrupt: Cell<bool>,
        change_sidecar: Option<PathBuf>,
    }

    impl FakeDebian {
        fn new(roles: &[Package], version: &str) -> Self {
            Self {
                packages: RefCell::new(
                    roles
                        .iter()
                        .map(|package| InstalledPackage {
                            package: *package,
                            version: version.into(),
                            configured: true,
                        })
                        .collect(),
                ),
                simulations: Cell::new(0),
                installs: Cell::new(0),
                interrupt: Cell::new(false),
                change_sidecar: None,
            }
        }
    }

    impl Debian for FakeDebian {
        fn installed(&self) -> Result<Vec<InstalledPackage>, String> {
            Ok(self.packages.borrow().clone())
        }

        fn compare_versions(&self, candidate: &str, current: &str) -> Result<Ordering, String> {
            let fixture_number = |version: &str| {
                version
                    .split_once("+ci")
                    .and_then(|(_, suffix)| suffix.split_once('-'))
                    .map_or(0, |(number, _)| number.parse::<u64>().unwrap())
            };
            Ok(fixture_number(candidate).cmp(&fixture_number(current)))
        }

        fn check_archive(&self, path: &Path, role: Package, version: &str) -> Result<(), String> {
            let file = format!("{}_{version}_{}.deb", role.name(), role.architecture());
            assert_eq!(path.file_name().unwrap(), file.as_str());
            assert!(fs::read(path).unwrap().starts_with(b"Fictional package"));
            Ok(())
        }

        fn check_transaction(
            &self,
            selected: &[(Package, PathBuf)],
            _downgrade: bool,
        ) -> Result<(), String> {
            self.simulations.set(self.simulations.get() + 1);
            assert!(
                selected.iter().map(|(role, _)| *role).eq(self
                    .packages
                    .borrow()
                    .iter()
                    .map(|entry| entry.package))
            );
            if let Some(path) = &self.change_sidecar {
                fs::write(path, br#"{"channel":"stable"}"#).unwrap();
            }
            Ok(())
        }

        fn install(&self, selected: &[(Package, PathBuf)], _downgrade: bool) -> Result<(), String> {
            self.installs.set(self.installs.get() + 1);
            for package in self.packages.borrow_mut().iter_mut() {
                let path = &selected
                    .iter()
                    .find(|(role, _)| *role == package.package)
                    .unwrap()
                    .1;
                let file = path.file_name().unwrap().to_str().unwrap();
                let version = file.split('_').nth(1).unwrap();
                package.version = version.into();
                if self.interrupt.replace(false) {
                    package.configured = false;
                    return Err("interrupted fixture".into());
                }
                package.configured = true;
            }
            Ok(())
        }
    }

    fn options(candidate: &Fixture) -> ApplyOptions<'_> {
        ApplyOptions {
            installation_id: "fixture-node",
            channel: UpdateChannel::Stable,
            candidate: &candidate.receipt,
            debian_dir: &candidate.debian,
            agent_channel: None,
            agent_uid: None,
            qualified_receipt_sha256: Some(&candidate.receipt_sha256),
            authorization: None,
            dry_run: false,
        }
    }

    #[test]
    fn dry_run_adopts_no_receipt_and_apply_upgrades_only_the_installed_roles() {
        let directory = tempfile::tempdir().unwrap();
        let state_directory = directory.path().join("state");
        let state = State::lock(&state_directory, geteuid().as_raw()).unwrap();
        let candidate = fixture(directory.path(), 4, "candidate");
        let mut options = options(&candidate);
        let backend = FakeDebian::new(&[Package::Base, Package::Server], LEGACY);

        options.dry_run = true;
        let same_version = FakeDebian::new(&[Package::Base, Package::Server], NEW);
        assert!(
            execute(&state, &same_version, &options)
                .unwrap_err()
                .contains("must be newer")
        );
        let report: serde_json::Value =
            serde_json::from_str(&execute(&state, &backend, &options).unwrap()).unwrap();
        assert_eq!(report["dry_run"], true);
        assert_eq!(report["decision"], "install");
        assert_eq!(
            report["packages"],
            serde_json::json!(["display-control", "display-control-server"])
        );
        assert_eq!(backend.simulations.get(), 0);
        assert_eq!(backend.installs.get(), 0);
        assert!(state.installed().unwrap().is_none());
        assert!(state.pending().unwrap().is_none());

        options.dry_run = false;
        execute(&state, &backend, &options).unwrap();
        assert!(installed_matches(&backend.installed().unwrap(), NEW));
        assert_eq!(
            state.installed().unwrap().unwrap().bytes,
            fs::read(&candidate.receipt).unwrap()
        );
        assert!(state.pending().unwrap().is_none());
        let report: serde_json::Value =
            serde_json::from_str(&execute(&state, &backend, &options).unwrap()).unwrap();
        assert_eq!(report["decision"], "keep");
        assert_eq!(backend.installs.get(), 1);
    }

    #[test]
    fn apply_downgrade_requires_the_original_receipt_pair() {
        let directory = tempfile::tempdir().unwrap();
        let state_directory = directory.path().join("state");
        let state = State::lock(&state_directory, geteuid().as_raw()).unwrap();
        let initial = fixture(directory.path(), 4, "installed");
        let earlier = fixture(directory.path(), 3, "candidate");
        state
            .save(INSTALLED, &fs::read(&initial.receipt).unwrap())
            .unwrap();
        let backend = FakeDebian::new(&[Package::Base, Package::Server], NEW);
        let mut options = options(&earlier);
        assert!(execute(&state, &backend, &options).is_err());
        options.authorization =
            Some((initial.receipt_sha256.as_str(), "unrelated-fixture-receipt"));
        assert!(execute(&state, &backend, &options).is_err());
        assert_eq!(backend.installs.get(), 0);
        options.authorization = Some((
            initial.receipt_sha256.as_str(),
            earlier.receipt_sha256.as_str(),
        ));
        execute(&state, &backend, &options).unwrap();
        assert_eq!(backend.installs.get(), 1);
        assert_eq!(
            state.installed().unwrap().unwrap().sha256,
            earlier.receipt_sha256
        );
    }

    #[test]
    fn the_same_candidate_resumes_a_partial_install_and_preserves_receipt_until_success() {
        let directory = tempfile::tempdir().unwrap();
        let state_directory = directory.path().join("state");
        let state = State::lock(&state_directory, geteuid().as_raw()).unwrap();
        let candidate = fixture(directory.path(), 4, "candidate");
        let another = fixture(directory.path(), 5, "other");
        let backend = FakeDebian::new(&[Package::Base, Package::Server], LEGACY);
        backend.interrupt.set(true);
        assert!(execute(&state, &backend, &options(&candidate)).is_err());
        assert!(state.installed().unwrap().is_none());
        assert_eq!(
            state.pending().unwrap().unwrap().candidate_receipt_sha256,
            candidate.receipt_sha256
        );
        assert!(execute(&state, &backend, &options(&another)).is_err());
        assert_eq!(backend.installs.get(), 1);
        execute(&state, &backend, &options(&candidate)).unwrap();
        assert_eq!(backend.installs.get(), 2);
        assert!(state.pending().unwrap().is_none());
        assert_eq!(
            state.installed().unwrap().unwrap().sha256,
            candidate.receipt_sha256
        );
    }

    #[test]
    fn the_agent_channel_is_checked_again_after_the_apt_simulation() {
        let directory = tempfile::tempdir().unwrap();
        let state_directory = directory.path().join("state");
        let state = State::lock(&state_directory, geteuid().as_raw()).unwrap();
        let sidecar = directory.path().join("update-channel.json");
        fs::write(&sidecar, br#"{"channel":"test"}"#).unwrap();
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o600)).unwrap();
        let candidate = fixture(directory.path(), 4, "candidate");
        let mut options = options(&candidate);
        options.channel = UpdateChannel::Test;
        options.agent_channel = Some(&sidecar);
        options.agent_uid = Some(geteuid().as_raw());
        let mut backend = FakeDebian::new(&[Package::Base, Package::Client], LEGACY);
        backend.change_sidecar = Some(sidecar.clone());
        assert!(
            execute(&state, &backend, &options)
                .unwrap_err()
                .contains("differs")
        );
        assert_eq!(backend.simulations.get(), 1);
        assert_eq!(backend.installs.get(), 0);
        assert!(state.pending().unwrap().is_none());

        let stale = SystemTime::now() - Duration::from_secs(60);
        File::open(&sidecar)
            .unwrap()
            .set_times(FileTimes::new().set_modified(stale))
            .unwrap();
        assert!(
            read_channel(&sidecar, geteuid().as_raw())
                .unwrap_err()
                .contains("stale")
        );
    }

    #[test]
    fn normal_apply_requires_an_admission_matching_the_selected_channel() {
        let directory = Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let state_directory = directory.path().join("state");
        let uid = geteuid().as_raw();
        let state = State::lock(&state_directory, uid).unwrap();
        let candidate = fixture(directory.path(), 4, "candidate");
        let backend = FakeDebian::new(&[Package::Base, Package::Server], LEGACY);
        let mut options = options(&candidate);
        options.qualified_receipt_sha256 = None;
        options.dry_run = true;
        assert!(
            execute(&state, &backend, &options)
                .unwrap_err()
                .contains("expected admission")
        );
        let file = directory.path().join(ADMISSION);
        let admission = |channel: &str| {
            serde_json::json!({
                "channel": channel,
                "receipt_sha256": candidate.receipt_sha256,
            })
        };
        fs::write(&file, serde_json::to_vec(&admission("test")).unwrap()).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let error = execute(&state, &backend, &options).unwrap_err();
        assert!(error.contains("does not match"), "{error}");
        options.qualified_receipt_sha256 = Some(&candidate.receipt_sha256);
        let error = execute(&state, &backend, &options).unwrap_err();
        assert!(error.contains("does not match"), "{error}");
        options.qualified_receipt_sha256 = None;
        fs::write(&file, serde_json::to_vec(&admission("stable")).unwrap()).unwrap();
        execute(&state, &backend, &options).unwrap();
        fs::set_permissions(&candidate.debian, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(
            execute(&state, &backend, &options)
                .unwrap_err()
                .contains("modified by a third party")
        );
    }

    #[test]
    fn a_channel_file_must_belong_to_the_expected_uid_and_have_no_symlink_components() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("agent");
        fs::create_dir(&data).unwrap();
        let sidecar = data.join("update-channel.json");
        let uid = geteuid().as_raw();
        fs::write(&sidecar, br#"{"channel":"stable"}"#).unwrap();
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_channel(&sidecar, uid).unwrap(), UpdateChannel::Stable);
        assert!(read_channel(&sidecar, uid.wrapping_add(1)).is_err());
        let alias = directory.path().join("alias");
        symlink(&data, &alias).unwrap();
        assert!(read_channel(&alias.join("update-channel.json"), uid).is_err());
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_channel(&sidecar, uid).is_err());
    }

    #[test]
    fn a_completed_pending_transaction_can_record_its_receipt_after_channel_revocation() {
        let directory = tempfile::tempdir().unwrap();
        let state_directory = directory.path().join("state");
        let uid = geteuid().as_raw();
        let state = State::lock(&state_directory, uid).unwrap();
        let candidate = fixture(directory.path(), 4, "candidate");
        let sidecar = directory.path().join("update-channel.json");
        fs::write(&sidecar, br#"{"channel":"stable"}"#).unwrap();
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o600)).unwrap();
        let roles = [Package::Base, Package::Client];
        let mut options = options(&candidate);
        options.channel = UpdateChannel::Test;
        options.agent_channel = Some(&sidecar);
        options.agent_uid = Some(uid);
        let pending = Pending {
            installation_id: options.installation_id.into(),
            channel: options.channel,
            previous_receipt_sha256: None,
            candidate_receipt_sha256: candidate.receipt_sha256.clone(),
            previous: FakeDebian::new(&roles, LEGACY).installed().unwrap(),
        };
        state
            .save(PENDING, &serde_json::to_vec(&pending).unwrap())
            .unwrap();
        let backend = FakeDebian::new(&roles, NEW);
        backend.packages.borrow_mut()[1].configured = false;
        assert!(
            execute(&state, &backend, &options)
                .unwrap_err()
                .contains("stays pending")
        );
        assert!(state.installed().unwrap().is_none());
        backend.packages.borrow_mut()[1].configured = true;
        let report: serde_json::Value =
            serde_json::from_str(&execute(&state, &backend, &options).unwrap()).unwrap();
        assert_eq!(report["decision"], "finalize");
        assert_eq!(report["installed_before"], serde_json::Value::Null);
        assert_eq!(
            report["installed_after"]["receipt_sha256"],
            candidate.receipt_sha256
        );
        assert_eq!(report["packages_before"][0]["version"], LEGACY);
        assert_eq!(report["packages_after"][0]["version"], NEW);
        assert_eq!(backend.simulations.get(), 0);
        assert_eq!(backend.installs.get(), 0);
        assert!(state.pending().unwrap().is_none());
    }

    #[test]
    fn apt_simulation_refuses_an_additional_display_role_or_removal() {
        let roles = [
            (Package::Base, PathBuf::from("fixture-base")),
            (Package::Client, PathBuf::from("fixture-client")),
        ];
        assert!(
            check_simulation(
                "Inst libfixture (1)\nConf display-control-client (2)\n",
                &roles
            )
            .is_ok()
        );
        assert!(check_simulation("Inst display-control-server (2)\n", &roles).is_err());
        assert!(check_simulation("Remv libfixture [1]\n", &roles).is_err());
    }
}
