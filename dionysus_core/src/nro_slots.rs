pub const TOO_MANY_NROS: u32 = 0xe16;
pub const INVALID_CURRENT_MEMORY: u32 = 0xd401;
pub const PAGE: u64 = 0x1000;
pub const GUARD: u64 = 4 * PAGE;
pub const PLACEMENT_TRIES: usize = 512;
pub const MEMORY_FREE: u32 = 0;
pub const HEADER_SIZE: usize = 0x40;

const NRO_MAGIC: &[u8; 4] = b"NRO0";
const ALIGNED_HEADER: u32 = 1;
const ADRP_MASK: u32 = 0x9f00_0000;
const ADRP: u32 = 0x9000_0000;
const LDR_X_MASK: u32 = 0xffc0_0000;
const LDR_X: u32 = 0xf940_0000;
const BLR_MASK: u32 = 0xffff_fc1f;
const BLR: u32 = 0xd63f_0000;
const CALL_REACH: usize = 12;
const NAME_LIMIT: usize = 0x200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionCall {
    pub session: usize,
    pub slot: usize,
    pub call: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    ReadExecute,
    ReadWrite,
}

impl Access {
    pub fn permission(self) -> u32 {
        match self {
            Access::Read => 1,
            Access::ReadExecute => 5,
            Access::ReadWrite => 3,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Access::Read => "read-only",
            Access::ReadExecute => "code",
            Access::ReadWrite => "read-write",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub offset: u64,
    pub size: u64,
    pub access: Access,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: u64,
    pub size: u64,
}

impl Range {
    pub fn end(self) -> u64 {
        self.start.saturating_add(self.size)
    }

    fn overlaps(self, start: u64, end: u64) -> bool {
        self.size != 0 && self.start < end && start < self.end()
    }
}

fn destination(word: u32) -> u32 {
    word & 0x1f
}

fn load(word: u32) -> Option<(u32, u32, usize)> {
    (word & LDR_X_MASK == LDR_X).then(|| {
        (
            word & 0x1f,
            (word >> 5) & 0x1f,
            ((word >> 10) & 0xfff) as usize * 8,
        )
    })
}

pub fn adrp_target(address: usize, word: u32) -> Option<(u32, usize)> {
    if word & ADRP_MASK != ADRP {
        return None;
    }
    let low = (word >> 29) & 3;
    let high = (word >> 5) & 0x7ffff;
    let pages = (((high << 2) | low) as i64) << 43 >> 43;
    let target = (address as i64 & !0xfff) + (pages << 12);
    (target >= 0).then_some((word & 0x1f, target as usize))
}

fn virtual_call(start: usize, words: &[u32], from: usize) -> Option<(usize, usize)> {
    let end = (from + CALL_REACH).min(words.len());
    let mut table = None;
    let mut function = None;
    for index in from..end {
        let word = words[index];
        match (table, function) {
            (None, _) => match load(word) {
                Some((target, 0, 0)) if target != 0 => table = Some(target),
                _ if destination(word) == 0 => return None,
                _ => {}
            },
            (Some(table_register), None) => match load(word) {
                Some((target, base, offset)) if base == table_register && target != 0 => {
                    function = Some((target, offset))
                }
                _ if destination(word) == 0 || destination(word) == table_register => return None,
                _ => {}
            },
            (Some(_), Some((function_register, offset))) => {
                if word & BLR_MASK == BLR && (word >> 5) & 0x1f == function_register {
                    return Some((offset, start + index * 4));
                }
                if destination(word) == 0 || destination(word) == function_register {
                    return None;
                }
            }
        }
    }
    None
}

pub fn session_call(start: usize, words: &[u32]) -> Option<SessionCall> {
    for index in 0..words.len().saturating_sub(1) {
        let Some((page_register, page)) = adrp_target(start + index * 4, words[index]) else {
            continue;
        };
        let Some((0, base, offset)) = load(words[index + 1]) else {
            continue;
        };
        if base != page_register {
            continue;
        }
        if let Some((slot, call)) = virtual_call(start, words, index + 2) {
            return Some(SessionCall {
                session: page + offset,
                slot,
                call,
            });
        }
    }
    None
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

pub fn layout(header: &[u8], nro_size: u64, bss_size: u64) -> Result<Vec<Segment>, String> {
    if header.len() < HEADER_SIZE {
        return Err("the header is cut short".to_string());
    }
    if &header[0x10..0x14] != NRO_MAGIC {
        return Err("it has no NRO0 magic".to_string());
    }
    let size = word(header, 0x18) as u64;
    let flags = word(header, 0x1c);
    let [text_offset, text_size, ro_offset, ro_size, rw_offset, rw_size] =
        [0x20, 0x24, 0x28, 0x2c, 0x30, 0x34].map(|at| word(header, at) as u64);
    if size != nro_size {
        return Err(format!("its header says {size:#x} bytes, but {nro_size:#x} were given"));
    }
    if [nro_size, bss_size, text_size, ro_offset, ro_size, rw_offset, rw_size]
        .iter()
        .any(|value| value % PAGE != 0)
    {
        return Err("a segment is not page aligned".to_string());
    }
    if text_offset != 0
        || ro_offset != text_size
        || rw_offset != ro_offset + ro_size
        || rw_offset + rw_size != nro_size
    {
        return Err("its segments do not follow each other".to_string());
    }
    let aligned = flags & ALIGNED_HEADER != 0;
    let code_start = if aligned { PAGE } else { 0 };
    if text_size <= code_start {
        return Err("it has no code".to_string());
    }
    let mut segments = Vec::new();
    if aligned {
        segments.push(Segment { offset: 0, size: PAGE, access: Access::Read });
    }
    segments.push(Segment {
        offset: code_start,
        size: text_size - code_start,
        access: Access::ReadExecute,
    });
    if ro_size > 0 {
        segments.push(Segment { offset: ro_offset, size: ro_size, access: Access::Read });
    }
    if rw_size + bss_size > 0 {
        segments.push(Segment {
            offset: rw_offset,
            size: rw_size + bss_size,
            access: Access::ReadWrite,
        });
    }
    Ok(segments)
}

pub fn module_name(image: &[u8]) -> Option<String> {
    if image.len() < HEADER_SIZE || &image[0x10..0x14] != NRO_MAGIC {
        return None;
    }
    let ro = word(image, 0x28) as usize;
    let length = word(image.get(ro..ro + 8)?, 4) as usize;
    if length == 0 || length > NAME_LIMIT {
        return None;
    }
    let bytes = image.get(ro + 8..ro + 8 + length)?;
    let bytes = bytes.split(|byte| *byte == 0).next()?;
    let text = core::str::from_utf8(bytes).ok()?;
    let text = text.rsplit(|c: char| c == '/' || c == '\\').next().unwrap_or(text);
    (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.to_string())
}

pub fn candidate(aslr: Range, forbidden: &[Range], size: u64, random: u64) -> Option<u64> {
    if size == 0 || size % PAGE != 0 {
        return None;
    }
    let first = aslr.start.checked_add(GUARD + PAGE - 1)? / PAGE;
    let last = aslr.end().checked_sub(size.checked_add(GUARD)?)? / PAGE;
    if first > last {
        return None;
    }
    let target = (first + random % (last - first + 1)) * PAGE;
    if forbidden.iter().any(|range| range.overlaps(target, target + size)) {
        return None;
    }
    Some(target)
}

pub fn fits(block: Range, state: u32, target: u64, size: u64) -> bool {
    state == MEMORY_FREE
        && target >= GUARD
        && block.start <= target - GUARD
        && target.saturating_add(size).saturating_add(GUARD) <= block.end()
}

pub fn next_random(state: u64) -> u64 {
    let mut value = state | 1;
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOAD_MODULE_INTERNAL: usize = 0x347460;
    const LOAD_MODULE_INTERNAL_WORDS: [u32; 36] = [
        0xd101c3ff, 0xf9000bfb, 0xa90267fa, 0xa9035ff8, 0xa90457f6, 0xa9054ff4, 0xa9067bfd,
        0x910183fd, 0xb9401028, 0x528a49c9, 0x72a609e9, 0x6b09011f, 0x540004e1, 0xb9401838,
        0xb940383a, 0xaa0203f4, 0xaa0003f3, 0x32010be0, 0x321903e2, 0x2a0503f7, 0x2a0403f6,
        0xaa0303f9, 0xaa0103f5, 0xf9000fff, 0x94010935, 0xb0004c28, 0xf9464d00, 0xf9400008,
        0xf9401108, 0x910063e1, 0xaa1f03e2, 0xaa1503e3, 0xaa1803e4, 0xaa1403e5, 0xaa1903e6,
        0xd63f0100,
    ];
    const UNLOAD_MODULE_CALL: usize = 0x3479e0;
    const UNLOAD_MODULE_CALL_WORDS: [u32; 8] = [
        0xb0004c28, 0xf9464d00, 0xf9400268, 0xf9401102, 0xf9400008, 0xf9401508, 0xaa1f03e1,
        0xd63f0100,
    ];

    fn header(flags: u32, text: u32, ro: u32, rw: u32, bss: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x80];
        bytes[0x10..0x14].copy_from_slice(NRO_MAGIC);
        for (at, value) in [
            (0x18, text + ro + rw),
            (0x1c, flags),
            (0x20, 0),
            (0x24, text),
            (0x28, text),
            (0x2c, ro),
            (0x30, text + ro),
            (0x34, rw),
            (0x38, bss),
        ] {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn the_13_0_5_sdk_maps_through_session_slot_0x20() {
        let found = session_call(LOAD_MODULE_INTERNAL, &LOAD_MODULE_INTERNAL_WORDS).unwrap();
        assert_eq!(found, SessionCall { session: 0xcccc98, slot: 0x20, call: 0x3474ec });
    }

    #[test]
    fn the_13_0_5_sdk_unmaps_through_session_slot_0x28() {
        let found = session_call(UNLOAD_MODULE_CALL, &UNLOAD_MODULE_CALL_WORDS).unwrap();
        assert_eq!(found, SessionCall { session: 0xcccc98, slot: 0x28, call: 0x3479fc });
    }

    #[test]
    fn a_call_that_reloads_x0_on_the_way_is_not_taken() {
        let mut words = UNLOAD_MODULE_CALL_WORDS;
        words[2] = 0xf9400260;
        assert_eq!(session_call(UNLOAD_MODULE_CALL, &words), None);
        let mut words = UNLOAD_MODULE_CALL_WORDS;
        words[6] = 0xaa1f03e8;
        assert_eq!(session_call(UNLOAD_MODULE_CALL, &words), None);
    }

    #[test]
    fn adrp_reaches_backwards_too() {
        assert_eq!(adrp_target(0x347000, 0xb0004c28), Some((8, 0xccc000)));
        assert_eq!(adrp_target(0x10_0000, 0xf0ff_fff0), Some((16, 0x0f_f000)));
        assert_eq!(adrp_target(0x10_0000, 0x90ff_fff0), Some((16, 0x0f_c000)));
        assert_eq!(adrp_target(0x1000, 0xf940_0000), None);
    }

    #[test]
    fn a_plain_nro_gets_code_then_read_only_then_read_write() {
        let bytes = header(0, 0x3000, 0x2000, 0x1000, 0x2000);
        assert_eq!(
            layout(&bytes, 0x6000, 0x2000).unwrap(),
            vec![
                Segment { offset: 0, size: 0x3000, access: Access::ReadExecute },
                Segment { offset: 0x3000, size: 0x2000, access: Access::Read },
                Segment { offset: 0x5000, size: 0x3000, access: Access::ReadWrite },
            ]
        );
    }

    #[test]
    fn an_aligned_header_keeps_its_first_page_read_only() {
        let bytes = header(1, 0x3000, 0x1000, 0x1000, 0);
        let segments = layout(&bytes, 0x5000, 0).unwrap();
        assert_eq!(segments[0], Segment { offset: 0, size: 0x1000, access: Access::Read });
        assert_eq!(segments[1], Segment { offset: 0x1000, size: 0x2000, access: Access::ReadExecute });
        assert_eq!(segments.len(), 4);
    }

    #[test]
    fn a_broken_header_is_refused() {
        let bytes = header(0, 0x3000, 0x2000, 0x1000, 0);
        assert!(layout(&bytes, 0x7000, 0).unwrap_err().contains("0x6000"));
        assert!(layout(&bytes, 0x6000, 0x800).unwrap_err().contains("page aligned"));
        let mut gap = bytes.clone();
        gap[0x30..0x34].copy_from_slice(&0x6000u32.to_le_bytes());
        assert!(layout(&gap, 0x6000, 0).is_err());
        let mut magic = bytes.clone();
        magic[0x10] = b'X';
        assert!(layout(&magic, 0x6000, 0).unwrap_err().contains("magic"));
        assert!(layout(&bytes[..0x20], 0x6000, 0).is_err());
        assert!(layout(&header(1, 0x1000, 0x1000, 0x1000, 0), 0x3000, 0).is_err());
    }

    #[test]
    fn the_module_name_is_read_from_the_start_of_rodata() {
        let mut bytes = header(0, 0x1000, 0x1000, 0x1000, 0);
        bytes.resize(0x3000, 0);
        bytes[0x1004..0x1008].copy_from_slice(&26u32.to_le_bytes());
        bytes[0x1008..0x1022].copy_from_slice(b"C:\\packs\\lea\\src\\lib.rs\0\0\0");
        assert_eq!(module_name(&bytes).as_deref(), Some("lib.rs"));
        bytes[0x1004..0x1008].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(module_name(&bytes), None);
        bytes[0x1004..0x1008].copy_from_slice(&0x10_0000u32.to_le_bytes());
        assert_eq!(module_name(&bytes), None);
    }

    #[test]
    fn a_candidate_stays_inside_the_window_and_out_of_the_heap() {
        let aslr = Range { start: 0x800_0000, size: 0x10_0000 };
        let heap = Range { start: 0x804_0000, size: 0x8_0000 };
        let size = 0x2_0000;
        let mut random = 7;
        for _ in 0..2000 {
            random = next_random(random);
            if let Some(target) = candidate(aslr, &[heap], size, random) {
                assert_eq!(target % PAGE, 0);
                assert!(target >= aslr.start + GUARD);
                assert!(target + size + GUARD <= aslr.end());
                assert!(target + size <= heap.start || target >= heap.end());
            }
        }
        assert_eq!(candidate(aslr, &[], 0x10_0000, 1), None);
        assert_eq!(candidate(aslr, &[], 0, 1), None);
        assert_eq!(candidate(aslr, &[], 0x1800, 1), None);
        assert_eq!(
            candidate(Range { start: 0x800_0000, size: 0x2_0000 + 2 * GUARD }, &[], size, 99),
            Some(0x800_0000 + GUARD)
        );
    }

    #[test]
    fn a_free_block_must_hold_the_guards_too() {
        let block = Range { start: 0x1000_0000, size: 0x10_0000 };
        assert!(fits(block, MEMORY_FREE, 0x1000_0000 + GUARD, 0x10_0000 - 2 * GUARD));
        assert!(!fits(block, MEMORY_FREE, 0x1000_0000 + GUARD - PAGE, 0x1000));
        assert!(!fits(block, MEMORY_FREE, 0x1000_0000 + GUARD, 0x10_0000 - GUARD));
        assert!(!fits(block, 3, 0x1000_8000, 0x1000));
    }

    #[test]
    fn the_random_walk_never_sticks() {
        let mut value = 0;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            value = next_random(value);
            assert!(seen.insert(value));
        }
    }
}
