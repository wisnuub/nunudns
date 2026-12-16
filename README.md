# NunuDNS

Free and open source encrypted DNS for Windows and Android, with DNSCrypt and DNS-over-HTTPS.

NunuDNS runs a small DNS proxy on your own device, so your apps' DNS lookups are encrypted before they leave it. Your internet provider can't read, block or tamper with them. On Windows it sits in the system tray and puts your original DNS settings back when you disconnect or quit. On Android it needs no root.

<p align="center">
  <img src="assets/screenshot.png" alt="NunuDNS on Windows" height="560">
  &nbsp;&nbsp;
  <img src="assets/screenshot-android.png" alt="NunuDNS on Android" height="560">
</p>

## Features

- **DNSCrypt**, with a client built into the app. The server's certificate is checked against its signed key, and queries are encrypted with XChaCha20-Poly1305 or XSalsa20-Poly1305.
- **DNS-over-HTTPS (DoH)** over HTTP/2.
- **Plain DNS** for networks where encrypted DNS is blocked.
- **Choice of servers:** AdGuard DNS, AdGuard Family, Quad9, Cloudflare, Cloudflare Family and Google. Built-in speed test.
- **Local cache:** repeat lookups are answered instantly.
- **Activity view:** watch live DNS lookups.

**On Windows**

- **System tray:** closing the window keeps NunuDNS running. Connect, disconnect or quit from the tray menu.
- **Optional start with Windows:** NunuDNS starts in the tray with administrator rights and no UAC prompt.
- **Safe by design:** your previous DNS settings are saved before any change and restored on disconnect, quit, Windows shutdown, or the next launch after a crash.
- **Small download:** a single 8 MB portable exe, no installer, no runtime, no background service.

**On Android**

- **No root.** NunuDNS uses Android's VPN feature to handle DNS on the phone itself. Only DNS lookups go through it, and nothing is sent to a VPN server.
- **Quick Settings tile** and a notification to disconnect.
- **Optional connect at startup**, and support for Android's Always-on VPN.
- **Works across Wi-Fi and mobile data** without reconnecting.

| Server | DoH | DNSCrypt | Filtering |
| --- | --- | --- | --- |
| AdGuard DNS | yes | yes | Ads and trackers |
| AdGuard Family | yes | yes | Ads, trackers, adult content |
| Quad9 | yes | yes | Malware and phishing |
| Cloudflare | yes | no | None |
| Cloudflare Family | yes | no | Malware, adult content |
| Google | yes | no | None |

## Download

Get the latest version from [Releases](https://github.com/wisnuub/nunudns/releases/latest).

### Windows

Run `NunuDNS.exe`. Windows asks for administrator rights, because changing the system DNS settings requires them.

1. Pick a protocol (DNSCrypt or DoH) and a server.
2. Click **Connect**.
3. Optional: open **Settings** and click **Add to Start menu**.

Windows SmartScreen may warn you because the exe isn't code-signed. To continue, click **More info**, then **Run anyway**.

### Android

Open `NunuDNS.apk` on a phone with Android 8.0 or newer, and allow your browser or file manager to install apps when asked. Pick a protocol and a server, tap **Connect**, and accept the VPN request.

Android allows one VPN at a time, so NunuDNS can't run together with another VPN app such as Tailscale or WireGuard.

## Troubleshooting

**Windows**

- **Websites stop loading after a crash or after using another DNS app:** open Settings and click **Reset Windows DNS to automatic**.
- **"Port 53 is already used by another program":** close the other DNS tool first, for example Cloudflare WARP, YogaDNS, Simple DNSCrypt, or Internet Connection Sharing.

**Android**

- **Nothing loads while connected:** check **Private DNS** under Network & internet in Android's settings. If it's set to a provider hostname, change it to Off or Automatic.
- **Lookups from Chrome don't show up in Activity:** Chrome can use its own DNS. Turn off **Use secure DNS** in Chrome's privacy settings.

## Build from source

The DNS code in `core/` is shared by both apps.

```
cargo test -p nunudns-core
cargo test -p nunudns-core -- --ignored   # live network tests against every server
```

**Windows:** you need Rust (stable, MSVC toolchain) and the Visual Studio Build Tools. The exe is written to `target/release/NunuDNS.exe`.

```
cargo build --release
```

**Android:** you need JDK 17 or newer, the Android SDK (platform 35) and NDK 28.2.13676358. Gradle builds the Rust part too. The APK is written to `android/app/build/outputs/apk/release/`, signed with the debug key unless you set up your own in `android/local.properties`.

```
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
cargo install cargo-ndk
cd android
./gradlew assembleRelease
```

## Previous version

The original Go and Wails version (v1, with routing rules and blocklists) lives on the [`old`](https://github.com/wisnuub/nunudns/tree/old) branch.

## License

[MIT](LICENSE)
