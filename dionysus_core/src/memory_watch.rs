pub const RETRY_WAIT_MS: u64 = 10;
pub const RETRY_TRIES: u32 = 100;
pub const JUMP_SLOT: u32 = 1026;
pub const GLOB_DAT: u32 = 1025;

const DT_NULL: i64 = 0;
const DT_PLTRELSZ: i64 = 2;
const DT_STRTAB: i64 = 5;
const DT_SYMTAB: i64 = 6;
const DT_RELA: i64 = 7;
const DT_RELASZ: i64 = 8;
const DT_JMPREL: i64 = 23;
const DYNAMIC_LIMIT: usize = 512;
const RELA_SIZE: u64 = 24;
const SYMBOL_SIZE: u64 = 24;
const RELA_LIMIT: u64 = 1 << 20;

pub fn mib(bytes: u64) -> u64 {
    (bytes + (1 << 19)) >> 20
}

fn read_u32(read: &dyn Fn(u64, usize) -> Option<Vec<u8>>, address: u64) -> Option<u32> {
    let bytes = read(address, 4)?;
    Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
}

fn read_u64(read: &dyn Fn(u64, usize) -> Option<Vec<u8>>, address: u64) -> Option<u64> {
    let bytes = read(address, 8)?;
    Some(u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?))
}

fn resolve(base: u64, value: u64) -> u64 {
    if value >= base {
        value
    } else {
        base + value
    }
}

