use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use dionysus_core::memory_watch::mib;
use dionysus_core::settings::TextureBudget;
use dionysus_core::texture_budget::{choose_cap, match_cap, plan, stricter, trim, Plan, CAPS, RESERVE, TAIL};

const MODE_OFF: u32 = 0;
const MODE_WHEN_NEEDED: u32 = 1;
const MODE_ALWAYS: u32 = 2;

const ARC_FS_HEADER: usize = 0x40;
const ARC_FILE_PATHS: usize = 0x60;
const ARC_DIR_INFOS: usize = 0x78;
const ARC_FILE_INFOS: usize = 0x90;
const ARC_INFO_TO_DATAS: usize = 0x98;
const ARC_FILE_DATAS: usize = 0xa0;
const HEADER_PATH_COUNT: usize = 0x04;
const HEADER_FOLDER_COUNT: usize = 0x0c;
const HEADER_FILE_INFO_COUNT: usize = 0x18;
const HEADER_SUB_INDEX_COUNT: usize = 0x1c;
const HEADER_FILE_DATA_COUNT: usize = 0x20;
const HEADER_FILE_DATA_COUNT_2: usize = 0x28;
const HEADER_EXTRA_COUNT: usize = 0x44;
const HEADER_EXTRA_COUNT_2: usize = 0x50;
const DIR_INFO_SIZE: usize = 0x34;
const DIR_FILE_START: usize = 0x20;
const DIR_FILE_COUNT: usize = 0x24;
const FILE_PATH_SIZE: usize = 0x20;
const FILE_INFO_SIZE: usize = 0x10;
const INFO_TO_DATA_SIZE: usize = 0x0c;
const FILE_DATA_SIZE: usize = 0x10;
const FILE_DATA_COMP: usize = 0x04;
const FILE_DATA_DECOMP: usize = 0x08;
const FILE_DATA_FLAGS: usize = 0x0c;
const DATA_COMPRESSED: u32 = 1;
const ADDED_FILE_BASE_LIMIT: u32 = 0x10000;
const STAGE_DEPTH_LIMIT: usize = 8;
const INFO_REDIRECT: u32 = 1 << 4;
const INFO_REGIONAL: u32 = 1 << 15;
const INFO_LOCALIZED: u32 = 1 << 16;
const DIRECTORY_FILE_LIMIT: u32 = 8192;

const INDEX_WAIT_LIMIT_MS: u64 = 180_000;
const INDEX_WAIT_STEP_MS: u64 = 20;

static MODE: AtomicU32 = AtomicU32::new(MODE_OFF);
static CONFIGURED: AtomicU32 = AtomicU32::new(MODE_OFF);
static INDEX: OnceLock<HashMap<u64, Option<PathBuf>>> = OnceLock::new();
static RECORDS: Mutex<Option<HashMap<u64, Record>>> = Mutex::new(None);
static MATCH_START_USED: AtomicU64 = AtomicU64::new(0);
static PLANNED: AtomicU64 = AtomicU64::new(0);
static MATCH_CAP: AtomicU32 = AtomicU32::new(0);
static GAME_FILES_SAID: AtomicU32 = AtomicU32::new(0);

struct Record {
    path: PathBuf,
    full: usize,
    path_index: u32,
    entry: usize,
    plans: [Option<Plan>; 3],
    registered: bool,
    served_len: usize,
}

struct Tables {
    file_paths: usize,
    dir_infos: usize,
    file_infos: usize,
    info_to_datas: usize,
    file_datas: usize,
    path_count: u32,
    dir_count: u32,
    file_info_count: u32,
    info_to_data_count: u32,
    file_data_count: u32,
}

unsafe fn read_u32(address: usize) -> u32 {
    core::ptr::read_volatile(address as *const u32)
}

unsafe fn read_usize(address: usize) -> usize {
    core::ptr::read_volatile(address as *const usize)
}

