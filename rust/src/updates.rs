// SPDX-License-Identifier: AGPL-3.0-only

//! Pure update policy for a qualified candidate and the locally installed receipt.

use std::cmp::Ordering;

use serde::{Deserialize, Deserializer, Serialize, de};
use thiserror::Error;
use uuid::Uuid;

use crate::reader::protocol::MAX_SAFE_INTEGER;
use crate::storage::displays::UpdateChannel;

pub const UPDATE_PREFERENCE_CAPABILITY: &str = "agent.update.preference";

/// A control-plane preference for a single screen, independent of content state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdatePreference {
    pub channel: UpdateChannel,
    #[serde(deserialize_with = "preference_revision")]
    pub revision: i64,
}

impl UpdatePreference {
    pub fn valid_revision(revision: i64) -> bool {
        (0..=MAX_SAFE_INTEGER).contains(&revision)
    }
}

/// A channel preference within one controller database incarnation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedUpdatePreference {
    pub epoch: Uuid,
    pub channel: UpdateChannel,
    #[serde(deserialize_with = "preference_revision")]
    pub revision: i64,
}

impl ScopedUpdatePreference {
    pub fn preference(self) -> UpdatePreference {
        UpdatePreference {
            channel: self.channel,
            revision: self.revision,
        }
    }
}

fn preference_revision<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    let revision = i64::deserialize(deserializer)?;
    if UpdatePreference::valid_revision(revision) {
        Ok(revision)
    } else {
        Err(de::Error::custom("invalid preference revision"))
    }
}

const SOURCE_REPOSITORY: &str = "https://github.com/TWTCloud/Display-Control";
const MAX_ORDINAL: u64 = 999_999_999_999_999;
const MAX_JSON_INTEGER: u64 = (1_u64 << 53) - 1;

/// The complete v1 receipt emitted by the channel qualification script.
///
/// Deserialization verifies the receipt format and the exact identities it
/// contains. The caller must trust the receipt's provenance and verify the
/// actual image and archive bytes separately. Promotion uses the original
/// receipt bytes emitted by qualification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct CandidateReceipt(ReceiptData);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiptData {
    schema_version: u32,
    source_repository: String,
    source_commit: String,
    candidate_ordinal: u64,
    image: ImageReceipt,
    debian: DebianReceipt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageReceipt {
    pub platform: String,
    pub manifest_digest: String,
    pub config_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DebianReceipt {
    pub version: String,
    pub build_manifest_sha256: String,
    pub packages: [DebianArchive; 3],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DebianArchive {
    pub file: String,
    pub sha256: String,
    pub size: u64,
    pub architecture: String,
}

impl CandidateReceipt {
    pub fn source_commit(&self) -> &str {
        &self.0.source_commit
    }

    pub fn ordinal(&self) -> u64 {
        self.0.candidate_ordinal
    }

    pub fn image(&self) -> &ImageReceipt {
        &self.0.image
    }

    pub fn debian(&self) -> &DebianReceipt {
        &self.0.debian
    }
}

impl<'de> Deserialize<'de> for CandidateReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut receipt = ReceiptData::deserialize(deserializer)?;
        receipt
            .validate()
            .map_err(<D::Error as de::Error>::custom)?;
        // Package order is not part of artifact identity. Serialize in the
        // filename order used by the qualification script.
        receipt
            .debian
            .packages
            .sort_unstable_by(|left, right| left.file.cmp(&right.file));
        Ok(Self(receipt))
    }
}

impl ReceiptData {
    fn validate(&self) -> Result<(), &'static str> {
        if self.schema_version != 1 || self.source_repository != SOURCE_REPOSITORY {
            return Err("unsupported update receipt source or schema");
        }
        if !exact_hex(&self.source_commit, 40) {
            return Err("invalid source commit in update receipt");
        }
        if !(1..=MAX_ORDINAL).contains(&self.candidate_ordinal) {
            return Err("invalid candidate ordinal in update receipt");
        }
        if self.image.platform != "linux/amd64"
            || !oci_digest(&self.image.manifest_digest)
            || !oci_digest(&self.image.config_digest)
        {
            return Err("invalid image identity in update receipt");
        }
        self.debian.validate()
    }
}

impl DebianReceipt {
    fn validate(&self) -> Result<(), &'static str> {
        if self.version.len() > 128
            || !self
                .version
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
            || !self.version.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b':' | b'~' | b'-')
            })
        {
            return Err("invalid Debian version in update receipt");
        }
        if !exact_hex(&self.build_manifest_sha256, 64) {
            return Err("invalid Debian build manifest digest in update receipt");
        }
        for (name, architecture) in [
            ("display-control", "amd64"),
            ("display-control-client", "amd64"),
            ("display-control-server", "all"),
        ] {
            let file = format!("{name}_{}_{architecture}.deb", self.version);
            if !self.packages.iter().any(|archive| {
                archive.file == file
                    && archive.architecture == architecture
                    && exact_hex(&archive.sha256, 64)
                    && (1..=MAX_JSON_INTEGER).contains(&archive.size)
            }) {
                return Err("invalid Debian archive set in update receipt");
            }
        }
        Ok(())
    }
}

