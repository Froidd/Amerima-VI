//! What marks a program as part of the title's ray tracing
//! (`docs/fork-ray-tracing.md`), so the programs of that chain can be found
//! among the thousands a run asks for without reading each one's code
//! (`victory translate --list` prints a `marks:` line per marked program):
//!
//! - the ray and node test (`image_bvh64_intersect_ray`,
//!   `image_bvh_intersect_ray`): the programs that walk the structures, and
//!   where their nodes are ([`BvhNodes`]);
//! - a spilled user-data table ([`crate::spill::is_spilled`]): in the title
//!   exactly the programs of the structure builder;
//! - title memory by address ([`resource::MEMORY`]): scalar and global
//!   accesses whose address traces to no root parameter, which need the
//!   host's copies of title memory by address (`victory-gpu`, `memory.rs`).

use std::fmt;

use crate::ir::Program;
use crate::native::NativeProgram;
use crate::resource::{self, BvhNodes, Resources};

/// The marks of one program (see the module).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Marks {
    /// `image_bvh64_intersect_ray` instructions.
    pub wide: usize,
    /// `image_bvh_intersect_ray` instructions.
    pub narrow: usize,
    /// Of the tests resource tracking placed, those whose nodes are title
    /// memory by address and those whose nodes are a bound buffer; `None`
    /// when tracking refused the program.
    pub nodes: Option<(usize, usize)>,
    /// The program reads its root parameters from a spilled table.
    pub spilled: bool,
    /// Accesses of title memory by address; `None` when tracking refused
    /// the program.
    pub memory: Option<usize>,
}

impl Marks {
    /// The marks of `native`, whose code is `p`, with what resource
    /// tracking made of it (`None` when it refused the program).
    pub fn of(native: &NativeProgram, p: &Program, res: Option<&Resources>) -> Marks {
        let count = |name: &str| {
            p.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .filter(|i| i.name() == name)
                .count()
        };
        Marks {
            wide: count("image_bvh64_intersect_ray"),
            narrow: count("image_bvh_intersect_ray"),
            nodes: res.map(|r| {
                let by_address = r
                    .bvh
                    .iter()
                    .filter(|(_, n)| matches!(n, BvhNodes::Memory { .. }))
                    .count();
                (by_address, r.bvh.len() - by_address)
            }),
            spilled: crate::spill::is_spilled(native),
            memory: res.map(|r| {
                r.scalar
                    .iter()
                    .filter(|s| s.1.param == resource::MEMORY)
                    .count()
            }),
        }
    }

    /// Whether the program uses the ray test.
    pub fn traces(&self) -> bool {
        self.wide + self.narrow > 0
    }

    /// Whether any mark is set (an unknown memory count is none).
    pub fn any(&self) -> bool {
        self.traces() || self.spilled || self.memory.is_some_and(|n| n > 0)
    }
}

/// `ray test 3 (bvh64 2, bvh 1; nodes by address), spilled user data,
/// memory by address 12`: the marks set, in that order; empty for none.
/// The memory count is written `unknown` only beside another mark.
impl fmt::Display for Marks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut marks = Vec::new();
        if self.traces() {
            let nodes = match self.nodes {
                None => "nodes not traced",
                Some((0, _)) => "nodes in a bound buffer",
                Some((_, 0)) => "nodes by address",
                Some(_) => "nodes by address and in a bound buffer",
            };
            marks.push(format!(
                "ray test {} (bvh64 {}, bvh {}; {nodes})",
                self.wide + self.narrow,
                self.wide,
                self.narrow
            ));
        }
        if self.spilled {
            marks.push("spilled user data".to_owned());
        }
        match self.memory {
            Some(0) => {}
            Some(n) => marks.push(format!("memory by address {n}")),
            None if !marks.is_empty() => marks.push("memory by address unknown".to_owned()),
            None => {}
        }
        f.write_str(&marks.join(", "))
    }
}
