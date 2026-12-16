//! Just enough IPv4 to answer DNS on a TUN interface (the Android VPN).
//!
//! Only the virtual DNS server's address is routed into the tunnel, so the only packets that
//! arrive are DNS lookups, plus the odd TCP connection attempt (DNS over TCP or TLS), which is
//! refused straight away so the app asking falls back to UDP instead of waiting for a timeout.

use std::net::Ipv4Addr;

const IP_HEADER: usize = 20;
const UDP_HEADER: usize = 8;
const TCP_HEADER: usize = 20;
/// Bytes of IP and UDP headers in front of a DNS reply.
pub const UDP_OVERHEAD: usize = IP_HEADER + UDP_HEADER;

#[derive(Debug, PartialEq)]
pub enum Packet<'a> {
    /// A DNS query sent over UDP to port 53.
    Dns { flow: Flow, query: &'a [u8] },
    /// A TCP segment that should be answered with this reset packet.
    Refuse(Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flow {
    pub src: Ipv4Addr,
    pub dst: Ipv4Addr,
    pub sport: u16,
    pub dport: u16,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn sum(mut acc: u32, data: &[u8]) -> u32 {
    for pair in data.chunks(2) {
        acc += u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]) as u32;
    }
    acc
}

fn fold(mut acc: u32) -> u16 {
    while acc > 0xFFFF {
        acc = (acc & 0xFFFF) + (acc >> 16);
    }
    !(acc as u16)
}

/// Checksum over the pseudo header and the transport segment.
fn transport_checksum(src: Ipv4Addr, dst: Ipv4Addr, proto: u8, segment: &[u8]) -> u16 {
    let acc = sum(sum(0, &src.octets()), &dst.octets()) + proto as u32 + segment.len() as u32;
    fold(sum(acc, segment))
}

pub fn parse(pkt: &[u8]) -> Option<Packet<'_>> {
    if pkt.len() < IP_HEADER || pkt[0] >> 4 != 4 {
        return None;
    }
    let ihl = (pkt[0] & 0x0F) as usize * 4;
    let total = u16_at(pkt, 2) as usize;
    // Fragments never happen here: queries are far smaller than the tunnel's MTU.
    if ihl < IP_HEADER || total < ihl || total > pkt.len() || u16_at(pkt, 6) & 0x3FFF != 0 {
        return None;
    }
    let body = &pkt[ihl..total];
    if body.len() < 4 {
        return None;
    }
    let flow = Flow {
        src: Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15]),
        dst: Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]),
        sport: u16_at(body, 0),
        dport: u16_at(body, 2),
    };
    match pkt[9] {
        17 => {
            if body.len() < UDP_HEADER || flow.dport != 53 {
                return None;
            }
            let len = u16_at(body, 4) as usize;
            let query = body.get(UDP_HEADER..len)?;
            (query.len() >= 12).then_some(Packet::Dns { flow, query })
        }
        6 => reset(flow, body).map(Packet::Refuse),
        _ => None,
    }
}

fn ip_packet(src: Ipv4Addr, dst: Ipv4Addr, proto: u8, segment: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(IP_HEADER + segment.len());
    p.extend_from_slice(&[0x45, 0]);
    p.extend_from_slice(&((IP_HEADER + segment.len()) as u16).to_be_bytes());
    p.extend_from_slice(&[0, 0, 0x40, 0, 64, proto, 0, 0]); // id 0, don't fragment, TTL 64
    p.extend_from_slice(&src.octets());
    p.extend_from_slice(&dst.octets());
    let check = fold(sum(0, &p));
    p[10..12].copy_from_slice(&check.to_be_bytes());
    p.extend_from_slice(segment);
    p
}

/// Wraps a DNS reply so it goes back to whoever sent `flow`.
pub fn udp_reply(flow: Flow, payload: &[u8]) -> Vec<u8> {
    let mut seg = Vec::with_capacity(UDP_HEADER + payload.len());
    seg.extend_from_slice(&flow.dport.to_be_bytes());
    seg.extend_from_slice(&flow.sport.to_be_bytes());
    seg.extend_from_slice(&((UDP_HEADER + payload.len()) as u16).to_be_bytes());
    seg.extend_from_slice(&[0, 0]);
    seg.extend_from_slice(payload);
    // A UDP checksum of zero means "none", so the real value zero is sent as all ones.
    let check = match transport_checksum(flow.dst, flow.src, 17, &seg) {
        0 => 0xFFFF,
        c => c,
    };
    seg[6..8].copy_from_slice(&check.to_be_bytes());
    ip_packet(flow.dst, flow.src, 17, &seg)
}

