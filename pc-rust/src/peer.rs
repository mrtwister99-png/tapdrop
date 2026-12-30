//! Spojení notebook ↔ notebook: párování šestimístným kódem, hlídání dostupnosti, posílání souborů a textu.
//!
//! Každá dvojice notebooků má vlastní token, takže odebrání notebooku neovlivní telefon a naopak.

use crate::server::{set_progress, ProgressGuard};
use crate::state::*;
use futures_util::StreamExt;
use rand::Rng;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

/// Kód platí jen chvíli po tom, co byla záložka Notebooky naposledy vidět.
const PIN_TTL: Duration = Duration::from_secs(60);
const PIN_MAX_FAILS: u32 = 5;
const PIN_LOCK: Duration = Duration::from_secs(60);
const SHORT: Duration = Duration::from_secs(6);
const STALL: Duration = Duration::from_secs(30);
const SEND_ATTEMPTS: u32 = 5;
const RECONNECT_TIME: Duration = Duration::from_secs(12);

#[derive(Default)]
pub struct Pin {
    code: String,
    seen: Option<Instant>,
    fails: u32,
    locked: Option<Instant>,
}

impl Pin {
    /// Volá okno, dokud kód ukazuje; tím ho udržuje platný.
    pub fn show(&mut self) -> String {
        if self.code.is_empty() || self.seen.map_or(true, |t| t.elapsed() > PIN_TTL) {
            self.code = format!("{:06}", rand::thread_rng().gen_range(0..1_000_000));
        }
        self.seen = Some(Instant::now());
        self.code.clone()
    }

    pub fn check(&mut self, code: &str) -> Result<(), &'static str> {
        if let Some(t) = self.locked {
            if t.elapsed() < PIN_LOCK {
                return Err("Moc špatných pokusů, zkus to za minutu");
            }
            self.locked = None;
            self.fails = 0;
        }
        if self.code.is_empty() || self.seen.map_or(true, |t| t.elapsed() > PIN_TTL) {
            return Err("Na druhém notebooku otevři záložku Notebooky a opiš kód odtamtud");
        }
        if code != self.code {
            self.fails += 1;
            if self.fails >= PIN_MAX_FAILS {
                self.locked = Some(Instant::now());
                self.code.clear();
            }
            return Err("Špatný kód");
        }
        // kód je na jedno použití
        self.code.clear();
        self.fails = 0;
        Ok(())
    }
}

pub fn my_name() -> String {
    hostname::get().map(|h| h.to_string_lossy().to_string()).unwrap_or_else(|_| "Notebook".into())
}

fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            .pool_idle_timeout(Duration::from_secs(30))
            .build()
            .expect("HTTP klient")
    })
}

async fn error_text(r: reqwest::Response) -> String {
    let code = r.status();
    r.json::<Value>()
        .await
        .ok()
        .and_then(|v| v["error"].as_str().map(String::from))
        .unwrap_or_else(|| format!("HTTP {code}"))
}

/// Spáruje se s notebookem na některé z adres. Vrací jeho název.
pub async fn pair(s: &Arc<Shared>, hosts: Vec<String>, port: u16, code: &str) -> Result<String, String> {
    let body = {
        let g = s.lock();
        json!({"code": code, "id": g.config.notebook_id, "name": my_name(), "port": g.config.port})
    };
    for host in hosts {
        let sent = client().post(format!("http://{host}:{port}/peer/pair")).json(&body).timeout(SHORT).send().await;
        let r = match sent {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("Párování s {host}:{port}: {e}");
                continue;
            }
        };
        if r.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err("Na druhém notebooku je stará verze TapDropu, nainstaluj tam taky tuhle".into());
        }
        if !r.status().is_success() {
            return Err(error_text(r).await);
        }
        let v: Value = r.json().await.map_err(|e| e.to_string())?;
        let (Some(id), Some(name), Some(token)) = (v["id"].as_str(), v["name"].as_str(), v["token"].as_str()) else {
            return Err("Neplatná odpověď druhého notebooku".into());
        };
        s.add_peer(Peer { id: id.into(), name: name.into(), host, port, token: token.into() });
        return Ok(name.to_string());
    }
    Err("Notebook neodpovídá. Musí na něm běžet TapDrop, být na stejné WiFi a mít povolený firewall".into())
}

