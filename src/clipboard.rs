use crate::{session, text};
use std::{net::Ipv4Addr, process::Stdio};

use anyhow::{Result, bail};
use axum::{
    Router,
    body::Bytes,
    extract::DefaultBodyLimit,
    http::{StatusCode, header},
    response::Html,
    routing::get,
};
use tokio::{io::AsyncWriteExt, process::Command};
use uuid::Uuid;

pub async fn receive(ip: Ipv4Addr) -> Result<()> {
    let token = Uuid::new_v4().simple().to_string();
    let route = format!("/clipboard/{token}");

    let app = Router::new()
        .route(&route, get(page).post(copy_to_mac))
        .layer(DefaultBodyLimit::max(text::MAX_TEXT_BYTES));

    println!("\nBeam - Receive Clipboard");
    println!("Waiting for text from your phone.");

    session::serve(app, ip, &route).await
}

async fn page() -> ([(header::HeaderName, &'static str); 1], Html<&'static str>) {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(include_str!("../assets/paste.html")),
    )
}

pub(crate) async fn copy_to_mac(body: Bytes) -> Result<&'static str, StatusCode> {
    if body.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }

    std::str::from_utf8(&body).map_err(|_| StatusCode::BAD_REQUEST)?;

    let command = if cfg!(target_os = "android") {
        "termux-clipboard-set"
    } else {
        "/usr/bin/pbcopy"
    };

    let mut child = Command::new(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;

    stdin
        .write_all(&body)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    drop(stdin);

    let status = child
        .wait()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if !status.success() {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }

    println!("Mac clipboard updated ({} bytes)", body.len());

    Ok("System clipboard updated.")
}

pub async fn read_text() -> Result<String> {
    let command = if cfg!(target_os = "android") {
        "termux-clipboard-get"
    } else {
        "/usr/bin/pbpaste"
    };

    let output = Command::new(command).output().await?;

    if !output.status.success() {
        bail!("Could not read system clipboard");
    }

    let content = String::from_utf8(output.stdout)?;

    if content.is_empty() {
        bail!("Clipboard contains no text");
    }

    if content.len() > text::MAX_TEXT_BYTES {
        bail!("Clipboard exceeds the size limit");
    }

    Ok(content)
}

pub async fn send(ip: Ipv4Addr) -> Result<()> {
    text::send(read_text().await?, ip).await
}
