//! Marks of the pages stores reach through title memory by address
//! (`shader.rs` `MEMORY_MARKS`).
//!
//! The host copies back into title memory only what a list's shaders are
//! declared to write: for each declared range it keeps the bytes before the
//! submission and compares after it. A list of the structure builder can store
//! anywhere its pointers lead; declaring every copy written cost seconds a
//! frame (run `bvh-m1`), declaring none loses the stores. So each store and
//! atomic through the directory also sets its page's mark, the dword after the
//! fault notes indexed by the page, and the host declares the marked pages
//! written in the lists that follow, and copies back what a list stored in a
//! page no list had declared yet (`victory-gpu`'s `memory.rs`).
//!
//! Per 64 KiB page rather than per copy (fxceless/victory-fork#346 marks
//! copies, of 4 MiB mostly): what a list declares is then what the builder
//! writes, not the windows around it.

use super::{Attr, Bin, Lower, V};

impl<'a> Lower<'a> {
    /// The mark of directory page `page` (already inside the directory) set
    /// to 1, for lanes that run (`guard`); lanes that do not write the fault
    /// notes' sink. Every lane writes the same value: no atomic is needed.
    pub(super) fn mark_store(&mut self, page: V, guard: Option<V>) {
        use super::super::shader::{MEMORY_FAULTS, SLOT_FAULTS};
        let c = self.cur;
        let (i32t, void) = (self.s.t.i32, self.s.t.void);
        let first = self.s.m.i32(MEMORY_FAULTS);
        let at = self.s.m.bin(c, Bin::Add, first, page);
        let k2 = self.s.m.i32(2);
        let at = self.s.m.bin(c, Bin::Shl, at, k2);
        let at = match guard {
            Some(g) => {
                let zero = self.s.m.i32(0);
                self.s.m.select(c, g, at, zero)
            }
            None => at,
        };
        let marks = self.s.root_uav_handle(SLOT_FAULTS);
        let (iu, one, mask, align) = (self.s.m.undef(i32t), self.s.m.i32(1), self.s.m.i8(1), self.s.m.i32(4));
        self.s.op(
            c,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            void,
            140,
            &[marks, at, iu, one, iu, iu, iu, mask, align],
        );
    }
}