fn exact_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn oci_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|digest| exact_hex(digest, 64))
}

#[derive(Debug, PartialEq, Eq, Error)]
pub enum OfferBlocked {
    #[error("there are no screens bound to this installation")]
    NoScreens,
    #[error("the screens bound to this installation have different update channels")]
    MixedChannels,
}

/// Select the common channel for all screens bound to one agent binary.
pub fn agent_update_channel(
    channels: impl IntoIterator<Item = UpdateChannel>,
) -> Result<UpdateChannel, OfferBlocked> {
    let mut channels = channels.into_iter();
    let first = channels.next().ok_or(OfferBlocked::NoScreens)?;
    if channels.any(|channel| channel != first) {
        return Err(OfferBlocked::MixedChannels);
    }
    Ok(first)
}

/// Authorization supplied only after the authority has verified an explicit,
/// fresh grant for this installation and enforced any single-use requirement.
/// This type is deliberately not serializable or deserializable. Do not
/// construct it from remote fields or a channel preference.
pub struct VerifiedDowngrade<'a> {
    pub installation_id: &'a str,
    pub installed: &'a CandidateReceipt,
    pub target: &'a CandidateReceipt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallDecision {
    Install,
    AlreadyInstalled,
}

#[derive(Debug, PartialEq, Eq, Error)]
pub enum InstallBlocked {
    #[error("the installation identity is missing")]
    UnknownInstallation,
    #[error("the installed receipt is missing")]
    UnknownInstalledReceipt,
    #[error("the same candidate ordinal names different content")]
    OrdinalConflict,
    #[error("the older candidate lacks matching verified downgrade authorization")]
    DowngradeNotAuthorized,
}

