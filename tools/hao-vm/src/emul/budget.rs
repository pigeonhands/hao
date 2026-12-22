//! What one instruction may use of a run's limits, and what it used.

use super::ELEMENTS_PER_STEP;

/// The allowance the concrete interpreter gives an [`Emulator`](super::Emulator)
/// for the instruction it is about to run, and what the instruction charged
/// against it, which the interpreter collects once the instruction is done.
/// An emulator nobody set a budget for (an abstract run) has an unbounded
/// one.
#[derive(Debug, Clone)]
pub(crate) struct Budget {
    /// How many more bytes of heap storage may be allocated before the
    /// run's heap budget is spent. The interpreter refills it from the run's
    /// total before each instruction.
    pub(crate) heap_left: usize,
    /// Heap bytes allocated since the interpreter last collected them.
    pub(crate) heap_spent: usize,
    /// Set when an allocation was refused for want of budget.
    pub(crate) heap_exhausted: bool,
    /// Work a single instruction did beyond one step (an intrinsic scanning
    /// or building a large collection or string), in steps, charged to the
    /// run's step budget once the instruction is done.
    pub(crate) work: usize,
}

impl Default for Budget {
    /// An unbounded budget with nothing charged.
    fn default() -> Self {
        Self {
            heap_left: usize::MAX,
            heap_spent: 0,
            heap_exhausted: false,
            work: 0,
        }
    }
}

impl Budget {
    /// Charges `bytes` of new heap storage. `None` when the budget can't
    /// cover it: nothing is charged, and the refusal is noted.
    pub(crate) fn allocate(&mut self, bytes: usize) -> Option<()> {
        self.can_allocate(bytes)?;
        self.heap_left -= bytes;
        self.heap_spent += bytes;
        Some(())
    }

    /// Whether the budget could cover `bytes` more, without charging them.
    /// `None` (and the refusal noted) when it couldn't.
    pub(crate) fn can_allocate(&mut self, bytes: usize) -> Option<()> {
        if bytes > self.heap_left {
            self.heap_exhausted = true;
            return None;
        }
        Some(())
    }

    /// Charges `steps` of extra work.
    pub(crate) fn charge_work(&mut self, steps: usize) {
        self.work = self.work.saturating_add(steps);
    }

    /// Charges the work of visiting `elements` elements: one step for every
    /// [`ELEMENTS_PER_STEP`].
    pub(crate) fn charge_elements(&mut self, elements: usize) {
        self.charge_work(elements / ELEMENTS_PER_STEP);
    }
}
