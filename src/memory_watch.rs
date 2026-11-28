use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use dionysus_core::memory_watch::{import_slot, mib, RETRY_TRIES, RETRY_WAIT_MS};

type AllocateFn = unsafe extern "C" fn(u64, u64) -> u32;

const ALLOCATE: &str = "_ZN2nn2os19AllocateMemoryPagesEmm";
const CURRENT_PROCESS: u32 = 0xffff_8001;
const TOTAL_MEMORY: u32 = 6;
const USED_MEMORY: u32 = 7;

const LOG_PATH: &str = "sd:/ultimate/dionysus/memory_log.txt";
const PREVIOUS_LOG_PATH: &str = "sd:/ultimate/dionysus/memory_log_previous.txt";
const LOG_LIMIT: usize = 256 << 10;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static LOG: Mutex<String> = Mutex::new(String::new());
static BOOT: OnceLock<Instant> = OnceLock::new();

pub(crate) fn note(line: String) {
    skyline::println!("{line}");
    let seconds = BOOT.get_or_init(Instant::now).elapsed().as_secs_f32();
    let Ok(mut log) = LOG.lock() else {
        return;
    };
    if log.len() + line.len() > LOG_LIMIT {
        let half = log.len() / 2;
        let cut = log[half..].find('\n').map_or(log.len(), |at| half + at + 1);
        log.drain(..cut);
    }
    log.push_str(&format!("{seconds:>8.1} s  {line}\n"));
    let _ = std::fs::write(LOG_PATH, log.as_bytes());
}

fn rotate_log() {
    BOOT.get_or_init(Instant::now);
    if std::fs::metadata(LOG_PATH).is_ok() {
        let _ = std::fs::remove_file(PREVIOUS_LOG_PATH);
        let _ = std::fs::rename(LOG_PATH, PREVIOUS_LOG_PATH);
    }
}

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
    note(format!(
        "[memory] match {} loading: {} of {} MiB in use, {} MiB free",
        serial(),
        mib(used),
        mib(total),
        mib(total.saturating_sub(used))
    ));
}

pub(crate) fn match_ending() {
    let (used, total) = snapshot();
    let peak = PEAK.load(Ordering::Acquire).max(used);
    note(format!(
        "[memory] match {} ending: {} MiB in use, peak {} of {} MiB ({} MiB to spare at the peak)",
        serial(),
        mib(used),
        mib(peak),
        mib(total),
        mib(total.saturating_sub(peak))
    ));
}

pub(crate) fn match_unloaded() {
    let (used, total) = snapshot();
    note(format!("[memory] match {} unloaded: {} of {} MiB in use", serial(), mib(used), mib(total)));
}

unsafe extern "C" fn allocate_pages(address: u64, size: u64) -> u32 {
    #[cfg(feature = "diag_memory_timeline")]
    let caller = page_trace::entry();
    let original: AllocateFn = core::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    let result = original(address, size);
    if result == 0 {
        #[cfg(feature = "diag_memory_timeline")]
        page_trace::allocated(address, size, note_peak(), caller);
        #[cfg(not(feature = "diag_memory_timeline"))]
        note_peak();
        return 0;
    }
    let (used, total) = snapshot();
    note(format!(
        "[memory] the game could not get {} MiB more ({} of {} MiB in use, error {result:#x}); waiting for memory to free up",
        mib(size),
        mib(used),
        mib(total)
    ));
    let start = Instant::now();
    for _ in 0..RETRY_TRIES {
        std::thread::sleep(Duration::from_millis(RETRY_WAIT_MS));
        if original(address, size) == 0 {
            note_peak();
            note(format!("[memory] got the {} MiB after {} ms", mib(size), start.elapsed().as_millis()));
            return 0;
        }
    }
    let (used, total) = snapshot();
    note(format!(
        "[memory] out of memory: {} MiB refused with {} of {} MiB in use (peak {} MiB this match); the game closes now",
        mib(size),
        mib(used),
        mib(total),
        mib(PEAK.load(Ordering::Acquire).max(used))
    ));
    result
}

unsafe fn read_bytes(address: u64, length: usize) -> Option<Vec<u8>> {
    (address != 0).then(|| core::slice::from_raw_parts(address as *const u8, length).to_vec())
}

#[cfg(feature = "diag_memory_timeline")]
mod page_trace {
    use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::Duration;

    use dionysus_core::memory_watch::import_slot;

