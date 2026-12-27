// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

const TOKENS: &str = "/account/api-tokens";
const REVOKE: &str = "/account/api-tokens/revoke";
const STATE: &str = "/app/api/state";

/// Creates a token from the session, and returns what goes in the `Authorization` header.
async fn create(bench: &mut Bench, name: &str) -> String {
    let form = format!("name={name}&password={PASSWORD}");
    let created = change(bench, TOKENS, &form).await;
    assert_eq!(created.status, 200);
    format!("Bearer {}", created.json()["token"].as_str().unwrap())
}

async fn listed(bench: &Bench) -> Vec<Value> {
    let state = bench.get(STATE, &[bench.session()]).await.json();
    state["account"]["api_tokens"].as_array().unwrap().clone()
}

fn add_display(bench: &Bench, id: &str, workspace: &str) {
    bench
        .database()
        .execute(
            "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                state,workspace_id,transport,revision)
             VALUES (?1,'','',?1,?1,'ticket-' || ?1,'paired',?2,'remote',1)",
            [id, workspace],
        )
        .unwrap();
}

fn count(bench: &Bench, table: &str) -> i64 {
    bench
        .database()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[tokio::test]
async fn a_token_is_shown_once_then_listed_and_revoked() {
    let mut bench = Bench::with(true, with_account);
    let end = epoch_seconds() + 3_600;
    let form = format!("name=%20Tableau%20&expires_at={end}&password={PASSWORD}");
    let created = change(&mut bench, TOKENS, &form).await;
    assert_eq!(created.status, 200);
    let created = created.json();
    let token = created["token"].as_str().unwrap();
    assert!(token.starts_with("dct_"));

    let state = bench.get(STATE, &[bench.session()]).await;
    let (_, secret) = token[4..].split_once('_').unwrap();
    assert!(!state.body.contains(secret));
    let tokens = listed(&bench).await;
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0]["name"], "Tableau");
    assert_eq!(tokens[0]["expires_at"], end);
    assert_eq!(tokens[0]["last_used_at"], Value::Null);

    let id = tokens[0]["id"].as_str().unwrap();
    let form = format!("id={id}&password={PASSWORD}");
    let revoked = change(&mut bench, REVOKE, &form).await;
    assert_eq!(revoked.status, 200);
    assert_eq!(
        revoked.json(),
        json!({ "message": "Jeton révoqué.", "place": "" })
    );
    assert!(listed(&bench).await.is_empty());
    let again = change(&mut bench, REVOKE, &form).await;
    assert_eq!(again.status, 404);
    assert_eq!(again.json()["error"], "unknown_token");
}

#[tokio::test]
async fn a_token_needs_a_name_and_an_end_to_come() {
    let mut bench = Bench::with(true, with_account);
    let long = format!("name={}", "a".repeat(81));
    for (fields, error) in [
        ("name=", "invalid_token_name"),
        ("name=%20", "invalid_token_name"),
        ("name=a%0Ab", "invalid_token_name"),
        (long.as_str(), "invalid_token_name"),
        ("name=a&expires_at=1", "invalid_token_expiry"),
        ("name=a&expires_at=demain", "invalid_token_expiry"),
        ("name=a&expires_at=253402300800", "invalid_token_expiry"),
    ] {
        let form = format!("{fields}&password={PASSWORD}");
        let refused = change(&mut bench, TOKENS, &form).await;
        assert_eq!(refused.status, 422, "{fields}");
        assert_eq!(refused.json()["error"], error, "{fields}");
    }
    assert_eq!(count(&bench, "api_tokens"), 0);
}

#[tokio::test]
async fn both_changes_require_the_password_and_the_second_factor() {
    const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    let mut bench = Bench::with(true, with_account);
    create(&mut bench, "Premier").await;
    let id = listed(&bench).await[0]["id"].as_str().unwrap().to_owned();
    let creation = format!("name=Second&password={PASSWORD}");
    let revocation = format!("id={id}&password={PASSWORD}");

    let without_csrf = bench
        .post(TOKENS, &creation, &[bench.session(), JSON])
        .await;
    assert_eq!(without_csrf.status, 403);
    assert_eq!(without_csrf.json()["error"], "session_expired");
    for (path, form) in [
        (TOKENS, "name=Second&password=wrong".to_owned()),
        (REVOKE, format!("id={id}&password=wrong")),
    ] {
        let refused = change(&mut bench, path, &form).await;
        assert_eq!(refused.status, 401, "{path} {form}");
        assert_eq!(refused.json()["error"], "incorrect_credentials");
    }

    let sealed = bench.app.secrets.seal(SECRET.as_bytes());
    bench
        .database()
        .execute("UPDATE users SET totp_secret = ?", [sealed])
        .unwrap();
    for (path, form) in [(TOKENS, &creation), (REVOKE, &revocation)] {
        let refused = change(&mut bench, path, form).await;
        assert_eq!(refused.status, 401, "{path}");
    }
    assert_eq!(count(&bench, "api_tokens"), 1);

    let code = totp_code(SECRET, epoch_seconds());
    let form = format!("{revocation}&code={code}");
    assert_eq!(change(&mut bench, REVOKE, &form).await.status, 200);
    // The same code does not serve twice.
    let form = format!("{creation}&code={code}");
    assert_eq!(change(&mut bench, TOKENS, &form).await.status, 401);
    assert_eq!(count(&bench, "api_tokens"), 0);
}

