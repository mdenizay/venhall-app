//! `process` ve ayar çağrıları ısındıktan sonra ayırma yapmamalı.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use venhall_dsp::{AutoGain, FRAME_SIZE, Mode, Processor};

thread_local! {
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        COUNT.with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn process_does_not_allocate() {
    let mut p = Processor::new();
    let mut gain = AutoGain::new(true);
    let speech = support::vowels(support::SR, 0.4);
    let before = COUNT.with(Cell::get);
    for (i, c) in speech.as_chunks::<FRAME_SIZE>().0.iter().enumerate() {
        p.set_mode([Mode::Strong, Mode::Standard, Mode::Off][(i / 10) % 3]);
        p.set_sensitivity(0.7);
        gain.set_enabled(i % 40 < 30);
        let mut f = *c;
        let info = p.process(&mut f);
        gain.process(&mut f, &info, p.mode());
    }
    assert_eq!(COUNT.with(Cell::get) - before, 0);
}