enum Ping {
    Ok,
    Rejected,
    Fail,
}

async fn ping(p: &Peer, host: &str, port: u16) -> Ping {
    let r = client()
        .get(format!("http://{host}:{port}/discover"))
        .header("X-TapDrop-Token", &p.token)
        .timeout(SHORT)
        .send()
        .await;
    match r {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(v) if v["id"].as_str() == Some(&p.id) => Ping::Ok,
            _ => Ping::Fail,
        },
        Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => Ping::Rejected,
        _ => Ping::Fail,
    }
}

/// Zjistí, jestli je notebook dostupný; při změně IP zkusí adresy z mDNS.
pub async fn refresh(s: &Arc<Shared>, p: &Peer) {
    let mut candidates = vec![(p.host.clone(), p.port)];
    if let Some(f) = s.lock().found.get(&p.id) {
        for h in &f.hosts {
            if !candidates.contains(&(h.clone(), f.port)) {
                candidates.push((h.clone(), f.port));
            }
        }
    }
    let mut state = PeerState::Offline;
    for (host, port) in candidates {
        match ping(p, &host, port).await {
            Ping::Ok => {
                s.set_peer_addr(&p.id, &host, port);
                state = PeerState::Online;
                break;
            }
            Ping::Rejected => state = PeerState::Rejected,
            Ping::Fail => {}
        }
    }
    s.set_peer_state(&p.id, state);
}