impl Tables {
    unsafe fn read() -> Option<Tables> {
        let arc = crate::arc_files::loaded_arc()?;
        let header = read_usize(arc + ARC_FS_HEADER);
        let pointers = [ARC_FILE_PATHS, ARC_DIR_INFOS, ARC_FILE_INFOS, ARC_INFO_TO_DATAS, ARC_FILE_DATAS]
            .map(|offset| read_usize(arc + offset));
        if header == 0 || pointers.contains(&0) {
            return None;
        }
        let count = |offset: usize| read_u32(header + offset);
        Some(Tables {
            file_paths: pointers[0],
            dir_infos: pointers[1],
            file_infos: pointers[2],
            info_to_datas: pointers[3],
            file_datas: pointers[4],
            path_count: count(HEADER_PATH_COUNT),
            dir_count: count(HEADER_FOLDER_COUNT),
            file_info_count: count(HEADER_FILE_INFO_COUNT) + count(HEADER_FILE_DATA_COUNT_2) + count(HEADER_EXTRA_COUNT),
            info_to_data_count: count(HEADER_SUB_INDEX_COUNT)
                + count(HEADER_FILE_DATA_COUNT_2)
                + count(HEADER_EXTRA_COUNT_2),
            file_data_count: count(HEADER_FILE_DATA_COUNT) + count(HEADER_FILE_DATA_COUNT_2) + count(HEADER_EXTRA_COUNT),
        })
    }

    unsafe fn file_data(&self, info_to_data: u32) -> Option<usize> {
        if info_to_data >= self.info_to_data_count {
            return None;
        }
        let data_index = read_u32(self.info_to_datas + info_to_data as usize * INFO_TO_DATA_SIZE + 4);
        (data_index < self.file_data_count).then(|| self.file_datas + data_index as usize * FILE_DATA_SIZE)
    }

    unsafe fn path_hash(&self, path_index: u32) -> Option<u64> {
        if path_index >= self.path_count {
            return None;
        }
        let entry = self.file_paths + path_index as usize * FILE_PATH_SIZE;
        let low = u64::from(read_u32(entry));
        let length = u64::from(core::ptr::read_volatile((entry + 4) as *const u8));
        Some((length << 32) | low)
    }
}

fn is_costume(name: &str) -> bool {
    name.len() >= 2 && name.starts_with('c') && name[1..].bytes().all(|byte| byte.is_ascii_digit())
}

fn folders(path: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| Some((entry.file_name().to_str()?.to_string(), entry.path())))
        .collect();
    out.sort();
    out
}

fn build_index() -> HashMap<u64, Option<PathBuf>> {
    let mut index: HashMap<u64, Option<PathBuf>> = HashMap::new();
    for (_, pack_path) in folders(Path::new(crate::mod_folders::MOD_ROOT)) {
        if !crate::mod_folders::enabled(&pack_path) {
            continue;
        }
        for (kind, kind_path) in folders(&pack_path.join("fighter")) {
            for (part, part_path) in folders(&kind_path.join("model")) {
                for (costume, costume_path) in folders(&part_path) {
                    if !is_costume(&costume) {
                        continue;
                    }
                    for (file, file_path) in folders(&costume_path) {
                        if !file.to_ascii_lowercase().ends_with(".nutexb") {
                            continue;
                        }
                        let relative = format!("fighter/{kind}/model/{part}/{costume}/{file}").to_ascii_lowercase();
                        let key = dionysus_core::hash::hash40(&relative);
                        index
                            .entry(key)
                            .and_modify(|found| *found = None)
                            .or_insert(Some(file_path));
                    }
                }
            }
        }
        index_stage(&pack_path.join("stage"), "stage", 0, &mut index);
    }
    index
}

fn index_stage(path: &Path, relative: &str, depth: usize, index: &mut HashMap<u64, Option<PathBuf>>) {
    if depth > STAGE_DEPTH_LIMIT {
        return;
    }
    for (name, child) in folders(path) {
        let child_relative = format!("{relative}/{name}");
        if child.is_dir() {
            index_stage(&child, &child_relative, depth + 1, index);
        } else if name.to_ascii_lowercase().ends_with(".nutexb") {
            let key = dionysus_core::hash::hash40(&child_relative.to_ascii_lowercase());
            index.entry(key).and_modify(|found| *found = None).or_insert(Some(child));
        }
    }
}