pub fn import_slot(read: &dyn Fn(u64, usize) -> Option<Vec<u8>>, base: u64, name: &str) -> Result<u64, String> {
    let mod0 = base + u64::from(read_u32(read, base + 4).ok_or("the module header is not readable")?);
    if read(mod0, 4).as_deref() != Some(b"MOD0".as_slice()) {
        return Err(format!("no MOD0 at {mod0:#x}"));
    }
    let offset = read_u32(read, mod0 + 4).ok_or("MOD0 is not readable")? as i32;
    let dynamic = (mod0 as i64 + i64::from(offset)) as u64;
    let mut tables = [0u64; 24];
    for index in 0..DYNAMIC_LIMIT as u64 {
        let tag = read_u64(read, dynamic + index * 16).ok_or("the dynamic section is not readable")? as i64;
        if tag == DT_NULL {
            break;
        }
        let value = read_u64(read, dynamic + index * 16 + 8).ok_or("the dynamic section is not readable")?;
        if (0..24).contains(&tag) && tables[tag as usize] == 0 {
            tables[tag as usize] = value;
        }
    }
    let symtab = tables[DT_SYMTAB as usize];
    let strtab = tables[DT_STRTAB as usize];
    if symtab == 0 || strtab == 0 {
        return Err("the dynamic section has no symbol table".to_string());
    }
    let (symtab, strtab) = (resolve(base, symtab), resolve(base, strtab));
    let wanted: Vec<u8> = name.bytes().chain(core::iter::once(0)).collect();
    for (table, size) in [(DT_JMPREL, DT_PLTRELSZ), (DT_RELA, DT_RELASZ)] {
        let (start, length) = (tables[table as usize], tables[size as usize]);
        if start == 0 || length == 0 {
            continue;
        }
        let start = resolve(base, start);
        for entry in 0..(length / RELA_SIZE).min(RELA_LIMIT) {
            let at = start + entry * RELA_SIZE;
            let info = read_u64(read, at + 8).ok_or("a relocation is not readable")?;
            let kind = info as u32;
            if kind != JUMP_SLOT && kind != GLOB_DAT {
                continue;
            }
            let symbol = info >> 32;
            let name_offset = read_u32(read, symtab + symbol * SYMBOL_SIZE).ok_or("a symbol is not readable")?;
            if read(strtab + u64::from(name_offset), wanted.len()).as_deref() == Some(wanted.as_slice()) {
                let slot = read_u64(read, at).ok_or("a relocation is not readable")?;
                return Ok(base + slot);
            }
        }
    }
    Err(format!("the module does not import {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(name: &str, other: &str) -> Vec<u8> {
        let mut image = vec![0u8; 0x1000];
        image[4..8].copy_from_slice(&0x100u32.to_le_bytes());
        image[0x100..0x104].copy_from_slice(b"MOD0");
        image[0x104..0x108].copy_from_slice(&0x100u32.to_le_bytes());
        let dynamic = [(DT_SYMTAB, 0x400u64), (DT_STRTAB, 0x500), (DT_JMPREL, 0x600), (DT_PLTRELSZ, 48), (DT_NULL, 0)];
        for (index, (tag, value)) in dynamic.iter().enumerate() {
            let at = 0x200 + index * 16;
            image[at..at + 8].copy_from_slice(&tag.to_le_bytes());
            image[at + 8..at + 16].copy_from_slice(&value.to_le_bytes());
        }
        let strings = format!("\0{other}\0{name}\0");
        image[0x500..0x500 + strings.len()].copy_from_slice(strings.as_bytes());
        image[0x400 + 24..0x400 + 28].copy_from_slice(&1u32.to_le_bytes());
        image[0x400 + 48..0x400 + 52].copy_from_slice(&(2 + other.len() as u32).to_le_bytes());
        for (index, (slot, symbol)) in [(0x800u64, 1u64), (0x808, 2)].iter().enumerate() {
            let at = 0x600 + index * 24;
            image[at..at + 8].copy_from_slice(&slot.to_le_bytes());
            image[at + 8..at + 16].copy_from_slice(&((symbol << 32) | u64::from(JUMP_SLOT)).to_le_bytes());
        }
        image
    }

    fn reader(image: Vec<u8>, base: u64) -> impl Fn(u64, usize) -> Option<Vec<u8>> {
        move |address, length| {
            let start = address.checked_sub(base)? as usize;
            image.get(start..start + length).map(<[u8]>::to_vec)
        }
    }

    #[test]
    fn mib_rounds_to_the_nearest() {
        assert_eq!(mib(0), 0);
        assert_eq!(mib(0x5010000), 80);
        assert_eq!(mib(0xe10000), 14);
        assert_eq!(mib(3 << 19), 2);
    }

    #[test]
    fn finds_the_slot_of_a_named_import_at_any_base() {
        for base in [0u64, 0x7700_0000_0000] {
            let read = reader(module("_ZN2nn2os19AllocateMemoryPagesEmm", "abort"), base);
            assert_eq!(import_slot(&read, base, "_ZN2nn2os19AllocateMemoryPagesEmm"), Ok(base + 0x808));
            assert_eq!(import_slot(&read, base, "abort"), Ok(base + 0x800));
        }
    }

    #[test]
    fn a_name_that_is_only_a_prefix_does_not_match() {
        let read = reader(module("_ZN2nn2os19AllocateMemoryPagesEmm", "abort"), 0);
        assert!(import_slot(&read, 0, "_ZN2nn2os19AllocateMemoryPages").is_err());
        assert!(import_slot(&read, 0, "abor").is_err());
    }

    #[test]
    fn refuses_a_module_without_mod0() {
        let mut image = module("x", "y");
        image[0x100] = b'N';
        assert!(import_slot(&reader(image, 0), 0, "x").is_err());
    }

    #[test]
    #[ignore]
    fn finds_allocate_memory_pages_in_the_13_0_5_game() {
        let Ok(image) = std::fs::read(r"C:\Users\darym\ssbu_re\main\13.0.5\main_flat.bin") else {
            return;
        };
        let read = reader(image, 0);
        assert_eq!(import_slot(&read, 0, "_ZN2nn2os19AllocateMemoryPagesEmm"), Ok(0x52a2eb0));
        assert_eq!(import_slot(&read, 0, "abort"), Ok(0x52a0208));
    }
}
