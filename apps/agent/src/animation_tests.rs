//! The animation scheduler with explicit times: titles and key effects.

#![allow(
    clippy::cast_possible_truncation,
    reason = "test pixels and shades wrap on purpose"
)]

use deckpilot_core::key_effects::{
    EffectInstanceId, EffectLayer, EffectSpec, FAILURE_RED, RUNNING_YELLOW, Rank, Rgb,
    SUCCESS_GREEN, ScheduledEffect,
};
use deckpilot_core::{
    DefaultAppearance, FaceStyle, KeyAppearance, KeyFace, TextAppearance, TextMode,
};

use super::*;

const fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn key(index: u16) -> ControlId {
    ControlId::Key { index }
}

/// A base with distinct pixels.
fn base(side: u32, shade: u8) -> Frame {
    let mut rgb = Vec::new();
    for y in 0..side {
        for x in 0..side {
            rgb.extend([(x * 3) as u8, (y * 3) as u8, shade]);
        }
    }
    Frame::from_rgb(side, side, rgb).unwrap()
}

fn effect(
    id: u64,
    spec: EffectSpec,
    started: Duration,
    rank: (EffectLayer, u64),
) -> ScheduledEffect {
    ScheduledEffect {
        instance: EffectInstanceId(id),
        spec,
        started,
        rank: Rank {
            layer: rank.0,
            owner: rank.1,
            set: id,
        },
        ends: deckpilot_core::key_effects::duration_ms(&spec).map(|end| started + ms(end)),
    }
}

fn still(index: u16, frame: Frame, effects: Vec<ScheduledEffect>) -> AnimatedKey {
    AnimatedKey {
        control: key(index),
        base: Base::Still(frame),
        effects,
    }
}

fn pulse(id: u64, started: Duration) -> ScheduledEffect {
    effect(
        id,
        EffectSpec::pulse(RUNNING_YELLOW),
        started,
        (EffectLayer::Activity, 1),
    )
}

fn flash(id: u64, color: Rgb, started: Duration, owner: u64) -> ScheduledEffect {
    effect(
        id,
        EffectSpec::flash(color, 5),
        started,
        (EffectLayer::Completion, owner),
    )
}

/// Runs the scheduler from `from` to `to` as its thread would.
fn play(
    scheduler: &mut AnimationScheduler,
    from: Duration,
    to: Duration,
) -> Vec<(Duration, ControlId, Frame)> {
    let mut sent = Vec::new();
    let mut now = from;
    while now <= to {
        for (control, frame) in scheduler.due(now) {
            sent.push((now, control, frame));
        }
        match scheduler.next_due() {
            Some(due) => now = due.max(now + Duration::from_nanos(1)),
            None => break,
        }
    }
    sent
}

fn colour_at_edge(frame: &Frame) -> [u8; 3] {
    frame.pixel(1, 36).unwrap()
}

#[test]
fn a_pulse_is_drawn_at_its_interval_and_only_when_it_changes() {
    let mut scheduler = AnimationScheduler::default();
    let base = base(72, 9);
    scheduler.set(
        vec![still(0, base.clone(), vec![pulse(1, Duration::ZERO)])],
        Icons::default(),
        Duration::ZERO,
    );
    let sent = play(&mut scheduler, Duration::ZERO, ms(1_400 * 3));
    for pair in sent.windows(2) {
        assert!(
            pair[1].0.saturating_sub(pair[0].0) >= ms(100),
            "{:?}",
            pair[1].0
        );
        assert_ne!(pair[0].2, pair[1].2, "an unchanged frame was sent");
    }
    // 10 frames a second at most, over three cycles.
    assert!(sent.len() <= 3 * 14 + 1, "{}", sent.len());
    assert!(sent.len() >= 3 * 7, "{}", sent.len());
    // The middle of the key is the base, byte for byte.
    for (_, _, frame) in &sent {
        assert_eq!(frame.pixel(36, 36), base.pixel(36, 36));
    }
    // Composed once per distinct overlay; the rest from the cache.
    let stats = scheduler.stats();
    assert!(stats.cached > 0, "{stats:?}");
    assert!(stats.composed <= 32, "{stats:?}");
}