fn read_tail(path: &Path) -> Option<(usize, Vec<u8>)> {
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len() as usize;
    if length < TAIL {
        return None;
    }
    file.seek(SeekFrom::Start((length - TAIL) as u64)).ok()?;
    let mut tail = vec![0u8; TAIL];
    file.read_exact(&mut tail).ok()?;
    Some((length, tail))
}

fn label(path: &Path) -> String {
    let parts: Vec<String> = path.iter().filter_map(|part| part.to_str().map(str::to_string)).collect();
    let fighter = parts.iter().position(|part| part == "fighter");
    match fighter {
        Some(at) if at >= 1 && at + 4 < parts.len() => {
            format!("{} {} {}", parts[at - 1], parts[at + 1], parts[at + 4])
        }
        _ => path.display().to_string(),
    }
}

static SERVE_LOG: AtomicU32 = AtomicU32::new(0);

fn serve_note(hash: u64, length: usize, read: usize, outcome: &str) {
    if SERVE_LOG.fetch_add(1, Ordering::AcqRel) < 64 {
        crate::memory_watch::note(format!("[textures] could not serve {hash:#x} (buffer {length:#x}, file {read:#x}): {outcome}"));
    }
}

extern "C" fn serve(hash: u64, buffer: *mut u8, length: usize, out_size: &mut usize) -> bool {
    let (full, entry) = {
        let Ok(records) = RECORDS.lock() else {
            return false;
        };
        match records.as_ref().and_then(|records| records.get(&hash)) {
            Some(record) => (record.full, record.entry),
            None => {
                serve_note(hash, length, 0, "no record");
                return false;
            }
        }
    };
    let table = unsafe { read_u32(entry + FILE_DATA_DECOMP) } as usize;
    let mut data = vec![0u8; full.max(length)];
    let Some(read) = arcropolis_api::load_original_file(hash, data.as_mut_slice()) else {
        serve_note(hash, length, 0, "load_original_file failed");
        return false;
    };
    data.truncate(read);
    let out = if table >= data.len() {
        data
    } else {
        match CAPS.iter().filter_map(|&cap| trim(&data, cap)).find(|out| out.len() == table) {
            Some(out) => out,
            None => {
                crate::memory_watch::note(format!("[textures] could not trim {hash:#x} to {table:#x} bytes; the file is not what was planned"));
                return false;
            }
        }
    };
    if out.len() > length {
        serve_note(hash, length, read, "does not fit the callback buffer");
        return false;
    }
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), buffer, out.len()) };
    *out_size = out.len();
    true
}

