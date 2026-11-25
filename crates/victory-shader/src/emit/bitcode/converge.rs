//! Whether every thread of a thread group reaches each group barrier of a finished module the
//! same number of times: the proof a translation needs before it puts a barrier inside the
//! console's branches and loops (a barrier some thread never reaches leaves the others
//! waiting until the display driver resets the GPU). `emit` keeps the form of a wave64
//! program with its lane branches taken wave-wide (`widen`) only when this holds.
//!
//! A thread reaches a block exactly when the group does if every branch the block depends on
//! decides alike in every thread of the group. So the check is a divergence analysis over the
//! module as it will be written (after the clean-up passes), with nothing taken from the
//! lowering but which loads read the dwords two host waves exchange and which blocks end the
//! program at the iteration limit:
//!
//! - **alike in the group** ("uniform"): constants; the group's id; pure operations, and reads
//!   of read-only resources (constant buffers, textures and buffers that are not UAVs) and of
//!   constant tables, of uniform operands; making a handle and asking a view's size; a read of
//!   an exchange dword at a uniform address ([`Module::exchanged_read`]: written before a group
//!   barrier, read after it, and written again by no thread before the next one, so all
//!   threads read one value); a join of uniform values where no divergent branch decides
//!   which way a thread came;
//! - **anything else may differ** ("divergent"): thread and lane numbers, every wave
//!   operation (a host wave is half a console wave), other group-memory reads, UAV reads
//!   (another group may write between two threads' reads), atomics; and a value made inside
//!   the region of a divergent branch and read outside it (threads leave a loop at different
//!   rounds and each keeps its own);
//! - a branch on a divergent condition makes divergent everything it decides: the blocks
//!   reachable from it that do not strictly post-dominate it, its own block too when a way
//!   from it comes back (a loop left there runs that block again only in the threads that
//!   stayed), with a virtual exit after every return (a thread that returns early counts as
//!   one that went the other way, the iteration limit's exits included: a thread held at the
//!   limit leaves the program, and the next barrier would wait for it).
//!
//! A barrier (a `dx.op.barrier` that waits for the group: mode bit 0) in such a region is not
//! proved. The analysis is conservative: what it cannot show to be uniform is divergent, so a
//! module it passes has every barrier reached alike by every thread that reaches the entry;
//! one it refuses may still be right. Measured on the title's containers (`translate --list`,
//! hosts of 32-lane waves): 2026-11-25, see `ROADMAP.md` P-4.
//! shortcut: the lowering takes console LDS addresses to be in bounds (`lower.rs`, `ds_*`), so
//! no program store lands on an exchange dword; an out-of-bounds console store would break the
//! "written again by no thread" above. A read-only view is taken not to alias a UAV the same
//! dispatch writes (D3D12's resource states forbid it).

use std::cell::Cell;
use std::collections::HashSet;

use super::{Attr, Const, Module, Op, Term, TypeDef, V, for_each_operand, successors};

/// `dx.op.barrier`.
const BARRIER: i64 = 80;

/// DXIL operations whose result differs between the threads of a group whatever their
/// operands: thread ids (93, 95, 96; not the group's, 94), wave and quad operations
/// (110-124, 135, 136, 165-167).
fn varies(opcode: i64) -> bool {
    matches!(opcode, 93 | 95 | 96 | 110..=124 | 135 | 136 | 165..=167)
}

/// Why a module's barriers are not proved.
pub(crate) type Why = &'static str;

thread_local! {
    /// See [`take`].
    static LAST: Cell<Option<Result<(), Why>>> = const { Cell::new(None) };
    /// See [`ask`].
    static ASKED: Cell<bool> = const { Cell::new(false) };
}

/// Asks for the proof of the next module this thread finishes ([`take`]); forgets what an
/// earlier one found.
pub(crate) fn ask() {
    ASKED.set(true);
    LAST.set(None);
}

/// When asked ([`ask`]): notes whether every thread of the group reaches each barrier of `m`
/// alike, for [`take`] (nothing for a module without barriers).
pub(crate) fn note(m: &Module) {
    if ASKED.replace(false) {
        LAST.set(m.has_barrier().then(|| m.barriers_alike()));
    }
}

/// What [`note`] found for the module this thread finished after [`ask`], if it had
/// barriers: `Err` with the reason when some barrier is not proved to be reached by every
/// thread alike. Forgotten by the call, and so is the request.
pub fn take() -> Option<Result<(), Why>> {
    ASKED.set(false);
    LAST.take()
}