    type FreeFn = unsafe extern "C" fn(u64, u64) -> u32;
    type RegionFn = unsafe extern "C" fn(*mut u64, u64) -> u32;

    const FREE: &str = "_ZN2nn2os15FreeMemoryPagesEmm";
    const REGION: &str = "_ZN2nn2os21AllocateAddressRegionEPmm";
    const DEPTH: usize = 32;
    const FIELDS: usize = 5 + DEPTH;
    const RING: usize = 1 << 14;
    const STACK_SPAN: usize = 1 << 20;
    const KIND_ALLOCATE: u64 = 1;
    const KIND_FREE: u64 = 2;
    const KIND_REGION: u64 = 3;
    const DRAIN_MS: u64 = 20;

    static FREE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static REGION_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static HEAD: AtomicUsize = AtomicUsize::new(0);
    static RECORDS: [[AtomicU64; FIELDS]; RING] = [const { [const { AtomicU64::new(0) }; FIELDS] }; RING];

    #[inline(always)]
    pub(super) unsafe fn entry() -> (usize, usize) {
        let lr: usize;
        let fp: usize;
        core::arch::asm!("mov {0}, x30", "mov {1}, x29", out(reg) lr, out(reg) fp, options(nomem, nostack, preserves_flags));
        (lr, fp)
    }

    unsafe fn read(address: usize) -> usize {
        core::ptr::read_volatile(address as *const usize)
    }

    pub(super) unsafe fn record(kind: u64, address: u64, size: u64, extra: u64, (lr, fp): (usize, usize)) {
        let index = HEAD.fetch_add(1, Ordering::AcqRel);
        let slot = &RECORDS[index % RING];
        slot[1].store(kind, Ordering::Relaxed);
        slot[2].store(address, Ordering::Relaxed);
        slot[3].store(size, Ordering::Relaxed);
        slot[4].store(extra, Ordering::Relaxed);
        let mut depth = 0;
        slot[5].store(lr as u64, Ordering::Relaxed);
        depth += 1;
        let mut frame = if fp != 0 && fp & 0xf == 0 && read(fp + 8) == lr { read(fp) } else { fp };
        while depth < DEPTH {
            if frame == 0 || frame & 0xf != 0 {
                break;
            }
            let return_address = read(frame + 8);
            if return_address == 0 {
                break;
            }
            slot[5 + depth].store(return_address as u64, Ordering::Relaxed);
            depth += 1;
            let next = read(frame);
            if next <= frame || next - frame > STACK_SPAN {
                break;
            }
            frame = next;
        }
        if depth < DEPTH {
            slot[5 + depth].store(0, Ordering::Relaxed);
        }
        slot[0].store(index as u64 + 1, Ordering::Release);
    }

    fn place(address: u64) -> String {
        let base = crate::game::raw_text_base() as u64;
        if address >= base && address < base + 0x0600_0000 {
            format!("main+{:#x}", address - base)
        } else {
            format!("{address:#x}")
        }
    }

    fn drain() {
        let mut next = 0usize;
        loop {
            std::thread::sleep(Duration::from_millis(DRAIN_MS));
            let head = HEAD.load(Ordering::Acquire);
            if head.saturating_sub(next) > RING {
                skyline::println!("[pages] lost {} records", head - next - RING);
                next = head - RING;
            }
            while next < head {
                let slot = &RECORDS[next % RING];
                let stamp = slot[0].load(Ordering::Acquire);
                if stamp < next as u64 + 1 {
                    break;
                }
                if stamp > next as u64 + 1 {
                    next += 1;
                    continue;
                }
                let kind = slot[1].load(Ordering::Relaxed);
                let address = slot[2].load(Ordering::Relaxed);
                let size = slot[3].load(Ordering::Relaxed);
                let extra = slot[4].load(Ordering::Relaxed);
                let mut chain = String::new();
                for field in &slot[5..] {
                    let value = field.load(Ordering::Relaxed);
                    if value == 0 {
                        break;
                    }
                    if !chain.is_empty() {
                        chain.push(' ');
                    }
                    chain.push_str(&place(value));
                }
                match kind {
                    KIND_ALLOCATE => skyline::println!("[pages] + {address:#x} {size:#x} {} {chain}", extra >> 20),
                    KIND_FREE => skyline::println!("[pages] - {address:#x} {size:#x} {extra:#x} {chain}"),
                    KIND_REGION => skyline::println!("[region] {size:#x} -> {address:#x} {extra:#x} {chain}"),
                    _ => {}
                }
                next += 1;
            }
        }
    }