pub(crate) unsafe fn before_directory(directory: u32) {
    let mode = MODE.load(Ordering::Acquire);
    if mode == MODE_OFF {
        return;
    }
    let Some(index) = INDEX.get() else {
        return;
    };
    let Some(tables) = Tables::read() else {
        return;
    };
    if directory >= tables.dir_count {
        return;
    }
    let dir = tables.dir_infos + directory as usize * DIR_INFO_SIZE;
    let start = read_u32(dir + DIR_FILE_START);
    let count = read_u32(dir + DIR_FILE_COUNT);
    if count == 0 || count > DIRECTORY_FILE_LIMIT {
        return;
    }
    let mut needed = 0u64;
    let mut found: Vec<(u64, PathBuf, u32, usize, usize)> = Vec::new();
    for info_index in start..start.saturating_add(count) {
        if info_index >= tables.file_info_count {
            break;
        }
        let info = tables.file_infos + info_index as usize * FILE_INFO_SIZE;
        let path_index = read_u32(info);
        let flags = read_u32(info + 12);
        let Some(entry) = tables.file_data(read_u32(info + 8)) else {
            continue;
        };
        let size = read_u32(entry + FILE_DATA_DECOMP) as usize;
        needed += size as u64;
        if flags & (INFO_REDIRECT | INFO_REGIONAL | INFO_LOCALIZED) != 0 {
            continue;
        }
        let Some(hash) = tables.path_hash(path_index) else {
            continue;
        };
        if let Some(Some(path)) = index.get(&hash) {
            let comp = read_u32(entry + FILE_DATA_COMP);
            let data_flags = read_u32(entry + FILE_DATA_FLAGS);
            if data_flags & DATA_COMPRESSED != 0 || comp > ADDED_FILE_BASE_LIMIT {
                if GAME_FILES_SAID.fetch_add(1, Ordering::AcqRel) == 0 {
                    crate::memory_watch::note(format!(
                        "[textures] {} is left at full size: it replaces a game file, and the game fills its buffer with the original first",
                        label(path)
                    ));
                }
                continue;
            }
            found.push((hash, path.clone(), path_index, entry, size));
        }
    }
    if found.is_empty() {
        return;
    }
    let (used, total) = crate::memory_watch::snapshot();
    let projected = used.max(MATCH_START_USED.load(Ordering::Acquire) + PLANNED.load(Ordering::Acquire));
    let free = total.saturating_sub(projected);
    let mut writes: Vec<(u64, usize, usize, usize)> = Vec::new();
    let mut registers: Vec<(u64, usize)> = Vec::new();
    let mut cap = None;
    let mut first = None;
    {
        let Ok(mut guard) = RECORDS.lock() else {
            return;
        };
        let records = guard.get_or_insert_with(HashMap::new);
        let mut candidates: Vec<u64> = Vec::new();
        for (hash, path, path_index, entry, size) in found {
            if !records.contains_key(&hash) {
                let Some((full, tail)) = read_tail(&path) else {
                    continue;
                };
                let plans = CAPS.map(|cap| plan(&tail, full, cap).ok().flatten());
                records.insert(hash, Record { path, full, path_index, entry, plans, registered: false, served_len: full });
            }
            let Some(record) = records.get_mut(&hash) else {
                continue;
            };
            record.entry = entry;
            record.path_index = path_index;
            if record.plans.iter().all(Option::is_none)
                || size != record.served_len
                || crate::arc_files::has_record(path_index)
            {
                continue;
            }
            candidates.push(hash);
        }
        if candidates.is_empty() {
            return;
        }
        let savings = [0usize, 1, 2].map(|slot| {
            candidates
                .iter()
                .map(|hash| {
                    let record = &records[hash];
                    record.plans[slot].map_or(0, |plan| (record.full - plan.file_len()) as u64)
                })
                .sum::<u64>()
        });
        let level = match MATCH_CAP.load(Ordering::Acquire) {
            0 => None,
            cap => Some(cap),
        };
        cap = if mode == MODE_ALWAYS {
            Some(CAPS[0])
        } else {
            stricter(level, choose_cap(free, needed, savings, RESERVE))
        };
        let cap_slot = cap.and_then(|cap| CAPS.iter().position(|&known| known == cap));
        for hash in &candidates {
            let record = &records[hash];
            let target = cap_slot
                .and_then(|slot| record.plans[slot].or(record.plans[0]))
                .map_or(record.full, |plan| plan.file_len());
            if target == record.served_len || target < read_u32(record.entry + FILE_DATA_COMP) as usize {
                continue;
            }
            if !record.registered {
                registers.push((*hash, record.full));
            }
            writes.push((*hash, record.entry, record.served_len, target));
            first.get_or_insert_with(|| label(&record.path));
        }
    }
    if writes.is_empty() {
        PLANNED.fetch_add(needed, Ordering::AcqRel);
        return;
    }
    for (hash, full) in &registers {
        arcropolis_api::register_callback(*hash, *full, serve);
    }
    let (mut before, mut after) = (0u64, 0u64);
    if let Ok(mut guard) = RECORDS.lock() {
        let records = guard.get_or_insert_with(HashMap::new);
        for (hash, entry, old, target) in &writes {
            core::ptr::write_volatile((entry + FILE_DATA_DECOMP) as *mut u32, *target as u32);
            if let Some(record) = records.get_mut(hash) {
                record.registered = true;
                record.served_len = *target;
            }
            before += *old as u64;
            after += *target as u64;
        }
    }
    PLANNED.fetch_add((needed + after).saturating_sub(before), Ordering::AcqRel);
    let what = match cap {
        Some(cap) => format!("at most {cap} px"),
        None => "full size again".to_string(),
    };
    crate::memory_watch::note(format!(
        "[textures] {}: {} textures {what}, {} -> {} MiB ({} MiB free, this folder {} MiB)",
        first.unwrap_or_default(),
        writes.len(),
        mib(before),
        mib(after),
        mib(free),
        mib(needed)
    ));
}

