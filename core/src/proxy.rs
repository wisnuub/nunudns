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
    Doh(Doh),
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

/// DoH client that replaces its connection pool when the pooled connection has gone dead,
/// which is what sleep, a Wi-Fi change or a switch to mobile data leaves behind.
pub struct Doh {
    url: String,
    host: String,
    addrs: Vec<SocketAddr>,
    /// The client and how many times it has been replaced.
    client: Mutex<(u64, reqwest::Client)>,
}

impl Doh {
    fn new(p: &Provider) -> Result<Self, String> {
        let host = host_of(p.doh).ok_or("invalid DoH URL")?.to_string();
        let addrs = provider_addrs(p, 443);
        let client = Mutex::new((0, Self::connect(&host, &addrs)?));
        Ok(Self { url: p.doh.to_string(), host, addrs, client })
    }

    fn connect(host: &str, addrs: &[SocketAddr]) -> Result<reqwest::Client, String> {
        reqwest::Client::builder()
            .resolve_to_addrs(host, addrs)
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(120))
            .no_proxy()
            .user_agent(concat!("NunuDNS/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())
    }

    fn current(&self) -> (u64, reqwest::Client) {
        self.client.lock().unwrap().clone()
    }

    /// A client newer than generation `failed`. Lookups that fail together share one.
    fn renew(&self, failed: u64) -> Result<reqwest::Client, String> {
        let mut c = self.client.lock().unwrap();
        if c.0 == failed {
            *c = (failed + 1, Self::connect(&self.host, &self.addrs)?);
        }
        Ok(c.1.clone())
    }

    async fn post(&self, client: &reqwest::Client, query: &[u8], timeout: Duration) -> Result<Vec<u8>, reqwest::Error> {
        let resp = client
            .post(&self.url)
            .timeout(timeout)
            .header("content-type", "application/dns-message")
            .header("accept", "application/dns-message")
            .body(query.to_vec())
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.bytes().await?.to_vec())
    }

    async fn resolve(&self, query: &[u8]) -> Result<Vec<u8>, String> {
        let (generation, client) = self.current();
        let body = match self.post(&client, query, Duration::from_millis(2500)).await {
            Err(e) if e.status().is_none() => {
                let client = self.renew(generation)?;
                self.post(&client, query, Duration::from_secs(5)).await
            }
            r => r,
        }
        .map_err(short_err)?;
        if body.len() < 12 {
            return Err("malformed response".into());
        }
        Ok(body)
    }
}

pub fn build_upstream(p: &Provider, mode: Mode) -> Result<Upstream, String> {
    match mode {
        Mode::Plain => Ok(Upstream::Plain { servers: provider_addrs(p, 53) }),
        Mode::DnsCrypt if p.dnscrypt.is_empty() => Err(format!("{} doesn't offer DNSCrypt", p.name)),
        Mode::DnsCrypt => Ok(Upstream::DnsCrypt(crate::dnscrypt::Client::new(p.dnscrypt)?)),
        Mode::Doh => Ok(Upstream::Doh(Doh::new(p)?)),
    }
}