    unsafe extern "C" fn free_pages(address: u64, size: u64) -> u32 {
        let caller = entry();
        let original: FreeFn = core::mem::transmute(FREE_ORIGINAL.load(Ordering::Acquire));
        let result = original(address, size);
        record(KIND_FREE, address, size, result as u64, caller);
        result
    }

    unsafe extern "C" fn allocate_region(out_address: *mut u64, size: u64) -> u32 {
        let caller = entry();
        let original: RegionFn = core::mem::transmute(REGION_ORIGINAL.load(Ordering::Acquire));
        let result = original(out_address, size);
        let address = if out_address.is_null() { 0 } else { *out_address };
        record(KIND_REGION, address, size, result as u64, caller);
        result
    }

    pub(super) fn allocated(address: u64, size: u64, used: u64, caller: (usize, usize)) {
        unsafe { record(KIND_ALLOCATE, address, size, used, caller) };
    }

    pub(super) fn install(read: &dyn Fn(u64, usize) -> Option<Vec<u8>>, base: u64) {
        let _ = std::thread::Builder::new().name("dionysus_pages".to_string()).spawn(drain);
        for (name, hook, original) in [
            (FREE, free_pages as *const () as usize, &FREE_ORIGINAL),
            (REGION, allocate_region as *const () as usize, &REGION_ORIGINAL),
        ] {
            match import_slot(read, base, name) {
                Ok(slot) => unsafe {
                    original.store(core::ptr::read_volatile(slot as *const usize), Ordering::Release);
                    let written = crate::tls_keys::write_slot(slot as usize, hook);
                    skyline::println!("[pages] tracing {name} (slot {:#x}): {written}", slot - base);
                },
                Err(reason) => skyline::println!("[pages] REFUSED tracing {name}: {reason}"),
            }
        }
    }
}

#[cfg(feature = "diag_memory_timeline")]
mod loaded_files {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    const RESOURCE_NONE: u32 = 0x00FF_FFFF;
    const LOADED_PATH_COUNT: usize = 0x18;
    const LOADED_DATA_COUNT: usize = 0x1c;
    const LOADED_PATHS: usize = 0x08;
    const LOADED_DATAS: usize = 0x10;
    const DATA_RECORD_STRIDE: usize = 0x18;
    const DATA_RECORD_STATE: usize = 0xd;
    const STATE_LOADED: u8 = 3;
    const ARC_FS_HEADER: usize = 0x40;
    const ARC_FILE_PATHS: usize = 0x60;
    const FS_HEADER_PATH_COUNT: usize = 0x04;
    const FILE_PATH_STRIDE: usize = 0x20;
    const INTERVAL_MS: u64 = 3000;

    type SizeFn = unsafe extern "C" fn(u64, *mut usize) -> bool;

    unsafe fn read<T: Copy>(address: usize) -> T {
        core::ptr::read_volatile(address as *const T)
    }

    unsafe fn snapshot() -> Option<HashMap<u32, u64>> {
        let service = crate::arc_files::service()?;
        let arc = crate::arc_files::loaded_arc()?;
        let header = read::<usize>(arc + ARC_FS_HEADER);
        let paths = read::<usize>(arc + ARC_FILE_PATHS);
        let table = read::<usize>(service + LOADED_PATHS);
        let records = read::<usize>(service + LOADED_DATAS);
        if header == 0 || paths == 0 || table == 0 || records == 0 {
            return None;
        }
        let path_count = (read::<u32>(service + LOADED_PATH_COUNT) as usize)
            .min(read::<u32>(header + FS_HEADER_PATH_COUNT) as usize);
        let data_count = read::<u32>(service + LOADED_DATA_COUNT);
        let mut out = HashMap::new();
        for index in 0..path_count {
            let slot = table + index * 8;
            if read::<u8>(slot + 4) == 0 {
                continue;
            }
            let data_index = read::<u32>(slot);
            if data_index == RESOURCE_NONE || data_index >= data_count || out.contains_key(&data_index) {
                continue;
            }
            let record = records + data_index as usize * DATA_RECORD_STRIDE;
            if read::<u8>(record + DATA_RECORD_STATE) != STATE_LOADED || read::<usize>(record) == 0 {
                continue;
            }
            let entry = paths + index * FILE_PATH_STRIDE;
            out.insert(data_index, ((read::<u8>(entry + 4) as u64) << 32) | read::<u32>(entry) as u64);
        }
        Some(out)
    }

