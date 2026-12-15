use std::{
    net::Ipv4Addr,
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{StatusCode, header},
    response::Response,
    routing::get,
};
use futures_util::StreamExt;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use tokio::fs::File;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::session;

#[derive(Clone)]
struct Transfer {
    path: PathBuf,
    filename: String,
}

pub async fn send(path: PathBuf, ip: Ipv4Addr) -> Result<()> {
    let path = path.canonicalize()?;
    let metadata = tokio::fs::metadata(&path).await?;

    if !metadata.is_file() {
        bail!("Only regular files are supported for now");
    }

    let filename = path
        .file_name()
        .ok_or_else(|| anyhow!("Invalid filename"))?
        .to_string_lossy()
        .into_owned();

    let transfer = Transfer {
        path,
        filename: filename.clone(),
    };

    let token = Uuid::new_v4().simple().to_string();
    let route = format!("/download/{token}");

    let app = Router::new()
        .route(&route, get(download))
        .with_state(transfer);

    println!("\nBeam - Send File");
    println!("File: {filename}");
    println!("Size: {} bytes", metadata.len());

    session::serve(app, ip, &route).await
}

async fn download(State(transfer): State<Transfer>) -> Result<Response, StatusCode> {
    stream_file(transfer.path, transfer.filename).await
}

pub(crate) async fn stream_file(path: PathBuf, filename: String) -> Result<Response, StatusCode> {
    let file = File::open(&path).await.map_err(|_| StatusCode::NOT_FOUND)?;

    let metadata = file
        .metadata()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let total = metadata.len();
    let started = Instant::now();

    let mut sent = 0u64;
    let mut last_update = Instant::now();

    let stream = ReaderStream::with_capacity(file, 64 * 1024).map(move |result| {
        match &result {
            Ok(chunk) => {
                sent += chunk.len() as u64;

                if last_update.elapsed() >= Duration::from_millis(250) || sent == total {
                    let percent = if total == 0 {
                        100.0
                    } else {
                        sent as f64 / total as f64 * 100.0
                    };

                    let mib = 1024.0 * 1024.0;

                    let speed = sent as f64 / mib / started.elapsed().as_secs_f64().max(0.001);

                    eprint!(
                        "\r{:>5.1}% | {:.2}/{:.2} MiB | {:.2} MiB/s",
                        percent,
                        sent as f64 / mib,
                        total as f64 / mib,
                        speed,
                    );

                    last_update = Instant::now();

                    if sent == total {
                        eprintln!("\nFile streamed.");
                    }
                }
            }

            Err(err) => {
                eprintln!("\nTransfer error: {err}");
            }
        }

        result
    });

    let encoded = utf8_percent_encode(&filename, NON_ALPHANUMERIC).to_string();

    let fallback: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();

    let disposition = format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}");

    println!("Download requested: {}", filename);

    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, metadata.len().to_string())
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Option", "nosniff")
        .body(Body::from_stream(stream))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}
