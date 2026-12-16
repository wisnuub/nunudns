//! Minimal DNS wire-format helpers: just enough to cache, age TTLs and build probes.

pub const TYPE_A: u16 = 1;
pub const TYPE_TXT: u16 = 16;
const TYPE_OPT: u16 = 41;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Question {
    pub name: String,
    pub qtype: u16,
    pub qclass: u16,
}

#[derive(Clone, Copy, PartialEq)]
enum Section {
    Answer,
    Authority,
    Additional,
}

struct Rr {
    rtype: u16,
    class: u16,
    ttl_pos: usize,
    rdata_pos: usize,
    rdlen: usize,
}

fn u16_at(pkt: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*pkt.get(pos)?, *pkt.get(pos + 1)?]))
}

fn u32_at(pkt: &[u8], pos: usize) -> u32 {
    u32::from_be_bytes([pkt[pos], pkt[pos + 1], pkt[pos + 2], pkt[pos + 3]])
}

pub fn id(pkt: &[u8]) -> u16 {
    u16_at(pkt, 0).unwrap_or(0)
}

pub fn set_id(pkt: &mut [u8], id: u16) {
    if pkt.len() >= 2 {
        pkt[..2].copy_from_slice(&id.to_be_bytes());
    }
}

pub fn rcode(pkt: &[u8]) -> u8 {
    pkt.get(3).map(|b| b & 0x0F).unwrap_or(2)
}

pub fn is_truncated(pkt: &[u8]) -> bool {
    pkt.get(2).map(|b| b & 0x02 != 0).unwrap_or(false)
}

fn counts(pkt: &[u8]) -> Option<[u16; 4]> {
    Some([u16_at(pkt, 4)?, u16_at(pkt, 6)?, u16_at(pkt, 8)?, u16_at(pkt, 10)?])
}

/// Returns the decoded name and the offset just past it in the original stream.
fn read_name(pkt: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut end = None;
    let mut jumps = 0;
    loop {
        let len = *pkt.get(pos)? as usize;
        if len & 0xC0 == 0xC0 {
            let low = *pkt.get(pos + 1)? as usize;
            end.get_or_insert(pos + 2);
            pos = ((len & 0x3F) << 8) | low;
            jumps += 1;
            if jumps > 32 {
                return None;
            }
            continue;
        }
        if len == 0 {
            end.get_or_insert(pos + 1);
            break;
        }
        let label = pkt.get(pos + 1..pos + 1 + len)?;
        labels.push(String::from_utf8_lossy(label).into_owned());
        pos += 1 + len;
    }
    let name = if labels.is_empty() { ".".to_string() } else { labels.join(".") };
    Some((name, end?))
}

fn question_end(pkt: &[u8]) -> Option<usize> {
    let [qd, ..] = counts(pkt)?;
    let mut pos = 12;
    for _ in 0..qd {
        let (_, p) = read_name(pkt, pos)?;
        pos = p + 4;
        if pos > pkt.len() {
            return None;
        }
    }
    Some(pos)
}

fn walk(pkt: &[u8]) -> Option<Vec<(Section, Rr)>> {
    let [_, an, ns, ar] = counts(pkt)?;
    let mut pos = question_end(pkt)?;
    let mut out = Vec::new();
    for (section, n) in [(Section::Answer, an), (Section::Authority, ns), (Section::Additional, ar)] {
        for _ in 0..n {
            let (_, p) = read_name(pkt, pos)?;
            let rtype = u16_at(pkt, p)?;
            let class = u16_at(pkt, p + 2)?;
            let rdlen = u16_at(pkt, p + 8)? as usize;
            let rdata_pos = p + 10;
            if rdata_pos + rdlen > pkt.len() {
                return None;
            }
            out.push((section, Rr { rtype, class, ttl_pos: p + 4, rdata_pos, rdlen }));
            pos = rdata_pos + rdlen;
        }
    }
    Some(out)
}

pub fn parse_question(pkt: &[u8]) -> Option<Question> {
    let [qd, ..] = counts(pkt)?;
    if qd == 0 {
        return None;
    }
    let (name, pos) = read_name(pkt, 12)?;
    Some(Question {
        name: name.to_ascii_lowercase(),
        qtype: u16_at(pkt, pos)?,
        qclass: u16_at(pkt, pos + 2)?,
    })
}

/// How long a response may be cached: the smallest TTL in the answer/authority sections.
/// `None` means "do not cache" (errors, or NOERROR with nothing to take a TTL from).
pub fn cache_ttl(resp: &[u8]) -> Option<u32> {
    if !matches!(rcode(resp), 0 | 3) || is_truncated(resp) {
        return None;
    }
    walk(resp)?
        .iter()
        .filter(|(s, r)| *s != Section::Additional && r.rtype != TYPE_OPT)
        .map(|(_, r)| u32_at(resp, r.ttl_pos))
        .min()
}

/// Subtracts `elapsed` seconds from every TTL so cached answers don't outlive the original.
pub fn age_ttls(resp: &mut [u8], elapsed: u32) {
    let Some(rrs) = walk(resp) else { return };
    for (_, r) in rrs {
        if r.rtype == TYPE_OPT {
            continue;
        }
        let ttl = u32_at(resp, r.ttl_pos).saturating_sub(elapsed);
        resp[r.ttl_pos..r.ttl_pos + 4].copy_from_slice(&ttl.to_be_bytes());
    }
}

