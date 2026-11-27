use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use dionysus_core::tls_keys::{
    branch_target, plt_slot, virtual_index, virtual_key, DESTRUCTOR_PASSES, EAGAIN, EINVAL,
    REAL_KEY_COUNT, VIRTUAL_KEY_CAPACITY,
};

type Destructor = unsafe extern "C" fn(*mut c_void);
type CreateFn = unsafe extern "C" fn(*mut u32, Option<Destructor>) -> i32;
type GetFn = unsafe extern "C" fn(u32) -> *mut c_void;
type SetFn = unsafe extern "C" fn(u32, *const c_void) -> i32;
type DeleteFn = unsafe extern "C" fn(u32) -> i32;

const NO_DESTRUCTOR: usize = 1;
const READ_WRITE: u32 = 3;
const KEY_TABLE_ENTRY: usize = 16;

const CREATE: usize = 0;
const GET: usize = 1;
const SET: usize = 2;
const DELETE: usize = 3;
const EXPORTS: [&[u8]; 4] = [
    b"pthread_key_create\0",
    b"pthread_getspecific\0",
    b"pthread_setspecific\0",
    b"pthread_key_delete\0",
];

static ORIGINALS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static RESERVED_KEY: AtomicU32 = AtomicU32::new(u32::MAX);
static NEXT_VIRTUAL: AtomicU32 = AtomicU32::new(0);
static DESTRUCTORS: [AtomicUsize; VIRTUAL_KEY_CAPACITY] =
    [const { AtomicUsize::new(0) }; VIRTUAL_KEY_CAPACITY];
static FIRST_EXTRA_SAID: AtomicBool = AtomicBool::new(false);
static CAPACITY_SAID: AtomicBool = AtomicBool::new(false);

unsafe fn original_create() -> CreateFn {
    core::mem::transmute(ORIGINALS[CREATE].load(Ordering::Acquire))
}

unsafe fn original_get() -> GetFn {
    core::mem::transmute(ORIGINALS[GET].load(Ordering::Acquire))
}

unsafe fn original_set() -> SetFn {
    core::mem::transmute(ORIGINALS[SET].load(Ordering::Acquire))
}

unsafe fn original_delete() -> DeleteFn {
    core::mem::transmute(ORIGINALS[DELETE].load(Ordering::Acquire))
}

unsafe fn thread_block() -> *mut Vec<usize> {
    original_get()(RESERVED_KEY.load(Ordering::Acquire)) as *mut Vec<usize>
}

unsafe extern "C" fn create_key(out: *mut u32, destructor: Option<Destructor>) -> i32 {
    let result = original_create()(out, destructor);
    if result != EAGAIN || out.is_null() {
        return result;
    }
    let index = NEXT_VIRTUAL.fetch_add(1, Ordering::AcqRel) as usize;
    let Some(key) = virtual_key(index) else {
        if !CAPACITY_SAID.swap(true, Ordering::AcqRel) {
            skyline::println!(
                "[tlskeys] the {VIRTUAL_KEY_CAPACITY} extra thread-local keys are all taken too; the plugin asking now gets the SDK's refusal"
            );
        }
        return EAGAIN;
    };
    DESTRUCTORS[index].store(
        destructor.map_or(NO_DESTRUCTOR, |function| function as *const () as usize),
        Ordering::Release,
    );
    *out = key;
    if !FIRST_EXTRA_SAID.swap(true, Ordering::AcqRel) {
        skyline::println!(
            "[tlskeys] the SDK's {REAL_KEY_COUNT} thread-local keys are all taken; plugins now get extra keys from Dionysus, starting at {key:#x}"
        );
    }
    0
}

unsafe extern "C" fn get_value(key: u32) -> *mut c_void {
    let Some(index) = virtual_index(key) else {
        return original_get()(key);
    };
    let block = thread_block();
    if block.is_null() {
        return core::ptr::null_mut();
    }
    (&*block).get(index).copied().unwrap_or(0) as *mut c_void
}

unsafe extern "C" fn set_value(key: u32, value: *const c_void) -> i32 {
    let Some(index) = virtual_index(key) else {
        return original_set()(key, value);
    };
    if DESTRUCTORS[index].load(Ordering::Acquire) == 0 {
        return EINVAL;
    }
    let mut block = thread_block();
    if block.is_null() {
        if value.is_null() {
            return 0;
        }
        block = Box::into_raw(Box::new(Vec::new()));
        let result = original_set()(RESERVED_KEY.load(Ordering::Acquire), block as *const c_void);
        if result != 0 {
            drop(Box::from_raw(block));
            return result;
        }
    }
    let values = &mut *block;
    if index >= values.len() {
        if value.is_null() {
            return 0;
        }
        values.resize(index + 1, 0);
    }
    values[index] = value as usize;
    0
}

unsafe extern "C" fn delete_key(key: u32) -> i32 {
    let Some(index) = virtual_index(key) else {
        return original_delete()(key);
    };
    if DESTRUCTORS[index].swap(0, Ordering::AcqRel) == 0 {
        EINVAL
    } else {
        0
    }
}