pub async fn watch(s: Arc<Shared>) {
    loop {
        let peers = s.lock().config.peers.clone();
        futures_util::future::join_all(peers.iter().map(|p| refresh(&s, p))).await;
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Tlačítko „Obnovit spojení“: znovu spustí hledání v síti a hned zkouší všechny spárované notebooky.
pub async fn reconnect(s: Arc<Shared>) {
    if std::mem::replace(&mut s.lock().reconnecting, true) {
        return;
    }
    tracing::info!("Obnovuji spojení");
    s.repaint();
    crate::net::restart_mdns(&s).await;
    find_peers(&s, RECONNECT_TIME).await;
    let msg = reconnect_result(&s);
    tracing::info!("{msg}");
    s.lock().reconnecting = false;
    s.notify(msg);
}

/// Zkouší spárované notebooky, dokud se neozvou všechny nebo nevyprší čas.
async fn find_peers(s: &Arc<Shared>, limit: Duration) {
    let start = Instant::now();
    loop {
        let peers = s.lock().config.peers.clone();
        futures_util::future::join_all(peers.iter().map(|p| refresh(s, p))).await;
        if peers.iter().all(|p| s.peer_state(&p.id) == PeerState::Online) || start.elapsed() > limit {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

fn reconnect_result(s: &Shared) -> String {
    let peers = s.lock().config.peers.clone();
    let names = |st: PeerState| {
        let v: Vec<String> = peers.iter().filter(|p| s.peer_state(&p.id) == st).map(|p| p.name.clone()).collect();
        (!v.is_empty()).then(|| v.join(", "))
    };
    let mut out = vec![];
    if let Some(n) = names(PeerState::Online) {
        out.push(format!("Připojeno: {n}."));
    }
    if let Some(n) = names(PeerState::Offline) {
        out.push(format!("Neodpovídá: {n} – musí být zapnutý, mít spuštěný TapDrop a být na stejné WiFi."));
    }
    if let Some(n) = names(PeerState::Rejected) {
        out.push(format!("Párování zrušeno: {n} – spáruj ho znovu."));
    }
    // telefon se připojuje sám, z PC ho zavolat nejde
    out.push(match s.connected_phone() {
        Some(_) => "Telefon je připojen.".into(),
        None => "Telefon není připojen – otevři v něm TapDrop a klikni na „Připojit znovu“.".into(),
    });
    out.join(" ")
}

pub async fn send_text(s: &Arc<Shared>, peer_id: &str, text: &str) -> Result<(), String> {
    let p = s.peer(peer_id).ok_or("Notebook už není spárovaný")?;
    let r = client()
        .put(format!("http://{}:{}/odhoz", p.host, p.port))
        .header("X-TapDrop-Token", &p.token)
        .json(&json!({ "text": text }))
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| {
            tracing::warn!("Text pro {}: {e}", p.name);
            format!("{} neodpovídá", p.name)
        })?;
    if r.status().is_success() {
        Ok(())
    } else {
        Err(error_text(r).await)
    }
}

/// Pošle notebooku všechny soubory, které ještě nikam neodešly.
pub async fn send_queue(s: Arc<Shared>, peer_id: String) {
    let Some(name) = s.peer(&peer_id).map(|p| p.name) else { return };
    let items: Vec<QueueItem> = {
        let mut g = s.lock();
        g.queue
            .iter_mut()
            .filter(|q| !q.ready && q.sending.is_none())
            .map(|q| {
                q.sending = Some(name.clone());
                q.clone()
            })
            .collect()
    };
    let (mut ok, mut last_err) = (0, None);
    for item in items {
        match send_file(&s, &peer_id, &item).await {
            Ok(true) => {
                s.lock().queue.retain(|q| q.id != item.id);
                s.save_queue();
                s.add_history(&item.name, item.size, false, Some(name.clone()));
                ok += 1;
            }
            Ok(false) => tracing::info!("Odesílání zrušeno: {}", item.name),
            Err(e) => {
                tracing::warn!("Odeslání {} do {name} selhalo: {e}", item.name);
                if let Some(q) = s.lock().queue.iter_mut().find(|q| q.id == item.id) {
                    q.sending = None;
                }
                last_err = Some(format!("{}: {e}", item.name));
            }
        }
        s.repaint();
    }
    match last_err {
        Some(e) => s.notify(format!("Neodesláno – {e}")),
        None if ok > 0 => s.notify(format!("Odesláno do {name} (souborů: {ok})")),
        None => {}
    }
}

fn queued(s: &Shared, id: &str) -> bool {
    s.lock().queue.iter().any(|q| q.id == id)
}

/// Ok(false) = uživatel soubor mezitím odebral z fronty.
async fn send_file(s: &Arc<Shared>, peer_id: &str, item: &QueueItem) -> Result<bool, String> {
    let mut err = String::new();
    for attempt in 0..SEND_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        if !queued(s, &item.id) {
            return Ok(false);
        }
        // adresa se mohla mezi pokusy změnit
        let p = s.peer(peer_id).ok_or("Notebook už není spárovaný")?;
        match try_send(s, &p, item, attempt > 0).await {
            Ok(done) => return Ok(done),
            Err((e, retry)) => {
                tracing::warn!("Pokus {} o {}: {e}", attempt + 1, item.name);
                err = e;
                if !retry {
                    break;
                }
            }
        }
    }
    Err(err)
}

async fn try_send(s: &Arc<Shared>, p: &Peer, item: &QueueItem, resume: bool) -> Result<bool, (String, bool)> {
    let base = format!("http://{}:{}", p.host, p.port);
    let mut file = tokio::fs::File::open(&item.path).await.map_err(|e| (format!("soubor nejde otevřít ({e})"), false))?;
    let total = file.metadata().await.map_err(|e| (e.to_string(), false))?.len();

    // Navazuje se jen v rámci jednoho odeslání – starý zbytek může patřit jinému souboru stejného jména.
    let mut offset = 0;
    if resume {
        let r = client()
            .get(format!("{base}/upload/status"))
            .query(&[("name", item.name.as_str()), ("size", &total.to_string())])
            .header("X-TapDrop-Token", &p.token)
            .timeout(SHORT)
            .send()
            .await
            .map_err(|_| (format!("{} neodpovídá", p.name), true))?;
        if let Ok(v) = r.json::<Value>().await {
            offset = v["offset"].as_u64().unwrap_or(0).min(total);
        }
    }
    file.seek(std::io::SeekFrom::Start(offset)).await.map_err(|e| (e.to_string(), false))?;

    let key = format!("down-{}", item.id);
    let _guard = ProgressGuard { shared: s.clone(), key: key.clone() };
    let sent = Arc::new(AtomicU64::new(offset));
    let (sent2, s2, name) = (sent.clone(), s.clone(), item.name.clone());
    let len = total - offset;
    let stream = ReaderStream::with_capacity(file.take(len), 256 * 1024).map(move |chunk| {
        if let Ok(b) = &chunk {
            let done = sent2.fetch_add(b.len() as u64, Ordering::Relaxed) + b.len() as u64;
            set_progress(&s2, &key, &name, done, total, false);
        }
        chunk
    });
    let part = reqwest::multipart::Part::stream_with_length(reqwest::Body::wrap_stream(stream), len).file_name(item.name.clone());
    let form = reqwest::multipart::Form::new().percent_encode_noop().part("file", part);
    let request = client()
        .post(format!("{base}/upload"))
        .header("X-TapDrop-Token", &p.token)
        .header("X-TapDrop-Size", total)
        .header("X-TapDrop-Offset", offset)
        .multipart(form)
        .send();
    tokio::pin!(request);

    let (mut last, mut moved) = (offset, Instant::now());
    let resp = loop {
        tokio::select! {
            r = &mut request => break r,
            _ = tokio::time::sleep(Duration::from_millis(500)) => {
                if !queued(s, &item.id) {
                    return Ok(false);
                }
                let now = sent.load(Ordering::Relaxed);
                if now != last {
                    (last, moved) = (now, Instant::now());
                } else if moved.elapsed() > STALL {
                    return Err(("spojení se zaseklo".into(), true));
                }
            }
        }
    };
    let r = resp.map_err(|e| {
        tracing::warn!("Upload: {e}");
        ("spojení se přerušilo".to_string(), true)
    })?;
    match r.status() {
        reqwest::StatusCode::OK => Ok(true),
        reqwest::StatusCode::UNAUTHORIZED => Err((format!("{} párování zrušil, spáruj ho znovu", p.name), false)),
        reqwest::StatusCode::INSUFFICIENT_STORAGE => Err((error_text(r).await, false)),
        _ => Err((error_text(r).await, true)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spustí skutečný server na loopbacku s vlastní složkou.
    fn node(tag: &str) -> (Arc<Shared>, u16) {
        let dir = std::env::temp_dir().join(format!("tapdrop-test-{tag}-{}", gen_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        l.set_nonblocking(true).unwrap();
        let cfg = Config { port, download_dir: dir.join("prijate"), ..Default::default() };
        std::fs::write(dir.join("config.json"), serde_json::to_string(&cfg).unwrap()).unwrap();
        let s = Shared::load_from(dir);
        tokio::spawn(crate::server::run(s.clone(), l));
        (s, port)
    }

    async fn paired() -> (Arc<Shared>, Arc<Shared>) {
        let (a, a_port) = node("a");
        let (b, _) = node("b");
        let code = a.lock().pin.show();
        pair(&b, vec!["127.0.0.1".into()], a_port, &code).await.unwrap();
        (a, b)
    }

    fn id(s: &Shared) -> String {
        s.lock().config.notebook_id.clone()
    }

    async fn status(peer: &Peer, path: &str) -> u16 {
        let u = format!("http://{}:{}{path}", peer.host, peer.port);
        client().get(u).header("X-TapDrop-Token", &peer.token).send().await.unwrap().status().as_u16()
    }

    #[tokio::test]
    async fn files_and_text_go_both_ways() {
        let (a, b) = paired().await;
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        for (from, to) in [(&a, &b), (&b, &a)] {
            let src = from.dir.join("Žluťoučký kůň (1) & 100%.bin");
            let empty = from.dir.join("prázdný.txt");
            std::fs::write(&src, &data).unwrap();
            std::fs::write(&empty, b"").unwrap();
            from.add_to_queue(&src).unwrap();
            from.add_to_queue(&empty).unwrap();
            send_queue(from.clone(), id(to)).await;

            assert!(from.lock().queue.is_empty());
            let out = to.lock().config.download_dir.clone();
            assert_eq!(std::fs::read(out.join("Žluťoučký kůň (1) & 100%.bin")).unwrap(), data);
            assert_eq!(std::fs::read(out.join("prázdný.txt")).unwrap(), b"");
            assert_eq!(to.lock().received.len(), 2);
            assert!(to.lock().history.iter().any(|h| h.from_phone && h.peer.is_some()));

            send_text(from, &id(to), "ahoj „světe“\n2").await.unwrap();
            assert_eq!(to.odhoz_text(), "ahoj „světe“\n2");
        }
        // notebook se nesmí tvářit jako připojený telefon
        assert!(a.connected_phone().is_none() && b.connected_phone().is_none());
    }

    #[tokio::test]
    async fn peer_cannot_read_phone_queue_and_removal_revokes_access() {
        let (a, b) = paired().await;
        let p = b.peer(&id(&a)).unwrap();
        assert_eq!(status(&p, "/discover").await, 200);
        assert_eq!(status(&p, "/pending").await, 403);
        refresh(&b, &p).await;
        assert_eq!(b.peer_state(&p.id), PeerState::Online);

        a.remove_peer(&id(&b));
        assert_eq!(status(&p, "/discover").await, 401);
        refresh(&b, &p).await;
        assert_eq!(b.peer_state(&p.id), PeerState::Rejected);
    }

    #[tokio::test]
    async fn reconnect_finds_peer_on_new_address() {
        let (a, b) = paired().await;
        let (a_id, good) = (id(&a), b.peer(&id(&a)).unwrap().port);
        // na staré adrese už nikdo není
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        b.set_peer_addr(&a_id, "127.0.0.1", dead);
        find_peers(&b, Duration::ZERO).await;
        assert_eq!(b.peer_state(&a_id), PeerState::Offline);
        assert!(reconnect_result(&b).contains("Neodpovídá"));

        // novou adresu ohlásí mDNS až během hledání
        let b2 = b.clone();
        let a_id2 = a_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            b2.lock().found.insert(a_id2, Found { name: "a".into(), hosts: vec!["127.0.0.1".into()], port: good });
        });
        find_peers(&b, Duration::from_secs(20)).await;
        assert_eq!(b.peer_state(&a_id), PeerState::Online);
        assert_eq!(b.peer(&a_id).unwrap().port, good);
        assert!(reconnect_result(&b).contains("Připojeno"));
    }

    #[tokio::test]
    async fn failed_send_keeps_file_in_queue() {
        let (a, b) = paired().await;
        a.remove_peer(&id(&b));
        let src = b.dir.join("x.txt");
        std::fs::write(&src, b"x").unwrap();
        b.add_to_queue(&src).unwrap();
        send_queue(b.clone(), id(&a)).await;
        let g = b.lock();
        assert_eq!(g.queue.len(), 1);
        assert!(g.queue[0].sending.is_none());
        assert!(g.notice.is_some());
    }

    #[tokio::test]
    async fn resume_continues_from_partial_file() {
        let (a, b) = paired().await;
        let src = b.dir.join("r.bin");
        std::fs::write(&src, b"0123456789").unwrap();
        b.add_to_queue(&src).unwrap();
        let part = a.lock().config.download_dir.join(".partial");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("r.bin.10.part"), b"0123").unwrap();
        let (p, item) = (b.peer(&id(&a)).unwrap(), b.lock().queue[0].clone());
        assert_eq!(try_send(&b, &p, &item, true).await, Ok(true));
        let out = a.lock().config.download_dir.join("r.bin");
        assert_eq!(std::fs::read(out).unwrap(), b"0123456789");
    }

    #[tokio::test]
    async fn pairing_needs_visible_code_and_locks_after_wrong_tries() {
        let (a, port) = node("a");
        let (b, _) = node("b");
        let host = vec!["127.0.0.1".to_string()];
        assert!(pair(&b, host.clone(), port, "").await.is_err());
        let code = a.lock().pin.show();
        for _ in 0..PIN_MAX_FAILS {
            assert!(pair(&b, host.clone(), port, "spatne").await.is_err());
        }
        assert!(pair(&b, host.clone(), port, &code).await.is_err());
        let fresh = a.lock().pin.show();
        assert!(pair(&b, host, port, &fresh).await.is_err());
        assert!(a.lock().config.peers.is_empty() && b.lock().config.peers.is_empty());
    }

    #[test]
    fn code_is_single_use() {
        let mut p = Pin::default();
        let c = p.show();
        assert!(p.check(&c).is_ok());
        assert!(p.check(&c).is_err());
        assert!(p.check("").is_err());
    }
}