fn reset(flow: Flow, tcp: &[u8]) -> Option<Vec<u8>> {
    const FIN: u8 = 0x01;
    const SYN: u8 = 0x02;
    const RST: u8 = 0x04;
    const ACK: u8 = 0x10;
    if tcp.len() < TCP_HEADER {
        return None;
    }
    let flags = tcp[13];
    if flags & RST != 0 {
        return None;
    }
    let data_len = tcp.len().saturating_sub((tcp[12] >> 4) as usize * 4) as u32;
    let (seq, ack, out_flags) = if flags & ACK != 0 {
        (u32_at(tcp, 8), 0, RST)
    } else {
        let consumed = data_len + (flags & SYN != 0) as u32 + (flags & FIN != 0) as u32;
        (0, u32_at(tcp, 4).wrapping_add(consumed), RST | ACK)
    };
    let mut seg = Vec::with_capacity(TCP_HEADER);
    seg.extend_from_slice(&flow.dport.to_be_bytes());
    seg.extend_from_slice(&flow.sport.to_be_bytes());
    seg.extend_from_slice(&seq.to_be_bytes());
    seg.extend_from_slice(&ack.to_be_bytes());
    seg.extend_from_slice(&[0x50, out_flags, 0, 0, 0, 0, 0, 0]);
    let check = transport_checksum(flow.dst, flow.src, 6, &seg);
    seg[16..18].copy_from_slice(&check.to_be_bytes());
    Some(ip_packet(flow.dst, flow.src, 6, &seg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dnsmsg;

    const CLIENT: Ipv4Addr = Ipv4Addr::new(10, 111, 222, 1);
    const SERVER: Ipv4Addr = Ipv4Addr::new(10, 111, 222, 2);

    /// The flow as seen from the other side, so `udp_reply` can be used to build a query.
    fn reversed() -> Flow {
        Flow { src: SERVER, dst: CLIENT, sport: 53, dport: 40000 }
    }

    fn valid_checksums(pkt: &[u8]) -> bool {
        let (src, dst) = (Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15]), Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]));
        fold(sum(0, &pkt[..20])) == 0 && transport_checksum(src, dst, pkt[9], &pkt[20..]) == 0
    }

    #[test]
    fn dns_query_and_reply_round_trip() {
        for name in ["example.com", "odd.example.com"] {
            let q = dnsmsg::build_query(9, name, dnsmsg::TYPE_A);
            let pkt = udp_reply(reversed(), &q);
            assert!(valid_checksums(&pkt));
            let Some(Packet::Dns { flow, query }) = parse(&pkt) else { panic!("not DNS") };
            assert_eq!(flow, Flow { src: CLIENT, dst: SERVER, sport: 40000, dport: 53 });
            assert_eq!(query, &q[..]);
            let reply = udp_reply(flow, query);
            assert!(valid_checksums(&reply));
            assert_eq!(&reply[12..16], &SERVER.octets());
            assert_eq!(&reply[16..20], &CLIENT.octets());
        }
    }

    #[test]
    fn tcp_connections_are_refused() {
        let mut syn = vec![0x9C, 0x40, 0x03, 0x55, 0, 0, 0, 7, 0, 0, 0, 0, 0x50, 0x02, 0xFF, 0xFF, 0, 0, 0, 0];
        let check = transport_checksum(CLIENT, SERVER, 6, &syn);
        syn[16..18].copy_from_slice(&check.to_be_bytes());
        let Some(Packet::Refuse(rst)) = parse(&ip_packet(CLIENT, SERVER, 6, &syn)) else { panic!("no reset") };
        assert!(valid_checksums(&rst));
        assert_eq!(rst[20 + 13], 0x14, "RST and ACK");
        assert_eq!(u32_at(&rst, 20 + 8), 8, "acknowledges the SYN");
        assert_eq!(parse(&rst), None, "never answers a reset");
    }

    #[test]
    fn other_packets_are_ignored() {
        let mut other_port = reversed();
        other_port.sport = 443;
        assert_eq!(parse(&udp_reply(other_port, &[0; 20])), None);
        let good = udp_reply(reversed(), &dnsmsg::build_query(1, "a.test", 1));
        for len in 0..good.len() {
            assert_eq!(parse(&good[..len]), None);
        }
        for seed in 0..=255u8 {
            let junk: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(seed).wrapping_add(0x45)).collect();
            let _ = parse(&junk);
        }
    }
}
