use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
static CANCELLED: AtomicBool = AtomicBool::new(false);
extern "C" fn signal(_: libc::c_int) {
    CANCELLED.store(true, Ordering::Relaxed);
}
pub fn install_signals() {
    unsafe {
        libc::signal(libc::SIGINT, signal as *const () as usize);
        libc::signal(libc::SIGTERM, signal as *const () as usize);
    }
}
pub struct Control {
    deadline: Instant,
}
impl Control {
    pub fn new(milliseconds: u64) -> Self {
        Self {
            deadline: Instant::now() + Duration::from_millis(milliseconds.min(31536000000)),
        }
    }
    pub fn reason(&self) -> Option<&'static str> {
        if CANCELLED.load(Ordering::Relaxed) {
            Some("cancelled")
        } else if Instant::now() >= self.deadline {
            Some("time_budget")
        } else {
            None
        }
    }
}
pub fn id() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("OS randomness unavailable");
    hex::encode(bytes)
}

pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Local debug collection. When SETUN_DEBUG_LOG names a file, append one JSON line
/// per record (owner-only file). Never receives provider keys. Best effort: logging
/// failures are ignored so they cannot change runtime behaviour.
pub fn debug_log(kind: &str, data: serde_json::Value) {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let Ok(path) = std::env::var("SETUN_DEBUG_LOG") else {
        return;
    };
    if path.is_empty() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
    {
        let line = serde_json::json!({"at_ms":unix_ms(),"pid":std::process::id(),"kind":kind,"data":data});
        let _ = writeln!(file, "{line}");
    }
}
