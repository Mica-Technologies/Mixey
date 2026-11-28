//! `Pump::fill` runs on the playback device's thread, so it (and the drift readers and engine it
//! drives) must never allocate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use mixey_core::{Engine, EngineConfig, FRAME_CHANNELS};
use mixey_host::{DriftReader, Pump, PumpInput, PumpOutput, rtrb::RingBuffer};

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
fn fill_does_not_allocate() {
    const SR: u32 = 48_000;
    let (engine, control) = Engine::new(EngineConfig::sonar_layout(SR)).unwrap();
    let (mut game_tx, game_rx) = RingBuffer::new(SR as usize * FRAME_CHANNELS);
    let (mut mic_tx, mic_rx) = RingBuffer::new(SR as usize * FRAME_CHANNELS);
    let (out_tx, out_rx) = RingBuffer::new(SR as usize * FRAME_CHANNELS);
    // Normally the secondary output device's thread runs this reader; here the same thread does.
    let mut out_reader = DriftReader::new(out_rx, 480, SR);
    let mut pump = Pump::new(
        engine,
        vec![
            PumpInput {
                channel: 0,
                reader: DriftReader::new(game_rx, 480, SR),
            },
            PumpInput {
                channel: 4,
                reader: DriftReader::new(mic_rx, 480, SR),
            },
        ],
        EngineConfig::PERSONAL_MIX,
        vec![PumpOutput {
            mix: EngineConfig::MIC_MIX,
            producer: out_tx,
        }],
    )
    .unwrap();

    let feed = vec![0.1f32; 480 * FRAME_CHANNELS];
    let mut buf = vec![0.0f32; 441 * FRAME_CHANNELS];
    let mut secondary = vec![0.0f32; 512 * FRAME_CHANNELS];
    // Warm up outside tracking (priming, first window of the controllers).
    for _ in 0..200 {
        let _ = game_tx.push_entire_slice(&feed);
        let _ = mic_tx.push_entire_slice(&feed);
        pump.fill(&mut buf);
        out_reader.read(&mut secondary);
    }

    TRACKING.with(|t| t.set(true));
    for block in 0..2_000 {
        let _ = game_tx.push_entire_slice(&feed);
        let _ = mic_tx.push_entire_slice(&feed);
        control
            .set_balance(0, (block % 200) as f32 / 100.0 - 1.0)
            .unwrap();
        pump.fill(&mut buf);
        out_reader.read(&mut secondary);
    }
    TRACKING.with(|t| t.set(false));

    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
}
