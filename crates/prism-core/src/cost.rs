#[cfg(debug_assertions)]
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cost {
    InstanceCopiedOnWrite,
    ParamsCopiedOnWrite,
    StrokeCopiedOnWrite,
    StrokeChecked,
    BlobsCopiedOnWrite,
    StrokeContentCompared,
    ParamValueCopied,
    RecordCopiedOnWrite,
}

#[cfg(debug_assertions)]
const COSTS: usize = 8;

#[cfg(debug_assertions)]
impl Cost {
    fn slot(self) -> usize {
        match self {
            Cost::InstanceCopiedOnWrite => 0,
            Cost::ParamsCopiedOnWrite => 1,
            Cost::StrokeCopiedOnWrite => 2,
            Cost::StrokeChecked => 3,
            Cost::BlobsCopiedOnWrite => 4,
            Cost::StrokeContentCompared => 5,
            Cost::ParamValueCopied => 6,
            Cost::RecordCopiedOnWrite => 7,
        }
    }
}

#[cfg(debug_assertions)]
thread_local! {
    static PAID_BY_THIS_THREAD: [Cell<u64>; COSTS] = const { [const { Cell::new(0) }; COSTS] };
}

#[cfg(debug_assertions)]
pub(crate) fn pay(cost: Cost) {
    PAID_BY_THIS_THREAD.with(|paid| {
        let slot = &paid[cost.slot()];
        slot.set(slot.get() + 1);
    });
}

#[cfg(not(debug_assertions))]
#[inline(always)]
pub(crate) fn pay(_: Cost) {}

#[cfg(all(debug_assertions, any(test, feature = "test-util")))]
pub fn paid_by_this_thread(cost: Cost) -> u64 {
    PAID_BY_THIS_THREAD.with(|paid| paid[cost.slot()].get())
}

#[cfg(all(not(debug_assertions), any(test, feature = "test-util")))]
pub fn paid_by_this_thread(_: Cost) -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(debug_assertions))]
    #[test]
    fn without_debug_assertions_nothing_is_counted() {
        pay(Cost::ParamValueCopied);
        assert_eq!(paid_by_this_thread(Cost::ParamValueCopied), 0);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_paid_cost_is_counted_in_a_build_with_debug_assertions() {
        let before = paid_by_this_thread(Cost::ParamValueCopied);
        pay(Cost::ParamValueCopied);
        assert_eq!(paid_by_this_thread(Cost::ParamValueCopied), before + 1);
    }
}
