#![cfg(unix)]
//! Integration tests for the `rondi-server` HTTP/JSON Unix-socket daemon.

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use rondi::{DatabaseConfig, Store, StoreOptions, Update};
use rondi_server::{ServerConfig, prepare_server, run};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::net::UnixStream;
use tokio::task::JoinHandle;

/// `prepare_server` binds sockets via a temporary `fchdir`, so concurrent tests
/// in the same process serialize preparation while running independently after.
static PREPARE_LOCK: Mutex<()> = Mutex::new(());

struct RunningServer {
    _dir: tempfile::TempDir,
    root: PathBuf,
    socket: PathBuf,
    task: Option<JoinHandle<()>>,
}

impl RunningServer {
    fn start() -> Self {
        Self::start_with(256, StoreOptions::default())
    }

    fn start_with(queue_capacity: usize, store: StoreOptions) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let socket = dir.path().join("rondi.sock");
        let prepared = {
            let _guard = PREPARE_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            prepare_server(ServerConfig {
                root: root.clone(),
                socket: socket.clone(),
                queue_capacity,
                store,
            })
            .expect("prepare server")
        };
        let task = tokio::spawn(async move {
            let _ = run(prepared).await;
        });
        Self {
            _dir: dir,
            root,
            socket,
            task: Some(task),
        }
    }

    async fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn send_raw(socket: &Path, method: Method, uri: &str, body: Vec<u8>) -> (StatusCode, Value) {
    let stream = UnixStream::connect(socket)
        .await
        .expect("connect unix socket");
    let (mut sender, conn) = http1::handshake(TokioIo::new(stream))
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("build request");
    let response = sender.send_request(request).await.expect("send request");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    let payload: Value = serde_json::from_slice(&bytes).expect("json response");
    (status, payload)
}

async fn send_json(socket: &Path, method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
    send_raw(socket, method, uri, serde_json::to_vec(&body).unwrap()).await
}

