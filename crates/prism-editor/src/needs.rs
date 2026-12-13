use rune::Tx;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Needs {
    rebuild: bool,
    next_frame: bool,
}

impl Needs {
    pub(crate) const NOTHING: Self = Self {
        rebuild: false,
        next_frame: false,
    };
    pub(crate) const REDRAW: Self = Self {
        rebuild: false,
        next_frame: true,
    };
    pub(crate) const REBUILD: Self = Self {
        rebuild: true,
        next_frame: false,
    };

    pub(crate) fn rebuild_if(changed: bool) -> Self {
        if changed {
            Self::REBUILD
        } else {
            Self::NOTHING
        }
    }

    pub(crate) fn redraw_if(animating: bool) -> Self {
        if animating {
            Self::REDRAW
        } else {
            Self::NOTHING
        }
    }

    pub(crate) fn and(self, other: Self) -> Self {
        Self {
            rebuild: self.rebuild || other.rebuild,
            next_frame: self.next_frame || other.next_frame,
        }
    }

    pub(crate) fn all(each: impl IntoIterator<Item = Self>) -> Self {
        each.into_iter().fold(Self::NOTHING, Self::and)
    }

    pub(crate) fn answer(self, tx: &mut Tx) -> bool {
        if self.next_frame {
            tx.wake_after(Duration::ZERO);
        }
        self.rebuild
    }
}

#[cfg(test)]
mod tests {
    use super::Needs;

    #[test]
    fn combining_keeps_every_need_so_an_animation_that_rebuilds_still_gets_its_next_frame() {
        let both = Needs::all([Needs::REDRAW, Needs::NOTHING, Needs::REBUILD]);
        assert_eq!(both, Needs::REDRAW.and(Needs::REBUILD));
        assert_ne!(
            both,
            Needs::REDRAW,
            "the rebuild is not lost to the next frame"
        );
        assert_ne!(
            both,
            Needs::REBUILD,
            "the next frame is not lost to the rebuild"
        );
    }

    #[test]
    fn nothing_combined_with_nothing_needs_nothing() {
        assert_eq!(Needs::all([]), Needs::NOTHING);
        assert_eq!(
            Needs::all([
                Needs::NOTHING,
                Needs::rebuild_if(false),
                Needs::redraw_if(false)
            ]),
            Needs::NOTHING
        );
    }
}
