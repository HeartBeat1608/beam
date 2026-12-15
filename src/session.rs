use crate::discovery::Advertisement;
use anyhow::Result;
use axum::Router;
use qrcode::{QrCode, render::unicode::Dense1x2};
use std::{net::Ipv4Addr, time::Duration};
use tokio::net::TcpListener;

pub async fn serve(app: Router, ip: Ipv4Addr, route: &str) -> Result<()> {
    let listener = TcpListener::bind((ip, 0)).await?;
    let port = listener.local_addr()?.port();

    let mode = route.split('/').nth(1).unwrap_or("unknown");

    let advertisement = match Advertisement::start(ip, port, mode) {
        Ok(adv) => Some(adv),
        Err(error) => {
            eprintln!("Discovery unavailable: {error}");
            None
        }
    };

    let url = format!("http://{ip}:{port}{route}");

    let qr = QrCode::new(url.as_bytes())?.render::<Dense1x2>().build();

    println!("\nURL: {url}\n");
    println!("\x1b[30;47m{qr}\x1b[0m");

    println!("\nScan the QR code on your phone.");
    println!("Accepting connections for 10 minutes.");
    println!("Press Ctrl+C to stop accepting connections.\n");

    let result = axum::serve(listener, app)
        .with_graceful_shutdown(async {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = tokio::time::sleep(Duration::from_secs(600)) => {},
            }
        })
        .await;

    if let Some(adv) = advertisement {
        adv.close().await;
    }

    result?;

    println!("\nSession closed.");

    Ok(())
}
