pub const REAL_KEY_COUNT: usize = 128;
pub const VIRTUAL_KEY_BASE: u32 = 0x1000;
pub const VIRTUAL_KEY_CAPACITY: usize = 4096;
pub const DESTRUCTOR_PASSES: usize = 4;
pub const EAGAIN: i32 = 11;
pub const EINVAL: i32 = 22;

const B_MASK: u32 = 0xfc00_0000;
const B_OPCODE: u32 = 0x1400_0000;
const ADRP_X16_MASK: u32 = 0x9f00_001f;
const ADRP_X16: u32 = 0x9000_0010;
const LDR_X17_X16_MASK: u32 = 0xffc0_03ff;
const LDR_X17_X16: u32 = 0xf940_0211;
const ADD_X16_X16_MASK: u32 = 0xffc0_03ff;
const ADD_X16_X16: u32 = 0x9100_0210;
const BR_X17: u32 = 0xd61f_0220;
const PAGE_MASK: i64 = !0xfff;

pub fn virtual_index(key: u32) -> Option<usize> {
    let index = key.checked_sub(VIRTUAL_KEY_BASE)? as usize;
    (index < VIRTUAL_KEY_CAPACITY).then_some(index)
}

pub fn virtual_key(index: usize) -> Option<u32> {
    (index < VIRTUAL_KEY_CAPACITY).then(|| VIRTUAL_KEY_BASE + index as u32)
}

pub fn branch_target(address: usize, word: u32) -> Option<usize> {
    if word & B_MASK != B_OPCODE {
        return None;
    }
    let words = (((word & 0x03ff_ffff) << 6) as i32 >> 6) as i64;
    let target = address as i64 + words * 4;
    (target >= 0).then_some(target as usize)
}

pub fn plt_slot(stub: usize, words: &[u32; 4]) -> Option<usize> {
    let [adrp, ldr, add, br] = *words;
    if adrp & ADRP_X16_MASK != ADRP_X16
        || ldr & LDR_X17_X16_MASK != LDR_X17_X16
        || add & ADD_X16_X16_MASK != ADD_X16_X16
        || br != BR_X17
    {
        return None;
    }
    let offset = ((ldr >> 10) & 0xfff) as i64 * 8;
    if ((add >> 10) & 0xfff) as i64 != offset {
        return None;
    }
    let pages = ((((adrp >> 5) & 0x7ffff) << 2 | (adrp >> 29) & 3) as i64) << 43 >> 43;
    let slot = (stub as i64 & PAGE_MASK) + (pages << 12) + offset;
    (slot >= 0).then_some(slot as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDK_STUB_WORDS: [(usize, u32, usize, [u32; 4], usize); 4] = [
        (0x4cf9b0, 0x1401_be38, 0x53f290, [0xb000_37d0, 0xf941_c211, 0x910e_0210, 0xd61f_0220], 0xc38380),
        (0x4cf9c0, 0x1401_be3c, 0x53f2b0, [0xb000_37d0, 0xf941_ca11, 0x910e_4210, 0xd61f_0220], 0xc38390),
        (0x4cf9c8, 0x1401_be3e, 0x53f2c0, [0xb000_37d0, 0xf941_ce11, 0x910e_6210, 0xd61f_0220], 0xc38398),
        (0x4cfb18, 0x1401_be3a, 0x53f400, [0xb000_37d0, 0xf942_1e11, 0x9110_e210, 0xd61f_0220], 0xc38438),
    ];

    #[test]
    fn sdk_pthread_exports_lead_to_their_got_slots() {
        for (export, word, stub, words, slot) in SDK_STUB_WORDS {
            assert_eq!(branch_target(export, word), Some(stub));
            assert_eq!(plt_slot(stub, &words), Some(slot));
        }
    }

    #[test]
    fn backward_branches_resolve() {
        assert_eq!(branch_target(0x35c_23a4, 0x17ff_ffe2), Some(0x35c_232c));
        assert_eq!(branch_target(0x35c_23a4, 0x9400_0030), None);
    }

    #[test]
    fn stubs_through_other_registers_are_refused() {
        let words = [0xb000_37d0, 0xf941_ca11, 0x910e_4210, 0xd61f_0200];
        assert_eq!(plt_slot(0x53f2b0, &words), None);
        let mismatched = [0xb000_37d0, 0xf941_ca11, 0x910e_6210, 0xd61f_0220];
        assert_eq!(plt_slot(0x53f2b0, &mismatched), None);
    }

    #[test]
    fn adrp_pages_sign_extend() {
        let backward = [0xf000_0010 | (0x7ffff << 5), 0xf940_0211, 0x9100_0210, 0xd61f_0220];
        assert_eq!(plt_slot(0x10_0000, &backward), Some(0x10_0000 - 0x1000));
    }

    #[test]
    fn virtual_keys_never_meet_real_ones() {
        assert!(REAL_KEY_COUNT <= VIRTUAL_KEY_BASE as usize);
        assert_eq!(virtual_index(0x7f), None);
        assert_eq!(virtual_index(VIRTUAL_KEY_BASE), Some(0));
        assert_eq!(virtual_key(0), Some(VIRTUAL_KEY_BASE));
        assert_eq!(virtual_key(VIRTUAL_KEY_CAPACITY - 1), Some(0x1fff));
        assert_eq!(virtual_key(VIRTUAL_KEY_CAPACITY), None);
        assert_eq!(virtual_index(0x2000), None);
        for index in [0, 1, 77, VIRTUAL_KEY_CAPACITY - 1] {
            assert_eq!(virtual_index(virtual_key(index).unwrap()), Some(index));
        }
    }
}