/// Blocks as bitsets.
#[derive(Clone, PartialEq, Eq)]
struct Set(Vec<u64>);

impl Set {
    fn new(n: usize) -> Set {
        Set(vec![0; n.div_ceil(64)])
    }
    fn full(n: usize) -> Set {
        let mut s = Set(vec![u64::MAX; n.div_ceil(64)]);
        if !n.is_multiple_of(64)
            && let Some(last) = s.0.last_mut()
        {
            *last = (1 << (n % 64)) - 1;
        }
        s
    }
    fn has(&self, b: usize) -> bool {
        self.0[b / 64] >> (b % 64) & 1 == 1
    }
    fn put(&mut self, b: usize) {
        self.0[b / 64] |= 1 << (b % 64);
    }
    fn and(&mut self, o: &Set) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            *a &= b;
        }
    }
}

impl Module {
    fn opcode(&self, args: &[V]) -> Option<i64> {
        args.first().and_then(|&a| self.int_value(a))
    }

    /// Whether instruction `i` is a group barrier that waits for the group (mode bit 0; the
    /// fence alone waits for no one).
    fn waits(&self, i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Call(_, args) => {
                self.opcode(args) == Some(BARRIER) && args.get(1).and_then(|&m| self.int_value(m)).is_none_or(|m| m & 1 != 0)
            }
            _ => false,
        }
    }

    fn has_barrier(&self) -> bool {
        self.blocks.iter().flat_map(|b| &b.body).any(|&i| self.waits(i))
    }

    /// The fields of an aggregate constant, as integers.
    fn fields(&self, v: V) -> Vec<Option<i64>> {
        match v {
            V::Const(c) => match &self.consts[c as usize].1 {
                Const::Aggregate(ids) => ids
                    .iter()
                    .map(|&f| match self.consts[f as usize].1 {
                        Const::Int(x) => Some(x),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn is_handle(&self, v: V) -> bool {
        matches!(&self.types[self.type_of(v).0 as usize], TypeDef::Struct(Some(n), _) if n == "dx.types.Handle")
    }

    /// Whether handle `v` may be a UAV's (anything not shown to be another kind is).
    fn may_be_uav(&self, v: V, depth: u32) -> bool {
        let V::Inst(i) = v else { return true };
        if depth > 16 {
            return true;
        }
        match &self.insts[i as usize].op {
            Op::Call(_, args) => match self.opcode(args) {
                // annotateHandle: the properties' first dword has the UAV bit (0x1000)
                Some(216) => args.get(2).is_none_or(|&p| self.fields(p).first().copied().flatten().is_none_or(|p0| p0 & 0x1000 != 0)),
                // createHandle: the resource class (0 SRV, 1 UAV, 2 CBV, 3 sampler)
                Some(57) => args.get(1).and_then(|&c| self.int_value(c)).is_none_or(|c| c == 1),
                // createHandleFromBinding: the binding's class
                Some(217) => args.get(1).is_none_or(|&b| self.fields(b).get(3).copied().flatten().is_none_or(|c| c == 1)),
                _ => true,
            },
            Op::Select(_, a, b) => self.may_be_uav(*a, depth + 1) || self.may_be_uav(*b, depth + 1),
            Op::Phi(inc) => inc.iter().any(|&(x, _)| x != v && self.may_be_uav(x, depth + 1)),
            _ => true,
        }
    }

    /// Whether a read through pointer `p` reads a constant table.
    fn constant_table(&self, p: V) -> bool {
        let base = match p {
            V::Inst(g) => match &self.insts[g as usize].op {
                Op::Gep(_, base, _) => *base,
                _ => p,
            },
            _ => p,
        };
        matches!(base, V::Global(g) if self.globals[g as usize].init.is_some())
    }

    /// What makes `v` divergent, for `VICTORY_WAVE_WHY`: the chain of operations down to one
    /// whose operands are not.
    fn why_divergent(&self, v: V, div: &[bool], def: &[usize], depth: u32) -> String {
        let V::Inst(i) = v else { return format!("{v:?}") };
        let op = &self.insts[i as usize].op;
        let name = match op {
            Op::Call(f, args) => format!("{}({:?})", self.funcs[*f as usize].name, self.opcode(args)),
            Op::Phi(inc) => format!("phi of {} in block {}", inc.len(), def[i as usize]),
            other => format!("{other:?}").chars().take(40).collect(),
        };
        if depth > 12 {
            return name;
        }
        let mut next = None;
        for_each_operand(op, |x| {
            if next.is_none() && matches!(x, V::Inst(k) if div[k as usize]) {
                next = Some(x);
            }
        });
        match next {
            Some(x) => format!("{name} <- {}", self.why_divergent(x, div, def, depth + 1)),
            None => name,
        }
    }

    /// Whether every thread of the group reaches each barrier alike (see the module notes).
    pub(crate) fn barriers_alike(&self) -> Result<(), Why> {
        let why = std::env::var_os("VICTORY_WAVE_WHY").is_some();
        if self.alike(true, why) {
            Ok(())
        } else if self.alike(false, false) {
            // (what keeps the title's large light loops: a lane loop closed by a plain jump
            // before the first exchange)
            Err("a group barrier after a loop whose threads leave the program at the iteration limit")
        } else {
            Err("a group barrier inside a branch or loop whose threads may go different ways")
        }
    }

    /// [`Module::barriers_alike`]; without `limits`, a thread is taken never to reach the
    /// iteration limit (its exits are left out). `why`: lines on stderr for what fails.
    fn alike(&self, limits: bool, why: bool) -> bool {
        let n = self.blocks.len();
        // the blocks `write` lays out: those reached from the entry
        let mut seen = vec![false; n];
        let mut stack = vec![0usize];
        if n > 0 {
            seen[0] = true;
        }
        while let Some(b) = stack.pop() {
            for &s in successors(self.blocks[b].term).iter() {
                if !seen[s] {
                    seen[s] = true;
                    stack.push(s);
                }
            }
        }
        let succ = |b: usize| -> Vec<usize> {
            let mut s: Vec<usize> = successors(self.blocks[b].term)
                .iter()
                .copied()
                .filter(|x| limits || !self.limit_exits.contains(x))
                .collect();
            s.dedup();
            s
        };
        // post-dominators, a virtual exit after every return (and after a block without a
        // terminator, which nothing should leave)
        let mut pdom: Vec<Set> = (0..n)
            .map(|b| {
                if succ(b).is_empty() {
                    let mut s = Set::new(n);
                    s.put(b);
                    s
                } else {
                    Set::full(n)
                }
            })
            .collect();
        let mut changed = true;
        while changed {
            changed = false;
            for b in (0..n).rev().filter(|&b| seen[b]) {
                let ss = succ(b);
                if ss.is_empty() {
                    continue;
                }
                let mut v = Set::full(n);
                for &t in &ss {
                    v.and(&pdom[t]);
                }
                v.put(b);
                if v != pdom[b] {
                    pdom[b] = v;
                    changed = true;
                }
            }
        }
        // the block of each instruction, and who reads it (by block: a join's incoming value
        // is read at the end of the block it comes from)
        let mut def = vec![usize::MAX; self.insts.len()];
        let mut users: Vec<Vec<usize>> = vec![Vec::new(); self.insts.len()];
        for (b, blk) in self.blocks.iter().enumerate().filter(|(b, _)| seen[*b]) {
            for &i in blk.phis.iter().chain(&blk.body) {
                def[i as usize] = b;
                match &self.insts[i as usize].op {
                    Op::Phi(inc) => {
                        for &(v, q) in inc {
                            if let V::Inst(x) = v {
                                users[x as usize].push(q);
                            }
                        }
                    }
                    op => for_each_operand(op, |v| {
                        if let V::Inst(x) = v {
                            users[x as usize].push(b);
                        }
                    }),
                }
            }
            if let Some(Term::CondBr(V::Inst(x), ..)) = blk.term {
                users[x as usize].push(b);
            }
        }
        let order: Vec<u32> = self
            .blocks
            .iter()
            .enumerate()
            .filter(|(b, _)| seen[*b])
            .flat_map(|(_, blk)| blk.phis.iter().chain(&blk.body).copied())
            .collect();
        let mut div = vec![false; self.insts.len()];
        let divergent = |div: &[bool], v: V| matches!(v, V::Inst(i) if div[i as usize]);
        // regions of the divergent branches found so far, by branch block
        let mut regions: Vec<(usize, Set)> = Vec::new();
        let mut split: HashSet<usize> = HashSet::new();
        // blocks a divergent branch ends or decides
        let mut decided = vec![false; n];
        // the instructions of each block
        let mut of_block: Vec<Vec<u32>> = vec![Vec::new(); n];
        for &i in &order {
            of_block[def[i as usize]].push(i);
        }
        loop {
            // values, to a fixpoint (joins carry divergence around loops)
            let mut changed = true;
            while changed {
                changed = false;
                for &i in &order {
                    if div[i as usize] {
                        continue;
                    }
                    let d = match &self.insts[i as usize].op {
                        Op::Bin(_, a, b) | Op::Cmp(_, a, b) => divergent(&div, *a) || divergent(&div, *b),
                        Op::Cast(_, v) | Op::Extract(v, _) => divergent(&div, *v),
                        Op::Select(a, b, c) => divergent(&div, *a) || divergent(&div, *b) || divergent(&div, *c),
                        Op::Gep(_, p, idx) => divergent(&div, *p) || idx.iter().any(|&x| divergent(&div, x)),
                        Op::Load(p) => divergent(&div, *p) || !(self.constant_table(*p) || self.exchanged.contains(&i)),
                        Op::Store(..) => false,
                        Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
                        Op::Call(f, args) => {
                            let pure = matches!(self.funcs[*f as usize].attr, Some(Attr::ReadNone | Attr::ReadOnly));
                            let code = self.opcode(args);
                            // (making or annotating a handle, or asking a view's size, reads
                            // nothing another thread writes)
                            let reads = !matches!(code, Some(57 | 72 | 216 | 217 | 218));
                            !pure
                                || code.is_none_or(varies)
                                || args.iter().any(|&a| divergent(&div, a) || reads && self.is_handle(a) && self.may_be_uav(a, 0))
                        }
                        // a join of two values where a divergent branch (or what it decides)
                        // leads to one of the ways in: threads may come by different ways
                        // (conservative inside such a region, where nothing it decides is
                        // proved anyway)
                        Op::Phi(inc) => {
                            let mut values: Vec<V> = inc.iter().map(|x| x.0).filter(|&x| x != V::Inst(i)).collect();
                            values.sort_unstable();
                            values.dedup();
                            inc.iter().any(|&(x, _)| divergent(&div, x))
                                || values.len() > 1 && inc.iter().any(|&(_, q)| decided[q])
                        }
                    };
                    if d {
                        div[i as usize] = true;
                        changed = true;
                    }
                }
            }
            // the divergent branches and their regions
            let mut more = false;
            for b in 0..n {
                if !seen[b] || split.contains(&b) {
                    continue;
                }
                let Some(Term::CondBr(c, _, _)) = self.blocks[b].term else { continue };
                let ss = succ(b);
                if ss.len() < 2 || !divergent(&div, c) {
                    continue;
                }
                let (t, f) = (ss[0], ss[1]);
                // (the branch's own block too when a way from it comes back: a loop left
                // here runs it again only in the threads that stayed)
                let mut r = Set::new(n);
                let mut stack = vec![t, f];
                while let Some(x) = stack.pop() {
                    if r.has(x) || x != b && pdom[b].has(x) {
                        continue;
                    }
                    r.put(x);
                    stack.extend(succ(x));
                }
                // made in the region and read outside it
                for x in (0..n).filter(|&x| r.has(x)) {
                    decided[x] = true;
                    for &i in &of_block[x] {
                        if users[i as usize].iter().any(|&u| !r.has(u)) {
                            div[i as usize] = true;
                        }
                    }
                }
                decided[b] = true;
                split.insert(b);
                regions.push((b, r));
                more = true;
            }
            if !more {
                break;
            }
        }
        for (b, blk) in self.blocks.iter().enumerate().filter(|(b, _)| seen[*b]) {
            if blk.body.iter().any(|&i| self.waits(i)) && regions.iter().any(|(_, r)| r.has(b)) {
                if why {
                    // (blocks by their place in the written module, as a disassembly lists them)
                    let (layout, _) = self.layout();
                    let at = |x: usize| layout.iter().position(|&y| y == x).map_or(-1, |k| k as i64);
                    for (d, _) in regions.iter().filter(|(_, r)| r.has(b)) {
                        if let Some(Term::CondBr(c, ..)) = self.blocks[*d].term {
                            eprintln!(
                                "BARRIER-PROOF barrier in block #{}: branch of block #{} on {}",
                                at(b),
                                at(*d),
                                self.why_divergent(c, &div, &def, 0)
                            );
                        }
                    }
                }
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, Bin, Module, Term, V, pred};

    /// A module with `main`, the barrier, the thread's index in the group, the group's id
    /// and four dwords of group memory.
    struct M {
        m: Module,
        barrier: V,
        thread: V,
        group: V,
        lds: V,
    }

    impl M {
        fn new() -> M {
            let mut m = Module::default();
            let (void, i32t) = (m.void(), m.int(32));
            let main = m.func_ty(void, vec![]);
            m.ptr(main);
            m.function("main", main, None, true);
            let bar = m.func_ty(void, vec![i32t, i32t]);
            m.ptr(bar);
            let barrier = m.function("dx.op.barrier", bar, Some(Attr::NoDuplicate), false);
            let id = m.func_ty(i32t, vec![i32t, i32t]);
            m.ptr(id);
            let thread = m.function("dx.op.threadIdInGroup.i32", id, Some(Attr::ReadNone), false);
            let group = m.function("dx.op.groupId.i32", id, Some(Attr::ReadNone), false);
            let arr = m.array(4, i32t);
            let lds = m.global("lds", arr, 3);
            m.new_block();
            M { m, barrier, thread, group, lds }
        }
        fn sync(&mut self, b: usize) {
            let (code, mode) = (self.m.i32(80), self.m.i32(9));
            self.m.call(b, self.barrier, vec![code, mode]);
        }
        fn thread(&mut self, b: usize) -> V {
            let (code, x) = (self.m.i32(95), self.m.i32(0));
            self.m.call(b, self.thread, vec![code, x])
        }
        fn group(&mut self, b: usize) -> V {
            let (code, x) = (self.m.i32(94), self.m.i32(0));
            self.m.call(b, self.group, vec![code, x])
        }
        /// `if (c) { barrier if inside } barrier if after`
        fn diamond(mut self, c: impl Fn(&mut M, usize) -> V, inside: bool, after: bool) -> Module {
            let (then, join) = (self.m.new_block(), self.m.new_block());
            let c = c(&mut self, 0);
            self.m.terminate(0, Term::CondBr(c, then, join));
            if inside {
                self.sync(then);
            }
            self.m.terminate(then, Term::Br(join));
            if after {
                self.sync(join);
            }
            self.m.terminate(join, Term::Ret);
            self.m
        }
    }

    const DIFFERENT: Result<(), &str> = Err("a group barrier inside a branch or loop whose threads may go different ways");

    #[test]
    fn a_barrier_under_a_branch_on_the_threads_index_is_not_reached_alike() {
        let lane = |m: &mut M, b: usize| {
            let t = m.thread(b);
            let k = m.m.i32(5);
            m.m.cmp(b, pred::IULT, t, k)
        };
        assert_eq!(M::new().diamond(lane, true, false).barriers_alike(), DIFFERENT);
        // after the join every thread gets there
        assert_eq!(M::new().diamond(lane, false, true).barriers_alike(), Ok(()));
        // the group's id is the same in every thread of the group
        let group = |m: &mut M, b: usize| {
            let g = m.group(b);
            let k = m.m.i32(5);
            m.m.cmp(b, pred::IULT, g, k)
        };
        assert_eq!(M::new().diamond(group, true, false).barriers_alike(), Ok(()));
    }

    #[test]
    fn a_dword_read_back_between_the_barriers_of_an_exchange_is_alike() {
        // every thread stores its index, the group meets, reads dword 0 and branches on it
        let exchange = |marked: bool| {
            move |m: &mut M, b: usize| {
                let t = m.thread(b);
                let z = m.m.i32(0);
                let p = m.m.element(b, m.lds, z);
                m.m.store(b, p, t);
                m.sync(b);
                let p = m.m.element(b, m.lds, z);
                let x = m.m.load(b, p);
                if marked {
                    m.m.exchanged_read(x);
                }
                m.sync(b);
                m.m.cmp(b, pred::EQ, x, z)
            }
        };
        assert_eq!(M::new().diamond(exchange(true), true, false).barriers_alike(), Ok(()));
        // any other read of group memory may differ between threads
        assert_eq!(M::new().diamond(exchange(false), true, false).barriers_alike(), DIFFERENT);
    }

    /// `head: phi i; barrier if inside; i + 1 < thread ? head : out`
    fn lane_loop(m: &mut M, head: usize, out: usize, inside: bool) -> V {
        m.m.terminate(0, Term::Br(head));
        let i32t = m.m.int(32);
        let i = m.m.phi(head, i32t);
        if inside {
            m.sync(head);
        }
        let one = m.m.i32(1);
        let next = m.m.bin(head, Bin::Add, i, one);
        let t = m.thread(head);
        let more = m.m.cmp(head, pred::IULT, next, t);
        let z = m.m.i32(0);
        m.m.set_phi(i, vec![(z, 0), (next, head)]);
        m.m.terminate(head, Term::CondBr(more, head, out));
        next
    }

    #[test]
    fn a_loop_that_threads_leave_at_different_rounds_holds_no_barrier() {
        let mut m = M::new();
        let (head, out) = (m.m.new_block(), m.m.new_block());
        // (the barrier stands in the very block whose branch decides)
        lane_loop(&mut m, head, out, true);
        m.m.terminate(out, Term::Ret);
        assert_eq!(m.m.barriers_alike(), DIFFERENT);
        // after the loop every thread gets there
        let mut m = M::new();
        let (head, out) = (m.m.new_block(), m.m.new_block());
        lane_loop(&mut m, head, out, false);
        m.sync(out);
        m.m.terminate(out, Term::Ret);
        assert_eq!(m.m.barriers_alike(), Ok(()));
    }

    #[test]
    fn a_value_a_thread_carries_out_of_such_a_loop_is_its_own() {
        // the round a thread left at picks, after the loop, whether it meets the others
        let mut m = M::new();
        let (head, out, then, join) = (m.m.new_block(), m.m.new_block(), m.m.new_block(), m.m.new_block());
        let next = lane_loop(&mut m, head, out, false);
        let k = m.m.i32(3);
        let c = m.m.cmp(out, pred::EQ, next, k);
        m.m.terminate(out, Term::CondBr(c, then, join));
        m.sync(then);
        m.m.terminate(then, Term::Br(join));
        m.m.terminate(join, Term::Ret);
        assert_eq!(m.m.barriers_alike(), DIFFERENT);
    }

    #[test]
    fn a_thread_the_iteration_limit_ends_is_waited_for() {
        // a lane loop the iteration limit closes by the program's end, then a barrier
        let mut m = M::new();
        let (head, latch, abort, out) = (m.m.new_block(), m.m.new_block(), m.m.new_block(), m.m.new_block());
        m.m.terminate(0, Term::Br(head));
        let i32t = m.m.int(32);
        let i = m.m.phi(head, i32t);
        let one = m.m.i32(1);
        let next = m.m.bin(head, Bin::Add, i, one);
        let t = m.thread(head);
        let leave = m.m.cmp(head, pred::IUGE, next, t);
        m.m.terminate(head, Term::CondBr(leave, out, latch));
        let limit = m.m.i32(1 << 20);
        let ok = m.m.cmp(latch, pred::IULT, next, limit);
        m.m.terminate(latch, Term::CondBr(ok, head, abort));
        let z = m.m.i32(0);
        m.m.set_phi(i, vec![(z, 0), (next, latch)]);
        m.m.terminate(abort, Term::Ret);
        m.m.limit_exit(abort);
        m.sync(out);
        m.m.terminate(out, Term::Ret);
        assert_eq!(
            m.m.barriers_alike(),
            Err("a group barrier after a loop whose threads leave the program at the iteration limit")
        );
    }

    #[test]
    fn a_fence_without_the_wait_is_no_barrier() {
        // `if (thread < 5) fence`, mode 8: the group-memory fence alone
        let mut m = M::new();
        let (then, join) = (m.m.new_block(), m.m.new_block());
        let t = m.thread(0);
        let k = m.m.i32(5);
        let c = m.m.cmp(0, pred::IULT, t, k);
        m.m.terminate(0, Term::CondBr(c, then, join));
        let (code, mode) = (m.m.i32(80), m.m.i32(8));
        m.m.call(then, m.barrier, vec![code, mode]);
        m.m.terminate(then, Term::Br(join));
        m.m.terminate(join, Term::Ret);
        assert!(!m.m.has_barrier());
        assert_eq!(m.m.barriers_alike(), Ok(()));
    }
}