#[test]
fn flashes_send_ten_frames_then_restore_the_base_and_stop() {
    let mut scheduler = AnimationScheduler::default();
    let base = base(72, 5);
    scheduler.set(
        vec![still(
            0,
            base.clone(),
            vec![flash(1, SUCCESS_GREEN, Duration::ZERO, 1)],
        )],
        Icons::default(),
        Duration::ZERO,
    );
    let sent = play(&mut scheduler, Duration::ZERO, ms(10_000));
    let times: Vec<u64> = sent
        .iter()
        .map(|(at, ..)| u64::try_from(at.as_millis()).unwrap())
        .collect();
    assert_eq!(times, [0, 120, 240, 360, 480, 600, 720, 840, 960, 1_080]);
    for (i, (_, _, frame)) in sent.iter().enumerate() {
        if i % 2 == 0 {
            assert_eq!(colour_at_edge(frame), SUCCESS_GREEN.0, "flash {i}");
        } else {
            assert_eq!(frame, &base, "off {i}: the base, byte for byte");
        }
    }
    // Over: no timer is left; the last frame was the base.
    assert_eq!(scheduler.next_due(), None);
    assert_eq!(sent.last().unwrap().2, base);
}

#[test]
fn an_effect_on_a_key_that_ends_restores_the_byte_identical_base() {
    let mut scheduler = AnimationScheduler::default();
    let base = base(72, 200);
    let mut solid = effect(
        1,
        EffectSpec::Solid {
            color: FAILURE_RED,
            thickness: 4,
            radius: 8,
            duration_ms: Some(500),
        },
        Duration::ZERO,
        (EffectLayer::Status, 1),
    );
    solid.ends = Some(ms(500));
    scheduler.set(
        vec![still(0, base.clone(), vec![solid])],
        Icons::default(),
        Duration::ZERO,
    );
    let sent = play(&mut scheduler, Duration::ZERO, ms(5_000));
    assert_eq!(sent.len(), 2, "the border, then the base");
    assert_ne!(sent[0].2, base);
    assert_eq!(sent[1].0, ms(500));
    assert_eq!(sent[1].2.rgb(), base.rgb());
    assert_eq!(scheduler.next_due(), None, "nothing more to do");
    // A steady border without an end: one frame, no timer.
    let mut steady = AnimationScheduler::default();
    steady.set(
        vec![still(
            0,
            base.clone(),
            vec![effect(
                1,
                EffectSpec::solid(FAILURE_RED),
                Duration::ZERO,
                (EffectLayer::Status, 1),
            )],
        )],
        Icons::default(),
        Duration::ZERO,
    );
    assert_eq!(steady.due(Duration::ZERO).len(), 1);
    assert_eq!(steady.next_due(), None);
}

#[test]
fn a_completion_flash_shows_over_a_pulse_and_the_pulse_resumes() {
    let mut scheduler = AnimationScheduler::default();
    let base = base(72, 1);
    let effects = vec![
        flash(2, FAILURE_RED, ms(1_000), 1),
        pulse(1, Duration::ZERO),
    ];
    scheduler.set(vec![still(0, base, effects)], Icons::default(), ms(1_000));
    let sent = play(&mut scheduler, ms(1_000), ms(3_000));
    let at = |t: u64| {
        sent.iter()
            .rev()
            .find(|(when, ..)| *when <= ms(t))
            .map(|(_, _, frame)| colour_at_edge(frame))
            .unwrap()
    };
    assert_eq!(at(1_010), FAILURE_RED.0);
    // After the flashes (1.2 s), a yellowish pulse again.
    let [r, g, b] = at(2_900);
    assert!(r > b && g > b, "{:?}", [r, g, b]);
    assert!(scheduler.next_due().is_some(), "the pulse goes on");
}

