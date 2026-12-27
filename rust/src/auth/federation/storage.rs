// SPDX-License-Identifier: AGPL-3.0-only

//! Resolve authenticated identities and create their existing controller sessions.

use std::collections::BTreeSet;

use one_auth::Identity;
use rusqlite::{OptionalExtension, Transaction, params};
use subtle::ConstantTimeEq as _;

use crate::auth::federation_config::canonical_domain;
use crate::mail::valid_mailbox;
use crate::storage::accounts::{insert_account, normalize_email};
use crate::storage::sessions::{SessionStore, token_hash};

use super::FederationError;

const CONFIRMATION_SECONDS: i64 = 60;

pub(super) struct BoundSession {
    account: String,
    digest: String,
}

impl BoundSession {
    pub(super) fn matches_cookie(&self, sid: Option<&str>) -> bool {
        sid.is_some_and(|sid| bool::from(token_hash(sid).as_bytes().ct_eq(self.digest.as_bytes())))
    }
}

pub(super) struct SessionIdentity {
    pub(super) provider: String,
    pub(super) issuer: String,
    pub(super) subject: String,
    confirmed_at: Option<i64>,
}

impl SessionIdentity {
    pub(super) fn confirmed(&self, now: i64) -> bool {
        self.confirmed_at
            .is_some_and(|at| at <= now && now.saturating_sub(at) <= CONFIRMATION_SECONDS)
    }
}

pub(super) fn bind(
    tx: &Transaction<'_>,
    sid_hash: String,
    now: i64,
) -> Result<BoundSession, FederationError> {
    let account = live_account(tx, &sid_hash, now)?.ok_or(FederationError::SessionMismatch)?;
    Ok(BoundSession {
        account,
        digest: sid_hash,
    })
}

