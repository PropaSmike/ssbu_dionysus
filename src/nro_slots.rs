use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use dionysus_core::nro_slots::{
    candidate, fits, layout, module_name, next_random, session_call, Access, Range, SessionCall,
    Segment, GUARD, HEADER_SIZE, INVALID_CURRENT_MEMORY, PLACEMENT_TRIES, TOO_MANY_NROS,
};
use dionysus_core::settings::NroOverflow;

type MapFn = unsafe extern "C" fn(usize, *mut u64, u64, u64, u64, u64, u64) -> u32;
type UnmapFn = unsafe extern "C" fn(usize, u64, u64) -> u32;

const LOAD_MODULE: &[u8] = b"_ZN2nn2ro18LoadModuleInternalEPNS0_6ModuleEPKvPvmib\0";
const UNLOAD_MODULE: &[u8] = b"_ZN2nn2ro12UnloadModuleEPNS0_6ModuleE\0";
const SEARCHED_BYTES: usize = 0x300;
const TABLE_LIMIT: usize = 64;
const TABLE_PREFIX: usize = 2;
const CURRENT_PROCESS: u32 = 0xffff_8001;
const MESOSPHERE_CURRENT_PROCESS: u32 = 65001;
const RANDOM_ENTROPY: u32 = 11;
const ALIAS_REGION: (u32, u32) = (2, 3);
const HEAP_REGION: (u32, u32) = (4, 5);
const ASLR_REGION: (u32, u32) = (12, 13);
const READ: u32 = 1;
const READ_WRITE: u32 = 3;
const EXECUTE: u32 = 4;
const CACHE_LINE: u64 = 64;
const RECEIVER_STACK: usize = 0x8000;
const SEND_PROCESS_HANDLE: [u32; 4] = [0, 0x8000_0000, 2, CURRENT_PROCESS];

const MODE_OFF: u32 = 0;
const MODE_WHEN_FULL: u32 = 1;
const MODE_ALWAYS: u32 = 2;

static MODE: AtomicU32 = AtomicU32::new(MODE_OFF);
static ORIGINAL_MAP: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_UNMAP: AtomicUsize = AtomicUsize::new(0);
static PROCESS: AtomicU32 = AtomicU32::new(0);
static RANDOM: AtomicU64 = AtomicU64::new(0);
static MAPPED: Mutex<Vec<Mapped>> = Mutex::new(Vec::new());

