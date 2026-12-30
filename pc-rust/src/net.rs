//! Síť: zjištění IP adresy a mDNS reklama.

use crate::state::{Found, Shared};
use std::sync::Arc;

pub fn local_ip(shared: &Shared) -> String {
    let o = shared.lock().config.ip_override.trim().to_string();
    if !o.is_empty() {
        return o;
    }
    local_ip_address::local_ip().map(|i| i.to_string()).unwrap_or_else(|_| "127.0.0.1".into())
}

pub fn pair_uri(shared: &Shared) -> String {
    let ip = local_ip(shared);
    let g = shared.lock();
    format!(
        "tapdrop://pair?ip={}&port={}&id={}&token={}",
        ip, g.config.port, g.config.notebook_id, g.config.token
    )
}

/// Ukončí staré hledání v síti a spustí nové (po změně WiFi nebo probuzení z uspání).
pub async fn restart_mdns(shared: &Arc<Shared>) {
    let old = shared.lock().mdns.take();
    if let Some(done) = old.and_then(|d| d.shutdown().ok()) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), done.recv_async()).await;
    }
    start_mdns(shared);
}

pub fn start_mdns(shared: &Arc<Shared>) {
    let daemon = match mdns_sd::ServiceDaemon::new() {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("mDNS není dostupné: {e}");
            return;
        }
    };
    let (id, port) = {
        let g = shared.lock();
        (g.config.notebook_id.clone(), g.config.port)
    };
    let ip = local_ip(shared);
    let host = hostname::get().map(|h| h.to_string_lossy().to_string()).unwrap_or_else(|_| "tapdrop".into());
    let host = format!("{}.local.", host.replace(' ', "-"));
    let name = crate::peer::my_name();
    let props = [("id", id.as_str()), ("v", crate::state::VERSION), ("name", name.as_str())];
    match mdns_sd::ServiceInfo::new("_tapdrop._tcp.local.", &format!("TapDrop-{id}"), &host, ip.as_str(), port, &props[..]) {
        Ok(info) => {
            let info = info.enable_addr_auto();
            match daemon.register(info) {
                Ok(_) => tracing::info!("mDNS: _tapdrop._tcp.local. na {ip}:{port}"),
                Err(e) => tracing::warn!("mDNS registrace selhala: {e}"),
            }
        }
        Err(e) => tracing::warn!("mDNS info: {e}"),
    }
    match daemon.browse("_tapdrop._tcp.local.") {
        Ok(rx) => {
            let s = shared.clone();
            shared.spawn(async move {
                while let Ok(ev) = rx.recv_async().await {
                    on_mdns_event(&s, &id, ev);
                }
            });
        }
        Err(e) => tracing::warn!("mDNS hledání notebooků: {e}"),
    }
    shared.lock().mdns = Some(daemon);
}

/// Udržuje seznam ostatních notebooků s TapDropem v síti.
fn on_mdns_event(s: &Shared, my_id: &str, ev: mdns_sd::ServiceEvent) {
    match ev {
        mdns_sd::ServiceEvent::ServiceResolved(info) => {
            let Some(id) = info.get_property_val_str("id").filter(|id| *id != my_id) else { return };
            let mut hosts: Vec<String> = info.get_addresses_v4().iter().map(|a| a.to_string()).collect();
            // adresa ze stejné sítě první; virtuální adaptéry (WSL, VPN…) až pak
            let me = local_ip(s);
            hosts.sort_by_key(|h| std::cmp::Reverse(h.split('.').zip(me.split('.')).take_while(|(a, b)| a == b).count()));
            if hosts.is_empty() {
                return;
            }
            let name = info.get_property_val_str("name").unwrap_or(id).to_string();
            s.lock().found.insert(id.to_string(), Found { name, hosts, port: info.get_port() });
        }
        mdns_sd::ServiceEvent::ServiceRemoved(_, full) => {
            s.lock().found.retain(|id, _| !full.starts_with(&format!("TapDrop-{id}.")));
        }
        _ => return,
    }
    s.repaint();
}