pub(super) fn identity_for_sid(
    tx: &Transaction<'_>,
    sid_hash: &str,
    now: i64,
) -> Result<Option<SessionIdentity>, FederationError> {
    Ok(tx
        .query_row(
            "SELECT f.provider, f.issuer, f.subject, f.confirmed_at
         FROM auth_external_sessions AS f
         JOIN auth_sessions AS s ON s.id_hash = f.id_hash
         JOIN user_identities AS i ON i.issuer = f.issuer AND i.subject = f.subject
                                   AND i.user_id = s.account
         JOIN users AS u ON u.id = s.account
         JOIN workspaces AS w ON w.id = u.workspace_id
         WHERE f.id_hash = ? AND s.expires_at > ?",
            params![sid_hash, now],
            |row| {
                Ok(SessionIdentity {
                    provider: row.get(0)?,
                    issuer: row.get(1)?,
                    subject: row.get(2)?,
                    confirmed_at: row.get(3)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn authorize_link(
    tx: &Transaction<'_>,
    session: &BoundSession,
    local_proven: bool,
    now: i64,
) -> Result<(), FederationError> {
    verify_binding(tx, session, now)?;
    if local_proven || take_confirmation_in(tx, &session.digest, now)?.is_some() {
        Ok(())
    } else {
        Err(FederationError::NotConfirmed)
    }
}

pub(super) fn link(
    tx: &Transaction<'_>,
    session: &BoundSession,
    identity: &Identity,
    now: i64,
) -> Result<(), FederationError> {
    verify_binding(tx, session, now)?;
    link_account(tx, &session.account, identity, now)
}

pub(super) fn confirm(
    tx: &Transaction<'_>,
    session: &BoundSession,
    provider: &str,
    identity: &Identity,
    now: i64,
) -> Result<(), FederationError> {
    verify_binding(tx, session, now)?;
    let Some(current) = identity_for_sid(tx, &session.digest, now)? else {
        return Err(FederationError::NotConfirmed);
    };
    if current.provider != provider
        || current.issuer != identity.issuer
        || current.subject != identity.subject
    {
        return Err(FederationError::NotConfirmed);
    }
    let updated = tx.execute(
        "UPDATE auth_external_sessions SET confirmed_at = ? WHERE id_hash = ?",
        params![now, session.digest],
    )?;
    if updated != 1 {
        return Err(FederationError::SessionMismatch);
    }
    Ok(())
}

pub(super) fn confirmation_identity(
    tx: &Transaction<'_>,
    session: &BoundSession,
    now: i64,
) -> Result<SessionIdentity, FederationError> {
    identity_for_sid(tx, &session.digest, now)?.ok_or(FederationError::NotConfirmed)
}

pub(super) fn confirmed_account_in(
    tx: &Transaction<'_>,
    digest: &str,
    now: i64,
) -> Result<Option<String>, FederationError> {
    if identity_for_sid(tx, digest, now)?.is_some_and(|identity| identity.confirmed(now)) {
        live_account(tx, digest, now)
    } else {
        Ok(None)
    }
}

/// A confirmation proves one change only.
pub(super) fn take_confirmation_in(
    tx: &Transaction<'_>,
    digest: &str,
    now: i64,
) -> Result<Option<String>, FederationError> {
    let account = confirmed_account_in(tx, digest, now)?;
    if account.is_some() {
        tx.execute(
            "UPDATE auth_external_sessions SET confirmed_at = NULL WHERE id_hash = ?",
            [digest],
        )?;
    }
    Ok(account)
}

pub(super) fn sign_in(
    tx: &Transaction<'_>,
    provider: &str,
    identity: &Identity,
    domains: &BTreeSet<String>,
    previous: Option<&str>,
    session_seconds: i64,
    now: i64,
) -> Result<String, FederationError> {
    validate_identity(identity)?;
    let account = match tx
        .query_row(
            "SELECT i.user_id FROM user_identities AS i
         JOIN users AS u ON u.id = i.user_id
         JOIN workspaces AS w ON w.id = u.workspace_id
         WHERE i.issuer = ? AND i.subject = ?",
            params![identity.issuer, identity.subject],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    {
        Some(account) => account,
        None => provision(tx, identity, domains, now)?,
    };

    tx.execute("DELETE FROM auth_sessions WHERE expires_at <= ?", [now])?;
    let sid = SessionStore::create_session_in(tx, &account, session_seconds, now)?;
    tx.execute(
        "INSERT INTO auth_external_sessions (id_hash, provider, issuer, subject) VALUES (?, ?, ?, ?)",
        params![token_hash(&sid), provider, identity.issuer, identity.subject],
    )?;
    if let Some(previous) = previous {
        tx.execute("DELETE FROM auth_sessions WHERE id_hash = ?", [previous])?;
    }
    Ok(sid)
}

fn provision(
    tx: &Transaction<'_>,
    identity: &Identity,
    domains: &BTreeSet<String>,
    now: i64,
) -> Result<String, FederationError> {
    let (email, domain) = verified_email(identity).ok_or(FederationError::UnknownIdentity)?;
    let occupied = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM users WHERE email = ?)",
        [&email],
        |row| row.get::<_, bool>(0),
    )?;
    if occupied {
        return Err(FederationError::LinkRequired);
    }
    if !domains.contains(&domain) {
        return Err(FederationError::UnknownIdentity);
    }
    // No password and a fresh workspace without LAN or operator privileges.
    let account = insert_account(tx, &email, "", now, false, false)?;
    link_account(tx, &account, identity, now)?;
    Ok(account)
}

fn link_account(
    tx: &Transaction<'_>,
    account: &str,
    identity: &Identity,
    now: i64,
) -> Result<(), FederationError> {
    validate_identity(identity)?;
    let owner = tx
        .query_row(
            "SELECT user_id FROM user_identities WHERE issuer = ? AND subject = ?",
            params![identity.issuer, identity.subject],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    match owner.as_deref() {
        Some(owner) if owner == account => Ok(()),
        Some(_) => Err(FederationError::IdentityTaken),
        None => {
            tx.execute(
                "INSERT INTO user_identities (user_id, issuer, subject, created_at)
                 VALUES (?, ?, ?, ?)",
                params![account, identity.issuer, identity.subject, now],
            )?;
            Ok(())
        }
    }
}

pub(super) fn validate_identity(identity: &Identity) -> Result<(), FederationError> {
    if identity.issuer.is_empty()
        || identity.subject.is_empty()
        || identity.issuer.contains('\0')
        || identity.subject.contains('\0')
    {
        return Err(FederationError::Invalid);
    }
    Ok(())
}

fn verified_email(identity: &Identity) -> Option<(String, String)> {
    if !identity.email_verified {
        return None;
    }
    let email = normalize_email(identity.email.as_deref()?);
    if !valid_mailbox(&email) {
        return None;
    }
    let (_, domain) = email.split_once('@')?;
    let domain = canonical_domain(domain)?;
    Some((email, domain))
}

fn verify_binding(
    tx: &Transaction<'_>,
    session: &BoundSession,
    now: i64,
) -> Result<(), FederationError> {
    if live_account(tx, &session.digest, now)?.as_deref() != Some(session.account.as_str()) {
        return Err(FederationError::SessionMismatch);
    }
    Ok(())
}

fn live_account(
    tx: &Transaction<'_>,
    sid_hash: &str,
    now: i64,
) -> Result<Option<String>, FederationError> {
    Ok(tx
        .query_row(
            "SELECT s.account FROM auth_sessions AS s
         JOIN users AS u ON u.id = s.account
         JOIN workspaces AS w ON w.id = u.workspace_id
         WHERE s.id_hash = ? AND s.expires_at > ?",
            params![sid_hash, now],
            |row| row.get(0),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{DATABASE_NAME, schema};

    const NOW: i64 = 10_000;
    const EMAIL: &str = "fixture@example.test";

    fn identity(subject: &str, email: &str, email_verified: bool) -> Identity {
        Identity {
            issuer: "https://identity.example.test/realms/fixture".to_owned(),
            subject: subject.to_owned(),
            email: Some(email.to_owned()),
            email_verified,
        }
    }

    #[test]
    fn verified_email_never_links_an_existing_account() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, NOW).unwrap();
        SessionStore::new(path)
            .with_write_transaction(|tx| -> Result<(), FederationError> {
                let existing = insert_account(tx, EMAIL, "fixture-hash", NOW, false, true)?;
                let verified = identity("unlinked-fixture", EMAIL, true);
                let domains = BTreeSet::from(["example.test".to_owned()]);
                assert!(matches!(
                    sign_in(tx, "keycloak", &verified, &domains, None, 600, NOW),
                    Err(FederationError::LinkRequired)
                ));
                let unverified = identity("new-fixture", "new@example.test", false);
                assert!(matches!(
                    sign_in(tx, "keycloak", &unverified, &domains, None, 600, NOW),
                    Err(FederationError::UnknownIdentity)
                ));
                let other_domain = identity("new-fixture", "new@sub.example.test", true);
                assert!(matches!(
                    sign_in(tx, "keycloak", &other_domain, &domains, None, 600, NOW),
                    Err(FederationError::UnknownIdentity)
                ));
                let unchanged_id: String =
                    tx.query_row("SELECT id FROM users", [], |row| row.get(0))?;
                let links: i64 =
                    tx.query_row("SELECT COUNT(*) FROM user_identities", [], |row| row.get(0))?;
                assert_eq!(unchanged_id, existing);
                assert_eq!(links, 0);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn provisioned_account_has_its_own_workspace_and_confirmation_is_session_scoped() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, NOW).unwrap();
        SessionStore::new(path)
            .with_write_transaction(|tx| -> Result<(), FederationError> {
                let verified = identity("keycloak-fixture", EMAIL, true);
                let domains = BTreeSet::from(["example.test".to_owned()]);
                let sid = sign_in(tx, "keycloak", &verified, &domains, None, 600, NOW)?;
                let digest = token_hash(&sid);
                let session = bind(tx, digest.clone(), NOW)?;
                let (password, has_lan): (String, bool) = tx.query_row(
                    "SELECT u.password_hash, w.lan_access FROM users u
                 JOIN workspaces w ON w.id = u.workspace_id WHERE u.id = ?",
                    [&session.account],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                assert!(password.is_empty());
                assert!(!has_lan);
                assert!(confirmed_account_in(tx, &digest, NOW)?.is_none());

                let different = identity("different-fixture", EMAIL, true);
                assert!(matches!(
                    confirm(tx, &session, "keycloak", &different, NOW),
                    Err(FederationError::NotConfirmed)
                ));
                confirm(tx, &session, "keycloak", &verified, NOW)?;
                assert_eq!(
                    confirmed_account_in(tx, &digest, NOW)?,
                    Some(session.account.clone())
                );
                assert!(
                    confirmed_account_in(tx, &digest, NOW + CONFIRMATION_SECONDS + 1)?.is_none()
                );

                let same_account = sign_in(
                    tx,
                    "keycloak",
                    &verified,
                    &BTreeSet::new(),
                    Some(&digest),
                    600,
                    NOW + 2,
                )?;
                assert!(identity_for_sid(tx, &digest, NOW + 2)?.is_none());
                let new_session = bind(tx, token_hash(&same_account), NOW + 2)?;
                assert_eq!(new_session.account, session.account);
                assert!(confirmed_account_in(tx, &new_session.digest, NOW + 2)?.is_none());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn linking_uses_up_the_confirmation_unless_the_password_was_the_proof() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, NOW).unwrap();
        SessionStore::new(path)
            .with_write_transaction(|tx| -> Result<(), FederationError> {
                let identity = identity("keycloak-fixture", EMAIL, true);
                let domains = BTreeSet::from(["example.test".to_owned()]);
                let sid = sign_in(tx, "keycloak", &identity, &domains, None, 600, NOW)?;
                let session = bind(tx, token_hash(&sid), NOW)?;
                confirm(tx, &session, "keycloak", &identity, NOW)?;

                authorize_link(tx, &session, true, NOW)?;
                assert!(confirmed_account_in(tx, &session.digest, NOW)?.is_some());
                authorize_link(tx, &session, false, NOW)?;
                assert!(confirmed_account_in(tx, &session.digest, NOW)?.is_none());
                assert!(matches!(
                    authorize_link(tx, &session, false, NOW),
                    Err(FederationError::NotConfirmed)
                ));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn linking_requires_a_current_proof_and_keeps_an_existing_owner() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(DATABASE_NAME);
        schema::migrate(&path, NOW).unwrap();
        SessionStore::new(path)
            .with_write_transaction(|tx| -> Result<(), FederationError> {
                let first = insert_account(tx, EMAIL, "fixture-hash", NOW, false, true)?;
                let second =
                    insert_account(tx, "second@example.test", "fixture-hash", NOW, false, false)?;
                let first_token = SessionStore::create_session_in(tx, &first, 600, NOW)?;
                let second_token = SessionStore::create_session_in(tx, &second, 600, NOW)?;
                let first_session = bind(tx, token_hash(&first_token), NOW)?;
                let second_session = bind(tx, token_hash(&second_token), NOW)?;
                assert!(!first_session.matches_cookie(Some(&second_token)));
                assert!(matches!(
                    authorize_link(tx, &first_session, false, NOW),
                    Err(FederationError::NotConfirmed)
                ));
                authorize_link(tx, &first_session, true, NOW)?;
                // The account owner proved their session explicitly and controls this stable subject.
                let identity = identity("linked-fixture", "external@example.test", false);
                link(tx, &first_session, &identity, NOW)?;
                assert!(matches!(
                    link(tx, &second_session, &identity, NOW),
                    Err(FederationError::IdentityTaken)
                ));
                Ok(())
            })
            .unwrap();
    }
}
