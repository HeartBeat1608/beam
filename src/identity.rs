use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose,
};
use rustls::pki_types::CertificateDer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Cursor, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub struct PublicIdentity {
    pub id: String,
    pub ca_pem: String,
}

#[derive(Serialize, Deserialize)]
pub struct Identity {
    pub public: PublicIdentity,
    pub cert_pem: String,
    pub key_pem: String,
}

impl PublicIdentity {
    pub fn hostname(&self) -> String {
        format!("beam-{}.invalid", self.id)
    }

    pub fn certificate(&self) -> Result<CertificateDer<'static>> {
        let mut reader = Cursor::new(self.ca_pem.as_bytes());

        let mut certs = rustls_pemfile::certs(&mut reader).collect::<Result<Vec<_>, _>>()?;

        if certs.len() != 1 {
            bail!("Invalid peer certificate");
        }

        Ok(certs.remove(0))
    }

    pub fn fingerprint(&self) -> Result<String> {
        let cert = self.certificate()?;

        Ok(format!("{:x}", Sha256::digest(cert.as_ref())))
    }
}

fn generate() -> Result<Identity> {
    let id = Uuid::new_v4().simple().to_string();
    let hostname = format!("beam-{id}.invalid");

    let ca_key = KeyPair::generate()?;

    let mut ca_params = CertificateParams::new(Vec::<String>::new())?;

    ca_params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca_params
        .distinguished_name
        .push(DnType::CommonName, format!("Beam CA {id}"));

    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];

    let ca_cert = ca_params.self_signed(&ca_key)?;

    let device_key = KeyPair::generate()?;

    let mut device_params = CertificateParams::new(vec![hostname])?;

    device_params
        .distinguished_name
        .push(DnType::CommonName, format!("Beam Device {id}"));
    device_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    device_params.extended_key_usages = vec![
        ExtendedKeyUsagePurpose::ServerAuth,
        ExtendedKeyUsagePurpose::ClientAuth,
    ];

    let device_cert = device_params.signed_by(&device_key, &ca_cert, &ca_key)?;

    Ok(Identity {
        public: PublicIdentity {
            id,
            ca_pem: ca_cert.pem(),
        },
        cert_pem: device_cert.pem(),
        key_pem: device_key.serialize_pem(),
    })
}

fn ensure_private_directory(path: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;

    let metadata = fs::symlink_metadata(path)?;

    if !metadata.is_dir() {
        bail!("Invalid configuration directory");
    }

    let mode = metadata.permissions().mode();
    if mode & 0o777 != 0o700 {
        bail!(
            "Configuration directory is not private: ({:o}) {}",
            mode & 0o777,
            path.display()
        );
    }

    Ok(())
}

fn home() -> Result<PathBuf> {
    let directory = match std::env::var_os("BEAM_HOME") {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".beam"),
    };

    ensure_private_directory(&directory)?;
    ensure_private_directory(&directory.join("peers"))?;

    Ok(directory)
}

fn write_new<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;

    file.write_all(&bytes)?;
    file.sync_all()?;

    Ok(())
}

pub fn load_identity() -> Result<Identity> {
    let path = home()?.join("identity.json");

    match fs::read(&path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),

        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let identity = generate()?;
            write_new(&path, &identity)?;
            Ok(identity)
        }

        Err(err) => Err(err.into()),
    }
}

fn peer_path(alias: &str) -> Result<PathBuf> {
    if alias.is_empty()
        || alias.len() > 64
        || !alias
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == '-' || c == '_')
    {
        bail!("Invalid peer name");
    }

    Ok(home()?.join("peers").join(format!("{alias}.json")))
}

pub fn load_peer(alias: &str) -> Result<PublicIdentity> {
    let path = peer_path(alias)?;
    let bytes = fs::read(path).with_context(|| format!("Peer '{alias}' is not paired"))?;

    Ok(serde_json::from_slice(&bytes)?)
}

pub fn export_identity() -> Result<()> {
    let identity = load_identity()?;

    let bytes = serde_json::to_vec(&identity.public)?;
    let code = URL_SAFE_NO_PAD.encode(bytes);

    eprintln!("Fingerprint: {}", identity.public.fingerprint()?);

    println!("{code}");

    Ok(())
}

pub fn import_peer(alias: &str) -> Result<()> {
    let path = peer_path(alias)?;

    println!("Paste the other device's pairing code:");
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;

    if input.len() > 16384 {
        bail!("Pairing code too large");
    }

    let bytes = URL_SAFE_NO_PAD.decode(input.trim())?;

    let peer: PublicIdentity = serde_json::from_slice(&bytes)?;

    let parsed_id = Uuid::parse_str(&peer.id)?;

    if parsed_id.simple().to_string() != peer.id {
        bail!("Invalid device identifier");
    }

    if peer.id == load_identity()?.public.id {
        bail!("Cannot pair with this device");
    }

    println!("\nDevice ID: {}", peer.id);
    println!("Finerprint : {}", peer.fingerprint()?);

    print!("\nDoes this fingerprint match the other device ? [y/N]");
    io::stdout().flush()?;

    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;

    if !matches!(answer.trim(), "Y" | "y" | "yes") {
        bail!("Pairing cancelled");
    }

    write_new(&path, &peer)?;

    Ok(())
}

pub fn list_peers() -> Result<()> {
    println!("{:<20} DEVICE ID", "NAME");

    for entry in fs::read_dir(home()?.join("peers"))? {
        let path = entry?.path();

        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }

        let alias = path
            .file_stem()
            .context("Invalid peer filename")?
            .to_string_lossy();

        let peer = load_peer(&alias)?;

        println!("{:<20} {}", alias, peer.id);
    }

    Ok(())
}

pub fn unpair(alias: &str) -> Result<()> {
    fs::remove_file(peer_path(alias)?)?;

    println!("Trust revoked for '{alias}'.");
    println!("Restart any active peer listener.");

    Ok(())
}
