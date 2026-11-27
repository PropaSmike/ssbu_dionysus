pub const TAIL: usize = 0xb0;
pub const FOOTER: usize = 0x70;
pub const TABLE: usize = 0x40;
pub const CAPS: [u32; 3] = [1024, 512, 256];
pub const RESERVE: u64 = 512 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Footer {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub format: u16,
    pub mips: u32,
    pub layers: u32,
    pub size: u32,
    pub table: [u32; 16],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub dropped: u32,
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    pub keep_from: usize,
    pub data_len: usize,
}

impl Plan {
    pub fn file_len(&self) -> usize {
        self.data_len + TAIL
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mip {
    blocks_wide: u32,
    block_rows: u32,
    block_height: u32,
    size: usize,
}

fn block_shape(format: u16) -> Option<(u32, u32, u32)> {
    Some(match format {
        0x0100 => (1, 1, 1),
        0x0400 | 0x0405 | 0x0450 | 0x0455 => (1, 1, 4),
        0x0434 => (1, 1, 16),
        0x0480 | 0x0485 | 0x0180 | 0x0185 => (4, 4, 8),
        0x0490 | 0x0495 | 0x04a0 | 0x04a5 | 0x0280 | 0x0285 | 0x04d7 | 0x04d8 | 0x04e0 | 0x04e5 => (4, 4, 16),
        _ => return None,
    })
}

fn div_up(value: u32, by: u32) -> u32 {
    value.div_ceil(by)
}

fn block_height_mip0(rows: u32) -> u32 {
    let scaled = rows + rows / 2;
    match scaled {
        128.. => 16,
        64.. => 8,
        32.. => 4,
        16.. => 2,
        _ => 1,
    }
}

fn block_height_mip(rows: u32, mip0: u32) -> u32 {
    let mut height = mip0;
    while height > 1 && rows <= (height / 2) * 8 {
        height /= 2;
    }
    height
}

fn mip_layout(width: u32, height: u32, mips: u32, format: u16) -> Option<Vec<Mip>> {
    let (block_width, block_height, bytes) = block_shape(format)?;
    let mip0 = block_height_mip0(div_up(height, block_height));
    let mut out = Vec::with_capacity(mips as usize);
    for mip in 0..mips {
        let blocks_wide = div_up((width >> mip).max(1), block_width);
        let block_rows = div_up((height >> mip).max(1), block_height);
        let gob_height = block_height_mip(block_rows, mip0);
        let gob_columns = div_up(blocks_wide * bytes, 64) as usize;
        let size = gob_columns * 512 * div_up(block_rows, 8 * gob_height) as usize * gob_height as usize;
        out.push(Mip { blocks_wide, block_rows, block_height: gob_height, size });
    }
    Some(out)
}

fn linear_sizes(width: u32, height: u32, mips: u32, format: u16) -> Option<Vec<u32>> {
    let (block_width, block_height, bytes) = block_shape(format)?;
    Some(
        (0..mips)
            .map(|mip| {
                div_up((width >> mip).max(1), block_width) * div_up((height >> mip).max(1), block_height) * bytes
            })
            .collect(),
    )
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

pub fn read_footer(tail: &[u8]) -> Result<Footer, &'static str> {
    if tail.len() != TAIL {
        return Err("the tail is not 0xb0 bytes");
    }
    let footer = &tail[TABLE..];
    if &footer[..4] != b" XNT" || &footer[0x68..0x6c] != b" XET" {
        return Err("not a nutexb footer");
    }
    let mut table = [0u32; 16];
    for (index, entry) in table.iter_mut().enumerate() {
        *entry = word(tail, index * 4);
    }
    Ok(Footer {
        width: word(footer, 0x44),
        height: word(footer, 0x48),
        depth: word(footer, 0x4c),
        format: u16::from_le_bytes([footer[0x50], footer[0x51]]),
        mips: word(footer, 0x58),
        layers: word(footer, 0x60),
        size: word(footer, 0x64),
        table,
    })
}

pub fn plan(tail: &[u8], file_len: usize, cap: u32) -> Result<Option<Plan>, &'static str> {
    let footer = read_footer(tail)?;
    if footer.layers != 1 || footer.depth != 1 {
        return Err("more than one layer");
    }
    if footer.mips == 0 || footer.mips > 16 {
        return Err("mip count out of range");
    }
    if file_len != footer.size as usize + TAIL {
        return Err("the size fields do not add up");
    }
    let linear = linear_sizes(footer.width, footer.height, footer.mips, footer.format).ok_or("format not handled")?;
    if linear[..] != footer.table[..footer.mips as usize] || footer.table[footer.mips as usize..].iter().any(|&entry| entry != 0) {
        return Err("the mip table does not match the size");
    }
    let old = mip_layout(footer.width, footer.height, footer.mips, footer.format).ok_or("format not handled")?;
    if old.iter().map(|mip| mip.size).sum::<usize>() != footer.size as usize {
        return Err("the data does not match the size");
    }
    let mut dropped = 0u32;
    while (footer.width >> dropped).max(footer.height >> dropped) > cap {
        dropped += 1;
    }
    if dropped == 0 || footer.mips <= dropped {
        return Ok(None);
    }
    let (width, height, mips) = ((footer.width >> dropped).max(1), (footer.height >> dropped).max(1), footer.mips - dropped);
    let new = mip_layout(width, height, mips, footer.format).ok_or("format not handled")?;
    if new[..] != old[dropped as usize..] {
        return Ok(None);
    }
    Ok(Some(Plan {
        dropped,
        width,
        height,
        mips,
        keep_from: old[..dropped as usize].iter().map(|mip| mip.size).sum(),
        data_len: new.iter().map(|mip| mip.size).sum(),
    }))
}

pub fn trim(raw: &[u8], cap: u32) -> Option<Vec<u8>> {
    let tail = raw.get(raw.len().checked_sub(TAIL)?..)?;
    let plan = plan(tail, raw.len(), cap).ok()??;
    let footer = read_footer(tail).ok()?;
    let mut out = Vec::with_capacity(plan.file_len());
    out.extend_from_slice(raw.get(plan.keep_from..plan.keep_from + plan.data_len)?);
    let linear = linear_sizes(plan.width, plan.height, plan.mips, footer.format)?;
    for index in 0..16 {
        out.extend_from_slice(&linear.get(index).copied().unwrap_or(0).to_le_bytes());
    }
    let mut new_footer = tail[TABLE..].to_vec();
    new_footer[0x44..0x48].copy_from_slice(&plan.width.to_le_bytes());
    new_footer[0x48..0x4c].copy_from_slice(&plan.height.to_le_bytes());
    new_footer[0x58..0x5c].copy_from_slice(&plan.mips.to_le_bytes());
    new_footer[0x64..0x68].copy_from_slice(&(plan.data_len as u32).to_le_bytes());
    out.extend_from_slice(&new_footer);
    (out.len() == plan.file_len()).then_some(out)
}

pub fn match_cap(free_at_start: u64, players: usize) -> Option<u32> {
    let players = players.clamp(1, 8) as u64;
    let needs = |base: u64, per_player: u64| (base + per_player * players) << 20;
    if free_at_start >= needs(600, 250) {
        None
    } else if free_at_start >= needs(500, 150) {
        Some(CAPS[0])
    } else if free_at_start >= needs(400, 80) {
        Some(CAPS[1])
    } else {
        Some(CAPS[2])
    }
}

pub fn stricter(first: Option<u32>, second: Option<u32>) -> Option<u32> {
    match (first, second) {
        (Some(first), Some(second)) => Some(first.min(second)),
        (first, None) => first,
        (None, second) => second,
    }
}

pub fn choose_cap(free: u64, needed: u64, savings: [u64; 3], reserve: u64) -> Option<u32> {
    if free.saturating_sub(needed) >= reserve {
        return None;
    }
    for (index, cap) in CAPS.iter().enumerate() {
        if free.saturating_sub(needed.saturating_sub(savings[index])) >= reserve {
            return Some(*cap);
        }
    }
    Some(CAPS[CAPS.len() - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture(width: u32, height: u32, mips: u32, format: u16) -> Vec<u8> {
        let layout = mip_layout(width, height, mips, format).unwrap();
        let linear = linear_sizes(width, height, mips, format).unwrap();
        let size: usize = layout.iter().map(|mip| mip.size).sum();
        let mut out: Vec<u8> = (0..size).map(|index| (index * 7 % 251) as u8).collect();
        for index in 0..16 {
            out.extend_from_slice(&linear.get(index).copied().unwrap_or(0).to_le_bytes());
        }
        let mut footer = vec![0u8; FOOTER];
        footer[..4].copy_from_slice(b" XNT");
        footer[4..12].copy_from_slice(b"def_test");
        footer[0x44..0x48].copy_from_slice(&width.to_le_bytes());
        footer[0x48..0x4c].copy_from_slice(&height.to_le_bytes());
        footer[0x4c..0x50].copy_from_slice(&1u32.to_le_bytes());
        footer[0x50..0x52].copy_from_slice(&format.to_le_bytes());
        footer[0x58..0x5c].copy_from_slice(&mips.to_le_bytes());
        footer[0x5c..0x60].copy_from_slice(&0x1000u32.to_le_bytes());
        footer[0x60..0x64].copy_from_slice(&1u32.to_le_bytes());
        footer[0x64..0x68].copy_from_slice(&(size as u32).to_le_bytes());
        footer[0x68..0x6c].copy_from_slice(b" XET");
        footer[0x6c..0x70].copy_from_slice(&[1, 0, 2, 0]);
        out.extend_from_slice(&footer);
        out
    }

    #[test]
    fn the_4096_bc7_chain_is_the_size_geralt_ships() {
        let sizes: usize = mip_layout(4096, 4096, 13, 0x04e5).unwrap().iter().map(|mip| mip.size).sum();
        assert_eq!(sizes, 22_371_840);
        assert_eq!(linear_sizes(2048, 2048, 13, 0x04e0).unwrap()[0], 4_194_304);
    }

    #[test]
    fn a_2048_texture_capped_at_1024_keeps_its_own_smaller_mips() {
        let raw = texture(2048, 2048, 12, 0x04e0);
        let plan = plan(&raw[raw.len() - TAIL..], raw.len(), 1024).unwrap().unwrap();
        assert_eq!((plan.dropped, plan.width, plan.height, plan.mips), (1, 1024, 1024, 11));
        let out = trim(&raw, 1024).unwrap();
        assert_eq!(out.len(), plan.file_len());
        assert_eq!(&out[..plan.data_len], &raw[plan.keep_from..plan.keep_from + plan.data_len]);
        let again = plan_of(&out, 1024);
        assert_eq!(again, None);
        let footer = read_footer(&out[out.len() - TAIL..]).unwrap();
        assert_eq!((footer.width, footer.height, footer.mips, footer.size as usize), (1024, 1024, 11, plan.data_len));
    }

    fn plan_of(raw: &[u8], cap: u32) -> Option<Plan> {
        plan(&raw[raw.len() - TAIL..], raw.len(), cap).unwrap()
    }

    #[test]
    fn a_texture_within_the_cap_or_without_mips_is_left_alone() {
        assert_eq!(plan_of(&texture(1024, 1024, 11, 0x04e0), 1024), None);
        assert_eq!(plan_of(&texture(2048, 2048, 1, 0x04e0), 1024), None);
        assert!(trim(&texture(2048, 2048, 1, 0x04e0), 1024).is_none());
    }

    #[test]
    fn a_header_that_disagrees_with_the_data_is_refused() {
        let mut raw = texture(2048, 2048, 12, 0x04e0);
        let at = raw.len() - FOOTER + 0x44;
        raw[at..at + 4].copy_from_slice(&1024u32.to_le_bytes());
        assert!(plan(&raw[raw.len() - TAIL..], raw.len(), 1024).is_err());
        assert!(trim(&raw, 1024).is_none());
    }

    #[test]
    fn wide_and_non_square_textures_follow_the_same_rules() {
        let raw = texture(4096, 1024, 13, 0x04e5);
        let plan = plan_of(&raw, 1024).unwrap();
        assert_eq!((plan.width, plan.height, plan.mips), (1024, 256, 11));
        assert!(trim(&raw, 512).is_some());
    }

    #[test]
    fn the_cap_is_the_mildest_that_keeps_the_reserve_free() {
        let mib = |value: u64| value << 20;
        let savings = [mib(200), mib(300), mib(350)];
        assert_eq!(choose_cap(mib(1000), mib(400), savings, mib(384)), None);
        assert_eq!(choose_cap(mib(800), mib(600), savings, mib(384)), Some(1024));
        assert_eq!(choose_cap(mib(700), mib(600), savings, mib(384)), Some(512));
        assert_eq!(choose_cap(mib(650), mib(600), savings, mib(384)), Some(256));
        assert_eq!(choose_cap(mib(100), mib(600), savings, mib(384)), Some(256));
    }

    #[test]
    fn the_match_level_follows_free_memory_at_match_start() {
        let mib = |value: u64| value << 20;
        assert_eq!(match_cap(mib(2500), 4), None);
        assert_eq!(match_cap(mib(1600), 4), None);
        assert_eq!(match_cap(mib(1300), 4), Some(1024));
        assert_eq!(match_cap(mib(898), 4), Some(512));
        assert_eq!(match_cap(mib(900), 8), Some(256));
        assert_eq!(match_cap(mib(900), 6), Some(512));
        assert_eq!(match_cap(mib(1700), 8), Some(1024));
        assert_eq!(match_cap(mib(2600), 8), None);
        assert_eq!(match_cap(mib(900), 2), Some(1024));
        assert_eq!(stricter(Some(1024), Some(512)), Some(512));
        assert_eq!(stricter(None, Some(1024)), Some(1024));
        assert_eq!(stricter(Some(1024), None), Some(1024));
        assert_eq!(stricter(None, None), None);
    }

    #[test]
    #[ignore]
    fn matches_every_texture_the_offline_tool_capped() {
        let originals = std::path::Path::new(
            r"C:\Users\darym\ssbu_re\clone_engine\deploy_backups\fighter_texture_cap_2026-11-27\mods",
        );
        let staged = std::path::Path::new(
            r"C:\Users\darym\AppData\Local\Temp\claude\20abd6a63bd3c792\9db58489-f9e3-4bbd-a2d1-e5a882d878bb\scratchpad\texshrink\stage_nutexb",
        );
        if !originals.is_dir() || !staged.is_dir() {
            return;
        }
        let mut stack = vec![originals.to_path_buf()];
        let (mut same, mut skipped) = (0, 0);
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let raw = std::fs::read(&path).unwrap();
                let expected = std::fs::read(staged.join(path.strip_prefix(originals).unwrap())).unwrap();
                match trim(&raw, 1024) {
                    Some(out) => {
                        assert_eq!(out, expected, "{}", path.display());
                        same += 1;
                    }
                    None => skipped += 1,
                }
            }
        }
        assert_eq!((same, skipped), (583, 1));
    }
}