fn wait_for_index() {
    if CONFIGURED.load(Ordering::Acquire) == MODE_OFF || INDEX.get().is_some() {
        return;
    }
    let start = Instant::now();
    while INDEX.get().is_none() && start.elapsed() < Duration::from_millis(INDEX_WAIT_LIMIT_MS) {
        std::thread::sleep(Duration::from_millis(INDEX_WAIT_STEP_MS));
    }
    crate::memory_watch::note(format!(
        "[textures] the match started loading before the texture list was ready; waited {} ms{}",
        start.elapsed().as_millis(),
        if INDEX.get().is_some() { "" } else { " and it is still not ready, so textures load at full size" }
    ));
}

pub(crate) fn match_loading() {
    wait_for_index();
    let (used, total) = crate::memory_watch::snapshot();
    MATCH_START_USED.store(used, Ordering::Release);
    PLANNED.store(0, Ordering::Release);
    let players = crate::menu_battle::player_count();
    let level = match_cap(total.saturating_sub(used), players);
    MATCH_CAP.store(level.unwrap_or(0), Ordering::Release);
    if MODE.load(Ordering::Acquire) == MODE_WHEN_NEEDED {
        if let Some(cap) = level {
            crate::memory_watch::note(format!(
                "[textures] {} MiB free as a {players}-player match loads: pack textures load at most {cap} px",
                mib(total.saturating_sub(used))
            ));
        }
    }
}

pub(crate) fn match_unloaded() {
    let Ok(mut guard) = RECORDS.lock() else {
        return;
    };
    let Some(records) = guard.as_mut() else {
        return;
    };
    let mut restored = 0usize;
    for record in records.values_mut() {
        if record.served_len == record.full || unsafe { crate::arc_files::has_record(record.path_index) } {
            continue;
        }
        unsafe { core::ptr::write_volatile((record.entry + FILE_DATA_DECOMP) as *mut u32, record.full as u32) };
        record.served_len = record.full;
        restored += 1;
    }
    if restored > 0 {
        crate::memory_watch::note(format!("[textures] {restored} trimmed textures back to full size for the next match"));
    }
}

pub fn install(budget: TextureBudget) {
    let mode = match budget {
        TextureBudget::Off => MODE_OFF,
        TextureBudget::WhenNeeded => MODE_WHEN_NEEDED,
        TextureBudget::Always => MODE_ALWAYS,
    };
    if mode == MODE_OFF {
        crate::memory_watch::note(format!("[textures] off: fighter textures load at full size"));
        return;
    }
    CONFIGURED.store(mode, Ordering::Release);
    let spawned = std::thread::Builder::new().name("dionysus_textures".to_string()).spawn(move || {
        let start = Instant::now();
        let index = build_index();
        let usable = index.values().filter(|path| path.is_some()).count();
        let shared = index.len() - usable;
        MODE.store(mode, Ordering::Release);
        let _ = INDEX.set(index);
        crate::memory_watch::note(format!(
            "[textures] {}: {usable} pack fighter textures indexed in {} ms ({shared} shipped by two packs, left alone)",
            if mode == MODE_ALWAYS { "always on" } else { "on when a match needs the room" },
            start.elapsed().as_millis()
        ));
    });
    if let Err(error) = spawned {
        crate::memory_watch::note(format!("[textures] REFUSED: the index thread did not start ({error})"));
    }
}
