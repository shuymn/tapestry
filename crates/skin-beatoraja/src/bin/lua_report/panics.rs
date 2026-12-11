//! The panic hook of `lua_report --walk`, `--compare` and `lua_replay
//! --walk`.

/// Prints `panic` alone to `out`, neither the message nor the location (a
/// skin's text may be in either).
pub fn quiet_panics(out: impl std::io::Write + Send + Sync + 'static) {
    let out = std::sync::Mutex::new(out);
    std::panic::set_hook(Box::new(move |_| {
        if let Ok(mut o) = out.lock() {
            let _ = writeln!(o, "panic");
        }
    }));
}
