pub const OFF_PANEL_LIST_COUNT: usize = 0x1B30FB0;
pub const PANEL_LIST_COUNT_OPCODE: u32 = 0x1B097D03;

pub const OFF_PANEL_LIST_SIZED: usize = 0x1B2B4C0;
pub const PANEL_LIST_SIZED_OPCODE: u32 = 0xF940_BF68;

pub const OFF_PANEL_LOOKUP_RESULT: usize = 0x1B2B69C;
pub const PANEL_LOOKUP_RESULT_OPCODE: u32 = 0xF940_0728;

#[cfg(not(test))]
static RUNTIME_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(not(test))]
pub fn ready() -> bool {
    RUNTIME_READY.load(std::sync::atomic::Ordering::Acquire)
}

#[cfg(not(test))]
pub fn install() {
    let mut preflight_ok = true;
    for (site, expected) in [
        (OFF_PANEL_LIST_COUNT, PANEL_LIST_COUNT_OPCODE),
        (OFF_PANEL_LIST_SIZED, PANEL_LIST_SIZED_OPCODE),
        (OFF_PANEL_LOOKUP_RESULT, PANEL_LOOKUP_RESULT_OPCODE),
    ] {
        let observed = unsafe { crate::game::text_word(site) };
        if observed != expected {
            preflight_ok = false;
            skyline::println!(
                "[stagepanel] REFUSED at {site:#x}: expected {expected:#010x}, \
                 found {observed:#010x}"
            );
        }
    }
    RUNTIME_READY.store(preflight_ok, std::sync::atomic::Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_lookup_site_is_after_the_hidden_result_call() {
        assert_eq!(OFF_PANEL_LOOKUP_RESULT, 0x1B2B69C);
        assert_eq!(PANEL_LOOKUP_RESULT_OPCODE, 0xF940_0728);
        assert!(OFF_PANEL_LOOKUP_RESULT > 0x1B2B694);
        assert!(OFF_PANEL_LOOKUP_RESULT < 0x1B2B6A8);
    }
}

#[cfg(test)]
pub fn ready() -> bool {
    false
}

#[cfg(test)]
pub fn install() {}
