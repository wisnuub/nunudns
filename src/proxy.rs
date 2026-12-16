use crate::dnsmsg::{self, Question};
use crate::providers::Provider;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Mode {
    Doh,
    DnsCrypt,
    Plain,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Doh, Mode::DnsCrypt, Mode::Plain];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Doh => "DNS-over-HTTPS",
            Mode::DnsCrypt => "DNSCrypt",
            Mode::Plain => "Plain DNS",
        }
    }
}

// ---------------------------------------------------------------- upstream

pub enum Upstream {
    Doh { client: reqwest::Client, url: String },
    DnsCrypt(crate::dnscrypt::Client),
    Plain { servers: Vec<SocketAddr> },
}

fn provider_addrs(p: &Provider, port: u16) -> Vec<SocketAddr> {
    p.ips
        .iter()
        .filter_map(|s| s.parse::<IpAddr>().ok())
        .map(|ip| SocketAddr::new(ip, port))
        .collect()
}

fn host_of(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(|c| c == '/' || c == '?' || c == ':').next()?;
    (!host.is_empty()).then_some(host)
}

pub fn build_upstream(p: &Provider, mode: Mode) -> Result<Upstream, String> {
    match mode {
        Mode::Plain => Ok(Upstream::Plain { servers: provider_addrs(p, 53) }),
        Mode::DnsCrypt if p.dnscrypt.is_empty() => Err(format!("{} doesn't offer DNSCrypt", p.name)),
        Mode::DnsCrypt => Ok(Upstream::DnsCrypt(crate::dnscrypt::Client::new(p.dnscrypt)?)),
        Mode::Doh => {
            let host = host_of(p.doh).ok_or("invalid DoH URL")?;
            let client = reqwest::Client::builder()
                .resolve_to_addrs(host, &provider_addrs(p, 443))
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(5))
                .pool_idle_timeout(Duration::from_secs(120))
                .no_proxy()
                .user_agent(concat!("NunuDNS/", env!("CARGO_PKG_VERSION")))
                .build()
                .map_err(|e| e.to_string())?;
            Ok(Upstream::Doh { client, url: p.doh.to_string() })
        }
    }
}

fn short_err(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out".into()
    } else if e.is_connect() {
        "could not connect".into()
    } else {
        e.to_string()
    }
}

impl Upstream {
    pub async fn resolve(&self, query: &[u8]) -> Result<Vec<u8>, String> {
        match self {
            Upstream::Doh { client, url } => {
                let resp = client
                    .post(url)
                    .header("content-type", "application/dns-message")
                    .header("accept", "application/dns-message")
                    .body(query.to_vec())
                    .send()
                    .await
                    .map_err(short_err)?;
                if !resp.status().is_success() {
                    return Err(format!("HTTP {}", resp.status().as_u16()));
                }
                let body = resp.bytes().await.map_err(short_err)?;
                if body.len() < 12 {
                    return Err("malformed response".into());
                }
                Ok(body.to_vec())
            }
            Upstream::DnsCrypt(client) => client.resolve(query).await,
            Upstream::Plain { servers } => {
                let mut last = String::from("no servers");
                for &server in servers {
                    match udp_exchange(server, query).await {
                        Ok(r) if dnsmsg::is_truncated(&r) => match tcp_exchange(server, query).await {
                            Ok(r) => return Ok(r),
                            Err(e) => last = e,
                        },
                        Ok(r) => return Ok(r),
                        Err(e) => last = e,
                    }
                }
                Err(last)
            }
        }
    }

    /// Round-trip time for a fresh lookup, failing unless the answer is NOERROR.
    async fn probe(&self) -> Result<u32, String> {
        let start = Instant::now();
        let r = self.resolve(&dnsmsg::build_query(random_id(), "example.com", dnsmsg::TYPE_A)).await?;
        match dnsmsg::rcode(&r) {
            0 => Ok(start.elapsed().as_millis() as u32),
            rc => Err(format!("answered with error code {rc}")),
        }
    }
}

fn random_id() -> u16 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u16 ^ (d.as_secs() as u16))
        .unwrap_or(0x5A5A)
}

