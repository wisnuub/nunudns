# NunuDNS

Free and open source encrypted DNS for Windows, with DNSCrypt and DNS-over-HTTPS.

NunuDNS runs a small DNS proxy on your PC and points Windows at it, so every app's DNS lookups are encrypted before they leave your computer. Your internet provider can't read, block or tamper with them. It sits in the system tray and puts your original DNS settings back when you disconnect or quit.

<p align="center"><img src="assets/screenshot.png" alt="NunuDNS window" width="420"></p>

## Features

- **DNSCrypt**, with a client built into the app. The server's certificate is checked against its signed key, and queries are encrypted with XChaCha20-Poly1305 or XSalsa20-Poly1305.
- **DNS-over-HTTPS (DoH)** over HTTP/2.
- **Plain DNS** for networks where encrypted DNS is blocked.
- **Choice of servers:** AdGuard DNS, AdGuard Family, Quad9, Cloudflare, Cloudflare Family and Google. Built-in speed test.
- **System tray:** closing the window keeps NunuDNS running. Connect, disconnect or quit from the tray menu.
- **Optional start with Windows:** NunuDNS starts in the tray with administrator rights and no UAC prompt.
- **Local cache:** repeat lookups are answered instantly.
- **Activity view:** watch live DNS lookups.
- **Safe by design:** your previous DNS settings are saved before any change and restored on disconnect, quit, Windows shutdown, or the next launch after a crash.
- **Small download:** a single 8 MB portable exe, no installer, no runtime, no background service.

| Server | DoH | DNSCrypt | Filtering |
| --- | --- | --- | --- |
| AdGuard DNS | yes | yes | Ads and trackers |
| AdGuard Family | yes | yes | Ads, trackers, adult content |
| Quad9 | yes | yes | Malware and phishing |
| Cloudflare | yes | no | None |
| Cloudflare Family | yes | no | Malware, adult content |
| Google | yes | no | None |

## Download

Get `NunuDNS.exe` from [Releases](https://github.com/wisnuub/nunudns/releases/latest) and run it. Windows asks for administrator rights, because changing the system DNS settings requires them.

1. Pick a protocol (DNSCrypt or DoH) and a server.
2. Click **Connect**.
3. Optional: open **Settings** and click **Add to Start menu**.

Windows SmartScreen may warn you because the exe isn't code-signed. To continue, click **More info**, then **Run anyway**.

## Troubleshooting

- **Websites stop loading after a crash or after using another DNS app:** open Settings and click **Reset Windows DNS to automatic**.
- **"Port 53 is already used by another program":** close the other DNS tool first, for example Cloudflare WARP, YogaDNS, Simple DNSCrypt, or Internet Connection Sharing.

## Build from source

You need Rust (stable, MSVC toolchain) and the Visual Studio Build Tools.

```
cargo build --release
cargo test
cargo test -- --ignored   # live network tests against every server
```

The exe is written to `target/release/NunuDNS.exe`.

## Previous version

The original Go and Wails version (v1, with routing rules and blocklists) lives on the [`old`](https://github.com/wisnuub/nunudns/tree/old) branch.

## License

[MIT](LICENSE)
