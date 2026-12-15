use anyhow::{Result, bail};
use std::{net::Ipv4Addr, process::Command};

pub fn local_ip() -> Result<Ipv4Addr> {
    let output = Command::new("ipconfig")
        .args(["getifaddr", "en0"])
        .output()?;

    if !output.status.success() {
        bail!("Could not determine Wi-Fi IP address");
    }

    let ip = String::from_utf8(output.stdout)?
        .trim()
        .parse::<Ipv4Addr>()?;

    Ok(ip)
}
