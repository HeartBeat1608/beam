use crate::{identity, receive};

use anyhow::{Context, Result, bail};
use axum_server::tls_rustls::RustlsConfig;
use identity::{Identity, PublicIdentity};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rustls::{RootCertStore, ServerConfig, server::WebPkiClientVerifier};
use std::{
    collections::HashMap,
    io::Cursor,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    fs::File,
    io::AsyncReadExt,
    time::{Instant, timeout},
};
use tokio_util::io::ReaderStream;

const SERVICE: &str = "_beam._tcp.local.";
const PORT: u16 = 53318;

struct PeerAdvertisement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl PeerAdvertisement {
    fn start(identity: &Identity, ip: Ipv4Addr) -> Result<Self> {
        let daemon = ServiceDaemon::new()?;

        let id = &identity.public.id;

        let properties = HashMap::from([
            ("mode".to_owned(), "peer".to_owned()),
            ("id".to_owned(), id.clone()),
            ("protocol".to_owned(), "1".to_owned()),
        ]);

        let service = ServiceInfo::new(
            SERVICE,
            &format!("Beam-{id}"),
            &format!("beam-{id}.local."),
            ip.to_string(),
            PORT,
            properties,
        )?;

        let fullname = service.get_fullname().to_owned();

        daemon.register(service)?;

        Ok(Self { daemon, fullname })
    }

    async fn close(self) {
        if let Ok(rx) = self.daemon.unregister(&self.fullname) {
            let _ = timeout(Duration::from_secs(2), rx.recv_async()).await;
        }

        let _ = self.daemon.shutdown();
    }
}

async fn discover(peer: &PublicIdentity) -> Result<Ipv4Addr> {
    let daemon = ServiceDaemon::new()?;
    let receiver = daemon.browse(SERVICE)?;

    let deadline = Instant::now() + Duration::from_secs(5);

    let mut found = None;

    println!("Searching for paired device...");

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());

        match timeout(remaining, receiver.recv_async()).await {
            Ok(Ok(ServiceEvent::ServiceResolved(info))) => {
                let matches = info.get_property_val_str("mode") == Some("peer")
                    && info.get_property_val_str("id") == Some(peer.id.as_str())
                    && info.get_port() == PORT;

                if matches && let Some(ip) = info.get_addresses_v4().into_iter().next() {
                    found = Some(ip);
                    break;
                }
            }

            Ok(Ok(_)) => {}

            _ => break,
        }
    }

    let _ = daemon.stop_browse(SERVICE);
    let _ = daemon.shutdown();

    found.context("Peer not found. Check the listener or use --peer-ip.")
}

fn server_tls(local: &Identity, remote: &PublicIdentity) -> Result<RustlsConfig> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let mut roots = RootCertStore::empty();

    // Accept only the explicitly selected peer.
    roots.add(remote.certificate()?)?;

    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build()?;

    let mut cert_reader = Cursor::new(local.cert_pem.as_bytes());

    let certificates = rustls_pemfile::certs(&mut cert_reader).collect::<Result<Vec<_>, _>>()?;

    let mut key_reader = Cursor::new(local.key_pem.as_bytes());

    let private_key =
        rustls_pemfile::private_key(&mut key_reader)?.context("Device private key is missing")?;

    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(verifier)
        .with_single_cert(certificates, private_key)?;

    config.alpn_protocols = vec![b"http/1.1".to_vec()];

    Ok(RustlsConfig::from_config(Arc::new(config)))
}

fn client(local: &Identity, remote: &PublicIdentity, ip: Ipv4Addr) -> Result<reqwest::Client> {
    let certificate = reqwest::Certificate::from_pem(remote.ca_pem.as_bytes())?;

    let identity_pem = format!("{}\n{}", local.cert_pem, local.key_pem,);

    let client_identity = reqwest::Identity::from_pem(identity_pem.as_bytes())?;

    let client = reqwest::Client::builder()
        .use_rustls_tls()
        .identity(client_identity)
        .tls_built_in_root_certs(false)
        .add_root_certificate(certificate)
        .resolve(&remote.hostname(), SocketAddr::from((ip, PORT)))
        .https_only(true)
        .http1_only()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60))
        .build()?;

    Ok(client)
}