/// Decide an update against the receipt of the actual local installation.
/// A missing installed receipt is unknown state. First installation uses a
/// separate provisioning path. This decision performs no installation.
pub fn decide_installation(
    installation_id: &str,
    installed: Option<&CandidateReceipt>,
    target: &CandidateReceipt,
    downgrade: Option<&VerifiedDowngrade<'_>>,
) -> Result<InstallDecision, InstallBlocked> {
    if installation_id.trim().is_empty() {
        return Err(InstallBlocked::UnknownInstallation);
    }
    let installed = installed.ok_or(InstallBlocked::UnknownInstalledReceipt)?;
    match target.ordinal().cmp(&installed.ordinal()) {
        Ordering::Greater => Ok(InstallDecision::Install),
        Ordering::Equal if target == installed => Ok(InstallDecision::AlreadyInstalled),
        Ordering::Equal => Err(InstallBlocked::OrdinalConflict),
        Ordering::Less
            if downgrade.is_some_and(|authorization| {
                authorization.installation_id == installation_id
                    && authorization.installed == installed
                    && authorization.target == target
            }) =>
        {
            Ok(InstallDecision::Install)
        }
        Ordering::Less => Err(InstallBlocked::DowngradeNotAuthorized),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn raw_receipt(ordinal: u64) -> Value {
        let version = format!("0.8.3~beta1+ci{ordinal}-1");
        let archive = |name: &str, architecture: &str, digest: &str| {
            json!({
                "file": format!("{name}_{version}_{architecture}.deb"),
                "architecture": architecture,
                "sha256": digest.repeat(64),
                "size": 917,
            })
        };
        json!({
            "schema_version": 1,
            "source_repository": SOURCE_REPOSITORY,
            "source_commit": format!("{ordinal:040x}"),
            "candidate_ordinal": ordinal,
            "image": {
                "platform": "linux/amd64",
                "manifest_digest": format!("sha256:{ordinal:064x}"),
                "config_digest": format!("sha256:{}", "a".repeat(64)),
            },
            "debian": {
                "version": version,
                "build_manifest_sha256": "b".repeat(64),
                "packages": [
                    archive("display-control", "amd64", "c"),
                    archive("display-control-client", "amd64", "d"),
                    archive("display-control-server", "all", "e"),
                ],
            },
        })
    }

    fn receipt(ordinal: u64) -> CandidateReceipt {
        serde_json::from_value(raw_receipt(ordinal)).unwrap()
    }

    fn different_bytes(ordinal: u64) -> CandidateReceipt {
        let mut raw = raw_receipt(ordinal);
        raw["debian"]["packages"][0]["sha256"] = json!("f".repeat(64));
        serde_json::from_value(raw).unwrap()
    }

    #[test]
    fn complete_qualification_receipt_round_trips() {
        let candidate = receipt(42);
        assert_eq!(candidate.source_commit(), format!("{:040x}", 42));
        assert_eq!(candidate.ordinal(), 42);
        assert_eq!(candidate.image().platform, "linux/amd64");
        assert_eq!(candidate.debian().packages.len(), 3);
        let serialized = serde_json::to_value(&candidate).unwrap();
        let mut reordered = serialized.clone();
        reordered["debian"]["packages"]
            .as_array_mut()
            .unwrap()
            .reverse();
        assert_eq!(
            serde_json::from_value::<CandidateReceipt>(reordered).unwrap(),
            candidate,
        );
        assert_eq!(
            serde_json::from_value::<CandidateReceipt>(serialized).unwrap(),
            candidate,
        );
    }

    #[test]
    fn receipt_rejects_malformed_or_ambiguous_identity() {
        for (field, invalid) in [
            ("schema_version", json!(2)),
            ("source_repository", json!("https://example.test/other")),
            ("source_commit", json!("abc123")),
            ("candidate_ordinal", json!(0)),
            ("candidate_ordinal", json!(MAX_ORDINAL + 1)),
            ("approval", json!(true)),
        ] {
            let mut raw = raw_receipt(42);
            raw[field] = invalid;
            assert!(serde_json::from_value::<CandidateReceipt>(raw).is_err());
        }
        for (field, invalid) in [
            ("platform", json!("linux/arm64")),
            ("manifest_digest", json!("sha256:ff")),
            ("config_digest", json!("a".repeat(64))),
        ] {
            let mut raw = raw_receipt(42);
            raw["image"][field] = invalid;
            assert!(serde_json::from_value::<CandidateReceipt>(raw).is_err());
        }
        for (field, invalid) in [
            ("file", json!("../package.deb")),
            ("sha256", json!("G".repeat(64))),
            ("size", json!(0)),
            ("architecture", json!("all")),
        ] {
            let mut raw = raw_receipt(42);
            raw["debian"]["packages"][0][field] = invalid;
            assert!(serde_json::from_value::<CandidateReceipt>(raw).is_err());
        }
        let mut raw = raw_receipt(42);
        raw["debian"]["packages"][1] = raw["debian"]["packages"][0].clone();
        assert!(serde_json::from_value::<CandidateReceipt>(raw).is_err());
    }

    #[test]
    fn all_screens_attached_to_one_agent_must_share_a_channel() {
        use UpdateChannel::{Stable, Test};

        assert_eq!(agent_update_channel([]), Err(OfferBlocked::NoScreens));
        assert_eq!(agent_update_channel([Stable, Stable]), Ok(Stable));
        assert_eq!(agent_update_channel([Test, Test]), Ok(Test));
        assert_eq!(
            agent_update_channel([Stable, Test]),
            Err(OfferBlocked::MixedChannels),
        );
        assert_eq!(
            agent_update_channel([Test, Stable]),
            Err(OfferBlocked::MixedChannels),
        );
    }

    #[test]
    fn updater_requires_known_installed_state_and_exact_idempotence() {
        let installed = receipt(42);
        let newer = receipt(43);
        let changed = different_bytes(42);
        assert_eq!(
            decide_installation("agent", None, &newer, None),
            Err(InstallBlocked::UnknownInstalledReceipt),
        );
        assert_eq!(
            decide_installation("", Some(&installed), &newer, None),
            Err(InstallBlocked::UnknownInstallation),
        );
        assert_eq!(
            decide_installation("agent", Some(&installed), &newer, None),
            Ok(InstallDecision::Install),
        );
        let same_bytes = receipt(42);
        assert_eq!(
            decide_installation("agent", Some(&installed), &same_bytes, None),
            Ok(InstallDecision::AlreadyInstalled),
        );
        let authorization = VerifiedDowngrade {
            installation_id: "agent",
            installed: &installed,
            target: &changed,
        };
        assert_eq!(
            decide_installation("agent", Some(&installed), &changed, Some(&authorization)),
            Err(InstallBlocked::OrdinalConflict),
        );
    }

    #[test]
    fn older_candidate_requires_exact_authorization_for_this_installation() {
        let installed = receipt(42);
        let older = receipt(41);
        assert_eq!(
            decide_installation("agent", Some(&installed), &older, None),
            Err(InstallBlocked::DowngradeNotAuthorized),
        );
        let authorization = VerifiedDowngrade {
            installation_id: "agent",
            installed: &installed,
            target: &older,
        };
        let changed_installed = different_bytes(42);
        let changed_target = different_bytes(41);
        for (id, current, target) in [
            ("another-agent", &installed, &older),
            ("agent", &changed_installed, &older),
            ("agent", &installed, &changed_target),
        ] {
            assert_eq!(
                decide_installation(id, Some(current), target, Some(&authorization)),
                Err(InstallBlocked::DowngradeNotAuthorized),
            );
        }
        assert_eq!(
            decide_installation("agent", Some(&installed), &older, Some(&authorization)),
            Ok(InstallDecision::Install),
        );
    }
}
