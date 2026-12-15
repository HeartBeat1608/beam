use std::{
    io::{self, Read},
    net::Ipv4Addr,
    sync::Arc,
};

use anyhow::{Result, bail};
use axum::{Router, extract::State, http::header, response::Html, routing::get};
use uuid::Uuid;

use crate::session;

pub const MAX_TEXT_BYTES: usize = 1024 * 1024;

pub fn read_stdin() -> Result<String> {
    let mut bytes = Vec::new();

    io::stdin()
        .lock()
        .take((MAX_TEXT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;

    if bytes.len() > MAX_TEXT_BYTES {
        bail!("Text exceeds the 1 MiB limit");
    }

    Ok(String::from_utf8(bytes)?)
}

pub async fn send(text: String, ip: Ipv4Addr) -> Result<()> {
    if text.len() > MAX_TEXT_BYTES {
        bail!("Text exceeds the 1 MiB limit");
    }

    if text.is_empty() {
        bail!("No text to share");
    }

    println!("\nBeam - Share Text");
    println!("Size: {} bytes", text.len());

    let token = Uuid::new_v4().simple().to_string();
    let route = format!("/text/{token}");
    let raw_route = format!("{route}/raw");

    let app = Router::new()
        .route(&route, get(page))
        .route(&raw_route, get(raw_text))
        .with_state(Arc::new(text));

    session::serve(app, ip, &route).await
}

async fn page() -> ([(header::HeaderName, &'static str); 1], Html<&'static str>) {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(include_str!("../assets/text.html")),
    )
}

async fn raw_text(
    State(text): State<Arc<String>>,
) -> ([(header::HeaderName, &'static str); 3], String) {
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (
                header::HeaderName::from_static("x-content-type-options"),
                "no-sniff",
            ),
        ],
        text.as_ref().clone(),
    )
}
