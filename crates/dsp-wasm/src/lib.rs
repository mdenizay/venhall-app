//! AudioWorklet için düz C ABI'si; wasm-bindgen yok, içe aktarım yok.
//!
//! Kullanım: `create` -> `frame` adresindeki 480 adet f32'ye yaz -> `process` -> aynı
//! adresten oku. Wasm belleği büyürse JS görünümleri (Float32Array) yeniden kurulmalı.

use venhall_dsp::{AutoGain, FRAME_SIZE, Mode, Processor};

pub struct State {
    processor: Processor,
    gain: AutoGain,
    frame: [f32; FRAME_SIZE],
    /// [vad, level, open, latency_samples]
    info: [f32; 4],
}

/// # Safety
/// `state`, `venhall_dsp_create`'ten gelmiş ve yok edilmemiş olmalı.
unsafe fn get<'a>(state: *mut State) -> &'a mut State {
    unsafe { &mut *state }
}

#[unsafe(no_mangle)]
pub extern "C" fn venhall_dsp_frame_size() -> u32 {
    FRAME_SIZE as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn venhall_dsp_create() -> *mut State {
    Box::into_raw(Box::new(State {
        processor: Processor::new(),
        gain: AutoGain::default(),
        frame: [0.0; FRAME_SIZE],
        info: [0.0; 4],
    }))
}

/// # Safety
/// `state` geçerli olmalı; çağrıdan sonra kullanılmamalı.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn venhall_dsp_destroy(state: *mut State) {
    if !state.is_null() {
        drop(unsafe { Box::from_raw(state) });
    }
}

/// # Safety
/// `state` geçerli olmalı.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn venhall_dsp_frame(state: *mut State) -> *mut f32 {
    unsafe { get(state) }.frame.as_mut_ptr()
}

/// # Safety
/// `state` geçerli olmalı.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn venhall_dsp_info(state: *mut State) -> *const f32 {
    unsafe { get(state) }.info.as_ptr()
}

/// Kareyi yerinde işler; kapı açıksa 1 döner.
///
/// # Safety
/// `state` geçerli olmalı.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn venhall_dsp_process(state: *mut State) -> u32 {
    let s = unsafe { get(state) };
    let info = s.processor.process(&mut s.frame);
    s.gain.process(&mut s.frame, &info, s.processor.mode());
    s.info = [
        info.vad,
        info.level,
        f32::from(u8::from(info.open)),
        s.processor.latency_samples() as f32,
    ];
    u32::from(info.open)
}

/// 0 = Off, 1 = Standard, 2 = Strong; diğer değerler yok sayılır.
///
/// # Safety
/// `state` geçerli olmalı.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn venhall_dsp_set_mode(state: *mut State, mode: u32) {
    let mode = match mode {
        0 => Mode::Off,
        1 => Mode::Standard,
        2 => Mode::Strong,
        _ => return,
    };
    unsafe { get(state) }.processor.set_mode(mode);
}

/// # Safety
/// `state` geçerli olmalı.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn venhall_dsp_set_sensitivity(state: *mut State, value: f32) {
    unsafe { get(state) }.processor.set_sensitivity(value);
}

/// Süzgeç sonrası otomatik kazanç; 0 = kapalı (başlangıç), diğerleri açık.
///
/// # Safety
/// `state` geçerli olmalı.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn venhall_dsp_set_auto_gain(state: *mut State, enabled: u32) {
    unsafe { get(state) }.gain.set_enabled(enabled != 0);
}

/// # Safety
/// `state` geçerli olmalı.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn venhall_dsp_latency_samples(state: *mut State) -> u32 {
    unsafe { get(state) }.processor.latency_samples() as u32
}

/// Ayırma yapar; ses akarken her karede çağırmayın.
///
/// # Safety
/// `state` geçerli olmalı.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn venhall_dsp_reset(state: *mut State) {
    let s = unsafe { get(state) };
    s.processor.reset();
    s.gain.reset();
    s.frame = [0.0; FRAME_SIZE];
    s.info = [0.0; 4];
}
