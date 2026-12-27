use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rondi::{DatabaseConfig, Store, StoreError, StoreOptions, Update};
use serde::Deserialize;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::UnixListener;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Duration, timeout};

#[cfg_attr(not(test), warn(clippy::undocumented_unsafe_blocks))]
pub mod rrdcached;

/// Default bound on the memory held by values the `rrdcached` cache has
/// accepted but not yet written. Files are written early once their values
/// take half of it.
pub const DEFAULT_RRDCACHED_QUEUE_BYTES: usize = 256 * 1024 * 1024;

/// Maximum concurrent HTTP/JSON client connections served at once.
const MAX_HTTP_CONNECTIONS: usize = 1024;

/// Maximum wall-clock time allowed for one non-keep-alive HTTP/JSON request.
const HTTP_CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub root: PathBuf,
    pub socket: PathBuf,
    pub queue_capacity: usize,
    pub store: StoreOptions,
}

#[derive(Deserialize)]
struct CreateBody {
    name: String,
    config: DatabaseConfig,
}
#[derive(Deserialize)]
struct UpdateBody {
    id: String,
    timestamp: i64,
    value: Option<f64>,
}
struct Pending {
    name: String,
    update: Update,
    id: String,
    reply: oneshot::Sender<Result<(), StoreError>>,
}

/// A JSON daemon prepared before runtime threads start.
pub struct PreparedServer {
    args: ServerConfig,
    store: Store,
    listener: std::os::unix::net::UnixListener,
    socket_file: rrdcached::SocketFile,
}

/// Recover the store and publish a mode-0600 socket using a private staging
/// directory. Call before starting any threads because binding uses fchdir.
pub fn prepare_server(args: ServerConfig) -> Result<PreparedServer, Box<dyn std::error::Error>> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .json()
        .with_env_filter(filter)
        .try_init();
    if args.queue_capacity == 0 {
        return Err("queue capacity must be positive".into());
    }
    let store = Store::open_with(&args.root, args.store)?;
    let (replayed, skipped) = store.recover_counting_skipped()?;
    if skipped > 0 {
        tracing::warn!(
            skipped,
            "server_journal_records_for_missing_databases_skipped"
        );
    }
    tracing::info!(root = %args.root.display(), recovered = replayed, "server_started");
    let (listener, socket_file) = rrdcached::open_json_listener(&args.socket)?;
    listener.set_nonblocking(true)?;
    Ok(PreparedServer {
        args,
        store,
        listener,
        socket_file,
    })
}

