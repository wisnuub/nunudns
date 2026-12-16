//! DNSCrypt v2 client (https://dnscrypt.info/protocol).
//!
//! The resolver's short-term key comes from a signed certificate published as a TXT record,
//! checked against the long-term Ed25519 key in the server stamp. Queries are then boxed with
//! X25519 + XSalsa20-Poly1305 (es_version 1) or XChaCha20-Poly1305 (es_version 2).

use crate::dnsmsg;
use crate::proxy::{tcp_exchange, udp_exchange, udp_request};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use crypto_box::aead::generic_array::GenericArray;
use crypto_box::aead::rand_core::RngCore;
use crypto_box::aead::{AeadInPlace, OsRng};
use crypto_box::{ChaChaBox, PublicKey, SalsaBox, SecretKey};
use ed25519_dalek::{Signature, VerifyingKey};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const RESOLVER_MAGIC: &[u8; 8] = b"r6fnvWj8";
const HEADER_LEN: usize = 8 + 32 + 12 + 16; // client magic, client pk, half nonce, tag
const MIN_UDP_QUERY: usize = 256;
const MAX_UDP_QUERY: usize = 1280;
const CERT_MAX_AGE: Duration = Duration::from_secs(4 * 3600);

// ---------------------------------------------------------------- stamps

#[derive(Clone, Debug)]
pub struct Stamp {
    pub addr: SocketAddr,
    pub provider_pk: [u8; 32],
    pub provider_name: String,
}

pub fn parse_stamp(stamp: &str) -> Result<Stamp, String> {
    let raw = stamp.strip_prefix("sdns://").ok_or("not an sdns:// stamp")?;
    let b = URL_SAFE_NO_PAD.decode(raw.trim_end_matches('=')).map_err(|_| "stamp is not valid base64")?;
    if b.first() != Some(&0x01) {
        return Err("not a DNSCrypt stamp".into());
    }
    let mut pos = 9; // protocol byte + 8 bytes of properties
    let mut field = || -> Result<&[u8], String> {
        let n = *b.get(pos).ok_or("truncated stamp")? as usize;
        let v = b.get(pos + 1..pos + 1 + n).ok_or("truncated stamp")?;
        pos += 1 + n;
        Ok(v)
    };
    let addr = std::str::from_utf8(field()?).map_err(|_| "bad address in stamp")?.to_string();
    let pk: [u8; 32] = field()?.try_into().map_err(|_| "stamp public key must be 32 bytes")?;
    let name = std::str::from_utf8(field()?).map_err(|_| "bad provider name in stamp")?.to_string();
    Ok(Stamp { addr: parse_addr(&addr)?, provider_pk: pk, provider_name: name.trim_end_matches('.').to_string() })
}

/// "1.2.3.4", "1.2.3.4:5443", "[2001:db8::1]" or "[2001:db8::1]:5443"; port defaults to 443.
fn parse_addr(s: &str) -> Result<SocketAddr, String> {
    if let Ok(a) = s.parse::<SocketAddr>() {
        return Ok(a);
    }
    let ip = s.trim_start_matches('[').trim_end_matches(']');
    ip.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, 443)).map_err(|_| format!("bad server address {s:?}"))
}

// ---------------------------------------------------------------- certificates

enum Cipher {
    Salsa(SalsaBox),
    ChaCha(ChaChaBox),
}

impl Cipher {
    fn seal(&self, nonce: &[u8; 24], buf: &mut [u8]) -> Result<[u8; 16], String> {
        let n = GenericArray::from_slice(nonce);
        let tag = match self {
            Cipher::Salsa(b) => b.encrypt_in_place_detached(n, b"", buf),
            Cipher::ChaCha(b) => b.encrypt_in_place_detached(n, b"", buf),
        }
        .map_err(|_| "encryption failed")?;
        let mut out = [0u8; 16];
        out.copy_from_slice(&tag);
        Ok(out)
    }

    fn open(&self, nonce: &[u8], tag: &[u8], buf: &mut [u8]) -> Result<(), String> {
        let (n, t) = (GenericArray::from_slice(nonce), GenericArray::from_slice(tag));
        match self {
            Cipher::Salsa(b) => b.decrypt_in_place_detached(n, b"", buf, t),
            Cipher::ChaCha(b) => b.decrypt_in_place_detached(n, b"", buf, t),
        }
        .map_err(|_| "could not decrypt the answer".to_string())
    }
}

