//! One YADM per user: a second launch would share the database, the aria2
//! session and the bridge port with the first. The first instance holds an
//! exclusive lock on `instance.lock` in the data directory and listens on a
//! loopback port written next to it; a later launch finds the lock taken,
//! asks the running instance to show its window, and exits.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

const SHOW: &[u8] = b"show\n";

/// Held for the life of the process: dropping it releases the lock.
pub struct Instance {
    _lock: File,
    listener: Option<TcpListener>,
}

/// Takes the single-instance lock, or hands off to the running instance and
/// exits the process (silently when `quiet`, e.g. a login-item launch). Any I/O trouble other than "already locked" lets this
/// launch go ahead rather than leaving the user with no YADM at all.
pub fn acquire_or_exit(data_dir: &Path, quiet: bool) -> Option<Instance> {
    if let Err(e) = fs::create_dir_all(data_dir) {
        tracing::warn!("single-instance check skipped: {e}");
        return None;
    }
    let lock = match OpenOptions::new().create(true).truncate(false).write(true).open(data_dir.join("instance.lock")) {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!("single-instance check skipped: {e}");
            return None;
        }
    };
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            if !quiet && let Err(e) = notify_running(data_dir) {
                tracing::warn!("YADM is already running but didn't answer: {e}");
            }
            std::process::exit(0);
        }
        Err(TryLockError::Error(e)) => {
            tracing::warn!("single-instance check skipped: {e}");
            return None;
        }
    }
    // Only the lock holder writes the port file, so it can't race another launch.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|l| {
            fs::write(data_dir.join("instance.port"), l.local_addr()?.port().to_string())?;
            Ok(l)
        })
        .map_err(|e| tracing::warn!("can't listen for other launches: {e}"))
        .ok();
    Some(Instance { _lock: lock, listener })
}

fn notify_running(data_dir: &Path) -> std::io::Result<()> {
    let port: u16 = fs::read_to_string(data_dir.join("instance.port"))?
        .trim()
        .parse()
        .map_err(|_| std::io::Error::other("bad port file"))?;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    s.write_all(SHOW)
}

impl Instance {
    /// Calls `on_show` (on gpui's main thread) whenever another launch asks
    /// for the window.
    pub fn listen(mut self, cx: &mut gpui_kit::App, on_show: fn(&mut gpui_kit::App)) {
        let Some(listener) = self.listener.take() else {
            // Nobody can reach us, but the lock still has to outlive the run.
            std::mem::forget(self);
            return;
        };
        let (tx, rx) = async_channel::unbounded::<()>();
        std::thread::Builder::new()
            .name("yadm-instance".into())
            .spawn(move || {
                // Keeps the lock alive with the listener for the whole run.
                let _instance = self;
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
                    let mut buf = [0u8; SHOW.len()];
                    if stream.read_exact(&mut buf).is_ok() && buf == SHOW && tx.send_blocking(()).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn instance listener");
        cx.spawn(async move |cx: &mut gpui_kit::AsyncApp| {
            while rx.recv().await.is_ok() {
                cx.update(on_show);
            }
        })
        .detach();
    }
}