#[test]
fn prepare_server_rejects_zero_queue_capacity_and_locked_store() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let socket = dir.path().join("zero.sock");

    let zero_err = {
        let _guard = PREPARE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prepare_server(ServerConfig {
            root: root.clone(),
            socket: socket.clone(),
            queue_capacity: 0,
            store: StoreOptions::default(),
        })
        .err()
        .expect("zero queue_capacity must fail")
    };
    assert!(
        zero_err.to_string().contains("queue capacity"),
        "{zero_err}"
    );
    assert!(!socket.exists());

    let _held = Store::open(&root).unwrap();
    let locked_err = {
        let _guard = PREPARE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prepare_server(ServerConfig {
            root: root.clone(),
            socket: socket.clone(),
            queue_capacity: 8,
            store: StoreOptions::default(),
        })
        .err()
        .expect("already-locked store must fail")
    };
    assert!(
        locked_err.to_string().contains("ownership lock"),
        "{locked_err}"
    );
    assert!(!socket.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_create_update_idempotency_and_fetch_roundtrip() {
    let mut server = RunningServer::start();

    let (status, health) = send_raw(&server.socket, Method::GET, "/v1/health", Vec::new()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health, json!({"status": "ok", "api_version": 1}));

    let create_body = json!({
        "name": "cpu_load",
        "config": {
            "step": 10,
            "heartbeat": 20,
            "rows": 6,
            "start": 1_700_000_000
        }
    });
    let (status, created) = send_json(
        &server.socket,
        Method::POST,
        "/v1/databases",
        create_body.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["status"], "created");

    // Duplicate create -> 409 already_exists.
    let (status, dup) = send_json(&server.socket, Method::POST, "/v1/databases", create_body).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(dup["error"]["code"], "already_exists");

    // Durable update + exact retry with same request ID -> both 200 durable.
    let first_update = json!({
        "id": "req-1",
        "timestamp": 1_700_000_010,
        "value": 42.5
    });
    for _ in 0..2 {
        let (status, body) = send_json(
            &server.socket,
            Method::POST,
            "/v1/databases/cpu_load/updates",
            first_update.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "durable");
    }

    // Reusing request ID with different payload -> 409 conflict.
    let (status, conflict) = send_json(
        &server.socket,
        Method::POST,
        "/v1/databases/cpu_load/updates",
        json!({
            "id": "req-1",
            "timestamp": 1_700_000_020,
            "value": 99.0
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict["error"]["code"], "conflict");

    // Out-of-order timestamp -> 409 conflict.
    let (status, ooo) = send_json(
        &server.socket,
        Method::POST,
        "/v1/databases/cpu_load/updates",
        json!({
            "id": "req-2",
            "timestamp": 1_700_000_005,
            "value": 10.0
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(ooo["error"]["code"], "conflict");

    // Explicit null value (unknown point) -> 200 durable.
    let (status, _) = send_json(
        &server.socket,
        Method::POST,
        "/v1/databases/cpu_load/updates",
        json!({
            "id": "req-3",
            "timestamp": 1_700_000_020,
            "value": null
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, fetched) = send_raw(
        &server.socket,
        Method::GET,
        "/v1/databases/cpu_load/points",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["database"], "cpu_load");
    let points = fetched["points"].as_array().unwrap();
    assert_eq!(points.len(), 2);
    assert_eq!(
        points[0],
        json!({"timestamp": 1_700_000_010, "value": 42.5})
    );
    assert_eq!(
        points[1],
        json!({"timestamp": 1_700_000_020, "value": null})
    );

    // Dropping the server unlinks its socket file.
    let socket_path = server.socket.clone();
    server.stop().await;
    assert!(!socket_path.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routing_validation_body_limit_and_corruption_status_codes() {
    let server = RunningServer::start();

    // Malformed JSON -> 400 invalid_json on both POST endpoints.
    for uri in ["/v1/databases", "/v1/databases/demo/updates"] {
        let (status, body) =
            send_raw(&server.socket, Method::POST, uri, b"{not json".to_vec()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(body["error"]["code"], "invalid_json", "{uri}");
    }

    // Invalid database name & invalid config -> 400 invalid_request.
    let (status, bad_name) = send_json(
        &server.socket,
        Method::POST,
        "/v1/databases",
        json!({
            "name": "bad.name",
            "config": {"step": 10, "heartbeat": 20, "rows": 5, "start": 1_700_000_000}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_name["error"]["code"], "invalid_request");

    let (status, bad_cfg) = send_json(
        &server.socket,
        Method::POST,
        "/v1/databases",
        json!({
            "name": "demo",
            "config": {"step": 0, "heartbeat": 20, "rows": 5, "start": 1_700_000_000}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_cfg["error"]["code"], "invalid_request");

    // Valid database creation for subsequent validation checks.
    let (status, _) = send_json(
        &server.socket,
        Method::POST,
        "/v1/databases",
        json!({
            "name": "demo",
            "config": {"step": 10, "heartbeat": 20, "rows": 5, "start": 1_700_000_000}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Empty or oversized (>128 byte) request ID -> 400 invalid_request.
    for bad_id in ["", &"x".repeat(129)] {
        let (status, body) = send_json(
            &server.socket,
            Method::POST,
            "/v1/databases/demo/updates",
            json!({"id": bad_id, "timestamp": 1_700_000_010, "value": 1.0}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], "invalid_request");
    }

    // Missing database -> 404 not_found on update and fetch.
    let (status, body) = send_json(
        &server.socket,
        Method::POST,
        "/v1/databases/missing/updates",
        json!({"id": "m1", "timestamp": 1_700_000_010, "value": 1.0}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");

    let (status, body) = send_raw(
        &server.socket,
        Method::GET,
        "/v1/databases/missing/points",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");

    // Regression checks for URI routing bugs (/v1/databases/updates, nested
    // suffixes, wrong HTTP methods) -> 404 unknown endpoint.
    for (method, uri) in [
        (Method::POST, "/v1/databases/updates"),
        (Method::GET, "/v1/databases/points"),
        (Method::POST, "/v1/databases/demo/updates/updates"),
        (Method::GET, "/v1/databases/demo/points/points"),
        (Method::GET, "/v1/databases/demo///points"),
        (Method::POST, "/v1/health"),
        (Method::GET, "/v1/databases"),
        (Method::GET, "/unknown"),
    ] {
        let (status, body) = send_raw(&server.socket, method.clone(), uri, Vec::new()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(body["error"]["code"], "not_found", "{method} {uri}");
        assert_eq!(
            body["error"]["message"], "unknown endpoint",
            "{method} {uri}"
        );
    }

    // Oversized body (> 1 MiB) -> 413 body_too_large.
    let huge = vec![b' '; 1024 * 1024 + 64];
    let (status, body) = send_raw(&server.socket, Method::POST, "/v1/databases", huge).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body["error"]["code"], "body_too_large");

    // Corrupted on-disk database -> 500 storage_corrupt.
    std::fs::write(server.root.join("demo.rondi"), b"corrupt-bytes").unwrap();
    let (status, body) = send_raw(
        &server.socket,
        Method::GET,
        "/v1/databases/demo/points",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"]["code"], "storage_corrupt");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_replays_journal_for_existing_db_and_skips_deleted_db() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let socket = dir.path().join("recover.sock");

    let cfg = DatabaseConfig {
        step: 10,
        heartbeat: 20,
        rows: 5,
        start: 1_700_000_000,
    };
    let baseline = {
        let store = Store::open(&root).unwrap();
        store.create("kept", cfg.clone()).unwrap();
        store.create("gone", cfg).unwrap();
        let before = std::fs::read(root.join("kept.rondi")).unwrap();
        store
            .update_durable(
                "kept",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(77.0),
                },
                "recover-kept",
            )
            .unwrap();
        store
            .update_durable(
                "gone",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(11.0),
                },
                "recover-gone",
            )
            .unwrap();
        before
    };
    // Simulate a crash after journal sync before `kept.rondi` received the
    // update, and remove `gone.rondi` so startup also exercises skipped records.
    std::fs::write(root.join("kept.rondi"), baseline).unwrap();
    std::fs::remove_file(root.join("gone.rondi")).unwrap();

    let prepared = {
        let _guard = PREPARE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prepare_server(ServerConfig {
            root: root.clone(),
            socket: socket.clone(),
            queue_capacity: 16,
            store: StoreOptions {
                max_rows: 100,
                idempotency_window: Duration::from_secs(3600),
            },
        })
        .expect("prepare server after simulated crash")
    };
    let task = tokio::spawn(async move {
        let _ = run(prepared).await;
    });

    let (status, fetched) = send_raw(
        &socket,
        Method::GET,
        "/v1/databases/kept/points",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        fetched["points"],
        json!([{"timestamp": 1_700_000_010, "value": 77.0}])
    );

    task.abort();
    let _ = task.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_http_readers_and_writers_never_observe_partial_frames() {
    let server = RunningServer::start();
    let (status, _) = send_json(
        &server.socket,
        Method::POST,
        "/v1/databases",
        json!({
            "name": "shared",
            "config": {"step": 1, "heartbeat": 10, "rows": 32, "start": 1_700_000_000}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let writer_socket = server.socket.clone();
    let writer = tokio::spawn(async move {
        for i in 1..=80_i64 {
            let (status, body) = send_json(
                &writer_socket,
                Method::POST,
                "/v1/databases/shared/updates",
                json!({
                    "id": format!("w-{i}"),
                    "timestamp": 1_700_000_000 + i,
                    "value": i as f64
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "write {i}: {body}");
        }
    });

    let mut readers = Vec::new();
    for _ in 0..4 {
        let reader_socket = server.socket.clone();
        readers.push(tokio::spawn(async move {
            for _ in 0..40 {
                let (status, body) = send_raw(
                    &reader_socket,
                    Method::GET,
                    "/v1/databases/shared/points",
                    Vec::new(),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "concurrent fetch failed: {body}");
                assert_eq!(body["database"], "shared");
            }
        }));
    }

    writer.await.unwrap();
    for reader in readers {
        reader.await.unwrap();
    }
}