unsafe extern "C" fn release_block(block: *mut c_void) {
    let block = block as *mut Vec<usize>;
    if block.is_null() {
        return;
    }
    let reserved = RESERVED_KEY.load(Ordering::Acquire);
    original_set()(reserved, block as *const c_void);
    for _ in 0..DESTRUCTOR_PASSES {
        let mut ran = false;
        let mut index = 0;
        while index < (&*block).len() {
            let value = (&*block)[index];
            if value != 0 {
                (&mut *block)[index] = 0;
                let destructor = DESTRUCTORS[index].load(Ordering::Acquire);
                if destructor > NO_DESTRUCTOR {
                    let destructor: Destructor = core::mem::transmute(destructor);
                    destructor(value as *mut c_void);
                    ran = true;
                }
            }
            index += 1;
        }
        if !ran {
            break;
        }
    }
    original_set()(reserved, core::ptr::null());
    drop(Box::from_raw(block));
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct MemoryInfo {
    address: u64,
    size: u64,
    kind: u32,
    attribute: u32,
    permission: u32,
    ipc_refcount: u32,
    device_refcount: u32,
    padding: u32,
}

#[cfg(not(target_arch = "aarch64"))]
unsafe fn query_memory(_info: *mut MemoryInfo, _address: u64) -> u32 {
    u32::MAX
}

#[cfg(target_arch = "aarch64")]
unsafe fn query_memory(info: *mut MemoryInfo, address: u64) -> u32 {
    let result: u64;
    core::arch::asm!(
        "svc 0x6",
        inout("x0") info as u64 => result,
        out("x1") _,
        in("x2") address,
        clobber_abi("C"),
        options(nostack),
    );
    result as u32
}

unsafe fn writable(address: usize) -> bool {
    let mut info = MemoryInfo::default();
    query_memory(&mut info, address as u64) == 0 && info.permission & READ_WRITE == READ_WRITE
}

pub(crate) unsafe fn write_slot(slot: usize, value: usize) -> bool {
    if writable(slot) {
        (*(slot as *const AtomicUsize)).store(value, Ordering::Release);
        return true;
    }
    crate::text_patch::write_bytes(slot, &value.to_le_bytes())
}

fn label(name: &[u8]) -> &str {
    core::str::from_utf8(&name[..name.len() - 1]).unwrap_or("?")
}

unsafe fn find_slot(name: &[u8]) -> Result<(usize, usize), String> {
    let mut export = 0usize;
    if skyline::nn::ro::LookupSymbol(&mut export, name.as_ptr()) != 0 || export == 0 {
        return Err(format!("{} is not exported", label(name)));
    }
    let word = core::ptr::read_volatile(export as *const u32);
    let stub = branch_target(export, word)
        .ok_or_else(|| format!("{} at {export:#x} starts with {word:#010x}, not a branch", label(name)))?;
    let words = core::ptr::read_volatile(stub as *const [u32; 4]);
    let slot = plt_slot(stub, &words)
        .ok_or_else(|| format!("{} jumps to {stub:#x}, which is not a PLT stub", label(name)))?;
    if slot % 8 != 0 {
        return Err(format!("{} uses a misaligned slot {slot:#x}", label(name)));
    }
    let original = core::ptr::read_volatile(slot as *const usize);
    if original == 0 {
        return Err(format!("{} slot {slot:#x} is empty", label(name)));
    }
    Ok((slot, original))
}

unsafe fn keys_in_use() -> Option<usize> {
    let mut table = 0usize;
    if skyline::nn::ro::LookupSymbol(&mut table, b"__nnmusl_tsd_keys\0".as_ptr()) != 0 || table == 0 {
        return None;
    }
    Some(
        (0..REAL_KEY_COUNT)
            .filter(|index| core::ptr::read_volatile((table + index * KEY_TABLE_ENTRY) as *const usize) != 0)
            .count(),
    )
}

fn refuse(reason: &str) {
    skyline::println!(
        "[tlskeys] REFUSED: {reason}; the SDK's {REAL_KEY_COUNT} thread-local keys stay the limit for every plugin"
    );
}

pub fn install() {
    let mut slots = [(0usize, 0usize); 4];
    for (index, name) in EXPORTS.iter().enumerate() {
        match unsafe { find_slot(name) } {
            Ok(found) => slots[index] = found,
            Err(reason) => return refuse(&reason),
        }
    }
    for (index, (_, original)) in slots.iter().enumerate() {
        ORIGINALS[index].store(*original, Ordering::Release);
    }
    let in_use = unsafe { keys_in_use() };
    let mut reserved = u32::MAX;
    let result = unsafe { original_create()(&mut reserved, Some(release_block)) };
    if result != 0 {
        return refuse(&format!("no key was left to reserve (error {result})"));
    }
    RESERVED_KEY.store(reserved, Ordering::Release);
    let replacements = [
        (GET, get_value as *const () as usize),
        (SET, set_value as *const () as usize),
        (DELETE, delete_key as *const () as usize),
        (CREATE, create_key as *const () as usize),
    ];
    for (done, (index, replacement)) in replacements.iter().enumerate() {
        if unsafe { write_slot(slots[*index].0, *replacement) } {
            continue;
        }
        for (written, _) in &replacements[..done] {
            unsafe { write_slot(slots[*written].0, slots[*written].1) };
        }
        unsafe { original_delete()(reserved) };
        return refuse(&format!("{} slot {:#x} could not be written", label(EXPORTS[*index]), slots[*index].0));
    }
    let in_use = in_use.map_or_else(|| "an unknown number".to_string(), |count| count.to_string());
    skyline::println!(
        "[tlskeys] armed: {in_use} of the SDK's {REAL_KEY_COUNT} thread-local keys were in use; once they run out, plugins get extra keys from Dionysus (reserved key {reserved})"
    );
}