/// Run the prepared local HTTP/JSON daemon, holding its store lock until exit.
pub async fn run(prepared: PreparedServer) -> Result<(), Box<dyn std::error::Error>> {
    let PreparedServer {
        args,
        store,
        listener,
        socket_file,
    } = prepared;
    let listener = UnixListener::from_std(listener)?;
    let (tx, mut rx) = mpsc::channel::<Pending>(args.queue_capacity);
    let store = Arc::new(store);
    let worker_store = Arc::clone(&store);
    let worker = tokio::task::spawn_blocking(move || {
        while let Some(request) = rx.blocking_recv() {
            let database = request.name.clone();
            let timestamp = request.update.timestamp;
            let request_id = request.id.clone();
            let result = worker_store.update_durable(&request.name, request.update, &request.id);
            match &result {
                Ok(()) => tracing::info!(database, timestamp, request_id, "write_durable"),
                Err(error) => {
                    tracing::error!(database, timestamp, request_id, error = %error, "write_failed")
                }
            }
            let _ = request.reply.send(result);
        }
    });

    let semaphore = Arc::new(Semaphore::new(MAX_HTTP_CONNECTIONS));
    let mut connections = JoinSet::new();
    let mut shutdown_signals = {
        use tokio::signal::unix::{SignalKind, signal};
        (
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
        )
    };
    loop {
        while connections.try_join_next().is_some() {}
        let permit = tokio::select! {
            _ = connections.join_next(), if !connections.is_empty() => continue,
            _ = shutdown_signals.0.recv() => break,
            _ = shutdown_signals.1.recv() => break,
            permit = Arc::clone(&semaphore).acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => break,
            },
        };
        let accepted = tokio::select! {
            _ = connections.join_next(), if !connections.is_empty() => {
                drop(permit);
                continue;
            }
            _ = shutdown_signals.0.recv() => break,
            _ = shutdown_signals.1.recv() => break,
            accepted = listener.accept() => accepted,
        };
        let (stream, _) = match accepted {
            Ok(accepted) => accepted,
            // rrdcached logs a failed accept(2) and keeps
            // listening. The pause stops an
            // exhausted descriptor table from spinning the loop.
            Err(error) => {
                tracing::error!(error = %error, "server_accept_failed");
                drop(permit);
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let sender = tx.clone();
        let request_store = Arc::clone(&store);
        connections.spawn(async move {
            let _permit = permit;
            let service = service_fn(move |request| {
                let sender = sender.clone();
                let store = Arc::clone(&request_store);
                async move { Ok::<_, Infallible>(handle(request, sender, store).await) }
            });
            match timeout(
                HTTP_CONNECTION_TIMEOUT,
                http1::Builder::new()
                    .keep_alive(false)
                    .serve_connection(TokioIo::new(stream), service),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(error = %error, "request_failed"),
                Err(_) => tracing::warn!("request_timed_out"),
            }
        });
    }
    drop(tx);
    let drained = timeout(Duration::from_secs(30), async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        connections.abort_all();
        while connections.join_next().await.is_some() {}
        tracing::warn!("shutdown_drain_timeout");
    }
    worker.await?;
    drop(listener);
    drop(socket_file);
    tracing::info!("server_stopped");
    Ok(())
}

fn subresource_name<'a>(path: &'a str, suffix: &str) -> Option<&'a str> {
    let rest = path.strip_prefix("/v1/databases/")?;
    let name = rest.strip_suffix(suffix)?;
    (!name.contains('/')).then_some(name)
}

async fn handle(
    request: Request<Incoming>,
    sender: mpsc::Sender<Pending>,
    store: Arc<Store>,
) -> Response<Full<Bytes>> {
    let (parts, body) = request.into_parts();
    let body = match Limited::new(body, 1024 * 1024).collect().await {
        Ok(body) => body.to_bytes(),
        Err(_) => {
            return api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
                "request body exceeds 1 MiB",
            );
        }
    };
    handle_request(parts.method.as_str(), parts.uri.path(), body, sender, store).await
}

