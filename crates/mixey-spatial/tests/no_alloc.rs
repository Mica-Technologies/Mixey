//! `Spatializer::process` runs on the capture thread and must never allocate (an allocation can
//! block on the allocator's lock and cause a dropout). Reconfiguring is allowed to, but does not.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use mixey_host::{ChannelPosition, Downmix};
use mixey_spatial::{SpatialSettings, Spatializer};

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
    use ChannelPosition::*;
    let layout = [
        FrontLeft,
        FrontRight,
        FrontCenter,
        Lfe,
        BackLeft,
        BackRight,
        SideLeft,
        SideRight,
    ];
    let (mut spatializer, control) = Spatializer::new(
        SpatialSettings {
            enabled: true,
            room: 0.5,
        },
        48_000,
    );
    let input = vec![0.25f32; 480 * layout.len()];
    let mut out = vec![0.0f32; 480 * 2];

    TRACKING.with(|t| t.set(true));
    spatializer.configure(&layout);
    for block in 0..200 {
        // Toggle and move the room while running, as the UI does.
        control.set_enabled(block % 50 < 25);
        control.set_room((block % 10) as f32 / 10.0);
        spatializer.process(&input, &mut out);
    }
    TRACKING.with(|t| t.set(false));

    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
}