#[derive(Debug, PartialEq)]
struct Cert {
    es_version: u16,
    resolver_pk: [u8; 32],
    client_magic: [u8; 8],
    serial: u32,
    ts_end: u32,
}

fn unix_now() -> u32 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0)
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Parses one signed certificate, returning None if it's malformed, forged or out of date.
fn parse_cert(c: &[u8], provider_pk: &VerifyingKey, now: u32) -> Option<Cert> {
    if c.len() < 124 || &c[..4] != b"DNSC" {
        return None;
    }
    let es_version = u16::from_be_bytes([c[4], c[5]]);
    if es_version != 1 && es_version != 2 {
        return None;
    }
    let sig = Signature::from_bytes(c[8..72].try_into().ok()?);
    provider_pk.verify_strict(&c[72..], &sig).ok()?;
    let (ts_start, ts_end) = (u32_at(c, 116), u32_at(c, 120));
    if now < ts_start || now > ts_end {
        return None;
    }
    Some(Cert {
        es_version,
        resolver_pk: c[72..104].try_into().ok()?,
        client_magic: c[104..112].try_into().ok()?,
        serial: u32_at(c, 112),
        ts_end,
    })
}

/// Newest valid certificate, preferring XChaCha20 over XSalsa20.
fn best_cert(records: &[Vec<u8>], provider_pk: &VerifyingKey, now: u32) -> Option<Cert> {
    records
        .iter()
        .filter_map(|r| parse_cert(r, provider_pk, now))
        .max_by_key(|c| (c.es_version, c.serial))
}

// ---------------------------------------------------------------- padding

/// ISO/IEC 7816-4 padding up to a multiple of 64 bytes, at least `min_len`.
fn pad(query: &[u8], min_len: usize) -> Vec<u8> {
    let len = ((query.len() + 1).max(min_len) + 63) & !63;
    let mut v = Vec::with_capacity(len);
    v.extend_from_slice(query);
    v.push(0x80);
    v.resize(len, 0);
    v
}

fn unpad(buf: &[u8]) -> Option<&[u8]> {
    let end = buf.iter().rposition(|&b| b != 0)?;
    (buf[end] == 0x80).then(|| &buf[..end])
}

// ---------------------------------------------------------------- client

struct Session {
    server: SocketAddr,
    client_magic: [u8; 8],
    client_pk: [u8; 32],
    cipher: Cipher,
    ts_end: u32,
    fetched: Instant,
}

impl Session {
    fn stale(&self) -> bool {
        self.fetched.elapsed() > CERT_MAX_AGE || unix_now() > self.ts_end
    }

    fn encrypt(&self, query: &[u8], min_len: usize) -> Result<(Vec<u8>, [u8; 12]), String> {
        let mut half = [0u8; 12];
        OsRng.fill_bytes(&mut half);
        let mut nonce = [0u8; 24];
        nonce[..12].copy_from_slice(&half);
        let mut body = pad(query, min_len);
        let tag = self.cipher.seal(&nonce, &mut body)?;
        let mut pkt = Vec::with_capacity(HEADER_LEN + body.len());
        pkt.extend_from_slice(&self.client_magic);
        pkt.extend_from_slice(&self.client_pk);
        pkt.extend_from_slice(&half);
        pkt.extend_from_slice(&tag);
        pkt.extend_from_slice(&body);
        Ok((pkt, half))
    }

    fn decrypt(&self, resp: &[u8], half: &[u8; 12]) -> Result<Vec<u8>, String> {
        if resp.len() < 8 + 24 + 16 + 12 || &resp[..8] != RESOLVER_MAGIC || &resp[8..20] != half {
            return Err("unexpected answer from the DNSCrypt server".into());
        }
        let mut body = resp[48..].to_vec();
        self.cipher.open(&resp[8..32], &resp[32..48], &mut body)?;
        let msg = unpad(&body).ok_or("bad padding in the answer")?;
        Ok(msg.to_vec())
    }
}

/// Sends one encrypted UDP packet and waits for the reply carrying our nonce.
async fn udp_raw(server: SocketAddr, pkt: &[u8], half: &[u8; 12]) -> Result<Vec<u8>, String> {
    udp_request(server, pkt, |r| r.len() > 20 && &r[..8] == RESOLVER_MAGIC && &r[8..20] == half).await
}

pub struct Client {
    stamps: Vec<Stamp>,
    session: Mutex<Option<Arc<Session>>>,
    refresh: tokio::sync::Mutex<()>,
    /// Server to try first on the next certificate fetch; moves on after a failure.
    next: AtomicUsize,
    min_query: AtomicUsize,
}