#[test]
fn only_animated_keys_are_drawn_and_several_animate_at_once() {
    let mut scheduler = AnimationScheduler::default();
    let keys: Vec<AnimatedKey> = (0..15)
        .map(|index| {
            let effects = if index % 3 == 0 {
                vec![pulse(u64::from(index) + 1, ms(u64::from(index) * 37))]
            } else if index % 3 == 1 {
                vec![flash(
                    u64::from(index) + 1,
                    SUCCESS_GREEN,
                    Duration::ZERO,
                    1,
                )]
            } else {
                Vec::new()
            };
            still(index, base(72, index as u8), effects)
        })
        .collect();
    scheduler.set(keys, Icons::default(), Duration::ZERO);
    // Keys without an effect (and without a scrolling title) are not the
    // animator's.
    assert_eq!(scheduler.controls().len(), 10);
    let sent = play(&mut scheduler, Duration::ZERO, ms(3_000));
    assert!(sent.iter().all(|(_, control, _)| match control {
        ControlId::Key { index } => index % 3 != 2,
        _ => false,
    }));
    // Every pulsing key animated; the budget holds: 5 pulsing keys at
    // 100 ms = 50 writes/s ≤ 60.
    assert_eq!(scheduler.effect_interval_ms(), 100);
    for index in (0..15).step_by(3) {
        let frames = sent.iter().filter(|(_, c, _)| *c == key(index)).count();
        assert!(frames >= 10, "{index}: {frames}");
    }
}

#[test]
fn many_pulsing_keys_share_the_write_budget() {
    let mut scheduler = AnimationScheduler::default();
    let keys: Vec<AnimatedKey> = (0..15)
        .map(|index| {
            still(
                index,
                base(72, 0),
                vec![pulse(u64::from(index) + 1, Duration::ZERO)],
            )
        })
        .collect();
    scheduler.set(keys, Icons::default(), Duration::ZERO);
    // 15 keys within 60 writes a second: 250 ms each.
    assert_eq!(scheduler.effect_interval_ms(), 250);
    let sent = play(&mut scheduler, Duration::ZERO, ms(10_000));
    #[expect(clippy::cast_precision_loss, reason = "a few hundred frames")]
    let rate = sent.len() as f64 / 10.0;
    assert!(rate <= 61.5, "{rate} writes/s");
}

#[test]
fn scrolling_titles_keep_their_rate_and_effects_fit_around_them() {
    let title = |index: u16| crate::marquee::ScrollingKey {
        control: key(index),
        face: KeyFace::new(FaceStyle::Action, "Deploy the staging environment").with_appearance(
            Some(&KeyAppearance {
                text: Some(TextAppearance {
                    mode: TextMode::Marquee,
                    speed: Some(30),
                    pause: Some(1000),
                    ..TextAppearance::default()
                }),
                ..KeyAppearance::default()
            }),
        ),
        width: 72,
        height: 72,
        look: DefaultAppearance::BUILTIN,
    };
    let mut scheduler = AnimationScheduler::default();
    let mut keys: Vec<AnimatedKey> = (0..4).map(|i| title(i).into()).collect();
    keys.push(still(10, base(72, 0), vec![pulse(1, Duration::ZERO)]));
    // A scrolling title with a pulse on it.
    let mut both: AnimatedKey = title(11).into();
    both.effects.push(pulse(2, Duration::ZERO));
    keys.push(both);
    scheduler.set(keys, Icons::default(), Duration::ZERO);
    // 5 titles at 15 fps exceed the budget: pulses get the minimum share.
    assert_eq!(scheduler.effect_interval_ms(), 200);
    let sent = play(&mut scheduler, Duration::ZERO, ms(3_000));
    let of = |index| sent.iter().filter(|(_, c, _)| *c == key(index)).count();
    assert!(of(10) >= 10 && of(10) <= 16, "{}", of(10));
    // The title with a pulse is drawn with its border.
    let frame = &sent.iter().find(|(_, c, _)| *c == key(11)).unwrap().2;
    let [r, g, b] = colour_at_edge(frame);
    assert!(r > b && g > b, "{:?}", [r, g, b]);
}

