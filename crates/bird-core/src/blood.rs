//! Output convention shared by variable-sized Blood exports.
unsafe extern "C" {
    fn birdlogic_last_trap_code() -> i32;
}

// Exports write only when the buffer fits, or return the exact required
// size for one retry. Each call must be synchronous and side-effect free.
pub(super) fn render(initial: usize, call: impl Fn(&mut [u8]) -> u64) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; initial];
    for _ in 0..2 {
        let size = call(&mut bytes) as usize;
        // SAFETY: every call targets the same synchronous Blood runtime.
        if unsafe { birdlogic_last_trap_code() } != 0 || size == 0 {
            return None;
        }
        if size <= bytes.len() {
            bytes.truncate(size);
            return Some(bytes);
        }
        bytes.try_reserve_exact(size - bytes.len()).ok()?;
        bytes.resize(size, 0);
    }
    None
}
