// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::storage::sessions::token_hash;

const LIST: &str = "/app/api/sessions";
const CLOSE: &str = "/app/api/sessions/close";
const CLOSE_OTHERS: &str = "/app/api/sessions/close-others";
const FIREFOX: (HeaderName, &str) = (
    header::USER_AGENT,
    "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
);

fn open(bench: &Bench, account: &str) -> String {
    bench
        .app
        .sessions
        .create_session(account, bench.app.session_seconds, epoch_seconds())
        .unwrap()
}

fn is_open(bench: &Bench, sid: &str) -> bool {
    bench
        .app
        .sessions
        .session_account_in_background(sid, epoch_seconds())
        .unwrap()
        .is_some()
}

async fn listed(bench: &Bench) -> Vec<Value> {
    let reply = bench.get(LIST, &[bench.session()]).await;
    assert_eq!(reply.status, 200);
    reply.json()["sessions"].as_array().unwrap().clone()
}

fn reference(session: &Value) -> &str {
    session["reference"].as_str().unwrap()
}

#[tokio::test]
async fn an_account_sees_its_sessions_and_never_what_opens_them() {
    let bench = Bench::with(true, with_account);
    let other = open(&bench, "owner");
    let reply = bench.get(LIST, &[bench.session(), FIREFOX]).await;
    assert_eq!(reply.status, 200);
    let body = reply.json();
    let sessions = body["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0]["current"], true);
    assert_eq!(sessions[0]["browser"], "Firefox");
    assert_eq!(sessions[0]["system"], "Linux");
    assert_eq!(sessions[1]["current"], false);
    assert_eq!(sessions[1]["browser"], "");
    assert!(sessions[1]["idle_seconds"].as_i64().unwrap() < 60);
    assert!(!reply.body.contains(&other));
    assert!(!reply.body.contains(&token_hash(&other)));
}

#[tokio::test]
async fn one_session_closes_after_the_proof_the_account_asks_for() {
    let mut bench = Bench::with(true, with_account);
    let other = open(&bench, "owner");
    let kept = open(&bench, "owner");
    let target = listed(&bench).await;
    let target = target
        .iter()
        .map(reference)
        .find(|reference| {
            let found = bench
                .app
                .sessions
                .other_session("owner", &kept, reference, epoch_seconds())
                .unwrap();
            found == Some(token_hash(&other))
        })
        .unwrap()
        .to_owned();
    let proven = format!("session={target}&password={PASSWORD}");

    let forged = bench.post(CLOSE, &proven, &[bench.session()]).await;
    assert_eq!(forged.status, 403);
    assert_eq!(forged.json()["error"], "session_expired");
    for form in [
        format!("session={target}"),
        format!("session={target}&password=wrong"),
    ] {
        let refused = change(&mut bench, CLOSE, &form).await;
        assert_eq!(refused.status, 401);
        assert_eq!(refused.json()["error"], "incorrect_credentials");
    }
    assert!(is_open(&bench, &other));

    let closed = change(&mut bench, CLOSE, &proven).await;
    assert_eq!(closed.status, 200);
    assert_eq!(
        closed.json(),
        json!({ "message": "La session est fermée.", "place": "" })
    );
    assert!(!is_open(&bench, &other));
    assert!(is_open(&bench, &kept));

    let current = reference(&listed(&bench).await[0]).to_owned();
    for form in [
        proven,
        format!("session={current}&password={PASSWORD}"),
        format!("password={PASSWORD}"),
    ] {
        let refused = change(&mut bench, CLOSE, &form).await;
        assert_eq!(refused.status, 404);
        assert_eq!(refused.json()["error"], "session_closed");
    }
    assert_eq!(listed(&bench).await.len(), 2);
}

#[tokio::test]
async fn closing_the_others_keeps_this_session_and_the_other_accounts() {
    let mut bench = Bench::with(true, with_account);
    bench
        .database()
        .execute_batch(
            "INSERT INTO workspaces (id, created_at) VALUES ('second',1);
             INSERT INTO users (id,email,password_hash,created_at,workspace_id)
             VALUES ('neighbour','neighbour@example.com','synthetic',1,'second');",
        )
        .unwrap();
    let others = [open(&bench, "owner"), open(&bench, "owner")];
    let neighbour = open(&bench, "neighbour");

    let refused = change(&mut bench, CLOSE_OTHERS, "password=wrong").await;
    assert_eq!(refused.status, 401);
    assert!(others.iter().all(|sid| is_open(&bench, sid)));

    let form = format!("password={PASSWORD}");
    let closed = change(&mut bench, CLOSE_OTHERS, &form).await;
    assert_eq!(closed.status, 200);
    assert_eq!(
        closed.json()["message"],
        "Les autres sessions sont fermées."
    );
    assert!(!others.iter().any(|sid| is_open(&bench, sid)));
    assert!(is_open(&bench, &neighbour));
    let left = listed(&bench).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["current"], true);
}

#[tokio::test]
async fn a_confirmed_identity_closes_sessions_once() {
    let mut bench = Bench::with(true, with_account);
    bench
        .database()
        .execute_batch(
            "INSERT INTO user_identities VALUES ('owner','https://issuer.example.test','one',1);
             INSERT INTO auth_external_sessions
             SELECT id_hash,'company-idp','https://issuer.example.test','one',NULL FROM auth_sessions;",
        )
        .unwrap();
    let other = open(&bench, "owner");
    let refused = change(&mut bench, CLOSE_OTHERS, "").await;
    assert_eq!(refused.status, 403);
    assert_eq!(refused.json()["error"], "identity_proof_required");
    assert!(is_open(&bench, &other));

    bench
        .database()
        .execute(
            "UPDATE auth_external_sessions SET confirmed_at=?",
            [epoch_seconds()],
        )
        .unwrap();
    let closed = change(&mut bench, CLOSE_OTHERS, "").await;
    assert_eq!(closed.status, 200);
    assert!(!is_open(&bench, &other));
    let again = change(&mut bench, CLOSE_OTHERS, "").await;
    assert_eq!(again.status, 403);
}

#[tokio::test]
async fn sessions_need_a_named_account_and_the_console() {
    let bench = Bench::with(true, with_account);
    let anonymous = bench.get(LIST, &[]).await;
    assert_eq!(anonymous.status, 401);
    assert_eq!(anonymous.json()["error"], "login_required");
    for path in [CLOSE, CLOSE_OTHERS] {
        let reply = bench.post(path, "", &[]).await;
        assert_eq!(reply.status, 401, "{path}");
    }

    let form = format!("csrf={CSRF}&password={PASSWORD}");
    let shared = Bench::new(true);
    let disabled = Bench::with(false, with_account);
    for bench in [&shared, &disabled] {
        let read = bench.get(LIST, &[bench.session()]).await;
        assert_eq!(read.status, 404);
        for path in [CLOSE, CLOSE_OTHERS] {
            let reply = bench.post(path, &form, &[bench.session()]).await;
            assert_eq!(reply.status, 404, "{path}");
        }
    }
}
