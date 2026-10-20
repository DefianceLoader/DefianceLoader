//! The hook: run the native arrival callback once, then scale the speed it
//! asked for. ../README.md follows the instructions that establish each field.
use core::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

// Field locations come from the native callback's reads and writes;
// sites::UPDATE matches them byte for byte, so a build that moves one is
// refused before this code runs.
const CHASSIS_MODE: usize = 0x320; // u32 on chassis: 1 means ordinary path movement.
const REQUESTED_SPEED: usize = 0x1d0; // f32 on record: maximum speed times slowdown ratio.
const ARRIVAL_RATIO: usize = 0x1d4; // f32 on record: 0 = stopped, 1 = full requested speed.
const VELOCITY_X: usize = 0x200; // f32 on record: requested velocity's x component.
const VELOCITY_Y: usize = 0x204; // f32 on record: requested velocity's y component.
const VELOCITY_Z: usize = 0x208; // f32 on record: requested velocity's z component.

// The trampoline must be called with the native callback's signature.
type Update = unsafe extern "C" fn(*mut u8, *mut u8);

/// The trampoline to the native callback. The loader publishes it before the
/// hook goes live; it lives as long as the DLL, and the atomic load pairs the
/// startup thread's publication with the game thread's call.
pub(crate) static ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
/// The f32 multiplier's bits. A 50% window means multiplier 2.
pub(crate) static MULTIPLIER: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

// Access verified fields without imposing a Rust struct layout or alignment,
// or creating references to the game's objects.
unsafe fn read<T: Copy>(object: *mut u8, offset: usize) -> T {
    object.add(offset).cast::<T>().read_unaligned()
}

unsafe fn write(object: *mut u8, offset: usize, value: f32) {
    object.add(offset).cast::<f32>().write_unaligned(value);
}

/// Replaces the callback's entry. Calls the original first to keep the native
/// work, then adjusts its freshly computed outputs.
pub(crate) unsafe extern "C" fn arrival_update(chassis: *mut u8, record: *mut u8) {
    let original: Update = core::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    original(chassis, record);

    // These borrowed objects are valid only inside this callback; keep no
    // pointers to them.
    let multiplier = f32::from_bits(MULTIPLIER.load(Ordering::Relaxed));
    if read::<u32>(chassis, CHASSIS_MODE) != 1 || multiplier == 1.0 {
        return;
    }
    let ratio = read::<f32>(record, ARRIVAL_RATIO);
    // Only 0 < ratio < 1 means partial slowdown. Zero must stay stopped, and one
    // already requests full speed. This comparison also rejects NaN/infinity.
    if !(0.0 < ratio && ratio < 1.0) {
        return;
    }
    // Example: a 50% window makes .25 become .5; scale is .5/.25 = 2, so a
    // requested speed of 5 becomes 10. Cap the ratio at 1 to preserve max speed.
    let next_ratio = (ratio * multiplier).min(1.0);
    let scale = next_ratio / ratio;
    let offsets = [REQUESTED_SPEED, VELOCITY_X, VELOCITY_Y, VELOCITY_Z];
    let values = offsets.map(|offset| read::<f32>(record, offset));
    let next = values.map(|value| value * scale);
    // Validate all four outputs before writing any field. Negative speed or
    // non-finite results, including multiplication overflow, keep stock values.
    if values[0] < 0.0 || !next.into_iter().all(f32::is_finite) {
        return;
    }
    write(record, ARRIVAL_RATIO, next_ratio);
    for (offset, value) in offsets.into_iter().zip(next) {
        write(record, offset, value);
    }
}
