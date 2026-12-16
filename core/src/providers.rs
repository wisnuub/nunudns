use crate::proxy::Mode;

pub struct Provider {
    pub name: &'static str,
    pub description: &'static str,
    pub doh: &'static str,
    /// Anycast IPs that serve both plain DNS and the DoH endpoint. DoH connects to these
    /// directly, so it never needs Windows DNS (which may be pointing at us) to find them.
    pub ips: &'static [&'static str],
    /// DNSCrypt server stamps from the official public-resolvers list; empty if unsupported.
    pub dnscrypt: &'static [&'static str],
}

impl Provider {
    pub fn supports(&self, mode: Mode) -> bool {
        mode != Mode::DnsCrypt || !self.dnscrypt.is_empty()
    }
}

pub const PROVIDERS: &[Provider] = &[
    Provider {
        name: "AdGuard DNS",
        description: "Blocks ads and trackers",
        doh: "https://dns.adguard-dns.com/dns-query",
        ips: &["94.140.14.14", "94.140.15.15"],
        dnscrypt: &[
            "sdns://AQMAAAAAAAAAETk0LjE0MC4xNC4xNDo1NDQzINErR_JS3PLCu_iZEIbq95zkSV2LFsigxDIuUso_OQhzIjIuZG5zY3J5cHQuZGVmYXVsdC5uczEuYWRndWFyZC5jb20",
            "sdns://AQMAAAAAAAAAETk0LjE0MC4xNS4xNTo1NDQzINErR_JS3PLCu_iZEIbq95zkSV2LFsigxDIuUso_OQhzIjIuZG5zY3J5cHQuZGVmYXVsdC5uczEuYWRndWFyZC5jb20",
        ],
    },
    Provider {
        name: "AdGuard Family",
        description: "Ads, trackers and adult content blocked",
        doh: "https://family.adguard-dns.com/dns-query",
        ips: &["94.140.14.15", "94.140.15.16"],
        dnscrypt: &[
            "sdns://AQMAAAAAAAAAETk0LjE0MC4xNC4xNTo1NDQzILgxXdexS27jIKRw3C7Wsao5jMnlhvhdRUXWuMm1AFq6ITIuZG5zY3J5cHQuZmFtaWx5Lm5zMS5hZGd1YXJkLmNvbQ",
            "sdns://AQMAAAAAAAAAETk0LjE0MC4xNS4xNjo1NDQzILgxXdexS27jIKRw3C7Wsao5jMnlhvhdRUXWuMm1AFq6ITIuZG5zY3J5cHQuZmFtaWx5Lm5zMS5hZGd1YXJkLmNvbQ",
        ],
    },
    Provider {
        name: "Quad9",
        description: "Blocks malware and phishing domains",
        doh: "https://dns.quad9.net/dns-query",
        ips: &["9.9.9.9", "149.112.112.112"],
        dnscrypt: &[
            "sdns://AQMAAAAAAAAADDkuOS45Ljk6ODQ0MyBnyEe4yHWM0SAkVUO-dWdG3zTfHYTAC4xHA2jfgh2GPhkyLmRuc2NyeXB0LWNlcnQucXVhZDkubmV0",
            "sdns://AQMAAAAAAAAAEjE0OS4xMTIuMTEyLjk6ODQ0MyBnyEe4yHWM0SAkVUO-dWdG3zTfHYTAC4xHA2jfgh2GPhkyLmRuc2NyeXB0LWNlcnQucXVhZDkubmV0",
        ],
    },
    Provider {
        name: "Cloudflare",
        description: "Fast, no filtering",
        doh: "https://cloudflare-dns.com/dns-query",
        ips: &["1.1.1.1", "1.0.0.1"],
        dnscrypt: &[],
    },
    Provider {
        name: "Cloudflare Family",
        description: "Malware and adult content blocked",
        doh: "https://family.cloudflare-dns.com/dns-query",
        ips: &["1.1.1.3", "1.0.0.3"],
        dnscrypt: &[],
    },
    Provider {
        name: "Google",
        description: "Google Public DNS, no filtering",
        doh: "https://dns.google/dns-query",
        ips: &["8.8.8.8", "8.8.4.4"],
        dnscrypt: &[],
    },
];

pub fn index_of(name: &str) -> usize {
    PROVIDERS.iter().position(|p| p.name == name).unwrap_or(0)
}
