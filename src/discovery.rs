use anyhow::Result;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::{collections::HashMap, net::Ipv4Addr, time::Duration};
use tokio::time::{Instant, timeout};
use uuid::Uuid;

const SERVICE_TYPE: &str = "_beam._tcp.local.";

pub struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertisement {
    pub fn start(ip: Ipv4Addr, port: u16, mode: &str) -> Result<Self> {
        let daemon = ServiceDaemon::new()?;

        let id = Uuid::new_v4().simple().to_string();

        let name = format!("Beam-{}", &id[..8]);
        let hostname = format!("beam-{}.local.", &id[..8]);

        let properties = HashMap::from([
            ("mode".to_owned(), mode.to_owned()),
            ("protocol".to_owned(), "1".to_owned()),
        ]);

        let service = ServiceInfo::new(
            SERVICE_TYPE,
            &name,
            &hostname,
            ip.to_string(),
            port,
            properties,
        )?;

        let fullname = service.get_fullname().to_owned();

        daemon.register(service)?;

        Ok(Self { daemon, fullname })
    }

    pub async fn close(self) {
        if let Ok(receiver) = self.daemon.unregister(&self.fullname) {
            let _ = timeout(Duration::from_secs(2), receiver.recv_async()).await;
        }

        let _ = self.daemon.shutdown();
    }
}

pub async fn scan(seconds: u64) -> Result<()> {
    let daemon = ServiceDaemon::new()?;
    let receiver = daemon.browse(SERVICE_TYPE)?;

    println!("Discovering Beam sessions...\n");

    let deadline = Instant::now() + Duration::from_secs(seconds);

    let mut devices = HashMap::new();

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());

        match timeout(remaining, receiver.recv_async()).await {
            Ok(Ok(ServiceEvent::ServiceResolved(info))) => {
                devices.insert(info.get_fullname().to_owned(), info);
            }

            Ok(Ok(ServiceEvent::ServiceRemoved(_, name))) => {
                devices.remove(&name);
            }

            Ok(Ok(_)) => {}

            _ => break,
        }
    }

    if devices.is_empty() {
        println!("No active Beam sessions found.");
    } else {
        println!("{:<26} {:<14} ADDRESS", "SESSION", "MODE");

        println!("{}", "-".repeat(65));

        for info in devices.values() {
            let fullname = info.get_fullname();

            let name = fullname
                .trim_end_matches(SERVICE_TYPE)
                .trim_end_matches(".");
            let mode = info.get_property_val_str("mode").unwrap_or("unknown");

            for ip in info.get_addresses_v4() {
                println!("{:<26} {:<14} {}:{}", name, mode, ip, info.get_port());
            }
        }
    }

    let _ = daemon.stop_browse(SERVICE_TYPE);
    let _ = daemon.shutdown();

    Ok(())
}
