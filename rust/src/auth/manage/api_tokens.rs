// SPDX-License-Identifier: AGPL-3.0-only

//! Personal API tokens change under the same proof of identity as the other account settings.

use rusqlite::Transaction;

use crate::storage::api_tokens;

use super::{ManageAuth, ManageError, current_factor};

pub enum Proof<'a> {
    /// The password, with a code when the second factor is enabled.
    Local { password: &'a str, code: &'a str },
    /// The recent confirmation of an external session, which the change uses up.
    Confirmed { sid: &'a str },
}

impl ManageAuth<'_> {
    /// Returns the token itself, or `None` when the proof is refused.
    pub fn create_api_token(
        &self,
        account_id: &str,
        proof: Proof<'_>,
        name: &str,
        expires_at: Option<i64>,
        now: i64,
    ) -> Result<Option<String>, ManageError> {
        self.proven(account_id, proof, now, |tx| {
            Ok(api_tokens::create(tx, account_id, name, expires_at, now)?)
        })
    }

    /// Returns whether the account had this token, or `None` when the proof is refused.
    pub fn revoke_api_token(
        &self,
        account_id: &str,
        proof: Proof<'_>,
        id: &str,
        now: i64,
    ) -> Result<Option<bool>, ManageError> {
        self.proven(account_id, proof, now, |tx| {
            Ok(api_tokens::revoke(tx, account_id, id)?)
        })
    }

    /// Apply a change in the transaction that checks and uses up its proof.
    fn proven<T>(
        &self,
        account_id: &str,
        proof: Proof<'_>,
        now: i64,
        change: impl FnOnce(&Transaction<'_>) -> Result<T, ManageError>,
    ) -> Result<Option<T>, ManageError> {
        match proof {
            Proof::Confirmed { sid } => self.sessions.with_write_transaction(|tx| {
                if !Self::take_confirmation(tx, account_id, sid)? {
                    return Ok(None);
                }
                change(tx).map(Some)
            }),
            Proof::Local { password, code } => {
                let Some(account) = self.password_snapshot(account_id, password)? else {
                    return Ok(None);
                };
                self.sessions.with_write_transaction(|tx| {
                    let Some(factor) = current_factor(tx, account_id, &account.password_hash)?
                    else {
                        return Ok(None);
                    };
                    if factor.sealed.is_some()
                        && !self.consume_factor_in(tx, account_id, &factor, code, now)?
                    {
                        return Ok(None);
                    }
                    change(tx).map(Some)
                })
            }
        }
    }
}