fn short_err(e: reqwest::Error) -> String {
    if let Some(status) = e.status() {
        format!("HTTP {}", status.as_u16())
    } else if e.is_timeout() {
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
            Upstream::Doh(doh) => doh.resolve(query).await,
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

    /// Latency once connected: the first lookup pays for the TLS handshake or certificate.
    pub async fn check(&self) -> Result<u32, String> {
        self.probe().await?;
        self.probe().await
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
pub async fn udp_request(server: SocketAddr, pkt: &[u8], accept: impl Fn(&[u8]) -> bool) -> Result<Vec<u8>, String> {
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

pub async fn udp_exchange(server: SocketAddr, query: &[u8]) -> Result<Vec<u8>, String> {
    let want = dnsmsg::id(query);
    udp_request(server, query, |r| r.len() >= 12 && dnsmsg::id(r) == want).await
}

pub async fn tcp_exchange(server: SocketAddr, query: &[u8]) -> Result<Vec<u8>, String> {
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
    rt.block_on(up.check())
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

/// Answers DNS queries from the cache or the current upstream. The Windows proxy feeds it from
/// sockets, the Android VPN from its tunnel.
pub struct Resolver {
    upstream: RwLock<Arc<Upstream>>,
    cache: Cache,
    shared: Arc<Shared>,
}

impl Resolver {
    pub fn new(upstream: Upstream, shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self { upstream: RwLock::new(Arc::new(upstream)), cache: Cache::new(10_000), shared })
    }

    fn current(&self) -> Arc<Upstream> {
        self.upstream.read().unwrap().clone()
    }

    pub fn swap(&self, up: Upstream) {
        *self.upstream.write().unwrap() = Arc::new(up);
        self.cache.clear();
    }

    pub fn clear_cache(&self) {
        self.cache.clear();
    }

    /// Call when the device moves to another network: connections made on the old one are dead.
    pub fn network_changed(&self) {
        if let Upstream::Doh(doh) = &*self.current() {
            let _ = doh.renew(doh.current().0);
        }
    }

    pub async fn check_current(&self) -> Result<u32, String> {
        self.current().check().await
    }

    pub async fn answer(&self, query: &[u8]) -> Vec<u8> {
        let stats = &self.shared.stats;
        stats.queries.fetch_add(1, Relaxed);
        let Some(q) = dnsmsg::parse_question(query) else {
            return dnsmsg::empty_reply(query, 1, false);
        };
        let (name, qtype) = (q.name.clone(), dnsmsg::type_name(q.qtype));

        if let Some(mut r) = self.cache.get(&q) {
            dnsmsg::set_id(&mut r, dnsmsg::id(query));
            stats.cached.fetch_add(1, Relaxed);
            self.shared.record(name, qtype, Outcome::Cached);
            return r;
        }

        let upstream = self.current();
        let start = Instant::now();
        match upstream.resolve(query).await {
            Ok(mut r) => {
                let ms = start.elapsed().as_millis() as u32;
                stats.upstream_ms.fetch_add(ms as u64, Relaxed);
                stats.upstream_count.fetch_add(1, Relaxed);
                dnsmsg::set_id(&mut r, dnsmsg::id(query));
                self.cache.put(q, &r);
                self.shared.record(name, qtype, Outcome::Resolved { ms, rcode: dnsmsg::rcode(&r) });
                r
            }
            Err(e) => {
                stats.errors.fetch_add(1, Relaxed);
                self.shared.record(name, qtype, Outcome::Failed(e));
                dnsmsg::empty_reply(query, 2, false)
            }
        }
    }
}

async fn serve_udp(sock: Arc<UdpSocket>, ctx: Arc<Resolver>) {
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
            let mut resp = ctx.answer(&query).await;
            if resp.len() > dnsmsg::udp_limit(&query) {
                resp = dnsmsg::empty_reply(&query, dnsmsg::rcode(&resp), true);
            }
            let _ = sock.send_to(&resp, src).await;
        });
    }
}

async fn serve_tcp(listener: TcpListener, ctx: Arc<Resolver>) {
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
                let resp = ctx.answer(&query).await;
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
    ctx: Arc<Resolver>,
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
    let ctx = Resolver::new(upstream, shared);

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
        self.rt.block_on(up.check())
    }

    pub fn check_current(&self) -> Result<u32, String> {
        self.rt.block_on(self.ctx.check_current())
    }

    pub fn swap(&self, up: Upstream) {
        self.ctx.swap(up);
    }

    pub fn clear_cache(&self) {
        self.ctx.clear_cache();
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
    fn failed_lookups_share_one_new_client() {
        let doh = Doh::new(&PROVIDERS[0]).unwrap();
        doh.renew(0).unwrap();
        doh.renew(0).unwrap();
        assert_eq!(doh.current().0, 1);
        doh.renew(1).unwrap();
        assert_eq!(doh.current().0, 2);
    }

    /// A server that accepts the connection and then never speaks, like a NAT that forgot us.
    #[test]
    #[ignore = "network"]
    fn dead_doh_connection_is_replaced() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async {
            let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut doh = Doh::new(&PROVIDERS[0]).unwrap();
            let dead = Doh::connect(&doh.host, &[silent.local_addr().unwrap()]).unwrap();
            doh.client = Mutex::new((0, dead));
            let q = dnsmsg::build_query(5, "example.com", dnsmsg::TYPE_A);
            let r = doh.resolve(&q).await.unwrap();
            assert_eq!(dnsmsg::rcode(&r), 0);
            assert_eq!(doh.current().0, 1);
        });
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
