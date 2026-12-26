mod support;

use support::*;
use venhall_dsp::{AutoGain, FRAME_SIZE, FrameInfo, Mode, Processor};

fn processor(mode: Mode) -> Processor {
    let mut p = Processor::new();
    p.set_mode(mode);
    p.reset();
    p
}

fn run(p: &mut Processor, x: &[f32]) -> (Vec<f32>, Vec<FrameInfo>) {
    let mut out = Vec::new();
    let mut infos = Vec::new();
    for c in x.as_chunks::<FRAME_SIZE>().0 {
        let mut f = *c;
        infos.push(p.process(&mut f));
        out.extend_from_slice(&f);
    }
    (out, infos)
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&s| (s as f64).powi(2)).sum()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, s| m.max(s.abs()))
}

fn db(a: f64, b: f64) -> f64 {
    10.0 * ((a + 1e-12) / (b + 1e-12)).log10()
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

/// Sessizlik, konuşma, sessizlik, konuşma.
fn bursts() -> Vec<f32> {
    let mut x = vec![0.0; SR];
    x.extend(vowels(SR, 0.4));
    x.extend(vec![0.0; SR]);
    x.extend(vowels(SR, 0.4));
    x.extend(vec![0.0; SR]);
    x
}

#[test]
fn silence_stays_silent() {
    for mode in [Mode::Off, Mode::Standard, Mode::Strong] {
        let (out, infos) = run(&mut processor(mode), &vec![0.0; SR]);
        assert!(peak(&out) < 1e-6, "{mode:?} {}", peak(&out));
        assert!(infos.iter().all(|i| i.level == 0.0));
        assert_eq!(infos.last().unwrap().open, mode != Mode::Strong);
    }
}

#[test]
fn off_is_bit_exact() {
    let mut rng = Rng::new(3);
    let mut x: Vec<f32> = (0..SR).map(|_| rng.signed() * 1.5).collect();
    x[100] = f32::NAN;
    x[101] = -0.0;
    let mut p = processor(Mode::Off);
    assert_eq!(p.latency_samples(), 0);
    let (out, _) = run(&mut p, &x);
    assert!(out.iter().zip(&x).all(|(a, b)| a.to_bits() == b.to_bits()));
}

#[test]
fn clicks_alone_are_essentially_silent_in_strong() {
    let (clicks, _) = keystrokes(10 * SR, 0.5, 9001);
    let x: Vec<f32> = clicks
        .iter()
        .zip(noise(10 * SR, 0.001, 9002))
        .map(|(a, b)| a + b)
        .collect();
    let (out, _) = run(&mut processor(Mode::Strong), &x);
    let reduction = db(energy(&x), energy(&out));
    assert!(reduction > 50.0, "azaltma {reduction:.1} dB");
    assert!(peak(&out) < 0.003, "tepe {}", peak(&out));
}

#[test]
fn speech_is_preserved() {
    let x = bursts();
    for mode in [Mode::Standard, Mode::Strong] {
        let mut p = processor(mode);
        let latency = p.latency_samples();
        let (out, _) = run(&mut p, &x);
        for start in [SR, 3 * SR] {
            let whole = db(
                energy(&out[start + latency..start + latency + SR]),
                energy(&x[start..start + SR]),
            );
            assert!(whole.abs() < 6.0, "{mode:?} düzey {whole:.1} dB");
        }
        // Güçlü mod, Standard'a göre başlangıcı ve bitişi kesmemeli.
        if mode == Mode::Strong {
            let mut s = processor(Mode::Standard);
            let (std_out, _) = run(&mut s, &x);
            for at in [SR, 3 * SR, 2 * SR - 4800, 4 * SR - 4800] {
                let strong = &out[at + latency..at + latency + 4800];
                let standard = &std_out[at + FRAME_SIZE..at + FRAME_SIZE + 4800];
                let loss = db(energy(standard), energy(strong));
                assert!(loss < 3.0, "{at}: kayıp {loss:.1} dB");
            }
        }
    }
}

#[test]
fn latency_is_reported() {
    for (mode, expected) in [(Mode::Off, 0), (Mode::Standard, 480), (Mode::Strong, 1440)] {
        assert_eq!(processor(mode).latency_samples(), expected);
    }
}

#[test]
fn hostile_input_gives_no_nan() {
    let mut rng = Rng::new(5);
    let mut x: Vec<f32> = (0..SR).map(|_| rng.signed()).collect();
    x.extend(vec![1.0; SR / 2]);
    x.extend([f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30].repeat(SR / 8));
    x.extend(vec![1e-30; SR / 2]);
    x.extend(vowels(SR, 1.0));
    for mode in [Mode::Standard, Mode::Strong] {
        let (out, infos) = run(&mut processor(mode), &x);
        assert!(
            out.iter().all(|s| s.is_finite() && s.abs() <= 1.0),
            "{mode:?}"
        );
        assert!(
            infos
                .iter()
                .all(|i| i.vad.is_finite() && i.level.is_finite())
        );
        // Bozuk girişten sonra konuşma yine duyulmalı.
        assert!(energy(&out[out.len() - SR / 2..]) > 1.0, "{mode:?}");
    }
}

#[test]
fn gate_changes_have_no_discontinuity() {
    let x = bursts();
    let (out, infos) = run(&mut processor(Mode::Strong), &x);
    let changes = infos.windows(2).filter(|w| w[0].open != w[1].open).count();
    assert!(changes >= 4, "kapı değişimi {changes}");
    assert!(
        max_step(&out) < max_step(&x) * 1.5,
        "{} / {}",
        max_step(&out),
        max_step(&x)
    );
    // Sessizlikte kapanır.
    assert!(peak(&out[out.len() - SR / 4..]) < 1e-4);
}

#[test]
fn mode_switches_are_continuous() {
    let x = vowels(4 * SR, 0.4);
    let mut p = processor(Mode::Off);
    let order = [
        Mode::Off,
        Mode::Standard,
        Mode::Strong,
        Mode::Off,
        Mode::Strong,
        Mode::Standard,
    ];
    let mut out = Vec::new();
    for (i, c) in x.as_chunks::<FRAME_SIZE>().0.iter().enumerate() {
        p.set_mode(order[(i / 17) % order.len()]);
        let mut f = *c;
        p.process(&mut f);
        out.extend_from_slice(&f);
    }
    assert!(
        max_step(&out) < max_step(&x) * 1.5,
        "{} / {}",
        max_step(&out),
        max_step(&x)
    );
}

#[test]
fn reset_restores_initial_behaviour() {
    let x = bursts();
    let mut p = processor(Mode::Strong);
    let (first, _) = run(&mut p, &x);
    p.reset();
    let (second, _) = run(&mut p, &x);
    assert!(first == second);
}

#[test]
fn sensitivity_ignores_invalid_values() {
    let mut p = Processor::new();
    p.set_sensitivity(7.0);
    assert_eq!(p.sensitivity(), 1.0);
    p.set_sensitivity(f32::NAN);
    assert_eq!(p.sensitivity(), 1.0);
}

/// Kısık konuşmanın açtığı kazanç, ardından gelen tuş artıklarını yükseltmemeli.
#[test]
fn auto_gain_lifts_speech_but_not_keys() {
    let voice = vowels(8 * SR, 0.04);
    let (mut plain, mut boosted) = (0.0, 0.0);
    for seed in 1..=8 {
        let (keys, _) = strokes(6 * SR, 0.3, [1.0, 1.5, 2.5][seed as usize % 3], seed);
        let x = [&voice[..], &keys].concat();
        let mut p = processor(Mode::Strong);
        let mut gain = AutoGain::new(true);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for c in x.as_chunks::<FRAME_SIZE>().0 {
            let mut f = *c;
            let info = p.process(&mut f);
            a.extend_from_slice(&f);
            gain.process(&mut f, &info, Mode::Strong);
            b.extend_from_slice(&f);
        }
        let lift = db(energy(&b[6 * SR..8 * SR]), energy(&a[6 * SR..8 * SR]));
        assert!(lift > 6.0, "konuşma kazancı {lift:.1} dB");
        plain += energy(&a[8 * SR + SR / 2..]);
        boosted += energy(&b[8 * SR + SR / 2..]);
    }
    let added = db(boosted, plain);
    assert!(added < 1.0, "tuşlara eklenen {added:.1} dB");
}