#[test]
fn a_new_list_keeps_effects_in_step_and_drops_keys_that_left() {
    let mut scheduler = AnimationScheduler::default();
    let a = still(0, base(72, 1), vec![pulse(1, Duration::ZERO)]);
    let b = still(1, base(72, 2), vec![pulse(2, Duration::ZERO)]);
    scheduler.set(vec![a.clone(), b], Icons::default(), Duration::ZERO);
    play(&mut scheduler, Duration::ZERO, ms(700));
    // Another page: key 1 left; key 0 is sent again at its phase (the
    // effect's own clock), not from the start.
    scheduler.set(vec![a.clone()], Icons::default(), ms(700));
    let again = scheduler.due(ms(700));
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].0, key(0));
    let at_peak = colour_at_edge(&again[0].1);
    assert_eq!(at_peak, RUNNING_YELLOW.0, "the pulse peaks at 700 ms");
    assert_eq!(scheduler.controls(), [key(0)]);
    // Nothing left: the thread sleeps.
    scheduler.set(Vec::new(), Icons::default(), ms(800));
    assert!(scheduler.is_empty());
    assert_eq!(scheduler.next_due(), None);
}

#[test]
fn every_key_size_is_composed_at_its_own_resolution() {
    for side in [72, 80, 96, 120] {
        let mut scheduler = AnimationScheduler::default();
        scheduler.set(
            vec![still(0, base(side, 0), vec![pulse(1, Duration::ZERO)])],
            Icons::default(),
            Duration::ZERO,
        );
        let frames = play(&mut scheduler, Duration::ZERO, ms(1_000));
        assert!(frames.len() > 2, "{side}");
        assert!(
            frames
                .iter()
                .all(|(_, _, f)| (f.width(), f.height()) == (side, side))
        );
    }
}

#[test]
fn the_overlay_cache_is_bounded() {
    let mut scheduler = AnimationScheduler::default();
    let keys: Vec<AnimatedKey> = (0..8)
        .map(|index| {
            still(
                index,
                base(72, 0),
                vec![pulse(u64::from(index) + 1, ms(u64::from(index) * 11))],
            )
        })
        .collect();
    scheduler.set(keys, Icons::default(), Duration::ZERO);
    play(&mut scheduler, Duration::ZERO, ms(10_000));
    assert!(scheduler.cache.len() <= OVERLAY_CACHE);
}

/// A thread that wakes `late` after each frame is due (a loaded machine):
/// no on or off phase of a flash is skipped. Each phase still shows, for
/// its full length from when it was drawn, so five flashes look like five.
#[test]
fn a_late_thread_never_skips_a_flash_phase() {
    for late in [ms(30), ms(130), ms(250)] {
        let mut scheduler = AnimationScheduler::default();
        let base = base(72, 5);
        scheduler.set(
            vec![still(
                0,
                base.clone(),
                vec![flash(1, SUCCESS_GREEN, Duration::ZERO, 1)],
            )],
            Icons::default(),
            Duration::ZERO,
        );
        let mut sent = Vec::new();
        let mut now = Duration::ZERO;
        while now < ms(20_000) {
            for (_, frame) in scheduler.due(now) {
                sent.push((now, frame));
            }
            match scheduler.next_due() {
                Some(due) => now = due.max(now) + late,
                None => break,
            }
        }
        assert_eq!(sent.len(), 10, "{late:?}: {} frames", sent.len());
        for (i, (_, frame)) in sent.iter().enumerate() {
            if i % 2 == 0 {
                assert_eq!(colour_at_edge(frame), SUCCESS_GREEN.0, "{late:?} flash {i}");
            } else {
                assert_eq!(frame, &base, "{late:?} off {i}");
            }
        }
        // Each phase was shown at least as long as it lasts.
        for pair in sent.windows(2) {
            assert!(
                pair[1].0.saturating_sub(pair[0].0) >= ms(120),
                "{late:?}: {:?}",
                pair[1].0
            );
        }
        assert_eq!(scheduler.next_due(), None, "{late:?}");
    }
}