struct Mapped {
    base: u64,
    nro: u64,
    nro_size: u64,
    bss: u64,
    bss_size: u64,
    name: String,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct MemoryInfo {
    address: u64,
    size: u64,
    state: u32,
    attribute: u32,
    permission: u32,
    ipc_refcount: u32,
    device_refcount: u32,
    padding: u32,
}

unsafe fn query_memory(address: u64) -> Option<MemoryInfo> {
    let mut info = MemoryInfo::default();
    let result: u64;
    core::arch::asm!(
        "svc 0x6",
        inout("x0") &mut info as *mut MemoryInfo as u64 => result,
        out("x1") _,
        in("x2") address,
        clobber_abi("C"),
        options(nostack),
    );
    (result as u32 == 0).then_some(info)
}

pub(crate) unsafe fn get_info(id: u32, handle: u32, sub_id: u64) -> (u32, u64) {
    let result: u64;
    let value: u64;
    core::arch::asm!(
        "svc 0x29",
        out("x0") result,
        inout("x1") id as u64 => value,
        in("x2") handle as u64,
        in("x3") sub_id,
        clobber_abi("C"),
        options(nostack),
    );
    (result as u32, value)
}

unsafe fn map_process_code(handle: u32, destination: u64, source: u64, size: u64) -> u32 {
    let result: u64;
    core::arch::asm!(
        "svc 0x77",
        inout("x0") handle as u64 => result,
        in("x1") destination,
        in("x2") source,
        in("x3") size,
        clobber_abi("C"),
        options(nostack),
    );
    result as u32
}

unsafe fn unmap_process_code(handle: u32, destination: u64, source: u64, size: u64) -> u32 {
    let result: u64;
    core::arch::asm!(
        "svc 0x78",
        inout("x0") handle as u64 => result,
        in("x1") destination,
        in("x2") source,
        in("x3") size,
        clobber_abi("C"),
        options(nostack),
    );
    result as u32
}

unsafe fn set_process_permission(handle: u32, address: u64, size: u64, permission: u32) -> u32 {
    let result: u64;
    core::arch::asm!(
        "svc 0x73",
        inout("x0") handle as u64 => result,
        in("x1") address,
        in("x2") size,
        in("x3") permission as u64,
        clobber_abi("C"),
        options(nostack),
    );
    result as u32
}

unsafe fn create_session() -> (u32, u32, u32) {
    let result: u64;
    let server: u64;
    let client: u64;
    core::arch::asm!(
        "svc 0x40",
        out("x0") result,
        out("x1") server,
        inout("x2") 0u64 => client,
        in("x3") 0u64,
        clobber_abi("C"),
        options(nostack),
    );
    (result as u32, server as u32, client as u32)
}

unsafe fn reply_and_receive(handles: *const u32, count: u32) -> u32 {
    let result: u64;
    core::arch::asm!(
        "svc 0x43",
        out("x0") result,
        inout("x1") handles as u64 => _,
        in("x2") count as u64,
        in("x3") 0u64,
        in("x4") u64::MAX,
        clobber_abi("C"),
        options(nostack),
    );
    result as u32
}

unsafe fn send_sync_request(handle: u32) -> u32 {
    let result: u64;
    core::arch::asm!(
        "svc 0x21",
        inout("x0") handle as u64 => result,
        clobber_abi("C"),
        options(nostack),
    );
    result as u32
}

unsafe fn close_handle(handle: u32) -> u32 {
    let result: u64;
    core::arch::asm!(
        "svc 0x16",
        inout("x0") handle as u64 => result,
        clobber_abi("C"),
        options(nostack),
    );
    result as u32
}

unsafe fn ipc_buffer() -> *mut u32 {
    let value: u64;
    core::arch::asm!("mrs {}, tpidrro_el0", out(reg) value, options(nomem, nostack, preserves_flags));
    value as *mut u32
}

fn ticks() -> u64 {
    let value: u64;
    unsafe {
        core::arch::asm!("mrs {}, cntpct_el0", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

unsafe fn clean_data(start: u64, size: u64) {
    let mut line = start & !(CACHE_LINE - 1);
    while line < start + size {
        core::arch::asm!("dc civac, {}", in(reg) line, options(nostack, preserves_flags));
        line += CACHE_LINE;
    }
    core::arch::asm!("dsb ish", options(nostack, preserves_flags));
}

unsafe fn invalidate_code(start: u64, size: u64) {
    let mut line = start & !(CACHE_LINE - 1);
    while line < start + size {
        core::arch::asm!("ic ivau, {}", in(reg) line, options(nostack, preserves_flags));
        line += CACHE_LINE;
    }
    core::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
}

fn mapped() -> MutexGuard<'static, Vec<Mapped>> {
    MAPPED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn label(name: &[u8]) -> &str {
    core::str::from_utf8(&name[..name.len() - 1]).unwrap_or("?")
}

fn random() -> u64 {
    let mut state = RANDOM.load(Ordering::Relaxed);
    if state == 0 {
        let (result, entropy) = unsafe { get_info(RANDOM_ENTROPY, 0, 0) };
        let entropy = if result == 0 { entropy } else { 0x9e37_79b9_7f4a_7c15 };
        state = ticks() ^ entropy;
    }
    state = next_random(state);
    RANDOM.store(state, Ordering::Relaxed);
    state
}

fn region(ids: (u32, u32)) -> Option<Range> {
    let (first, start) = unsafe { get_info(ids.0, CURRENT_PROCESS, 0) };
    let (second, size) = unsafe { get_info(ids.1, CURRENT_PROCESS, 0) };
    (first == 0 && second == 0).then_some(Range { start, size })
}

unsafe fn handle_from_itself() -> Option<u32> {
    let (result, server, client) = create_session();
    if result != 0 {
        skyline::println!("[nroslots] could not open a session to send this process its own handle ({result:#x})");
        return None;
    }
    let receiver = std::thread::Builder::new()
        .name("nroslots".to_string())
        .stack_size(RECEIVER_STACK)
        .spawn(move || unsafe {
            let buffer = ipc_buffer();
            for index in 0..SEND_PROCESS_HANDLE.len() {
                buffer.add(index).write_volatile(0);
            }
            let handles = [server];
            let handle = if reply_and_receive(handles.as_ptr(), 1) == 0 {
                buffer.add(3).read_volatile()
            } else {
                0
            };
            close_handle(server);
            handle
        });
    let Ok(receiver) = receiver else {
        close_handle(server);
        close_handle(client);
        return None;
    };
    let buffer = ipc_buffer();
    for (index, word) in SEND_PROCESS_HANDLE.iter().enumerate() {
        buffer.add(index).write_volatile(*word);
    }
    send_sync_request(client);
    close_handle(client);
    receiver.join().ok().filter(|handle| *handle != 0)
}

fn process_handle() -> Option<u32> {
    let cached = PROCESS.load(Ordering::Acquire);
    if cached != 0 {
        return Some(cached);
    }
    let (result, value) = unsafe { get_info(MESOSPHERE_CURRENT_PROCESS, 0, 0) };
    let (handle, source) = if result == 0 && value != 0 {
        (value as u32, "Mesosphere")
    } else {
        (unsafe { handle_from_itself() }?, "a message to itself")
    };
    match PROCESS.compare_exchange(0, handle, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => {
            skyline::println!("[nroslots] got this process's own handle from {source}");
            Some(handle)
        }
        Err(earlier) => {
            unsafe { close_handle(handle) };
            Some(earlier)
        }
    }
}

unsafe fn release(handle: u32, base: u64, nro: u64, nro_size: u64, bss: u64, bss_size: u64) -> u32 {
    if bss_size > 0 {
        let result = unmap_process_code(handle, base + nro_size, bss, bss_size);
        if result != 0 {
            return result;
        }
    }
    unmap_process_code(handle, base, nro, nro_size)
}

unsafe fn protect(handle: u32, base: u64, segments: &[Segment]) -> Result<(), String> {
    for segment in segments {
        let result = set_process_permission(handle, base + segment.offset, segment.size, segment.access.permission());
        if result != 0 {
            return Err(format!("its {} pages could not be set ({result:#x})", segment.access.name()));
        }
        if segment.access == Access::ReadExecute {
            invalidate_code(base + segment.offset, segment.size);
        }
    }
    Ok(())
}

unsafe fn map_itself(nro: u64, nro_size: u64, bss: u64, bss_size: u64) -> Result<(u64, String), (String, String)> {
    if nro == 0 || nro_size < HEADER_SIZE as u64 {
        return Err((format!("the NRO at {nro:#x}"), "it is too small".to_string()));
    }
    let image = core::slice::from_raw_parts(nro as *const u8, nro_size as usize);
    let name = module_name(image).unwrap_or_else(|| format!("the NRO at {nro:#x}"));
    let segments = match layout(&image[..HEADER_SIZE], nro_size, bss_size) {
        Ok(segments) => segments,
        Err(reason) => return Err((name, reason)),
    };
    let Some(handle) = process_handle() else {
        return Err((name, "this process's own handle is not available".to_string()));
    };
    let (Some(aslr), Some(heap), Some(alias)) = (region(ASLR_REGION), region(HEAP_REGION), region(ALIAS_REGION)) else {
        return Err((name, "the address space layout could not be read".to_string()));
    };
    let total = nro_size + bss_size;
    clean_data(nro, nro_size);
    for _ in 0..PLACEMENT_TRIES {
        let Some(target) = candidate(aslr, &[heap, alias], total, random()) else {
            continue;
        };
        let Some(info) = query_memory(target - GUARD) else {
            continue;
        };
        if !fits(Range { start: info.address, size: info.size }, info.state, target, total) {
            continue;
        }
        let result = map_process_code(handle, target, nro, nro_size);
        if result == INVALID_CURRENT_MEMORY {
            continue;
        }
        if result != 0 {
            return Err((name, format!("the kernel refused to map it ({result:#x})")));
        }
        if bss_size > 0 {
            let result = map_process_code(handle, target + nro_size, bss, bss_size);
            if result != 0 {
                unmap_process_code(handle, target, nro, nro_size);
                if result == INVALID_CURRENT_MEMORY {
                    continue;
                }
                return Err((name, format!("the kernel refused to map its bss ({result:#x})")));
            }
        }
        if let Err(reason) = protect(handle, target, &segments) {
            release(handle, target, nro, nro_size, bss, bss_size);
            return Err((name, reason));
        }
        return Ok((target, name));
    }
    Err((name, format!("no free space was found in {PLACEMENT_TRIES} tries")))
}

unsafe fn take_over(out: *mut u64, nro: u64, nro_size: u64, bss: u64, bss_size: u64, why: &str) -> bool {
    match map_itself(nro, nro_size, bss, bss_size) {
        Ok((base, name)) => {
            *out = base;
            let count = {
                let mut table = mapped();
                table.push(Mapped { base, nro, nro_size, bss, bss_size, name: name.clone() });
                table.len()
            };
            skyline::println!("[nroslots] {why}: Dionysus mapped {name} at {base:#x} ({count} mapped by Dionysus)");
            true
        }
        Err((name, reason)) => {
            skyline::println!("[nroslots] {why}, but Dionysus could not map {name}: {reason}");
            false
        }
    }
}

unsafe extern "C" fn map_module(
    session: usize,
    out: *mut u64,
    process: u64,
    nro: u64,
    nro_size: u64,
    bss: u64,
    bss_size: u64,
) -> u32 {
    let mode = MODE.load(Ordering::Acquire);
    if mode == MODE_ALWAYS && !out.is_null() && take_over(out, nro, nro_size, bss, bss_size, "always on") {
        return 0;
    }
    let original: MapFn = core::mem::transmute(ORIGINAL_MAP.load(Ordering::Acquire));
    let result = original(session, out, process, nro, nro_size, bss, bss_size);
    if result == TOO_MANY_NROS
        && mode == MODE_WHEN_FULL
        && !out.is_null()
        && take_over(out, nro, nro_size, bss, bss_size, "ro is full")
    {
        return 0;
    }
    result
}

unsafe extern "C" fn unmap_module(session: usize, process: u64, base: u64) -> u32 {
    let entry = {
        let mut table = mapped();
        table.iter().position(|entry| entry.base == base).map(|index| table.swap_remove(index))
    };
    let Some(entry) = entry else {
        let original: UnmapFn = core::mem::transmute(ORIGINAL_UNMAP.load(Ordering::Acquire));
        return original(session, process, base);
    };
    let result = release(
        PROCESS.load(Ordering::Acquire),
        entry.base,
        entry.nro,
        entry.nro_size,
        entry.bss,
        entry.bss_size,
    );
    if result == 0 {
        skyline::println!("[nroslots] unmapped {}", entry.name);
    } else {
        skyline::println!("[nroslots] could not unmap {} ({result:#x})", entry.name);
        mapped().push(entry);
    }
    result
}

unsafe fn readable(address: usize, permission: u32) -> bool {
    query_memory(address as u64).is_some_and(|info| info.permission & permission == permission)
}

unsafe fn find(name: &[u8]) -> Result<SessionCall, String> {
    let mut export = 0usize;
    if skyline::nn::ro::LookupSymbol(&mut export, name.as_ptr()) != 0 || export == 0 {
        return Err(format!("{} is not exported", label(name)));
    }
    let Some(info) = query_memory(export as u64).filter(|info| info.permission & READ != 0) else {
        return Err(format!("{} at {export:#x} is not readable", label(name)));
    };
    let end = (export + SEARCHED_BYTES).min((info.address + info.size) as usize);
    let words: Vec<u32> = (export..end)
        .step_by(4)
        .map(|address| core::ptr::read_volatile(address as *const u32))
        .collect();
    session_call(export, &words)
        .ok_or_else(|| format!("{} at {export:#x} makes no call through the ro session", label(name)))
}

unsafe fn table_entries(table: usize) -> Vec<usize> {
    let mut entries = Vec::new();
    for index in 0..TABLE_LIMIT {
        let slot = table + index * 8;
        if !readable(slot, READ) {
            break;
        }
        let entry = core::ptr::read_volatile(slot as *const usize);
        if entry == 0 || !readable(entry, READ | EXECUTE) {
            break;
        }
        entries.push(entry);
    }
    entries
}

unsafe fn arm(mode: u32) -> Result<String, String> {
    let load = find(LOAD_MODULE)?;
    let unload = find(UNLOAD_MODULE)?;
    if load.session != unload.session {
        return Err(format!(
            "loading uses the session at {:#x} and unloading the one at {:#x}",
            load.session, unload.session
        ));
    }
    if load.slot == unload.slot || load.slot % 8 != 0 || unload.slot % 8 != 0 {
        return Err(format!("the load slot {:#x} and unload slot {:#x} do not make sense", load.slot, unload.slot));
    }
    if !readable(load.session, READ) {
        return Err(format!("the ro session pointer at {:#x} is not readable", load.session));
    }
    let session = core::ptr::read_volatile(load.session as *const usize);
    if session == 0 {
        return Err("ro is not started yet".to_string());
    }
    if !readable(session, READ_WRITE) {
        return Err(format!("the ro session at {session:#x} is not writable"));
    }
    let table = core::ptr::read_volatile(session as *const usize);
    let entries = table_entries(table);
    let needed = load.slot.max(unload.slot) / 8 + 1;
    if entries.len() < needed {
        return Err(format!(
            "its function table at {table:#x} has {} entries, {needed} needed",
            entries.len()
        ));
    }
    let mut copy = Vec::with_capacity(TABLE_PREFIX + entries.len());
    for index in (1..=TABLE_PREFIX).rev() {
        let word = table - index * 8;
        copy.push(if readable(word, READ) { core::ptr::read_volatile(word as *const usize) } else { 0 });
    }
    copy.extend_from_slice(&entries);
    ORIGINAL_MAP.store(entries[load.slot / 8], Ordering::Release);
    ORIGINAL_UNMAP.store(entries[unload.slot / 8], Ordering::Release);
    copy[TABLE_PREFIX + load.slot / 8] = map_module as *const () as usize;
    copy[TABLE_PREFIX + unload.slot / 8] = unmap_module as *const () as usize;
    MODE.store(mode, Ordering::Release);
    let copy: &'static mut [usize] = Box::leak(copy.into_boxed_slice());
    let replacement = copy.as_ptr().add(TABLE_PREFIX) as usize;
    (*(session as *const AtomicUsize)).store(replacement, Ordering::Release);
    Ok(format!(
        "ro session {session:#x}, {} table entries, load slot {:#x}, unload slot {:#x}",
        entries.len(),
        load.slot,
        unload.slot
    ))
}

pub fn install(overflow: NroOverflow) {
    let mode = match overflow {
        NroOverflow::Off => {
            skyline::println!("[nroslots] off: ro's NRO limit stays the limit; nro_overflow = \"when_full\" in settings.toml loads past it");
            return;
        }
        NroOverflow::WhenFull => MODE_WHEN_FULL,
        NroOverflow::Always => MODE_ALWAYS,
    };
    match unsafe { arm(mode) } {
        Ok(details) if mode == MODE_ALWAYS => skyline::println!(
            "[nroslots] armed, always on: Dionysus maps every NRO loaded from now on itself ({details})"
        ),
        Ok(details) => skyline::println!(
            "[nroslots] armed: past ro's NRO limit, Dionysus maps the NRO itself ({details})"
        ),
        Err(reason) => skyline::println!("[nroslots] REFUSED: {reason}; ro's NRO limit stays the limit"),
    }
}