async fn handle_request(
    method: &str,
    path: &str,
    body: Bytes,
    sender: mpsc::Sender<Pending>,
    store: Arc<Store>,
) -> Response<Full<Bytes>> {
    match (method, path) {
        ("GET", "/v1/health") => response(
            StatusCode::OK,
            serde_json::json!({"status":"ok","api_version":1}),
        ),
        ("POST", "/v1/databases") => {
            let request: CreateBody = match serde_json::from_slice(&body) {
                Ok(request) => request,
                Err(error) => {
                    return api_error(StatusCode::BAD_REQUEST, "invalid_json", &error.to_string());
                }
            };
            let create_store = Arc::clone(&store);
            match tokio::task::spawn_blocking(move || {
                create_store.create(&request.name, request.config)
            })
            .await
            {
                Ok(Ok(())) => {
                    response(StatusCode::CREATED, serde_json::json!({"status":"created"}))
                }
                Ok(Err(error)) => store_error(error),
                Err(_) => api_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "storage_unavailable",
                    "database creation worker failed",
                ),
            }
        }
        ("POST", _) if subresource_name(path, "/updates").is_some() => {
            let name = subresource_name(path, "/updates").unwrap_or_default();
            let request: UpdateBody = match serde_json::from_slice(&body) {
                Ok(request) => request,
                Err(error) => {
                    return api_error(StatusCode::BAD_REQUEST, "invalid_json", &error.to_string());
                }
            };
            let (reply, result) = oneshot::channel();
            let pending = Pending {
                name: name.into(),
                update: Update {
                    timestamp: request.timestamp,
                    value: request.value,
                },
                id: request.id,
                reply,
            };
            if let Err(error) = sender.try_send(pending) {
                return match error {
                    mpsc::error::TrySendError::Full(_) => response(
                        StatusCode::TOO_MANY_REQUESTS,
                        serde_json::json!({"error":{"code":"queue_full","message":"retry request"}}),
                    ),
                    mpsc::error::TrySendError::Closed(_) => response(
                        StatusCode::SERVICE_UNAVAILABLE,
                        serde_json::json!({"error":{"code":"worker_unavailable","message":"write worker stopped"}}),
                    ),
                };
            }
            match result.await {
                Ok(Ok(())) => response(StatusCode::OK, serde_json::json!({"status":"durable"})),
                Ok(Err(error)) => store_error(error),
                Err(_) => response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    serde_json::json!({"error":{"code":"worker_unavailable","message":"write worker stopped"}}),
                ),
            }
        }
        ("GET", _) if subresource_name(path, "/points").is_some() => {
            let name = subresource_name(path, "/points")
                .unwrap_or_default()
                .to_owned();
            let fetch_store = Arc::clone(&store);
            match tokio::task::spawn_blocking(move || fetch_store.fetch(&name)).await {
                Ok(Ok(result)) => response(
                    StatusCode::OK,
                    serde_json::to_value(result).unwrap_or_default(),
                ),
                Ok(Err(error)) => store_error(error),
                Err(_) => api_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "storage_unavailable",
                    "database fetch worker failed",
                ),
            }
        }
        _ => response(
            StatusCode::NOT_FOUND,
            serde_json::json!({"error":{"code":"not_found","message":"unknown endpoint"}}),
        ),
    }
}

fn response(status: StatusCode, value: serde_json::Value) -> Response<Full<Bytes>> {
    let body = Bytes::from(serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec()));
    Response::builder()
        .status(status)
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(Full::new(body))
        .expect("valid JSON response")
}

fn api_error(status: StatusCode, code: &str, message: &str) -> Response<Full<Bytes>> {
    response(
        status,
        serde_json::json!({"error":{"code":code,"message":message}}),
    )
}

