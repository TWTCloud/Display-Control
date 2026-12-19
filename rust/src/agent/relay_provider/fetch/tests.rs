// SPDX-License-Identifier: AGPL-3.0-only

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

use crate::relay::policy::{ControlPorts, parse_resource};

use super::*;

fn resource() -> Resource {
    parse_resource(
        &json!({
            "id": "media",
            "label": "Synthetic display",
            "url": "http://media.example.invalid:8080/board/start",
            "paths": ["/board"],
            "methods": ["GET", "HEAD"],
        }),
        &ControlPorts::new(),
    )
    .unwrap()
}

#[tokio::test]
async fn streams_a_single_authorized_exchange_through_an_in_memory_socket() {
    let resource = resource();
    let request = prepare(
        &resource,
        &RelayRequest {
            rid: "1ad074d9-38c8-4e98-89c8-564e78327a90".to_owned(),
            resource: "media".to_owned(),
            method: "GET".to_owned(),
            path: "/board/start?view=local".to_owned(),
            headers: vec![
                ("Accept".to_owned(), "text/html".to_owned()),
                (
                    "Cookie".to_owned(),
                    "view=local; __Host-relay=fixture".to_owned(),
                ),
            ],
            window: 2,
            timeout_ms: 5000,
        },
    )
    .unwrap();
    let (client, mut fixture) = duplex(4096);
    let deadline = Instant::now() + Duration::from_secs(5);
    let peer = tokio::spawn(async move {
        let mut request = Vec::new();
        loop {
            let mut chunk = [0; 128];
            let received = fixture.read(&mut chunk).await.unwrap();
            assert_ne!(received, 0);
            request.extend_from_slice(&chunk[..received]);
            if request.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let request = String::from_utf8(request).unwrap();
        assert!(request.starts_with("GET /board/start?view=local HTTP/1.1\r\n"));
        assert!(request.contains("\r\nHost: media.example.invalid:8080\r\n"));
        assert!(request.contains("\r\nCookie: view=local\r\n"));
        fixture
            .write_all(b"HTTP/1.1 302 Found\r\nLocation: next\r\nSet-Cookie: view=local; Domain=media.example.invalid; Path=/board/\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc")
            .await
            .unwrap();
    });
    let mut response = exchange(&resource, request, client, deadline)
        .await
        .unwrap();
    assert_eq!(response.status, 302);
    assert!(response.has_body);
    assert!(
        response
            .headers
            .contains(&("Location".to_owned(), "/board/next".to_owned()))
    );
    assert!(response.headers.contains(&(
        "Set-Cookie".to_owned(),
        "view=local; Path=/board/".to_owned()
    )));
    assert_eq!(
        response
            .next_chunk(deadline)
            .await
            .unwrap()
            .unwrap()
            .as_ref(),
        b"abc"
    );
    assert!(response.next_chunk(deadline).await.unwrap().is_none());
    peer.await.unwrap();
}