/// However late the thread is on a flash's edges, the effects of a key
/// never fall more than [`MAX_EFFECT_LAG`] behind.
#[test]
fn the_effect_lag_never_exceeds_its_cap() {
    let mut scheduler = AnimationScheduler::default();
    scheduler.set(
        vec![still(
            0,
            base(72, 5),
            vec![flash(1, SUCCESS_GREEN, Duration::ZERO, 1)],
        )],
        Icons::default(),
        Duration::ZERO,
    );
    let mut now = Duration::ZERO;
    let mut highest = Duration::ZERO;
    while now < ms(60_000) {
        scheduler.due(now);
        let lag = scheduler
            .slots
            .get(&key(0))
            .map_or(Duration::ZERO, |s| s.lag);
        assert!(lag <= MAX_EFFECT_LAG, "{lag:?} at {now:?}");
        highest = highest.max(lag);
        match scheduler.next_due() {
            // A whole second late on every edge.
            Some(due) => now = due.max(now) + ms(1_000),
            None => break,
        }
    }
    assert_eq!(highest, MAX_EFFECT_LAG, "the cap was reached");
}

/// The lag belongs to the effects it was lost on: a new effect, a clear or
/// the owner ending (each a new list with other effects) starts the key
/// again at 0; the same effects keep it.
#[test]
fn the_effect_lag_resets_when_the_key_s_effects_change() {
    let running = pulse(1, Duration::ZERO);
    let flashing = flash(2, SUCCESS_GREEN, Duration::ZERO, 2);
    let lagging = || {
        let mut scheduler = AnimationScheduler::default();
        scheduler.set(
            vec![still(0, base(72, 5), vec![running, flashing])],
            Icons::default(),
            Duration::ZERO,
        );
        let mut now = Duration::ZERO;
        for _ in 0..4 {
            scheduler.due(now);
            now = scheduler.next_due().unwrap() + ms(200);
        }
        assert!(scheduler.slots[&key(0)].lag > Duration::ZERO);
        (scheduler, now)
    };
    let lag_after = |effects: &dyn Fn(Duration) -> Vec<ScheduledEffect>| {
        let (mut scheduler, now) = lagging();
        scheduler.set(
            vec![still(0, base(72, 5), effects(now))],
            Icons::default(),
            now,
        );
        scheduler.slots[&key(0)].lag
    };
    // The same effects (a page shown again): the lag stays.
    assert!(lag_after(&|_| vec![running, flashing]) > Duration::ZERO);
    // A new effect set on the key, handed to the animator at once.
    let newer = |now| flash(3, FAILURE_RED, now, 3);
    assert_eq!(
        lag_after(&|now| vec![running, flashing, newer(now)]),
        Duration::ZERO
    );
    // Handed 80 ms after it started: the key's effects start that late
    // (#727).
    assert_eq!(
        lag_after(&|now| vec![running, flashing, newer(now.saturating_sub(ms(80)))]),
        ms(80)
    );
    // The flash cleared: the pulse under it starts from no lag.
    assert_eq!(lag_after(&|_| vec![running]), Duration::ZERO);
    // The pulse's owner ended: only the flash is left.
    assert_eq!(lag_after(&|_| vec![flashing]), Duration::ZERO);
}

/// The flash phases a run of the scheduler drew: `true` for an on phase,
/// `false` for the base.
fn flash_phases(sent: &[(Duration, ControlId, Frame)], base: &Frame) -> Vec<bool> {
    sent.iter()
        .map(|(at, _, frame)| {
            if frame == base {
                false
            } else {
                assert_eq!(colour_at_edge(frame), SUCCESS_GREEN.0, "at {at:?}");
                true
            }
        })
        .collect()
}