fn store_error(error: StoreError) -> Response<Full<Bytes>> {
    let (status, code) = match &error {
        StoreError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
        StoreError::AlreadyExists(_) => (StatusCode::CONFLICT, "already_exists"),
        StoreError::OutOfOrder { .. }
        | StoreError::RrdTimestamp(_)
        | StoreError::RequestIdConflict
        | StoreError::Owned
        | StoreError::RrdLocked => (StatusCode::CONFLICT, "conflict"),
        StoreError::InvalidName
        | StoreError::InvalidConfig(_)
        | StoreError::InvalidValue
        | StoreError::RrdExpression(_)
        | StoreError::RrdExpressionBytes(_)
        | StoreError::Rrd(_)
        | StoreError::RrdBytes(_) => (StatusCode::BAD_REQUEST, "invalid_request"),
        StoreError::Io(_) => (StatusCode::SERVICE_UNAVAILABLE, "storage_unavailable"),
        StoreError::FormatVersion(_)
        | StoreError::RrdFormat(_)
        | StoreError::RrdFile(_)
        | StoreError::RrdUnsupported(_)
        | StoreError::Json(_) => (StatusCode::INTERNAL_SERVER_ERROR, "storage_corrupt"),
    };
    response(
        status,
        serde_json::json!({"error":{"code":code,"message":error.to_string()}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subresource_name_rejects_ambiguous_or_nested_paths() {
        assert_eq!(
            subresource_name("/v1/databases/cpu_0-1/updates", "/updates"),
            Some("cpu_0-1")
        );
        assert_eq!(
            subresource_name("/v1/databases/cpu_0-1/points", "/points"),
            Some("cpu_0-1")
        );
        for bad in [
            "/v1/databases/updates",
            "/v1/databases/points",
            "/v1/databases//updates",
            "/v1/databases/foo/updates/updates",
            "/v1/databases/foo/points/points",
            "/v1/databases/foo/bar/updates",
            "/v1/databases/foo///points",
            "/v2/databases/foo/updates",
        ] {
            if bad == "/v1/databases//updates" {
                // Empty database name reaches Store::InvalidName (400), not a traversal.
                assert_eq!(subresource_name(bad, "/updates"), Some(""));
            } else {
                assert_eq!(subresource_name(bad, "/updates"), None, "{bad}");
                assert_eq!(subresource_name(bad, "/points"), None, "{bad}");
            }
        }
    }

    #[test]
    fn socket_file_unlinks_only_matching_socket_inode() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("first.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
        let guard = rrdcached::tests_socket_file(&sock_path);
        drop(listener);
        drop(guard);
        assert!(!sock_path.exists());

        // Replacing the socket with a regular file or another socket must not
        // cause the stale guard to unlink the replacement.
        let replaced_path = dir.path().join("replaced.sock");
        let listener = std::os::unix::net::UnixListener::bind(&replaced_path).unwrap();
        let guard = rrdcached::tests_socket_file(&replaced_path);
        drop(listener);
        std::fs::remove_file(&replaced_path).unwrap();
        std::fs::write(&replaced_path, b"not a socket").unwrap();
        drop(guard);
        assert_eq!(std::fs::read(&replaced_path).unwrap(), b"not a socket");

        let rebound_path = dir.path().join("rebound.sock");
        let staged_second = dir.path().join("rebound_next.sock");
        let first = std::os::unix::net::UnixListener::bind(&rebound_path).unwrap();
        let guard = rrdcached::tests_socket_file(&rebound_path);
        // Bind the replacement socket before replacing `rebound.sock` so
        // LIFO inode allocators (e.g. Linux ext4/overlayfs) assign a distinct inode.
        let _second = std::os::unix::net::UnixListener::bind(&staged_second).unwrap();
        drop(first);
        std::fs::rename(&staged_second, &rebound_path).unwrap();
        drop(guard);
        assert!(rebound_path.exists());
    }

    #[test]
    fn queue_full_and_closed_worker_return_expected_status_codes() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(Store::open(dir.path().join("store")).unwrap());
            let (tx, rx) = mpsc::channel::<Pending>(1);
            let (dummy_tx, _dummy_rx) = oneshot::channel();
            tx.try_send(Pending {
                name: "demo".into(),
                update: Update {
                    timestamp: 1,
                    value: Some(1.0),
                },
                id: "pre".into(),
                reply: dummy_tx,
            })
            .unwrap();

            let body = Bytes::from_static(br#"{"id":"r1","timestamp":2,"value":1.0}"#);
            let full_resp = handle_request(
                "POST",
                "/v1/databases/demo/updates",
                body.clone(),
                tx.clone(),
                Arc::clone(&store),
            )
            .await;
            assert_eq!(full_resp.status(), StatusCode::TOO_MANY_REQUESTS);
            let full_json: serde_json::Value =
                serde_json::from_slice(&full_resp.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            assert_eq!(full_json["error"]["code"], "queue_full");

            drop(rx);
            let closed_resp =
                handle_request("POST", "/v1/databases/demo/updates", body, tx, store).await;
            assert_eq!(closed_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
            let closed_json: serde_json::Value = serde_json::from_slice(
                &closed_resp.into_body().collect().await.unwrap().to_bytes(),
            )
            .unwrap();
            assert_eq!(closed_json["error"]["code"], "worker_unavailable");
        });
    }
}
