//! Serves DNS on the VPN's tunnel until the runtime shuts down, which also closes the tunnel.

use nunudns_core::dnsmsg;
use nunudns_core::ip::{self, Packet, UDP_OVERHEAD};
use nunudns_core::proxy::Resolver;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::unix::AsyncFd;

/// Must run inside the runtime. `fd` has to be non-blocking, as VpnService makes it by default.
pub fn spawn(fd: OwnedFd, mtu: usize, resolver: Arc<Resolver>) -> io::Result<()> {
    // SAFETY: the File owns the descriptor for as long as the AsyncFd exists and never swaps it.
    let tun = Arc::new(unsafe { AsyncFd::register(File::from(fd)) }?);
    tokio::spawn(async move {
        let mut buf = vec![0u8; mtu.max(1500)];
        loop {
            let n = match read(&tun, &mut buf).await {
                Ok(0) => break,
                Ok(n) => n,
                // The interface is gone: the VPN was revoked or is being replaced.
                Err(e) if matches!(e.raw_os_error(), Some(5 | 9 | 77)) => break, // EIO, EBADF, EBADFD
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    continue;
                }
            };
            match ip::parse(&buf[..n]) {
                Some(Packet::Dns { flow, query }) => {
                    let (query, tun, resolver) = (query.to_vec(), tun.clone(), resolver.clone());
                    tokio::spawn(async move {
                        let mut resp = resolver.answer(&query).await;
                        // Android reads replies of any size, so only the tunnel's MTU limits us.
                        // Honouring the classic 512 bytes would push apps to TCP for nothing.
                        if resp.len() + UDP_OVERHEAD > mtu {
                            resp = dnsmsg::empty_reply(&query, dnsmsg::rcode(&resp), true);
                        }
                        let _ = write(&tun, &ip::udp_reply(flow, &resp)).await;
                    });
                }
                Some(Packet::Refuse(reset)) => {
                    let _ = write(&tun, &reset).await;
                }
                None => {}
            }
        }
    });
    Ok(())
}

async fn read(tun: &AsyncFd<File>, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        let mut ready = tun.readable().await?;
        if let Ok(r) = ready.try_io(|t| t.get_ref().read(buf)) {
            return r;
        }
    }
}

async fn write(tun: &AsyncFd<File>, pkt: &[u8]) -> io::Result<usize> {
    loop {
        let mut ready = tun.writable().await?;
        if let Ok(r) = ready.try_io(|t| t.get_ref().write(pkt)) {
            return r;
        }
    }
}
