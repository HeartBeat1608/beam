use crate::session;

use anyhow::{Result, bail};
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::Html,
    routing::get,
};
use futures_util::StreamExt;
use percent_encoding::percent_decode_str;
use std::{
    io::ErrorKind,
    net::Ipv4Addr,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{fs::File, io::AsyncWriteExt, sync::Semaphore, time::timeout};
use uuid::Uuid;

type UploadError = (StatusCode, &'static str);

#[derive(Clone)]
struct Receiver {
    directory: PathBuf,
    max_bytes: u64,
    slots: Arc<Semaphore>,
}

struct UploadGuard {
    path: PathBuf,
    committed: bool,
}

impl Drop for UploadGuard {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub async fn receive(directory: PathBuf, ip: Ipv4Addr, max_bytes: u64) -> Result<()> {
    let directory = directory.canonicalize()?;

    if !directory.is_dir() {
        bail!("Destination must be a directory");
    }

    let state = Receiver {
        directory: directory.clone(),
        max_bytes,
        slots: Arc::new(Semaphore::new(1)),
    };

    let token = Uuid::new_v4().simple().to_string();
    let route = format!("/receive/{token}");

    let app = Router::new()
        .route(&route, get(upload_page).post(upload))
        .with_state(state);

    println!("\nBeam — Receive Files");
    println!("Destination: {}", directory.display());
    println!("File limit: {} MiB", max_bytes / 1024 / 1024);

    session::serve(app, ip, &route).await
}

async fn upload_page() -> ([(header::HeaderName, &'static str); 1], Html<&'static str>) {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(include_str!("../assets/receive.html")),
    )
}

fn validate_filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.chars().any(char::is_control)
        && name.len() <= 255
}

async fn upload(
    State(state): State<Receiver>,
    headers: HeaderMap,
    body: Body,
) -> Result<String, UploadError> {
    let _permit = state.slots.try_acquire().map_err(|_| {
        (
            StatusCode::TOO_MANY_REQUESTS,
            "Another upload is already active",
        )
    })?;

    let encoded_name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .ok_or((StatusCode::BAD_REQUEST, "Missing filename"))?;

    let filename = percent_decode_str(encoded_name)
        .decode_utf8()
        .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid filename encoding"))?
        .into_owned();

    if !validate_filename(&filename) {
        return Err((StatusCode::BAD_REQUEST, "Invalid filename"));
    }

    let expected = headers
        .get("x-file-size")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or((StatusCode::BAD_REQUEST, "Missing or invalid file size"))?;

    if expected > state.max_bytes {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "File exceeds configured limit",
        ));
    }

    let path = state.directory.join(&filename);

    let std_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|err| {
            if err.kind() == ErrorKind::AlreadyExists {
                (StatusCode::CONFLICT, "A file with this name already exists")
            } else {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not create destination file",
                )
            }
        })?;

    let mut guard = UploadGuard {
        path,
        committed: false,
    };

    let mut file = File::from_std(std_file);
    let mut stream = body.into_data_stream();

    let started = Instant::now();
    let mut last_update = Instant::now();
    let mut received = 0u64;

    println!("\nReceiving: {filename:?}");

    loop {
        let next = timeout(Duration::from_secs(30), stream.next())
            .await
            .map_err(|_| (StatusCode::REQUEST_TIMEOUT, "Upload stalled"))?;

        let Some(chunk) = next else {
            break;
        };

        let chunk = chunk.map_err(|_| (StatusCode::BAD_REQUEST, "Transfer interrupted"))?;

        let next_size = received
            .checked_add(chunk.len() as u64)
            .ok_or((StatusCode::PAYLOAD_TOO_LARGE, "Invalid upload size"))?;

        if next_size > expected || next_size > state.max_bytes {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "Upload exceeds declared size",
            ));
        }

        file.write_all(&chunk)
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Could not write file"))?;

        received = next_size;

        if last_update.elapsed() >= Duration::from_millis(250) {
            print_progress(received, expected, started);
            last_update = Instant::now();
        }
    }

    if received != expected {
        return Err((StatusCode::BAD_REQUEST, "Incomplete transfer"));
    }

    file.flush()
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Could not flush file"))?;

    file.sync_all()
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Could not sync file"))?;

    guard.committed = true;

    print_progress(received, expected, started);

    eprintln!("\nTransfer complete.");
    println!("Saved to: {}", guard.path.display());

    Ok(format!("Received {filename} successfully"))
}

fn print_progress(received: u64, total: u64, started: Instant) {
    let percentage = if total == 0 {
        100.0
    } else {
        received as f64 / total as f64 * 100.0
    };

    let elapsed = started.elapsed().as_secs_f64().max(0.001);

    let mib = 1024.0 * 1024.0;
    let speed = received as f64 / mib / elapsed;

    eprint!(
        "\r{:>5.1}% | {:.2}/{:.2} MiB | {:.2} MiB/s",
        percentage,
        received as f64 / mib,
        total as f64 / mib,
        speed,
    );
}

pub(crate) fn peer_router(
    directory: PathBuf,
    max_bytes: u64,
    allow_clipboard: bool,
) -> Result<Router> {
    use axum::{extract::DefaultBodyLimit, routing::post};

    let directory = directory.canonicalize()?;

    if !directory.is_dir() {
        bail!("Destination must be a directory");
    }

    let state = Receiver {
        directory,
        max_bytes,
        slots: Arc::new(Semaphore::new(1)),
    };

    let mut app = Router::new()
        .route("/v1/files", post(upload))
        .with_state(state);

    if allow_clipboard {
        app = app.route("/v1/clipboard", post(crate::clipboard::copy_to_mac));
    }

    Ok(app.layer(DefaultBodyLimit::max(crate::text::MAX_TEXT_BYTES)))
}