pub async fn listen(
    alias: &str,
    directory: PathBuf,
    ip: Ipv4Addr,
    max_bytes: u64,
    allow_clipboard: bool,
) -> Result<()> {
    let local = identity::load_identity()?;
    let remote = identity::load_peer(alias)?;

    let tls = server_tls(&local, &remote)?;

    let app = receive::peer_router(directory.clone(), max_bytes, allow_clipboard)?;

    let addr = SocketAddr::from((ip, PORT));

    let listener = std::net::TcpListener::bind(addr)?;

    listener.set_nonblocking(true)?;

    let advertisement = match PeerAdvertisement::start(&local, ip) {
        Ok(adv) => Some(adv),

        Err(err) => {
            eprintln!("Discovery unavailable: {err}");
            None
        }
    };

    let handle = axum_server::Handle::new();
    let shutdown_handle = handle.clone();

    let shutdown = tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;

        shutdown_handle.graceful_shutdown(Some(Duration::from_secs(15)));
    });

    println!("\nBeam — Secure Listener");
    println!("Accepting transfers from: {alias}");
    println!("Destination: {}", directory.display());
    println!("Listening on: {addr}");
    println!("Authentication: Mutual TLS");
    println!("Clipboard enabled: {allow_clipboard}");
    println!("\nPress Ctrl+C to stop.\n");

    let result = axum_server::from_tcp_rustls(listener, tls)?
        .handle(handle)
        .serve(app.into_make_service())
        .await;

    shutdown.abort();

    if let Some(advertisement) = advertisement {
        advertisement.close().await;
    }

    result?;

    Ok(())
}

pub async fn send_files(
    paths: Vec<PathBuf>,
    alias: &str,
    override_ip: Option<Ipv4Addr>,
) -> Result<()> {
    let local = identity::load_identity()?;
    let remote = identity::load_peer(alias)?;

    // Validate the entire selection before sending.
    for path in &paths {
        let metadata = tokio::fs::metadata(path).await?;

        if !metadata.is_file() {
            bail!("Native transfer requires regular files: {}", path.display());
        }
    }

    let ip = match override_ip {
        Some(ip) => ip,
        None => discover(&remote).await?,
    };

    let client = client(&local, &remote, ip)?;

    let url = format!("https://{}:{PORT}/v1/files", remote.hostname(),);

    println!("Connecting to {alias} at {ip}...");

    for path in paths {
        let file = File::open(&path).await?;
        let metadata = file.metadata().await?;

        let size = metadata.len();

        let filename = path
            .file_name()
            .context("Invalid filename")?
            .to_string_lossy()
            .into_owned();

        let encoded = utf8_percent_encode(&filename, NON_ALPHANUMERIC).to_string();

        let stream = ReaderStream::with_capacity(file.take(size), 64 * 1024);

        println!("Sending {filename} ({:.2} MiB)", size as f64 / 1048576.0,);

        let response = client
            .post(&url)
            .header("Content-Type", "application/octet-stream")
            .header("Content-Length", size)
            .header("X-File-Name", encoded)
            .header("X-File-Size", size)
            .body(reqwest::Body::wrap_stream(stream))
            .send()
            .await?;

        if !response.status().is_success() {
            bail!("Receiver rejected {filename}: {}", response.status(),);
        }

        println!("Confirmed by receiver: {filename}");
    }

    println!("\nAll transfers completed.");

    Ok(())
}

pub async fn send_clipboard(alias: &str, override_ip: Option<Ipv4Addr>) -> Result<()> {
    let content = crate::clipboard::read_text().await?;

    let local = identity::load_identity()?;
    let remote = identity::load_peer(alias)?;

    let ip = match override_ip {
        Some(ip) => ip,
        None => discover(&remote).await?,
    };

    let client = client(&local, &remote, ip)?;

    let url = format!("https://{}:{PORT}/v1/clipboard", remote.hostname(),);

    client
        .post(url)
        .header("Content-Type", "text/plain; charset=utf-8")
        .body(content)
        .send()
        .await?
        .error_for_status()?;

    println!("Clipboard transferred to {alias}.");

    Ok(())
}