/// Sends a UDP packet and returns the first reply `accept` recognises. The packet is sent
/// again if nothing arrives within 600 ms, since a single lost datagram is common.
pub(crate) async fn udp_request(server: SocketAddr, pkt: &[u8], accept: impl Fn(&[u8]) -> bool) -> Result<Vec<u8>, String> {
    let bind: SocketAddr = if server.is_ipv4() { (Ipv4Addr::UNSPECIFIED, 0).into() } else { (Ipv6Addr::UNSPECIFIED, 0).into() };
    let sock = UdpSocket::bind(bind).await.map_err(|e| e.to_string())?;
    sock.send_to(pkt, server).await.map_err(|e| e.to_string())?;
    let start = tokio::time::Instant::now();
    let deadline = start + Duration::from_secs(2);
    let mut resend_at = Some(start + Duration::from_millis(600));
    let mut buf = vec![0u8; 65535];
    loop {
        match tokio::time::timeout_at(resend_at.unwrap_or(deadline), sock.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) if from == server && accept(&buf[..n]) => return Ok(buf[..n].to_vec()),
            Ok(_) => {}
            Err(_) if resend_at.take().is_some() => {
                let _ = sock.send_to(pkt, server).await;
            }
            Err(_) => return Err("timed out".into()),
        }
    }
}

pub(crate) async fn udp_exchange(server: SocketAddr, query: &[u8]) -> Result<Vec<u8>, String> {
    let want = dnsmsg::id(query);
    udp_request(server, query, |r| r.len() >= 12 && dnsmsg::id(r) == want).await
}

pub(crate) async fn tcp_exchange(server: SocketAddr, query: &[u8]) -> Result<Vec<u8>, String> {
    tokio::time::timeout(Duration::from_secs(4), async {
        let mut s = TcpStream::connect(server).await.map_err(|e| e.to_string())?;
        let mut out = (query.len() as u16).to_be_bytes().to_vec();
        out.extend_from_slice(query);
        s.write_all(&out).await.map_err(|e| e.to_string())?;
        let mut len = [0u8; 2];
        s.read_exact(&mut len).await.map_err(|e| e.to_string())?;
        let mut resp = vec![0u8; u16::from_be_bytes(len) as usize];
        s.read_exact(&mut resp).await.map_err(|e| e.to_string())?;
        Ok(resp)
    })
    .await
    .map_err(|_| "timed out".to_string())?
}

/// Blocking one-shot lookup, used to check the local listener from outside the runtime.
pub fn query_local(port: u16) -> Result<(), String> {
    let sock = std::net::UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(Duration::from_secs(6))).ok();
    let q = dnsmsg::build_query(random_id(), "example.com", dnsmsg::TYPE_A);
    sock.send_to(&q, ("127.0.0.1", port)).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 4096];
    let (n, _) = sock.recv_from(&mut buf).map_err(|e| e.to_string())?;
    match dnsmsg::rcode(&buf[..n]) {
        0 => Ok(()),
        rc => Err(format!("local proxy answered with error code {rc}")),
    }
}

/// Checks a provider without starting the proxy.
pub fn probe(p: &Provider, mode: Mode) -> Result<u32, String> {
    let up = build_upstream(p, mode)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        up.probe().await?; // first lookup pays for the TLS handshake
        up.probe().await
    })
}

// ---------------------------------------------------------------- shared state

#[derive(Default)]
pub struct Stats {
    pub queries: AtomicU64,
    pub cached: AtomicU64,
    pub errors: AtomicU64,
    pub upstream_ms: AtomicU64,
    pub upstream_count: AtomicU64,
}

#[derive(Clone)]
pub enum Outcome {
    Cached,
    Resolved { ms: u32, rcode: u8 },
    Failed(String),
}

#[derive(Clone)]
pub struct LogEntry {
    pub time: String,
    pub name: String,
    pub qtype: String,
    pub outcome: Outcome,
}

pub const LOG_CAP: usize = 500;

#[derive(Default)]
pub struct Shared {
    pub stats: Stats,
    pub log: Mutex<VecDeque<LogEntry>>,
}

impl Shared {
    fn record(&self, name: String, qtype: String, outcome: Outcome) {
        let entry = LogEntry { time: chrono::Local::now().format("%H:%M:%S").to_string(), name, qtype, outcome };
        let mut log = self.log.lock().unwrap();
        if log.len() == LOG_CAP {
            log.pop_front();
        }
        log.push_back(entry);
    }
}