/// TXT answers, each record's character-strings joined into one byte string.
pub fn txt_records(resp: &[u8]) -> Vec<Vec<u8>> {
    walk(resp)
        .unwrap_or_default()
        .into_iter()
        .filter(|(s, r)| *s == Section::Answer && r.rtype == TYPE_TXT)
        .map(|(_, r)| {
            let (mut p, end) = (r.rdata_pos, r.rdata_pos + r.rdlen);
            let mut out = Vec::with_capacity(r.rdlen);
            while p < end {
                let n = resp[p] as usize;
                out.extend_from_slice(&resp[(p + 1).min(end)..(p + 1 + n).min(end)]);
                p += 1 + n;
            }
            out
        })
        .collect()
}

/// Largest UDP response the client accepts: its EDNS0 size, or 512 without EDNS.
pub fn udp_limit(query: &[u8]) -> usize {
    walk(query)
        .and_then(|rrs| rrs.into_iter().find(|(_, r)| r.rtype == TYPE_OPT))
        .map(|(_, r)| (r.class as usize).max(512))
        .unwrap_or(512)
}

pub fn build_query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(18 + name.len());
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.trim_end_matches('.').split('.').filter(|l| !l.is_empty()) {
        p.push(label.len() as u8);
        p.extend_from_slice(label.as_bytes());
    }
    p.push(0);
    p.extend_from_slice(&qtype.to_be_bytes());
    p.extend_from_slice(&1u16.to_be_bytes());
    p
}

/// A reply carrying only the header and question of `query`.
pub fn empty_reply(query: &[u8], rcode: u8, truncated: bool) -> Vec<u8> {
    let qend = question_end(query);
    let mut r = query[..qend.unwrap_or(query.len().min(12))].to_vec();
    r.resize(r.len().max(12), 0);
    r[2] = 0x80 | (r[2] & 0x79) | if truncated { 0x02 } else { 0 };
    r[3] = 0x80 | (rcode & 0x0F);
    if qend.is_none() {
        r[4..6].fill(0);
    }
    r[6..12].fill(0);
    r
}

pub fn type_name(t: u16) -> String {
    match t {
        1 => "A",
        2 => "NS",
        5 => "CNAME",
        6 => "SOA",
        12 => "PTR",
        15 => "MX",
        16 => "TXT",
        28 => "AAAA",
        33 => "SRV",
        64 => "SVCB",
        65 => "HTTPS",
        255 => "ANY",
        _ => return format!("TYPE{t}"),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_response(ttl: u32) -> Vec<u8> {
        let mut r = build_query(0xBEEF, "Example.com", TYPE_A);
        r[2] |= 0x80;
        r[7] = 1; // ANCOUNT
        r.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1]);
        r.extend_from_slice(&ttl.to_be_bytes());
        r.extend_from_slice(&[0, 4, 93, 184, 216, 34]);
        r
    }

    #[test]
    fn question_roundtrip() {
        let q = build_query(7, "WWW.Example.com.", 28);
        assert_eq!(id(&q), 7);
        let parsed = parse_question(&q).unwrap();
        assert_eq!(parsed.name, "www.example.com");
        assert_eq!(parsed.qtype, 28);
        assert_eq!(parsed.qclass, 1);
    }

    #[test]
    fn answers_ttl_and_aging() {
        let mut r = sample_response(300);
        assert_eq!(cache_ttl(&r), Some(300));
        age_ttls(&mut r, 100);
        assert_eq!(cache_ttl(&r), Some(200));
        age_ttls(&mut r, 1000);
        assert_eq!(cache_ttl(&r), Some(0));
        set_id(&mut r, 42);
        assert_eq!(id(&r), 42);
    }

    #[test]
    fn txt_strings_are_joined() {
        let mut r = build_query(5, "x.test", TYPE_TXT);
        r[2] |= 0x80;
        r[7] = 1;
        let rdata = [3, b'a', b'b', b'c', 2, b'd', b'e'];
        r.extend_from_slice(&[0xC0, 0x0C, 0, 16, 0, 1, 0, 0, 0, 60, 0, rdata.len() as u8]);
        r.extend_from_slice(&rdata);
        assert_eq!(txt_records(&r), vec![b"abcde".to_vec()]);
    }

    #[test]
    fn errors_are_not_cached() {
        let q = build_query(1, "example.com", TYPE_A);
        assert_eq!(cache_ttl(&empty_reply(&q, 2, false)), None);
        assert_eq!(cache_ttl(&empty_reply(&q, 0, false)), None);
    }

    #[test]
    fn empty_reply_flags() {
        let q = build_query(9, "example.com", TYPE_A);
        let r = empty_reply(&q, 2, true);
        assert_eq!(id(&r), 9);
        assert_eq!(r[2] & 0x80, 0x80);
        assert!(is_truncated(&r));
        assert_eq!(rcode(&r), 2);
        assert_eq!(parse_question(&r).unwrap().name, "example.com");
        assert_eq!(&r[6..12], &[0; 6]);
    }

    #[test]
    fn edns_udp_limit() {
        let mut q = build_query(1, "example.com", TYPE_A);
        assert_eq!(udp_limit(&q), 512);
        q[11] = 1; // ARCOUNT
        q.extend_from_slice(&[0, 0, 41, 0x04, 0xD0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(udp_limit(&q), 1232);
    }

    #[test]
    fn garbage_does_not_panic() {
        for len in 0..40 {
            let junk: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let _ = parse_question(&junk);
            let _ = cache_ttl(&junk);
            let _ = udp_limit(&junk);
            let _ = txt_records(&junk);
            let mut j = junk.clone();
            age_ttls(&mut j, 5);
            if len > 0 {
                let _ = empty_reply(&junk, 2, false);
            }
        }
    }
}