impl Client {
    pub fn new(stamps: &[&str]) -> Result<Self, String> {
        let stamps = stamps.iter().map(|s| parse_stamp(s)).collect::<Result<Vec<_>, _>>()?;
        if stamps.is_empty() {
            return Err("no DNSCrypt servers".into());
        }
        Ok(Self {
            stamps,
            session: Mutex::new(None),
            refresh: tokio::sync::Mutex::new(()),
            next: AtomicUsize::new(0),
            min_query: AtomicUsize::new(MIN_UDP_QUERY),
        })
    }

    fn current(&self) -> Option<Arc<Session>> {
        self.session.lock().unwrap().clone().filter(|s| !s.stale())
    }

    async fn session(&self) -> Result<Arc<Session>, String> {
        if let Some(s) = self.current() {
            return Ok(s);
        }
        let _guard = self.refresh.lock().await;
        if let Some(s) = self.current() {
            return Ok(s); // another task refreshed it while we waited
        }
        let start = self.next.load(Relaxed);
        let mut last = String::new();
        for i in 0..self.stamps.len() {
            let idx = (start + i) % self.stamps.len();
            match fetch_session(&self.stamps[idx]).await {
                Ok(s) => {
                    self.next.store(idx, Relaxed);
                    let s = Arc::new(s);
                    *self.session.lock().unwrap() = Some(s.clone());
                    return Ok(s);
                }
                Err(e) => last = e,
            }
        }
        Err(format!("no usable DNSCrypt certificate ({last})"))
    }

    fn drop_session(&self, failed: &Arc<Session>) {
        let mut cur = self.session.lock().unwrap();
        if cur.as_ref().is_some_and(|s| Arc::ptr_eq(s, failed)) {
            *cur = None;
            self.next.fetch_add(1, Relaxed);
        }
    }

    async fn exchange(&self, s: &Session, query: &[u8]) -> Result<Vec<u8>, String> {
        let min = self.min_query.load(Relaxed);
        let (pkt, half) = s.encrypt(query, min)?;
        let resp = s.decrypt(&udp_raw(s.server, &pkt, &half).await?, &half)?;
        let resp = if dnsmsg::is_truncated(&resp) {
            // The answer didn't fit in a packet the size of our query: grow future queries
            // a little (as the protocol asks) and fetch this one over TCP.
            self.min_query.store((min + 64).min(MAX_UDP_QUERY), Relaxed);
            let (pkt, half) = s.encrypt(query, 0)?;
            s.decrypt(&tcp_exchange(s.server, &pkt).await?, &half)?
        } else {
            resp
        };
        if resp.len() < 12 || dnsmsg::id(&resp) != dnsmsg::id(query) {
            return Err("answer does not match the question".into());
        }
        Ok(resp)
    }

    pub async fn resolve(&self, query: &[u8]) -> Result<Vec<u8>, String> {
        let s = self.session().await?;
        match self.exchange(&s, query).await {
            Ok(r) => Ok(r),
            Err(_) => {
                // The certificate may have been rotated or the server may be down:
                // fetch a fresh one (moving to the next server) and try once more.
                self.drop_session(&s);
                let s = self.session().await?;
                self.exchange(&s, query).await
            }
        }
    }
}