    pub(super) fn start() {
        let _ = std::thread::Builder::new().name("dionysus_loaded".to_string()).spawn(|| {
            let start = Instant::now();
            let size_of = unsafe { crate::css_registration::lookup_symbol(b"arcrop_get_decompressed_size\0") }
                .map(|address| unsafe { core::mem::transmute::<usize, SizeFn>(address) });
            let mut sizes: HashMap<u64, usize> = HashMap::new();
            let mut previous: HashMap<u32, u64> = HashMap::new();
            loop {
                std::thread::sleep(Duration::from_millis(INTERVAL_MS));
                let Some(now) = (unsafe { snapshot() }) else {
                    continue;
                };
                let mut size = |hash: u64| {
                    *sizes.entry(hash).or_insert_with(|| {
                        let mut out = 0usize;
                        match size_of {
                            Some(function) if unsafe { function(hash, &mut out) } => out,
                            _ => 0,
                        }
                    })
                };
                let added: Vec<u64> =
                    now.iter().filter(|(data, hash)| previous.get(data) != Some(hash)).map(|(_, hash)| *hash).collect();
                let removed: Vec<u64> =
                    previous.iter().filter(|(data, hash)| now.get(data) != Some(hash)).map(|(_, hash)| *hash).collect();
                if added.is_empty() && removed.is_empty() {
                    continue;
                }
                let added_bytes: usize = added.iter().map(|hash| size(*hash)).sum();
                let removed_bytes: usize = removed.iter().map(|hash| size(*hash)).sum();
                let total: usize = now.values().map(|hash| size(*hash)).sum();
                let (used, total_memory) = super::snapshot();
                skyline::println!(
                    "[loaded] {:.1} s: +{} files +{} KiB, -{} files -{} KiB; {} files {} MiB loaded; memory {} of {} MiB",
                    start.elapsed().as_secs_f32(),
                    added.len(),
                    added_bytes >> 10,
                    removed.len(),
                    removed_bytes >> 10,
                    now.len(),
                    total >> 20,
                    super::mib(used),
                    super::mib(total_memory)
                );
                for hash in &added {
                    skyline::println!("[loaded] + {hash:#012x} {}", size(*hash));
                }
                for hash in &removed {
                    skyline::println!("[loaded] - {hash:#012x} {}", size(*hash));
                }
                previous = now;
            }
        });
    }
}

#[cfg(feature = "diag_memory_timeline")]
fn start_timeline() {
    loaded_files::start();
    let _ = std::thread::Builder::new().name("dionysus_memory".to_string()).spawn(|| {
        let start = Instant::now();
        let mut last = 0u64;
        loop {
            let (used, total) = snapshot();
            if used.abs_diff(last) >= 8 << 20 {
                note(format!(
                    "[memory] timeline {:.1} s: {} of {} MiB in use",
                    start.elapsed().as_secs_f32(),
                    mib(used),
                    mib(total)
                ));
                last = used;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

pub fn install() {
    rotate_log();
    #[cfg(feature = "diag_memory_timeline")]
    start_timeline();
    let (used, total) = snapshot();
    let base = crate::game::raw_text_base() as u64;
    let read = |address: u64, length: usize| unsafe { read_bytes(address, length) };
    let slot = match import_slot(&read, base, ALLOCATE) {
        Ok(slot) => slot as usize,
        Err(reason) => {
            note(format!(
                "[memory] {} of {} MiB in use at boot; REFUSED the allocation watch: {reason}",
                mib(used),
                mib(total)
            ));
            return;
        }
    };
    let original = unsafe { core::ptr::read_volatile(slot as *const usize) };
    if original == 0 {
        note(format!("[memory] REFUSED the allocation watch: the game's {ALLOCATE} slot {slot:#x} is empty"));
        return;
    }
    ORIGINAL.store(original, Ordering::Release);
    #[cfg(feature = "diag_memory_timeline")]
    page_trace::install(&read, base);
    if !unsafe { crate::tls_keys::write_slot(slot, allocate_pages as *const () as usize) } {
        note(format!("[memory] REFUSED the allocation watch: slot {slot:#x} could not be written"));
        return;
    }
    note(format!(
        "[memory] {} of {} MiB in use at boot; watching the game's allocations (slot {:#x})",
        mib(used),
        mib(total),
        slot as u64 - base
    ));
}