#[tokio::test]
async fn an_external_session_confirms_its_identity_for_each_change() {
    let mut bench = Bench::with(true, with_account);
    bench
        .database()
        .execute_batch(
            "INSERT INTO user_identities VALUES ('owner','https://issuer.example.test','one',1);
             INSERT INTO auth_external_sessions
             SELECT id_hash,'company-idp','https://issuer.example.test','one',NULL FROM auth_sessions;",
        )
        .unwrap();
    let refused = change(&mut bench, TOKENS, "name=Tableau").await;
    assert_eq!(refused.status, 403);
    assert_eq!(refused.json()["error"], "identity_proof_required");

    bench
        .database()
        .execute(
            "UPDATE auth_external_sessions SET confirmed_at = ?",
            [epoch_seconds()],
        )
        .unwrap();
    let created = change(&mut bench, TOKENS, "name=Tableau").await;
    assert_eq!(created.status, 200);
    let refused = change(&mut bench, TOKENS, "name=Second").await;
    assert_eq!(refused.status, 403);
    assert_eq!(count(&bench, "api_tokens"), 1);
}

#[tokio::test]
async fn a_token_drives_the_displays_of_its_owner_only() {
    let mut bench = Bench::with(true, with_account);
    add_display(&bench, "hall", "fixture");
    let neighbour = bench.app.accounts.origin_workspace().unwrap();
    add_display(&bench, "voisin", &neighbour);
    let bearer = create(&mut bench, "Tableau").await;
    let token = [(header::AUTHORIZATION, bearer.as_str())];

    let reply = bench.get(STATE, &token).await;
    assert_eq!(reply.status, 200);
    assert!(!reply.headers.contains_key(header::SET_COOKIE));
    let state = reply.json();
    let displays = state["displays"].as_array().unwrap();
    assert_eq!(displays.len(), 1);
    assert_eq!(displays[0]["id"], "hall");
    assert_eq!(state["account"], Value::Null);
    assert_eq!(state["email"], Value::Null);
    assert!(!reply.body.contains("owner@example.com"));
    assert!(listed(&bench).await[0]["last_used_at"].is_i64());

    let page = "value=https://menu.example.com/";
    let sent = bench.post("/displays/hall/url", page, &token).await;
    assert_eq!(sent.status, 200);
    assert_eq!(sent.json()["place"], "display:hall");
    assert!(!sent.headers.contains_key(header::SET_COOKIE));
    let refused = bench.post("/displays/voisin/revoke", "", &token).await;
    assert_ne!(refused.status, 200);
    assert_eq!(count(&bench, "displays"), 2);
}

#[tokio::test]
async fn a_token_is_refused_outside_the_routes_of_the_displays() {
    let mut bench = Bench::with(true, with_account);
    let bearer = create(&mut bench, "Tableau").await;
    // Even next to the cookie of an open session.
    let cookie = bench.cookie.clone();
    let headers = [
        (header::AUTHORIZATION, bearer.as_str()),
        (header::COOKIE, cookie.as_str()),
    ];
    let form = format!("csrf={CSRF}&name=Second&password={PASSWORD}");
    for path in [
        TOKENS,
        REVOKE,
        "/account/password",
        "/account/recovery-codes",
        "/account/delete",
        "/account/totp/start",
        "/account/identity/confirm",
        "/remote/tokens",
        "/login",
        "/logout",
        STATE,
        "/unknown",
    ] {
        let refused = bench.post(path, &form, &headers).await;
        assert_eq!(refused.status, 403, "{path}");
        assert_eq!(refused.json()["error"], "api_token_not_accepted", "{path}");
    }
    for path in ["/", "/app/", "/account", "/claim", "/v1/health", "/pair"] {
        let refused = bench.get(path, &headers).await;
        assert_eq!(refused.status, 403, "{path}");
        assert_eq!(refused.json()["error"], "api_token_not_accepted", "{path}");
    }
    assert_eq!(count(&bench, "api_tokens"), 1);
    assert_eq!(count(&bench, "auth_sessions"), 1);
}

#[tokio::test]
async fn an_ended_or_wrong_token_is_refused_even_with_an_open_session() {
    let mut bench = Bench::with(true, with_account);
    let bearer = create(&mut bench, "Tableau").await;
    let cookie = bench.cookie.clone();
    let wrong = format!("{}A", &bearer[..bearer.len() - 2]);
    bench
        .database()
        .execute("UPDATE api_tokens SET expires_at = 1", [])
        .unwrap();
    for authorization in [bearer.as_str(), wrong.as_str(), "bearer dct_"] {
        let headers = [
            (header::AUTHORIZATION, authorization),
            (header::COOKIE, cookie.as_str()),
        ];
        let refused = bench.get(STATE, &headers).await;
        assert_eq!(refused.status, 401);
        assert_eq!(refused.json()["error"], "invalid_api_token");
    }

    // Any other header leaves the session of the browser in charge.
    let headers = [
        (header::AUTHORIZATION, "Basic Zml4dHVyZTpmaXh0dXJl"),
        (header::COOKIE, cookie.as_str()),
    ];
    assert_eq!(bench.get(STATE, &headers).await.status, 200);
}

#[tokio::test]
async fn tokens_require_the_console_and_an_account() {
    let mut disabled = Bench::with(false, with_account);
    let mut shared = Bench::new(true);
    for bench in [&mut disabled, &mut shared] {
        let form = format!("name=Tableau&password={PASSWORD}");
        let refused = change(bench, TOKENS, &form).await;
        assert_eq!(refused.status, 404);
        assert_eq!(refused.json()["error"], "not_found");
    }
    let database = disabled.database();
    let token = crate::storage::api_tokens::create(&database, "owner", "Ancien", None, 1).unwrap();
    let bearer = format!("Bearer {token}");
    let headers = [(header::AUTHORIZATION, bearer.as_str())];
    let refused = disabled.post("/displays/hall/refresh", "", &headers).await;
    assert_eq!(refused.status, 403);
}
