mod archive;
mod clipboard;
mod discovery;
mod identity;
mod network;
mod peer;
mod receive;
mod session;
mod share;
mod text;
mod transfer;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::{net::Ipv4Addr, path::PathBuf};

#[derive(Parser)]
#[command(name = "beam", version, about = "Direct local file transfer")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    Send {
        #[arg(required = true, num_args = 1..)]
        paths: Vec<PathBuf>,

        #[arg(long)]
        ip: Option<Ipv4Addr>,

        #[arg(long)]
        to: Option<String>,

        #[arg(long, requires = "to")]
        peer_ip: Option<Ipv4Addr>,
    },
    Receive {
        #[arg(short, long, default_value = ".")]
        dir: PathBuf,

        #[arg(long, default_value_t = 10240)]
        max_mib: u64,

        #[arg(long)]
        ip: Option<Ipv4Addr>,
    },

    Text {
        #[arg(required_unless_present = "stdin", conflicts_with = "stdin")]
        content: Option<String>,

        #[arg(long)]
        stdin: bool,

        #[arg(long)]
        ip: Option<Ipv4Addr>,
    },
    Clipboard {
        #[arg(short, long, conflicts_with = "to")]
        receive: bool,

        #[arg(long, conflicts_with = "to")]
        ip: Option<Ipv4Addr>,

        #[arg(long)]
        to: Option<String>,

        #[arg(long, requires = "to")]
        peer_ip: Option<Ipv4Addr>,
    },
    Devices {
        #[arg(short, long, default_value_t = 3,
        value_parser = clap::value_parser!(u64).range(1..=60))]
        seconds: u64,
    },

    Pair {
        #[arg(required_unless_present = "export", conflicts_with = "export")]
        name: Option<String>,

        #[arg(long)]
        export: bool,
    },
    Peers,
    Unpair {
        name: String,
    },
    Listen {
        #[arg(long)]
        from: String,

        #[arg(short, long, default_value = ".")]
        dir: PathBuf,

        #[arg(long)]
        ip: Option<Ipv4Addr>,

        #[arg(long, default_value_t = 10240)]
        max_mib: u64,

        #[arg(long)]
        allow_clipboard: bool,
    },
}

fn resolve_ip(ip: Option<Ipv4Addr>) -> Result<Ipv4Addr> {
    match ip {
        Some(ip) => Ok(ip),
        None => network::local_ip(),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Send {
            paths,
            ip,
            peer_ip,
            to,
        } => match to {
            Some(alias) => peer::send_files(paths, &alias, peer_ip).await?,
            None => share::send(paths, resolve_ip(ip)?).await?,
        },

        Commands::Receive { dir, max_mib, ip } => {
            let max_bytes = max_mib
                .checked_mul(1024 * 1024)
                .context("Invalid maximum file size")?;

            receive::receive(dir, resolve_ip(ip)?, max_bytes).await?;
        }

        Commands::Text { content, stdin, ip } => {
            let content = if stdin {
                text::read_stdin()?
            } else {
                content.context("No text provided")?
            };

            text::send(content, resolve_ip(ip)?).await?;
        }

        Commands::Clipboard {
            receive,
            ip,
            to,
            peer_ip,
        } => {
            if let Some(alias) = to {
                peer::send_clipboard(&alias, peer_ip).await?;
            } else if receive {
                clipboard::receive(resolve_ip(ip)?).await?;
            } else {
                clipboard::send(resolve_ip(ip)?).await?;
            }
        }

        Commands::Devices { seconds } => {
            discovery::scan(seconds).await?;
        }
        Commands::Pair { name, export } => {
            if export {
                identity::export_identity()?;
            } else {
                identity::import_peer(&name.context("Peer name required")?)?;
            }
        }
        Commands::Peers => {
            identity::list_peers()?;
        }
        Commands::Unpair { name } => {
            identity::unpair(&name)?;
        }
        Commands::Listen {
            from,
            dir,
            ip,
            max_mib,
            allow_clipboard,
        } => {
            let max_bytes = max_mib
                .checked_mul(1024 * 1024)
                .context("Invalid maximum file size")?;

            peer::listen(&from, dir, resolve_ip(ip)?, max_bytes, allow_clipboard).await?;
        }
    }

    Ok(())
}

