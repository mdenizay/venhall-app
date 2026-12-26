//! Sentetik karışımlar üzerinde ölçüm. `eval.sh` konuşmayı `say` ile üretip çağırır.
//! Kullanım: evaluate <konuşma1.wav> [konuşma2.wav ...]

use std::time::Instant;
use venhall_dsp::{FRAME_SIZE, Mode, Processor};

#[path = "../tests/support/mod.rs"]
mod support;
use support::*;

const SR: usize = 48_000;

fn read_wav(path: &str) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("wav okunamadı");
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        if &bytes[at..at + 4] == b"data" {
            let end = (at + 8 + len).min(bytes.len());
            return bytes[at + 8..end]
                .as_chunks()
                .0
                .iter()
                .map(|c| i16::from_le_bytes(*c) as f32 / 32768.0)
                .collect();
        }
        at += 8 + len + (len & 1);
    }
    panic!("data bölümü yok: {path}");
}

fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x + y).clamp(-1.0, 1.0))
        .collect()
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&s| (s as f64) * (s as f64)).sum()
}

fn ratio_db(a: f64, b: f64) -> f64 {
    10.0 * ((a + 1e-12) / (b + 1e-12)).log10()
}

/// Penceredeki en yüksek 2,5 ms'lik yüksek frekans (~2 kHz üstü) enerjisi.
fn hf_peak(x: &[f32]) -> f64 {
    let mut prev = 0.0;
    x.chunks(120)
        .map(|b| {
            b.iter()
                .map(|&s| {
                    let d = (s - prev) as f64;
                    prev = s;
                    d * d
                })
                .sum::<f64>()
        })
        .fold(0.0, f64::max)
}

/// Gecikmesi giderilmiş çıkış.
fn run(mode: Mode, x: &[f32]) -> Vec<f32> {
    if mode == Mode::Off {
        return x.to_vec();
    }
    let mut p = Processor::new();
    p.set_mode(mode);
    // İlk geçiş yumuşatması ölçüme karışmasın.
    p.reset();
    let latency = p.latency_samples();
    let mut padded = x.to_vec();
    padded.resize((x.len() + latency).div_ceil(FRAME_SIZE) * FRAME_SIZE, 0.0);
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.as_chunks::<FRAME_SIZE>().0 {
        let mut f = *chunk;
        p.process(&mut f);
        out.extend_from_slice(&f);
    }
    out[latency..latency + x.len()].to_vec()
}

struct Stats {
    values: Vec<f64>,
}

