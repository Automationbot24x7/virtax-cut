//! Optional, process-relative timing for the critical paths. Only operation
//! names and member names go to stderr, never RPC payloads or credentials.
use std::sync::OnceLock;
use std::time::Instant;

static CLOCK: OnceLock<Option<Instant>> = OnceLock::new();

pub fn mark(what: &str, member: &str) {
    let Some(start) = CLOCK.get_or_init(|| {
        (std::env::var_os("CUT_TRACE").as_deref() == Some("1".as_ref())).then(Instant::now)
    }) else {
        return;
    };
    eprintln!(
        "cut-trace\t{}\t{what}\t{member}",
        start.elapsed().as_micros()
    );
}