// ---------------------------------------------------------------- cache

struct Entry {
    resp: Vec<u8>,
    stored: Instant,
    ttl: u32,
}

struct Cache(Mutex<lru::LruCache<Question, Entry>>);

impl Cache {
    fn new(cap: usize) -> Self {
        Cache(Mutex::new(lru::LruCache::new(NonZeroUsize::new(cap).unwrap())))
    }

    fn get(&self, q: &Question) -> Option<Vec<u8>> {
        let mut c = self.0.lock().unwrap();
        let fresh = match c.get(q) {
            None => return None,
            Some(e) => {
                let age = e.stored.elapsed().as_secs() as u32;
                (age < e.ttl).then(|| {
                    let mut r = e.resp.clone();
                    dnsmsg::age_ttls(&mut r, age);
                    r
                })
            }
        };
        if fresh.is_none() {
            c.pop(q);
        }
        fresh
    }

    fn put(&self, q: Question, resp: &[u8]) {
        let Some(ttl) = dnsmsg::cache_ttl(resp) else { return };
        let ttl = if dnsmsg::rcode(resp) == 3 { ttl.min(300) } else { ttl.min(86_400) };
        if ttl > 0 {
            self.0.lock().unwrap().put(q, Entry { resp: resp.to_vec(), stored: Instant::now(), ttl });
        }
    }

    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

// ---------------------------------------------------------------- server

struct Ctx {
    upstream: RwLock<Arc<Upstream>>,
    cache: Cache,
    shared: Arc<Shared>,
}

async fn answer(ctx: &Ctx, query: &[u8]) -> Vec<u8> {
    let stats = &ctx.shared.stats;
    stats.queries.fetch_add(1, Relaxed);
    let Some(q) = dnsmsg::parse_question(query) else {
        return dnsmsg::empty_reply(query, 1, false);
    };
    let (name, qtype) = (q.name.clone(), dnsmsg::type_name(q.qtype));

    if let Some(mut r) = ctx.cache.get(&q) {
        dnsmsg::set_id(&mut r, dnsmsg::id(query));
        stats.cached.fetch_add(1, Relaxed);
        ctx.shared.record(name, qtype, Outcome::Cached);
        return r;
    }

    let upstream = ctx.upstream.read().unwrap().clone();
    let start = Instant::now();
    match upstream.resolve(query).await {
        Ok(mut r) => {
            let ms = start.elapsed().as_millis() as u32;
            stats.upstream_ms.fetch_add(ms as u64, Relaxed);
            stats.upstream_count.fetch_add(1, Relaxed);
            dnsmsg::set_id(&mut r, dnsmsg::id(query));
            ctx.cache.put(q, &r);
            ctx.shared.record(name, qtype, Outcome::Resolved { ms, rcode: dnsmsg::rcode(&r) });
            r
        }
        Err(e) => {
            stats.errors.fetch_add(1, Relaxed);
            ctx.shared.record(name, qtype, Outcome::Failed(e));
            dnsmsg::empty_reply(query, 2, false)
        }
    }
}

async fn serve_udp(sock: Arc<UdpSocket>, ctx: Arc<Ctx>) {
    let mut buf = vec![0u8; 4096];
    loop {
        // Windows reports ICMP "port unreachable" from earlier sends as a recv error; skip it.
        let (n, src) = match sock.recv_from(&mut buf).await {
            Ok(v) => v,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(5)).await;
                continue;
            }
        };
        let query = buf[..n].to_vec();
        let (sock, ctx) = (sock.clone(), ctx.clone());
        tokio::spawn(async move {
            let mut resp = answer(&ctx, &query).await;
            if resp.len() > dnsmsg::udp_limit(&query) {
                resp = dnsmsg::empty_reply(&query, dnsmsg::rcode(&resp), true);
            }
            let _ = sock.send_to(&resp, src).await;
        });
    }
}

async fn serve_tcp(listener: TcpListener, ctx: Arc<Ctx>) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        };
        let ctx = ctx.clone();
        tokio::spawn(async move {
            loop {
                let mut len = [0u8; 2];
                match tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut len)).await {
                    Ok(Ok(_)) => {}
                    _ => break,
                }
                let mut query = vec![0u8; u16::from_be_bytes(len) as usize];
                if stream.read_exact(&mut query).await.is_err() {
                    break;
                }
                let resp = answer(&ctx, &query).await;
                let mut out = (resp.len() as u16).to_be_bytes().to_vec();
                out.extend_from_slice(&resp);
                if stream.write_all(&out).await.is_err() {
                    break;
                }
            }
        });
    }
}

