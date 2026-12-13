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

const COSTS: usize = 7;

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

thread_local! {
    static PAID_BY_THIS_THREAD: [Cell<u64>; COSTS] = const { [const { Cell::new(0) }; COSTS] };
}

pub(crate) fn pay(cost: Cost) {
    PAID_BY_THIS_THREAD.with(|paid| {
        let slot = &paid[cost.slot()];
        slot.set(slot.get() + 1);
    });
}

#[cfg(any(test, feature = "test-util"))]
pub fn paid_by_this_thread(cost: Cost) -> u64 {
    PAID_BY_THIS_THREAD.with(|paid| paid[cost.slot()].get())
}
