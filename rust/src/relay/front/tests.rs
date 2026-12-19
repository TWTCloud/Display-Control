// SPDX-License-Identifier: AGPL-3.0-only

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::relay::broker::RelayLink;
use crate::relay::catalogue::announce_catalogue;
use crate::relay::http::connection;
use crate::relay::policy::parse_resource;
use crate::relay::service::Attachment;
use crate::storage::{DATABASE_NAME, schema};

use super::*;

const DOMAIN: &str = "relay.example.test";
const SCREEN: &str = "1fa704b2-37af-4f4f-94d9-bb921a29b0bc";
const OUTPUT: &str = "HDMI-1";
const BODY: &str = "Ressource de qualification.\n";

struct TestLink(mpsc::UnboundedSender<(String, Value)>);

impl RelayLink for TestLink {
    fn instance(&self) -> &str {
        "6d528ce2-0630-4886-919b-73c8c5030937"
    }

    fn send(&self, kind: &str, fields: Value) -> bool {
        self.0.send((kind.to_owned(), fields)).is_ok()
    }

    fn close(&self, reason: &'static str) {
        let _ = self
            .0
            .send(("_close".to_owned(), json!({ "reason": reason })));
    }
}

async fn request(
    front: Arc<RelayFront>,
    method: &str,
    host: &str,
    path: &str,
    fields: &str,
    body: &str,
) -> String {
    let (mut client, server) = tokio::io::duplex(8192);
    let connection = tokio::spawn(connection(server, front, "127.0.0.1:1025".parse().unwrap()));
    let message = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{fields}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    client.write_all(message.as_bytes()).await.unwrap();
    let mut reply = Vec::new();
    tokio::time::timeout(Duration::from_secs(8), client.read_to_end(&mut reply))
        .await
        .unwrap()
        .unwrap();
    connection.await.unwrap();
    String::from_utf8(reply).unwrap()
}

async fn next_request(events: &mut mpsc::UnboundedReceiver<(String, Value)>) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (kind, fields) = events.recv().await.unwrap();
            if kind == "relay.request" {
                return fields;
            }
            assert_ne!(kind, "_close");
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn approved_relay_streams_http_and_rejects_the_cookie_after_disabling() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(DATABASE_NAME);
    let now = epoch_seconds();
    schema::migrate(&path, now).unwrap();
    let db = Connection::open(&path).unwrap();
    let workspace: String = db
        .query_row("SELECT id FROM workspaces WHERE lan_access=1", [], |row| {
            row.get(0)
        })
        .unwrap();
    db.execute(
        "INSERT INTO displays(id,agent_url,agent_fingerprint,display_id,label,ticket,state,workspace_id,transport,protocol_major,generation)
         VALUES (?1,'','',?2,'Écran de recette','fixture-ticket','paired',?3,'remote',2,1)",
        params![SCREEN, OUTPUT, workspace],
    ).unwrap();
    let secret = [19; 32];
    let ports = ControlPorts::new();
    let service = RelayService::new(path, secret, ports.clone());
    let front = Arc::new(RelayFront::new(
        Arc::clone(&service),
        secret,
        DOMAIN.to_owned(),
        ports.clone(),
        Vec::new(),
        HeaderName::from_static("x-forwarded-for"),
    ));
    let (sender, mut events) = mpsc::unbounded_channel();
    let link: Arc<dyn RelayLink> = Arc::new(TestLink(sender));
    let id = service
        .attach(
            Arc::clone(&link),
            vec![Attachment {
                workspace_id: workspace.clone(),
                surface_id: SCREEN.to_owned(),
                generation: 1,
                output: OUTPUT.to_owned(),
            }],
        )
        .unwrap();
    let definition = parse_resource(&json!({
        "id":"fixture", "label":"Ressource de recette", "url":"http://192.0.2.33:18080/dashboard?fixture=1",
        "paths":["/dashboard"], "methods":["GET","HEAD"], "networks":["192.0.2.0/24"],
    }), &ports).unwrap();
    let entry = announce_catalogue(&[definition], &ports).unwrap();
    assert!(service.announce(id, &entry, now).unwrap());
    let records = service.resources(&workspace).unwrap();
    let resource = &records[0];
    service
        .enable(&workspace, &resource.id, &resource.announced_digest, now)
        .unwrap();
    service
        .assign_navigation(&workspace, &resource.id, SCREEN, DOMAIN, now)
        .unwrap();
    let url: String = db
        .query_row("SELECT url FROM displays WHERE id=?", [SCREEN], |row| {
            row.get(0)
        })
        .unwrap();
    let (url, capability) = url.split_once('#').unwrap();
    let browser_url = Url::parse(url).unwrap();
    let host = browser_url.host_str().unwrap();
    let origin = browser_url.origin().ascii_serialization();
    let enter = request(Arc::clone(&front), "GET", host, "/_relay/enter", "", "").await;
    assert!(enter.starts_with("HTTP/1.1 200 ") && enter.contains(SESSION_PATH));
    assert!(!enter.contains(capability));
    let reply = request(
        Arc::clone(&front),
        "POST",
        host,
        SESSION_PATH,
        &format!("Origin: {origin}\r\nContent-Type: application/x-www-form-urlencoded\r\n"),
        &format!("capability={capability}"),
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 303 ") && reply.contains("Location: /dashboard?fixture=1"));
    let cookie = reply
        .lines()
        .find_map(|line| line.strip_prefix("Set-Cookie: "))
        .and_then(|line| line.split(';').next())
        .unwrap();

    check_browser(&front, &service, &link, &mut events, host, &origin, cookie).await;
    service.disable(&workspace, &resource.id, now).unwrap();
    let revoked = request(
        front,
        "GET",
        host,
        "/dashboard?fixture=1",
        &format!("Cookie: {cookie}\r\n"),
        "",
    )
    .await;
    assert!(revoked.starts_with("HTTP/1.1 403 "));
}

async fn check_browser(
    front: &Arc<RelayFront>,
    service: &RelayService,
    link: &Arc<dyn RelayLink>,
    events: &mut mpsc::UnboundedReceiver<(String, Value)>,
    host: &str,
    origin: &str,
    cookie: &str,
) {
    for method in ["GET", "HEAD"] {
        let client = tokio::spawn({
            let front = Arc::clone(front);
            let host = host.to_owned();
            let fields = format!("Cookie: {cookie}\r\nOrigin: {origin}\r\nAccept: text/plain\r\n");
            async move { request(front, method, &host, "/dashboard?fixture=1", &fields, "").await }
        });
        let provider = next_request(events).await;
        assert_eq!(provider["method"], method);
        assert_eq!(provider["path"], "/dashboard?fixture=1");
        assert!(!provider["headers"].to_string().contains(COOKIE_NAME));
        service.broker.receive(link, &json!({
            "type":"relay.response", "protocol_version":2, "rid":provider["rid"], "status":200,
            "body":method=="GET", "headers":[["Content-Type","text/plain"],["Content-Length",BODY.len().to_string()]],
        }));
        if method == "GET" {
            service.broker.receive(
                link,
                &json!({
                    "type":"relay.data", "protocol_version":2, "rid":provider["rid"], "seq":0,
                    "data":base64::engine::general_purpose::STANDARD.encode(BODY),"last":true,
                }),
            );
        }
        let reply = client.await.unwrap();
        assert!(
            reply.starts_with("HTTP/1.1 200 ")
                && reply.contains("Cache-Control: private, no-store")
        );
        assert_eq!(reply.contains(BODY), method == "GET");
    }
}