impl Stats {
    fn new() -> Self {
        Self { values: Vec::new() }
    }
    fn push(&mut self, v: f64) {
        self.values.push(v);
    }
    fn median(&mut self) -> f64 {
        self.quantile(0.5)
    }
    fn quantile(&mut self, q: f64) -> f64 {
        if self.values.is_empty() {
            return f64::NAN;
        }
        self.values.sort_by(f64::total_cmp);
        self.values[((self.values.len() - 1) as f64 * q).round() as usize]
    }
}

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    assert!(!paths.is_empty(), "wav yolu verin");
    let seed: u64 = std::env::var("SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1000);

    // Temiz konuşma: dosyalar art arda, aralarında 1,5 s boşluk; tepe -6 dBFS civarı.
    let mut speech = vec![0.0; SR];
    for p in &paths {
        let mut s = read_wav(p);
        let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-3);
        s.iter_mut().for_each(|v| *v *= 0.5 / peak);
        speech.extend(s);
        speech.resize(speech.len() + SR * 3 / 2, 0.0);
    }
    speech.resize(speech.len() / FRAME_SIZE * FRAME_SIZE, 0.0);
    let n = speech.len();

    // 10 ms'lik etkinlik haritası (temiz sinyalden).
    let active: Vec<bool> = speech
        .as_chunks::<FRAME_SIZE>()
        .0
        .iter()
        .map(|c| energy(c) / FRAME_SIZE as f64 > 1e-5) // -50 dBFS
        .collect();
    let frames = active.len();
    let quiet_around =
        |i: usize, r: usize| (i.saturating_sub(r)..(i + r).min(frames)).all(|k| !active[k]);
    let onsets: Vec<usize> = (20..frames - 10)
        .filter(|&i| active[i] && quiet_around(i - 10, 10))
        .collect();
    let offsets: Vec<usize> = (10..frames - 20)
        .filter(|&i| active[i] && quiet_around(i + 11, 10))
        .collect();

    println!(
        "süre {:.0} s, başlangıç {}, bitiş {}, seed {seed}",
        n as f64 / SR as f64,
        onsets.len(),
        offsets.len()
    );

    let conditions: [(&str, f32, f32); 4] = [
        ("temiz", 0.0, 0.3),
        ("gürültü -55 dBFS, klavye -12", 0.0018, 0.25),
        ("gürültü -45 dBFS, klavye -6", 0.0056, 0.5),
        ("gürültü -38 dBFS, klavye -18", 0.0126, 0.125),
    ];

    for (c, (name, noise_rms, click_peak)) in conditions.iter().enumerate() {
        let noise = noise(n, *noise_rms, seed + c as u64);
        let (clicks, times) = keystrokes(n, *click_peak, seed + 77 * (c as u64 + 1));
        let base = add(&speech, &noise);
        let mixed = if c == 0 {
            base.clone()
        } else {
            add(&base, &clicks)
        };
        println!("\n== {name}");
        println!(
            "mod       | boşlukta tık azaltma medyan/en kötü %10 (dB) | konuşmada tık azaltma | konuşmada tepe fazlası medyan/%90 (dB) | konuşma düzeyi (dB) | başlangıç 50ms (dB) medyan/en kötü %10 | bitiş 100ms | düşen kare %"
        );
        for mode in [Mode::Off, Mode::Standard, Mode::Strong] {
            let out = run(mode, &mixed);
            let without = run(mode, &base);
            let clean_out = run(mode, &speech);

            let mut gap = Stats::new();
            let mut during = Stats::new();
            let mut spike = Stats::new();
            if c > 0 {
                for &t in &times {
                    let end = (t + SR / 33).min(n);
                    let i = t / FRAME_SIZE;
                    if quiet_around(i, 30) {
                        gap.push(ratio_db(energy(&mixed[t..end]), energy(&out[t..end])).min(80.0));
                    } else if i < frames && active[i] {
                        let residual: Vec<f32> = (t..end).map(|k| out[k] - without[k]).collect();
                        during.push(ratio_db(energy(&clicks[t..end]), energy(&residual)));
                        spike.push(ratio_db(hf_peak(&out[t..end]), hf_peak(&without[t..end])));
                    }
                }
            }

            let span = |v: &[f32], a: usize, b: usize| energy(&v[a * FRAME_SIZE..b * FRAME_SIZE]);
            let (mut e_out, mut e_ref, mut dropped, mut total) = (0.0, 0.0, 0, 0);
            for (i, &on) in active.iter().enumerate() {
                if on {
                    let o = span(&clean_out, i, i + 1);
                    let r = span(&speech, i, i + 1);
                    e_out += o;
                    e_ref += r;
                    total += 1;
                    // -40 dBFS üstü karelerde 15 dB'den fazla kayıp.
                    if r > 1e-4 * FRAME_SIZE as f64 && ratio_db(r, o) > 15.0 {
                        dropped += 1;
                    }
                }
            }
            let mut onset = Stats::new();
            for &i in &onsets {
                onset.push(ratio_db(
                    span(&clean_out, i, i + 5),
                    span(&speech, i, i + 5),
                ));
            }
            let mut ending = Stats::new();
            for &i in &offsets {
                ending.push(ratio_db(
                    span(&clean_out, i - 9, i + 1),
                    span(&speech, i - 9, i + 1),
                ));
            }
            println!(
                "{:<9} | {:6.1} / {:6.1} (n={}) | {:6.1} (n={}) | {:5.1} / {:5.1} | {:6.2} | {:6.1} / {:6.1} | {:6.1} / {:6.1} | {:.1}",
                format!("{mode:?}"),
                gap.median(),
                gap.quantile(0.1),
                gap.values.len(),
                during.median(),
                during.values.len(),
                spike.median(),
                spike.quantile(0.9),
                ratio_db(e_out, e_ref),
                onset.median(),
                onset.quantile(0.1),
                ending.median(),
                ending.quantile(0.1),
                100.0 * dropped as f64 / total.max(1) as f64,
            );
        }
        // Gürültülü karışımda konuşma kaybı (temiz sinyale göre başlangıçlar).
        if c > 0 {
            for mode in [Mode::Standard, Mode::Strong] {
                let out = run(mode, &base);
                let mut onset = Stats::new();
                for &i in &onsets {
                    let r = i * FRAME_SIZE..(i + 5) * FRAME_SIZE;
                    onset.push(ratio_db(energy(&out[r.clone()]), energy(&speech[r])));
                }
                println!(
                    "  {mode:?} gürültülü (tıksız) başlangıç: medyan {:.1} dB, en kötü %10 {:.1} dB",
                    onset.median(),
                    onset.quantile(0.1)
                );
            }
        }
    }

    // Yalnız tuş sesi (konuşma yok).
    let (clicks, _) = keystrokes(20 * SR, 0.4, seed + 5);
    let floor = noise(20 * SR, 0.001, seed + 6);
    let input = add(&clicks, &floor);
    println!("\n== yalnız klavye (20 s)");
    for mode in [Mode::Standard, Mode::Strong] {
        let out = run(mode, &input);
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        println!(
            "{mode:?}: enerji azaltma {:.1} dB, çıkış tepe {:.1} dBFS",
            ratio_db(energy(&input), energy(&out)),
            20.0 * (peak.max(1e-6)).log10()
        );
    }

    // Daha uzun sönümlü vuruşlar (ayarda kullanılmadı).
    for stretch in [2.0, 4.0, 8.0] {
        let (clicks, _) = strokes(20 * SR, 0.4, stretch, seed + 9);
        let input = add(&clicks, &noise(20 * SR, 0.001, seed + 10));
        let out = run(Mode::Strong, &input);
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        println!(
            "Strong, sönüm x{stretch}: enerji azaltma {:.1} dB, çıkış tepe {:.1} dBFS",
            ratio_db(energy(&input), energy(&out)),
            20.0 * (peak.max(1e-6)).log10()
        );
    }

    for mode in [Mode::Standard, Mode::Strong] {
        let start = Instant::now();
        run(mode, &speech);
        let t = start.elapsed().as_secs_f64();
        println!(
            "{mode:?}: gerçek zaman katsayısı {:.4} ({:.0}x), kare başına {:.0} µs",
            t / (n as f64 / SR as f64),
            (n as f64 / SR as f64) / t,
            t * 1e6 / frames as f64
        );
    }
}
