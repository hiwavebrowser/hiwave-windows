//! IDLE-TURNS measurement (ignored; run alone, it installs a global log subscriber):
//! `cargo test -p rustkit-engine --lib --features headless idle_turns -- --ignored --nocapture`.
//!
//! The owner's Aftermath session (12-05) logged a content-thread hold summary about once a second on
//! idle pages: about 100 live turns a second. Each page here loads, then sits for `SIT` with no
//! input, and the summary lines its content thread logged (`by_entry=live_turn:N`, and since
//! IDLE-TURNS `by_reason=`) are read back: (a) an idle page with no timer, (b) a page with one
//! fetch the server holds open 5 s, (c) a page with a 1000 ms `setInterval`.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::load_turns_tests::{html, serve, Load};

const SIT: Duration = Duration::from_secs(4);

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// (live turns, by_reason counts) over the summary lines in `log`.
fn tally(log: &str) -> (u32, Vec<(String, u32)>) {
    let mut turns = 0;
    let mut reasons: Vec<(String, u32)> = Vec::new();
    for line in log.lines().filter(|l| l.contains("Content thread holds ")) {
        for field in line.split_whitespace() {
            if let Some(list) = field.strip_prefix("by_entry=") {
                for part in list.split(',') {
                    let mut it = part.split(':');
                    if it.next() == Some("live_turn") {
                        turns += it.next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
                    }
                }
            }
            if let Some(list) = field.strip_prefix("by_reason=") {
                for part in list.split(',') {
                    let (name, n) = part.split_once(':').unwrap();
                    let n: u32 = n.parse().unwrap();
                    match reasons.iter_mut().find(|(r, _)| r == name) {
                        Some((_, c)) => *c += n,
                        None => reasons.push((name.to_string(), n)),
                    }
                }
            }
        }
    }
    reasons.sort_by(|a, b| b.1.cmp(&a.1));
    (turns, reasons)
}

#[test]
#[ignore = "measurement; run alone (global log subscriber)"]
fn idle_turns_by_reason_on_three_idle_pages() {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("run this test alone");
    let fixture = serve(vec![
        ("/a", html("<p>idle</p>")),
        ("/b", html("<p>fetch</p><script>fetch('/hold').then(r => r.text()).then(t => document.title = t);</script>")),
        ("/c", html("<p>interval</p><script>var n = 0; setInterval(function () { n++; }, 1000);</script>")),
        ("/hold", ("text/plain", b"held".to_vec(), 5_000)),
    ]);
    for path in ["/a", "/b", "/c"] {
        let before = captured.0.lock().unwrap().len();
        let sat;
        {
            let mut load = Load::start(&fixture, path);
            load.wait_complete();
            let began = Instant::now();
            std::thread::sleep(SIT);
            sat = began.elapsed();
            // Dropping the load shuts the page down: its last summary is logged `at=drop`.
        }
        std::thread::sleep(Duration::from_millis(300));
        let log = String::from_utf8_lossy(&captured.0.lock().unwrap()[before..]).to_string();
        let (turns, reasons) = tally(&log);
        println!(
            "IDLE-TURNS {path}: {turns} live turns over load + {:.1} s idle ({:.0}/s over the idle span, upper bound), by_reason={reasons:?}",
            sat.as_secs_f64(),
            turns as f64 / sat.as_secs_f64()
        );
    }
}
