//! Everything NunuDNS does that isn't tied to an operating system: DNS messages,
//! DoH and DNSCrypt clients, the server list, the cache, and the local proxy.

pub mod dnscrypt;
pub mod dnsmsg;
pub mod ip;
pub mod providers;
pub mod proxy;