async fn fetch_session(stamp: &Stamp) -> Result<Session, String> {
    let provider_pk = VerifyingKey::from_bytes(&stamp.provider_pk).map_err(|_| "bad provider key")?;
    let q = dnsmsg::build_query(OsRng.next_u32() as u16, &stamp.provider_name, dnsmsg::TYPE_TXT);
    let mut resp = udp_exchange(stamp.addr, &q).await?;
    if dnsmsg::is_truncated(&resp) {
        resp = tcp_exchange(stamp.addr, &q).await?;
    }
    let cert = best_cert(&dnsmsg::txt_records(&resp), &provider_pk, unix_now())
        .ok_or_else(|| format!("{} sent no valid certificate", stamp.addr))?;
    let secret = SecretKey::generate(&mut OsRng);
    let resolver_pk = PublicKey::from(cert.resolver_pk);
    let cipher = match cert.es_version {
        2 => Cipher::ChaCha(ChaChaBox::new(&resolver_pk, &secret)),
        _ => Cipher::Salsa(SalsaBox::new(&resolver_pk, &secret)),
    };
    Ok(Session {
        server: stamp.addr,
        client_magic: cert.client_magic,
        client_pk: *secret.public_key().as_bytes(),
        cipher,
        ts_end: cert.ts_end,
        fetched: Instant::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::PROVIDERS;

    #[test]
    fn every_bundled_stamp_parses() {
        for p in PROVIDERS {
            for s in p.dnscrypt {
                let st = parse_stamp(s).unwrap_or_else(|e| panic!("{}: {e}", p.name));
                assert!(st.provider_name.starts_with("2.dnscrypt"), "{}", st.provider_name);
            }
        }
        let quad9 = parse_stamp(PROVIDERS[2].dnscrypt[0]).unwrap();
        assert_eq!(quad9.addr, "9.9.9.9:8443".parse().unwrap());
        assert_eq!(quad9.provider_name, "2.dnscrypt-cert.quad9.net");
    }

    #[test]
    fn stamp_rejects_other_protocols() {
        assert!(parse_stamp("sdns://AgcAAAAAAAAABzEuMC4wLjEAEmRucy5jbG91ZGZsYXJlLmNvbQovZG5zLXF1ZXJ5").is_err());
        assert!(parse_stamp("https://example.com").is_err());
    }

    #[test]
    fn addresses() {
        assert_eq!(parse_addr("1.2.3.4").unwrap(), "1.2.3.4:443".parse().unwrap());
        assert_eq!(parse_addr("[2001:db8::1]").unwrap(), "[2001:db8::1]:443".parse().unwrap());
        assert_eq!(parse_addr("[2001:db8::1]:5443").unwrap(), "[2001:db8::1]:5443".parse().unwrap());
    }

    #[test]
    fn padding_round_trips() {
        for n in [0, 12, 40, 63, 64, 200, 255, 300] {
            let q = vec![7u8; n];
            for min in [0, MIN_UDP_QUERY] {
                let p = pad(&q, min);
                assert_eq!(p.len() % 64, 0);
                assert!(p.len() >= min && p.len() > n);
                assert_eq!(unpad(&p), Some(&q[..]));
            }
        }
        assert_eq!(unpad(&[1, 2, 0, 0]), None);
    }

    #[test]
    fn certificates_are_verified() {
        use ed25519_dalek::{Signer, SigningKey};
        let key = SigningKey::from_bytes(&[9u8; 32]);
        let make = |es: u16, serial: u32, start: u32, end: u32| {
            let mut c = b"DNSC".to_vec();
            c.extend_from_slice(&es.to_be_bytes());
            c.extend_from_slice(&[0, 0]);
            let mut signed = vec![es as u8; 32];
            signed.extend_from_slice(b"magic!!!");
            signed.extend_from_slice(&serial.to_be_bytes());
            signed.extend_from_slice(&start.to_be_bytes());
            signed.extend_from_slice(&end.to_be_bytes());
            c.extend_from_slice(&key.sign(&signed).to_bytes());
            c.extend_from_slice(&signed);
            c
        };
        let vk = key.verifying_key();
        let now = 1_000_000;
        let certs = vec![make(1, 9, 0, 2_000_000), make(2, 3, 0, 2_000_000), make(2, 99, 0, 10)];
        let best = best_cert(&certs, &vk, now).unwrap();
        assert_eq!((best.es_version, best.serial), (2, 3), "prefers XChaCha, skips expired");

        let mut forged = make(2, 50, 0, 2_000_000);
        forged[80] ^= 1;
        assert!(parse_cert(&forged, &vk, now).is_none());
    }

    #[test]
    #[ignore = "network"]
    fn live_dnscrypt_lookup() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // Each server on its own, so a dead one can't hide behind the failover.
        for p in PROVIDERS {
            for stamp in p.dnscrypt {
                let c = Client::new(&[stamp]).unwrap();
                let server = c.stamps[0].addr;
                for (name, qtype) in [("example.com", 1), ("wikipedia.org", 28), ("google.com", 16)] {
                    let q = dnsmsg::build_query(4242, name, qtype);
                    let start = Instant::now();
                    let r = rt.block_on(c.resolve(&q)).unwrap_or_else(|e| panic!("{server} {name}: {e}"));
                    assert_eq!(dnsmsg::rcode(&r), 0, "{server} {name}");
                    println!("{server:<22} {name:<14} {:>5} bytes {:>4} ms", r.len(), start.elapsed().as_millis());
                }
            }
        }
    }
}
