//! Owner check of the live microphone source: prints the raw reading and
//! the engine's debounced state whenever either changes, for `seconds`
//! (default 120). Start and stop a recording (a meeting, Voice Memos) while
//! it runs; no permission prompt should appear. Run from a terminal, the
//! terminal's own permissions apply: the agent's process is checked
//! separately (`docs/calls.md`).
//!
//! `cargo run -p deckpilot-calls-os --example microphone [seconds]`

use std::time::{Duration, Instant as WallInstant};

use deckpilot_calls::clock::Instant;
use deckpilot_calls::engine::Engine;
use deckpilot_calls::os_signals::{OsSignalsProvider, SignalSource};
use deckpilot_calls::provider::{CallProvider, ConsentState, ProviderCx, ProviderSession};

fn main() {
    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(120);
    let Some(source) = deckpilot_calls_os::microphone_source() else {
        println!("no microphone source on this platform");
        return;
    };
    let mut raw = deckpilot_calls_os::microphone_source().expect("a second source");
    let consent = ConsentState {
        observe: true,
        control: false,
        titles: false,
    };
    let mut provider = OsSignalsProvider::microphone(Box::new(source));
    let mut engine = Engine::default();
    engine.add_provider(
        provider.id(),
        consent,
        provider.discover(Instant::ZERO).capabilities,
    );
    provider
        .connect(&ProviderCx {
            consent,
            session: ProviderSession(1),
        })
        .expect("connects");
    let id = provider.id();
    let start = WallInstant::now();
    let mut last = (None, None);
    while start.elapsed() < Duration::from_secs(seconds) {
        let now = Instant::from_millis(u64::try_from(start.elapsed().as_millis()).unwrap_or(0));
        for event in provider.poll(now) {
            engine.on_event(&id, event, now);
        }
        engine.tick(now);
        let reading = format!("{:?}", raw.sample(now).map(|s| s.microphone_in_use));
        let state = format!("{:?}", engine.snapshot().state);
        let current = (Some(reading), Some(state));
        if current != last {
            println!(
                "{:>6.1} s  reading {}  engine {}",
                start.elapsed().as_secs_f32(),
                current.0.as_deref().unwrap_or_default(),
                current.1.as_deref().unwrap_or_default()
            );
            last = current;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}
