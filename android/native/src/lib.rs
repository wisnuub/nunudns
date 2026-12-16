//! JNI bridge between the Android app and the NunuDNS core.
//!
//! `connect` brings up the engine and checks the server, then `attach` hands it the VPN's
//! tunnel. Every function is safe to call in any order: without an engine they do nothing.
#![cfg(target_os = "android")]

mod tun;

use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jstring};
use jni::JNIEnv;
use nunudns_core::providers::{Provider, PROVIDERS};
use nunudns_core::proxy::{self, Mode, Outcome, Resolver, Shared};
use serde_json::json;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::runtime::Runtime;

struct Engine {
    rt: Runtime,
    resolver: Arc<Resolver>,
}

static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
static SHARED: LazyLock<Arc<Shared>> = LazyLock::new(|| Arc::new(Shared::default()));

fn engine() -> MutexGuard<'static, Option<Engine>> {
    ENGINE.lock().unwrap_or_else(|e| e.into_inner())
}

fn pick(provider: jint, mode: jint) -> Result<(&'static Provider, Mode), String> {
    let p = PROVIDERS.get(provider as usize).ok_or("unknown DNS server")?;
    let m = *Mode::ALL.get(mode as usize).ok_or("unknown protocol")?;
    Ok((p, m))
}

/// Turns an error into a Java exception, with -1 as the (ignored) return value.
fn or_throw(env: &mut JNIEnv, r: Result<u32, String>) -> jint {
    r.map(|ms| ms as jint).unwrap_or_else(|e| {
        let _ = env.throw_new("java/io/IOException", e);
        -1
    })
}

fn to_java(env: &mut JNIEnv, v: serde_json::Value) -> jstring {
    env.new_string(v.to_string()).map(JString::into_raw).unwrap_or(std::ptr::null_mut())
}

/// Starts the engine. With `require` the server must answer first; without it (boot, always-on)
/// the engine starts anyway, because the network may simply not be up yet.
fn connect(provider: jint, mode: jint, require: bool) -> Result<u32, String> {
    let (p, mode) = pick(provider, mode)?;
    let upstream = proxy::build_upstream(p, mode)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("nunudns")
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let resolver = Resolver::new(upstream, SHARED.clone());
    let latency = if require {
        rt.block_on(resolver.check_current()).map_err(|e| format!("{} is not reachable ({e}). Your DNS was not changed.", p.name))?
    } else {
        0
    };
    stop();
    *engine() = Some(Engine { rt, resolver });
    Ok(latency)
}

/// Moves a running engine to another server, keeping the old one if the new one doesn't answer.
fn switch(provider: jint, mode: jint) -> Result<u32, String> {
    let (p, mode) = pick(provider, mode)?;
    let upstream = proxy::build_upstream(p, mode)?;
    let guard = engine();
    let e = guard.as_ref().ok_or("not connected")?;
    let ms = e.rt.block_on(upstream.check()).map_err(|err| format!("{} is not reachable ({err}). Still using the previous server.", p.name))?;
    e.resolver.swap(upstream);
    Ok(ms)
}

fn stop() {
    if let Some(e) = engine().take() {
        e.rt.shutdown_timeout(Duration::from_millis(500));
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_connect(mut env: JNIEnv, _: JClass, provider: jint, mode: jint, require: jboolean) -> jint {
    let r = connect(provider, mode, require != 0);
    or_throw(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_attach(mut env: JNIEnv, _: JClass, fd: jint, mtu: jint) {
    // SAFETY: Kotlin passes the result of detachFd(), so nothing else owns or closes it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let r = match engine().as_ref() {
        Some(e) => {
            let _in_rt = e.rt.enter();
            tun::spawn(fd, mtu as usize, e.resolver.clone()).map(|_| 0).map_err(|e| format!("could not open the tunnel: {e}"))
        }
        None => Err("not connected".into()),
    };
    or_throw(&mut env, r);
}

#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_switchTo(mut env: JNIEnv, _: JClass, provider: jint, mode: jint) -> jint {
    let r = switch(provider, mode);
    or_throw(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_stop(_: JNIEnv, _: JClass) {
    stop();
}

#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_networkChanged(_: JNIEnv, _: JClass) {
    if let Some(e) = engine().as_ref() {
        e.resolver.network_changed();
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_probe(mut env: JNIEnv, _: JClass, provider: jint, mode: jint) -> jint {
    let r = pick(provider, mode).and_then(|(p, m)| proxy::probe(p, m));
    or_throw(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_clearCache(_: JNIEnv, _: JClass) {
    if let Some(e) = engine().as_ref() {
        e.resolver.clear_cache();
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_clearLog(_: JNIEnv, _: JClass) {
    SHARED.log.lock().unwrap().clear();
}

/// Server list in index order: name, description, and whether it offers DNSCrypt.
#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_providersJson(mut env: JNIEnv, _: JClass) -> jstring {
    let list: Vec<_> = PROVIDERS
        .iter()
        .map(|p| json!({ "name": p.name, "description": p.description, "dnscrypt": p.supports(Mode::DnsCrypt) }))
        .collect();
    to_java(&mut env, json!(list))
}

#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_statsJson(mut env: JNIEnv, _: JClass) -> jstring {
    let s = &SHARED.stats;
    let n = s.upstream_count.load(Relaxed);
    let v = json!({
        "queries": s.queries.load(Relaxed),
        "cached": s.cached.load(Relaxed),
        "errors": s.errors.load(Relaxed),
        "avgMs": if n > 0 { s.upstream_ms.load(Relaxed) / n } else { 0 },
    });
    to_java(&mut env, v)
}

/// Newest first.
#[no_mangle]
pub extern "system" fn Java_io_github_wisnuub_nunudns_Core_logJson(mut env: JNIEnv, _: JClass) -> jstring {
    let log: Vec<_> = SHARED.log.lock().unwrap().iter().rev().cloned().collect();
    let rows: Vec<_> = log
        .iter()
        .map(|e| {
            let (kind, ms, rcode, error) = match &e.outcome {
                Outcome::Cached => ("cached", 0, 0, ""),
                Outcome::Resolved { ms, rcode } => ("resolved", *ms, *rcode, ""),
                Outcome::Failed(err) => ("failed", 0, 0, err.as_str()),
            };
            json!({ "time": e.time, "name": e.name, "type": e.qtype, "kind": kind, "ms": ms, "rcode": rcode, "error": error })
        })
        .collect();
    to_java(&mut env, json!(rows))
}