pub struct ProxyHandle {
    rt: tokio::runtime::Runtime,
    ctx: Arc<Ctx>,
    pub ipv6: bool,
}

fn bind_error(addr: SocketAddr, e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied => format!(
            "Port {} is already used by another program (another DNS app, Cloudflare WARP or Internet Connection Sharing). Close it and try again.",
            addr.port()
        ),
        _ => format!("Could not listen on {addr}: {e}"),
    }
}

pub fn start(upstream: Upstream, shared: Arc<Shared>, port: u16) -> Result<ProxyHandle, String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("nunudns-proxy")
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let ctx = Arc::new(Ctx { upstream: RwLock::new(Arc::new(upstream)), cache: Cache::new(10_000), shared });

    let ipv6 = rt.block_on(async {
        let v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let udp = UdpSocket::bind(v4).await.map_err(|e| bind_error(v4, e))?;
        let tcp = TcpListener::bind(v4).await.map_err(|e| bind_error(v4, e))?;
        tokio::spawn(serve_udp(Arc::new(udp), ctx.clone()));
        tokio::spawn(serve_tcp(tcp, ctx.clone()));

        let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
        let ipv6 = match (UdpSocket::bind(v6).await, TcpListener::bind(v6).await) {
            (Ok(udp), Ok(tcp)) => {
                tokio::spawn(serve_udp(Arc::new(udp), ctx.clone()));
                tokio::spawn(serve_tcp(tcp, ctx.clone()));
                true
            }
            _ => false,
        };
        Ok::<_, String>(ipv6)
    })?;

    Ok(ProxyHandle { rt, ctx, ipv6 })
}

impl ProxyHandle {
    pub fn check(&self, up: &Upstream) -> Result<u32, String> {
        self.rt.block_on(async {
            up.probe().await?;
            up.probe().await
        })
    }

    pub fn check_current(&self) -> Result<u32, String> {
        let up = self.ctx.upstream.read().unwrap().clone();
        self.check(&up)
    }

    pub fn swap(&self, up: Upstream) {
        *self.ctx.upstream.write().unwrap() = Arc::new(up);
        self.ctx.cache.clear();
    }

    pub fn clear_cache(&self) {
        self.ctx.cache.clear();
    }

    pub fn stop(self) {
        self.rt.shutdown_timeout(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::PROVIDERS;

    #[test]
    fn host_parsing() {
        assert_eq!(host_of("https://dns.google/dns-query"), Some("dns.google"));
        assert_eq!(host_of("https://x.example:8443/q"), Some("x.example"));
        assert_eq!(host_of("http://nope"), None);
    }

    #[test]
    #[ignore = "network"]
    fn every_provider_answers() {
        let mut failures = Vec::new();
        for p in PROVIDERS {
            for mode in Mode::ALL.into_iter().filter(|&m| p.supports(m)) {
                match probe(p, mode) {
                    Ok(ms) => println!("{:<18} {:<15} {ms} ms", p.name, mode.label()),
                    Err(e) => failures.push(format!("{} {}: {e}", p.name, mode.label())),
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    #[ignore = "network"]
    fn local_proxy_udp_tcp_and_cache() {
        for mode in [Mode::Doh, Mode::DnsCrypt] {
            let shared = Arc::new(Shared::default());
            let port = 15353;
            let h = start(build_upstream(&PROVIDERS[0], mode).unwrap(), shared.clone(), port).unwrap();
            h.check_current().unwrap();
            query_local(port).unwrap();
            query_local(port).unwrap();
            assert!(shared.stats.cached.load(Relaxed) >= 1, "{mode:?}: second lookup should hit the cache");

            let q = dnsmsg::build_query(77, "wikipedia.org", 28);
            let resp = h.rt.block_on(tcp_exchange(SocketAddr::from((Ipv4Addr::LOCALHOST, port)), &q)).unwrap();
            assert_eq!(dnsmsg::id(&resp), 77);
            assert_eq!(dnsmsg::rcode(&resp), 0);
            h.stop();
        }
    }
}
