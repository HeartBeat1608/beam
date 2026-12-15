use crate::{archive, session, transfer};
use anyhow::{Context, Result, bail};
use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{Html, Response},
    routing::get,
};
use std::{net::Ipv4Addr, path::PathBuf, sync::Arc};
use uuid::Uuid;

#[derive(Clone)]
struct Entry {
    path: PathBuf,
    name: String,
    size: u64,
    is_directory: bool,
}

#[derive(Clone)]
struct Share {
    entries: Arc<Vec<Entry>>,
}

pub async fn send(paths: Vec<PathBuf>, ip: Ipv4Addr) -> Result<()> {
    if paths.is_empty() {
        bail!("No files selected");
    }

    let mut entries = Vec::new();

    for path in paths {
        let path = path.canonicalize()?;
        let metadata = std::fs::metadata(&path)?;

        if !metadata.is_file() && !metadata.is_dir() {
            bail!("Unsupported file type: {}", path.display());
        }

        let name = path
            .file_name()
            .context("Invalid file or directory name")?
            .to_string_lossy()
            .into_owned();

        entries.push(Entry {
            path,
            name,
            size: metadata.len(),
            is_directory: metadata.is_dir(),
        });
    }

    if entries.len() == 1 && !entries[0].is_directory {
        return transfer::send(entries.remove(0).path, ip).await;
    }

    let count = entries.len();

    let state = Share {
        entries: Arc::new(entries),
    };

    let token = Uuid::new_v4().simple().to_string();

    let route = format!("/share/{token}");
    let file_route = format!("{route}/{{id}}");

    let app = Router::new()
        .route(&route, get(page))
        .route(&file_route, get(download))
        .with_state(state);

    println!("\nBeam - Share files");
    println!("{count} items selected.");

    session::serve(app, ip, &route).await
}

async fn download(
    Path(id): Path<usize>,
    State(state): State<Share>,
) -> Result<Response, StatusCode> {
    let entry = state
        .entries
        .get(id)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;

    if entry.is_directory {
        archive::stream_directory(entry.path, entry.name).await
    } else {
        transfer::stream_file(entry.path, entry.name).await
    }
}

async fn page(
    State(state): State<Share>,
) -> ([(header::HeaderName, &'static str); 1], Html<String>) {
    let mut rows = String::new();

    for (id, entry) in state.entries.iter().enumerate() {
        let name = escape_html(&entry.name);

        let (label, detail) = if entry.is_directory {
            (format!("{name}.tar"), "Live directory archive".to_owned())
        } else {
            (name, format!("{:.2} MiB", entry.size as f64 / 1048576.0))
        };

        rows.push_str(&format!(
            r##"
    <a class="file" href="#" data-id="{id}">
        <div>
            <strong>{label}</strong>
            <small>{detail}</small>
        </div>
        <span>Download ↓</span>
    </a>
    "##
        ));
    }

    let count = state.entries.len();

    let html = format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="UTF-8">
<meta name="viewport"
      content="width=device-width, initial-scale=1">
<meta name="referrer" content="no-referrer">
<title>Beam</title>
<style>
    * {{ box-sizing: border-box; }}

    body {{
        background: #101114;
        color: #eee;
        font-family: system-ui, sans-serif;
        max-width: 480px;
        padding: 32px 24px;
        margin: auto;
    }}

    h1 {{ color: #a6e4bb; }}
    p {{ color: #999da6; }}

    .file {{
        background: #1e2025;
        border-radius: 12px;
        display: flex;
        justify-content: space-between;
        align-items: center;
        gap: 12px;
        padding: 18px;
        margin: 12px 0;
        text-decoration: none;
        color: #eee;
        overflow-wrap: anywhere;
    }}

    small {{
        color: #999da6;
        display: block;
        margin-top: 6px;
    }}

    span {{
        color: #a6e4bb;
        font-size: 13px;
        flex-shrink: 0;
    }}

    footer {{
        text-align: center;
        color: #888;
        margin-top: 32px;
        font-size: 12px;
    }}
</style>
</head>
<body>
<h1>Beam</h1>
<h2>Shared with you</h2>
<p>{count} items available to download.</p>
{rows}
<footer>Direct from Mac &middot; No cloud</footer>

<script>
    document.querySelectorAll("[data-id]").forEach(a => {{
        a.href = location.pathname + "/" + a.dataset.id;
    }});
</script>
</body>
</html>"#
    );

    ([(header::CACHE_CONTROL, "no-store")], Html(html))
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
