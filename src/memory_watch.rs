use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use dionysus_core::memory_watch::{import_slot, mib, RETRY_TRIES, RETRY_WAIT_MS};

type AllocateFn = unsafe extern "C" fn(u64, u64) -> u32;

const ALLOCATE: &str = "_ZN2nn2os19AllocateMemoryPagesEmm";
const CURRENT_PROCESS: u32 = 0xffff_8001;
const TOTAL_MEMORY: u32 = 6;
const USED_MEMORY: u32 = 7;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);

pub(crate) fn snapshot() -> (u64, u64) {
    let (used_result, used) = unsafe { crate::nro_slots::get_info(USED_MEMORY, CURRENT_PROCESS, 0) };
    let (total_result, total) = unsafe { crate::nro_slots::get_info(TOTAL_MEMORY, CURRENT_PROCESS, 0) };
    (if used_result == 0 { used } else { 0 }, if total_result == 0 { total } else { 0 })
}

fn note_peak() -> u64 {
    let (used, _) = snapshot();
    PEAK.fetch_max(used, Ordering::AcqRel);
    used
}

fn serial() -> u32 {
    crate::menu_battle::clone_engine_battle_serial()
}

pub(crate) fn match_loading() {
    let (used, total) = snapshot();
    PEAK.store(used, Ordering::Release);
    skyline::println!(
        "[memory] match {} loading: {} of {} MiB in use, {} MiB free",
        serial(),
        mib(used),
        mib(total),
        mib(total.saturating_sub(used))
    );
}

pub(crate) fn match_ending() {
    let (used, total) = snapshot();
    let peak = PEAK.load(Ordering::Acquire).max(used);
    skyline::println!(
        "[memory] match {} ending: {} MiB in use, peak {} of {} MiB ({} MiB to spare at the peak)",
        serial(),
        mib(used),
        mib(peak),
        mib(total),
        mib(total.saturating_sub(peak))
    );
}

pub(crate) fn match_unloaded() {
    let (used, total) = snapshot();
    skyline::println!("[memory] match {} unloaded: {} of {} MiB in use", serial(), mib(used), mib(total));
}

unsafe extern "C" fn allocate_pages(address: u64, size: u64) -> u32 {
    let original: AllocateFn = core::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let result = original(address, size);
    if result == 0 {
        note_peak();
        return 0;
    }
    let (used, total) = snapshot();
    skyline::println!(
        "[memory] the game could not get {} MiB more ({} of {} MiB in use, error {result:#x}); waiting for memory to free up",
        mib(size),
        mib(used),
        mib(total)
    );
    let start = Instant::now();
    for _ in 0..RETRY_TRIES {
        std::thread::sleep(Duration::from_millis(RETRY_WAIT_MS));
        if original(address, size) == 0 {
            note_peak();
            skyline::println!("[memory] got the {} MiB after {} ms", mib(size), start.elapsed().as_millis());
            return 0;
        }
    }
    let (used, total) = snapshot();
    skyline::println!(
        "[memory] out of memory: {} MiB refused with {} of {} MiB in use (peak {} MiB this match); the game closes now",
        mib(size),
        mib(used),
        mib(total),
        mib(PEAK.load(Ordering::Acquire).max(used))
    );
    result
}

unsafe fn read_bytes(address: u64, length: usize) -> Option<Vec<u8>> {
    (address != 0).then(|| core::slice::from_raw_parts(address as *const u8, length).to_vec())
}

#[cfg(feature = "diag_memory_timeline")]
fn start_timeline() {
    let _ = std::thread::Builder::new().name("dionysus_memory".to_string()).spawn(|| {
        let start = Instant::now();
        let mut last = 0u64;
        loop {
            let (used, total) = snapshot();
            if used.abs_diff(last) >= 8 << 20 {
                skyline::println!(
                    "[memory] timeline {:.1} s: {} of {} MiB in use",
                    start.elapsed().as_secs_f32(),
                    mib(used),
                    mib(total)
                );
                last = used;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

pub fn install() {
    #[cfg(feature = "diag_memory_timeline")]
    start_timeline();
    let (used, total) = snapshot();
    let base = crate::game::raw_text_base() as u64;
    let read = |address: u64, length: usize| unsafe { read_bytes(address, length) };
    let slot = match import_slot(&read, base, ALLOCATE) {
        Ok(slot) => slot as usize,
        Err(reason) => {
            skyline::println!(
                "[memory] {} of {} MiB in use at boot; REFUSED the allocation watch: {reason}",
                mib(used),
                mib(total)
            );
            return;
        }
    };
    let original = unsafe { core::ptr::read_volatile(slot as *const usize) };
    if original == 0 {
        skyline::println!("[memory] REFUSED the allocation watch: the game's {ALLOCATE} slot {slot:#x} is empty");
        return;
    }
    ORIGINAL.store(original, Ordering::Release);
    if !unsafe { crate::tls_keys::write_slot(slot, allocate_pages as *const () as usize) } {
        skyline::println!("[memory] REFUSED the allocation watch: slot {slot:#x} could not be written");
        return;
    }
    skyline::println!(
        "[memory] {} of {} MiB in use at boot; watching the game's allocations (slot {:#x})",
        mib(used),
        mib(total),
        slot as u64 - base
    );
}
