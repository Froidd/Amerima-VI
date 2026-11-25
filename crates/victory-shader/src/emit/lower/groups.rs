//! The thread-group id in x of a compute program, from the first group of the host's
//! dispatch. A host dispatch runs at most 65,535 thread groups in each dimension; the
//! console's go further in x (an indirect lighting pass over classified tiles asks for 85,000
//! to 115,200, fxceless/victory-fork#834). The host runs such a dispatch in parts and tells
//! each part where its groups start in a user-data dword of kind [`USER_GROUP_BASE`] (0 for
//! every dispatch that is not such a part): the program adds it to the host's group id in x.
//! Every id the console code builds from the group-id register (global thread ids among them)
//! moves with it. After fxceless/victory-fork#834 (SantannaCarlos), whose design this follows.
//!
//! Only programs that read their group id in x get the dword; the others come out as before.

use super::{Lower, Val};
use crate::emit::bitcode::Bin;
use crate::emit::shader::USER_GROUP_BASE;
use crate::native::RootType;

impl Lower<'_> {
    /// Component `c` of the thread-group id: in x of a compute program, the host's plus the
    /// first group of the dispatch part ([`USER_GROUP_BASE`]); otherwise the host's.
    pub(super) fn group_id(&mut self, c: u8) -> Val {
        let id = self.compute_id("groupId.i32", 94, c);
        if c != 0 || self.s.mesh.is_some() {
            return id;
        }
        let Val::I32(g) = id else { unreachable!() };
        let base = self.host_word(RootType::Other(USER_GROUP_BASE), 0, 0);
        Val::I32(self.s.m.bin(self.s.entry, Bin::Add, g, base))
    }
}