/// Each phase drawn was shown for at least its full length.
fn assert_full_phases(sent: &[(Duration, ControlId, Frame)]) {
    for pair in sent.windows(2) {
        assert!(
            pair[1].0.saturating_sub(pair[0].0) >= ms(120),
            "a phase shorter than 120 ms at {:?}",
            pair[1].0
        );
    }
}

/// An effect the animator receives after it started (the thread got the
/// list late: a loaded machine) draws every flash phase, delayed by the
/// time it came late, up to [`MAX_EFFECT_LAG`] (#727).
#[test]
fn an_effect_received_late_draws_every_flash_phase() {
    let five = [
        true, false, true, false, true, false, true, false, true, false,
    ];
    let mut drawn = Vec::new();
    for late in [ms(0), ms(100), ms(300), ms(500), ms(1_000), MAX_EFFECT_LAG] {
        let mut scheduler = AnimationScheduler::default();
        let base = base(72, 5);
        scheduler.set(
            vec![still(
                0,
                base.clone(),
                vec![flash(1, SUCCESS_GREEN, Duration::ZERO, 1)],
            )],
            Icons::default(),
            late,
        );
        let sent = play(&mut scheduler, late, ms(20_000));
        let shortest = sent
            .windows(2)
            .map(|pair| pair[1].0.saturating_sub(pair[0].0))
            .min();
        let phases = flash_phases(&sent, &base);
        drawn.push((late, phases.iter().filter(|on| **on).count(), shortest));
        if phases == five {
            assert_eq!(
                sent[0].0, late,
                "{late:?}: the first flash is drawn at once"
            );
            assert_eq!(scheduler.next_due(), None, "{late:?}");
        }
    }
    // (received late by, flashes drawn, shortest phase)
    assert!(
        drawn
            .iter()
            .all(|(_, flashes, shortest)| *flashes == 5 && *shortest >= Some(ms(120))),
        "{drawn:?}"
    );
}

/// Beyond [`MAX_EFFECT_LAG`] the effect catches up: only the phases over
/// before the cap are skipped.
#[test]
fn an_effect_received_later_than_the_cap_skips_only_the_excess() {
    let mut scheduler = AnimationScheduler::default();
    let base = base(72, 5);
    // 360 ms past the cap: the first three phases (on, off, on) are over.
    let late = MAX_EFFECT_LAG + ms(360);
    scheduler.set(
        vec![still(
            0,
            base.clone(),
            vec![flash(1, SUCCESS_GREEN, Duration::ZERO, 1)],
        )],
        Icons::default(),
        late,
    );
    let sent = play(&mut scheduler, late, ms(20_000));
    assert_eq!(
        flash_phases(&sent, &base),
        [false, true, false, true, false, true, false]
    );
    assert_full_phases(&sent);
    assert_eq!(scheduler.slots[&key(0)].lag, MAX_EFFECT_LAG);
}

/// An effect the animator already drew (its page shown again) keeps its
/// place: it is not started again from its first phase.
#[test]
fn an_effect_shown_again_keeps_its_place() {
    let mut scheduler = AnimationScheduler::default();
    let base = base(72, 5);
    let flashing = vec![still(
        0,
        base.clone(),
        vec![flash(1, SUCCESS_GREEN, Duration::ZERO, 1)],
    )];
    scheduler.set(flashing.clone(), Icons::default(), Duration::ZERO);
    play(&mut scheduler, Duration::ZERO, ms(400));
    // Another page, then this one again, 600 ms after the flash started.
    scheduler.set(Vec::new(), Icons::default(), ms(450));
    scheduler.set(flashing, Icons::default(), ms(600));
    assert_eq!(scheduler.slots[&key(0)].lag, Duration::ZERO);
    let sent = play(&mut scheduler, ms(600), ms(20_000));
    // From the sixth phase (off at 600 ms) on.
    assert_eq!(
        flash_phases(&sent, &base),
        [false, true, false, true, false]
    );
    assert_full_phases(&sent);
}
