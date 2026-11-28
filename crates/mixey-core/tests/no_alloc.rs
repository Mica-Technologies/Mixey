//! `Engine::process` must never allocate: an allocation on the audio thread can block on the
//! allocator's lock and cause an audible dropout.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use mixey_core::{Engine, EngineConfig, FRAME_CHANNELS};

struct CountingAllocator;

thread_local! {
    static TRACKING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = TRACKING.try_with(|t| {
            if t.get() {
                ALLOCATIONS.with(|a| a.set(a.get() + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

#[test]
fn process_does_not_allocate() {
    let (mut engine, control) = Engine::new(EngineConfig::sonar_layout(48_000)).unwrap();
    let frames = engine.max_block_frames();
    let inputs: Vec<Vec<f32>> = (0..engine.channel_count())
        .map(|c| vec![0.1 * (c + 1) as f32; frames * FRAME_CHANNELS])
        .collect();
    let input_refs: Vec<&[f32]> = inputs.iter().map(Vec::as_slice).collect();
    let mut outputs: Vec<Vec<f32>> = (0..engine.mix_count())
        .map(|_| vec![0.0; frames * FRAME_CHANNELS])
        .collect();
    let mut output_refs: Vec<&mut [f32]> = outputs.iter_mut().map(Vec::as_mut_slice).collect();

    TRACKING.with(|t| t.set(true));
    for block in 0..200 {
        // Move controls mid-stream so the smoothing path runs too.
        control
            .set_balance(0, (block as f32 / 100.0) - 1.0)
            .unwrap();
        control.set_channel_mute(2, block % 2 == 0).unwrap();
        engine.process(&input_refs, &mut output_refs);
        control.take_mix_peak(0);
    }
    TRACKING.with(|t| t.set(false));

    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
}
