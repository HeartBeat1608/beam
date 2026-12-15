use async_stream::try_stream;
use axum::{
    body::{Body, Bytes},
    http::{StatusCode, header},
    response::Response,
};
use futures_util::{Stream, StreamExt};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use std::{io, path::PathBuf, process::Stdio};
use tokio::process::{Child, ChildStdout, Command};
use tokio_util::io::ReaderStream;

pub async fn stream_directory(directory: PathBuf, name: String) -> Result<Response, StatusCode> {
    let parent = directory.parent().ok_or(StatusCode::BAD_REQUEST)?;
    let basename = directory.file_name().ok_or(StatusCode::BAD_REQUEST)?;
    let relative = PathBuf::from(".").join(basename);

    let mut child = Command::new("/usr/bin/tar")
        .args(["-cf", "-", "-C"])
        .arg(parent)
        .arg(relative)
        .env("COPYFILE_DISABLE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let stdout = child
        .stdout
        .take()
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;

    let filename = format!("{name}.tar");

    let encoded = utf8_percent_encode(&filename, NON_ALPHANUMERIC).to_string();

    let disposition = format!("attachment; filename=\"folder.tar\"; filename*=UTF-8''{encoded}");

    println!("Streaming directory: {directory:?}");

    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-tar")
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(Body::from_stream(archive_stream(child, stdout)))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

fn archive_stream(
    mut child: Child,
    stdout: ChildStdout,
) -> impl Stream<Item = Result<Bytes, io::Error>> {
    try_stream! {
        let mut stream = ReaderStream::with_capacity(stdout, 64 * 1024);

        while let Some(chunk) = stream.next().await {
            yield chunk?;
        }

        let status = child.wait().await?;

        if !status.success() {
            Err(io::Error::other(format!("Archive process failed: {status}")))?;
        }

        println!("Archive streamed successfully");
    }
}
