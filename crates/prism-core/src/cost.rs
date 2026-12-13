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
}

#[cfg(debug_assertions)]
const COSTS: usize = 7;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn costs_are_counted_only_in_the_dev_profile_the_tests_run_in() {
        const { assert!(cfg!(debug_assertions), "pay compiles to nothing without debug assertions, so cost tests need the dev profile") };
        let before = paid_by_this_thread(Cost::ParamValueCopied);
        pay(Cost::ParamValueCopied);
        assert_eq!(paid_by_this_thread(Cost::ParamValueCopied), before + 1);
    }
}
