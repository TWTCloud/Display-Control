// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use super::*;

const PAGES: &str = "/app/api/pages";
const LUNCH: &str = "https://menu.example.test/lunch";

async fn pages(bench: &Bench) -> Vec<Value> {
    let state = bench.get("/app/api/state", &[bench.session()]).await.json();
    state["saved_pages"].as_array().unwrap().clone()
}

async fn submit(bench: &Bench, path: &str, fields: &str) -> Reply {
    let form = format!("csrf={CSRF}&{fields}");
    bench.post(path, &form, &[bench.session()]).await
}

#[tokio::test]
async fn a_page_is_saved_changed_and_deleted_from_the_console() {
    let bench = Bench::new(true);
    assert!(pages(&bench).await.is_empty());

    let saved = submit(&bench, PAGES, &format!("name=Menu+du+midi&url={LUNCH}")).await;
    assert_eq!(saved.status, 200);
    let listed = pages(&bench).await;
    let id = listed[0]["id"].as_str().unwrap();
    assert_eq!(
        saved.json(),
        json!({
            "message": "« Menu du midi » est enregistrée.",
            "place": format!("page:{id}"),
        })
    );
    assert_eq!(
        listed,
        [json!({ "id": id, "name": "Menu du midi", "url": LUNCH, "color": "sage" })]
    );

    let path = format!("{PAGES}/{id}");
    let changed = submit(
        &bench,
        &path,
        "name=Midi&url=http://192.0.2.5/midi&color=olive",
    )
    .await;
    assert_eq!(changed.status, 200);
    assert_eq!(
        pages(&bench).await,
        [json!({ "id": id, "name": "Midi", "url": "http://192.0.2.5/midi", "color": "olive" })]
    );

    let deleted = submit(&bench, &format!("{path}/delete"), "").await;
    assert_eq!(
        deleted.json(),
        json!({ "message": "« Midi » est supprimée.", "place": "" })
    );
    assert!(pages(&bench).await.is_empty());
}

#[tokio::test]
async fn a_refused_page_says_why_and_changes_nothing() {
    let bench = Bench::new(true);
    submit(&bench, PAGES, &format!("name=Midi&url={LUNCH}")).await;
    let before = pages(&bench).await;
    let id = before[0]["id"].as_str().unwrap();
    let page = format!("{PAGES}/{id}");
    let missing = format!("{PAGES}/missing");
    let missing_deletion = format!("{missing}/delete");
    let long = format!("name=Soir&url=https://a.test/{}", "x".repeat(4096));
    for (path, fields, status, error) in [
        (PAGES, &*long, 422, "invalid_url"),
        (
            PAGES,
            "name=midi&url=https://a.test/",
            409,
            "page_name_taken",
        ),
        (
            PAGES,
            "name=+&url=https://a.test/",
            422,
            "invalid_page_name",
        ),
        (PAGES, "name=Soir&url=ftp://a.test/", 422, "invalid_url"),
        (PAGES, "name=Soir&url=https://le+menu", 422, "invalid_url"),
        (
            PAGES,
            "name=Soir&url=https://user:secret@a.test/",
            422,
            "url_credentials_forbidden",
        ),
        (
            &page,
            "name=Midi&url=https://a.test/&color=blue",
            422,
            "invalid_page_color",
        ),
        (
            &missing,
            "name=Soir&url=https://a.test/&color=sage",
            404,
            "unknown_page",
        ),
        (&missing_deletion, "", 404, "unknown_page"),
    ] {
        let refused = submit(&bench, path, fields).await;
        assert_eq!(
            (refused.status, &refused.json()["error"]),
            (status, &json!(error)),
            "{path} {fields}"
        );
        assert!(!refused.json()["message"].as_str().unwrap().is_empty());
    }
    let expired = bench
        .post(PAGES, &format!("name=Soir&url={LUNCH}"), &[bench.session()])
        .await;
    assert_eq!(expired.json()["error"], "session_expired");
    assert_eq!(pages(&bench).await, before);
}

#[tokio::test]
async fn the_calendar_hears_of_a_changed_page() {
    let bench = Bench::new(true);
    let changed = || {
        tokio::time::timeout(
            Duration::from_millis(50),
            bench.app.schedule_changed.notified(),
        )
    };
    submit(&bench, PAGES, &format!("name=Midi&url={LUNCH}")).await;
    let _ = changed().await;
    let id = pages(&bench).await[0]["id"].as_str().unwrap().to_owned();
    assert!(changed().await.is_err());
    let answer = submit(
        &bench,
        &format!("{PAGES}/{id}"),
        "name=Midi&url=https://other.example.test/&color=sage",
    )
    .await;
    assert_eq!(answer.status, 200);
    assert!(changed().await.is_ok());
}

#[tokio::test]
async fn a_page_in_use_names_the_displays_that_show_it() {
    let bench = Bench::new(true);
    let workspace = bench.app.accounts.origin_workspace().unwrap();
    submit(&bench, PAGES, &format!("name=Midi&url={LUNCH}")).await;
    let id = pages(&bench).await[0]["id"].as_str().unwrap().to_owned();
    let db = bench.database();
    for label in ["Bar", "Hall"] {
        db.execute(
            "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,state,
                workspace_id) VALUES (?1,'','',?1,?1,?1,'paired',?2)",
            [label, &workspace],
        )
        .unwrap();
        db.execute(
            "INSERT INTO display_programs (display_id,workspace_id,usual_page_id) VALUES (?,?,?)",
            [label, &workspace, &id],
        )
        .unwrap();
    }
    let kept = submit(&bench, &format!("{PAGES}/{id}/delete"), "").await;
    assert_eq!(kept.status, 409);
    assert_eq!(
        kept.json(),
        json!({
            "error": "page_in_use",
            "message": "Page utilisée. Retirez-la d’abord de : Bar, Hall.",
            "place": format!("page:{id}"),
        })
    );
    assert_eq!(pages(&bench).await.len(), 1);
}

#[tokio::test]
async fn an_api_token_neither_reads_nor_changes_the_saved_pages() {
    let bench = Bench::with(true, with_account);
    submit(&bench, PAGES, &format!("name=Midi&url={LUNCH}")).await;
    let token =
        crate::storage::api_tokens::create(&bench.database(), "owner", "Tableau", None, 1).unwrap();
    let authorization = format!("Bearer {token}");
    let headers = [(header::AUTHORIZATION, authorization.as_str())];
    let state = bench.get("/app/api/state", &headers).await;
    assert_eq!(state.status, 200);
    assert_eq!(state.json()["saved_pages"], Value::Null);
    let refused = bench
        .post(PAGES, &format!("name=Soir&url={LUNCH}"), &headers)
        .await;
    assert_eq!(refused.json()["error"], "api_token_not_accepted");
}
