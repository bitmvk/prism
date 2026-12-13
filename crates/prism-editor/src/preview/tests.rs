use super::*;

fn ask(quality: Quality) -> Ask {
    let source = prism_core::edit::SourceRef {
        id: prism_core::edit::SourceId("preview".into()),
        content_hash: 0,
    };
    Ask {
        rec: Arc::new(EditRecord::new(source)),
        engine_epoch: EngineEpoch::default(),
        crop_view: None,
        binned: false,
        quality,
        readbacks: ReadbacksWanted::Nothing,
    }
}

fn fit(p: &mut Preview, a: Ask) -> Asking {
    p.ask(a, false, Busy::default(), || Route::Fit {
        slow_final: false,
    })
}

fn rendering() -> Busy {
    Busy {
        fit_rendering: true,
        ..Busy::default()
    }
}

const NOT_BUSY: AtLanding = AtLanding {
    fit_rendering: false,
    zoomed: false,
    binned_frame: false,
    binned_stage: false,
};

fn landing(ticket: Ticket, quality: Quality) -> Landing {
    Landing {
        ticket,
        quality,
        usable: true,
    }
}

fn ticket_of(a: Asking) -> Ticket {
    match a {
        Asking::Fit { ticket, .. } | Asking::Tiles { ticket } => ticket,
        other => panic!("{other:?} renders nothing"),
    }
}

#[test]
fn an_ask_takes_a_new_ticket_and_supersedes_the_one_before() {
    let mut p = Preview::default();
    let first = ticket_of(fit(&mut p, ask(Quality::Interactive)));
    let wanted = p.wanted();
    assert!(wanted.still(first));
    let second = ticket_of(fit(&mut p, ask(Quality::Final)));
    assert!(second > first);
    assert!(
        !wanted.still(first),
        "a worker holding the old ticket sees it is no longer wanted"
    );
    assert_eq!(
        p.landed(landing(first, Quality::Final), NOT_BUSY, || false),
        Landed::Stale,
        "a superseded answer is not shown"
    );
}

#[test]
fn the_same_ask_while_it_renders_or_is_shown_is_already_asked() {
    let mut p = Preview::default();
    let t = ticket_of(fit(&mut p, ask(Quality::Final)));
    assert_eq!(
        p.ask(ask(Quality::Final), true, rendering(), || unreachable!()),
        Asking::AlreadyAsked { shown_final: false }
    );
    assert_eq!(
        p.ask(
            ask(Quality::Interactive),
            true,
            rendering(),
            || unreachable!()
        ),
        Asking::AlreadyAsked { shown_final: false },
        "a lower quality is covered by the higher one asked"
    );
    assert!(matches!(
        p.landed(landing(t, Quality::Final), NOT_BUSY, || false),
        Landed::Answer { shown: true, .. }
    ));
    assert_eq!(
        p.ask(
            ask(Quality::Final),
            true,
            Busy::default(),
            || unreachable!()
        ),
        Asking::AlreadyAsked { shown_final: true }
    );
    assert!(
        matches!(
            p.ask(ask(Quality::Final), false, Busy::default(), || Route::Fit {
                slow_final: false
            }),
            Asking::Fit { .. }
        ),
        "a changed view asks again"
    );
}

#[test]
fn an_interactive_ask_waits_while_a_live_one_renders_and_is_due_when_it_stops() {
    let mut p = Preview::default();
    ticket_of(fit(&mut p, ask(Quality::Interactive)));
    let moved = ask(Quality::Interactive);
    assert_eq!(
        p.ask(moved.clone(), false, rendering(), || unreachable!()),
        Asking::Deferred
    );
    assert!(p.has_deferred());
    assert!(!p.deferred_is_due(true, false));
    assert!(p.deferred_is_due(false, false));
    let zoomed_live = Busy {
        zoomed: true,
        live_tiles_rendering: true,
        ..Busy::default()
    };
    assert_eq!(
        p.ask(moved.clone(), false, zoomed_live, || unreachable!()),
        Asking::Deferred,
        "live tiles defer it too"
    );
    assert!(matches!(
        p.ask(moved, false, Busy::default(), || Route::Tiles),
        Asking::Tiles { .. }
    ));
    assert!(!p.has_deferred(), "the ask that renders clears the wait");
}

#[test]
fn a_slow_final_starts_quick_and_its_quick_answer_asks_for_the_final_at_the_same_ticket() {
    let mut p = Preview::default();
    let slow = p.ask(ask(Quality::Final), true, Busy::default(), || Route::Fit {
        slow_final: true,
    });
    let Asking::Fit { ticket, first } = slow else {
        panic!("{slow:?}")
    };
    assert_eq!(first, Quality::Quick);
    assert_eq!(
        p.landed(landing(ticket, Quality::Quick), NOT_BUSY, || false),
        Landed::Answer {
            shown: true,
            final_after_quick: true,
            upgrade_the_proxy: false
        }
    );
    assert!(
        matches!(
            p.landed(landing(ticket, Quality::Final), NOT_BUSY, || false),
            Landed::Answer {
                shown: true,
                final_after_quick: false,
                ..
            }
        ),
        "the final at the same ticket is newer than its quick"
    );
    assert_eq!(
        p.landed(landing(ticket, Quality::Quick), NOT_BUSY, || false),
        Landed::Stale,
        "an older quality never replaces a newer one"
    );
    let fast = p.ask(ask(Quality::Interactive), false, Busy::default(), || {
        Route::Fit { slow_final: true }
    });
    assert!(
        matches!(
            fast,
            Asking::Fit {
                first: Quality::Interactive,
                ..
            }
        ),
        "only a final starts quick"
    );
}

#[test]
fn a_binned_final_on_the_binned_stage_upgrades_the_proxy() {
    let mut p = Preview::default();
    let t = ticket_of(fit(&mut p, ask(Quality::Final)));
    let binned = AtLanding {
        binned_frame: true,
        binned_stage: true,
        ..NOT_BUSY
    };
    assert!(matches!(
        p.landed(landing(t, Quality::Final), binned, || false),
        Landed::Answer {
            upgrade_the_proxy: true,
            ..
        }
    ));
}

#[test]
fn an_answer_behind_sharper_tiles_is_not_shown_but_still_answers() {
    let mut p = Preview::default();
    let t = ticket_of(fit(&mut p, ask(Quality::Final)));
    assert!(matches!(
        p.landed(landing(t, Quality::Final), NOT_BUSY, || true),
        Landed::Answer { shown: false, .. }
    ));
    assert!(
        matches!(
            p.ask(ask(Quality::Final), true, Busy::default(), || Route::Fit {
                slow_final: false
            }),
            Asking::Fit { .. }
        ),
        "what is not shown is asked again"
    );
}

#[test]
fn an_unusable_answer_is_stale() {
    let mut p = Preview::default();
    let t = ticket_of(fit(&mut p, ask(Quality::Final)));
    assert_eq!(
        p.landed(
            Landing {
                ticket: t,
                quality: Quality::Final,
                usable: false
            },
            NOT_BUSY,
            || false
        ),
        Landed::Stale
    );
}

#[test]
fn a_shown_interactive_answer_settles_unless_another_renders_or_the_view_is_zoomed() {
    let mut p = Preview::default();
    let t = ticket_of(fit(&mut p, ask(Quality::Interactive)));
    p.landed(
        landing(t, Quality::Interactive),
        AtLanding {
            fit_rendering: true,
            ..NOT_BUSY
        },
        || false,
    );
    assert!(!p.settle_is_pending());
    let t = ticket_of(fit(&mut p, ask(Quality::Interactive)));
    p.landed(
        landing(t, Quality::Interactive),
        AtLanding {
            zoomed: true,
            ..NOT_BUSY
        },
        || false,
    );
    assert!(!p.settle_is_pending());
    let t = ticket_of(fit(&mut p, ask(Quality::Interactive)));
    p.landed(landing(t, Quality::Interactive), NOT_BUSY, || false);
    assert!(p.settle_is_pending());
    p.supersede();
    assert!(!p.settle_is_pending(), "a new ask cancels the settle");
}

#[test]
fn a_settle_is_due_after_its_wait_and_only_for_the_current_ticket() {
    let settle_s = SETTLE_MS as f64 / 1000.0;
    let mut rt = rune::Runtime::new((), |_, _| rune::el(), (10.0, 10.0), rune::Env::default());
    let mut take = |p: &mut Preview, clock: f64| {
        let mut out = Settle::NotDue;
        rt.update(|_, tx| out = p.take_settle(clock, tx));
        out
    };
    let mut p = Preview::default();
    p.settle_the_current_ask();
    assert_eq!(take(&mut p, 0.0), Settle::NotDue);
    assert_eq!(take(&mut p, settle_s), Settle::Settled);
    p.settle_the_current_ask();
    assert_eq!(take(&mut p, 10.0), Settle::NotDue);
    let ticket = p.current();
    p.settle.request(ticket);
    p.wanted.0.fetch_add(1, Ordering::SeqCst);
    assert_eq!(take(&mut p, 10.0), Settle::NotDue);
    assert_eq!(
        take(&mut p, 10.0 + settle_s),
        Settle::Stale,
        "a settle asked before a newer ask is stale"
    );
}

#[test]
fn a_drag_base_supersedes_and_is_the_ask_on_record() {
    let mut p = Preview::default();
    let before = p.current();
    let t = p.ask_a_drag_base(ask(Quality::Final));
    assert!(t > before);
    assert_eq!(
        p.ask(ask(Quality::Final), true, rendering(), || unreachable!()),
        Asking::AlreadyAsked { shown_final: false }
    );
}

#[test]
fn forgetting_resets_what_is_shown_and_asked() {
    let mut p = Preview::default();
    let t = ticket_of(fit(&mut p, ask(Quality::Final)));
    p.landed(landing(t, Quality::Final), NOT_BUSY, || false);
    p.forget();
    assert!(
        matches!(
            p.ask(ask(Quality::Final), true, Busy::default(), || Route::Fit {
                slow_final: false
            }),
            Asking::Fit { .. }
        ),
        "a forgotten ask is asked again"
    );
}

#[test]
fn an_ask_equal_to_the_one_in_flight_ends_the_wait() {
    let mut p = Preview::default();
    let in_flight = ask(Quality::Interactive);
    ticket_of(fit(&mut p, in_flight.clone()));
    let mut moved = ask(Quality::Interactive);
    moved.binned = true;
    assert_eq!(
        p.ask(moved, false, rendering(), || unreachable!()),
        Asking::Deferred
    );
    assert_eq!(
        p.ask(in_flight, true, rendering(), || unreachable!()),
        Asking::AlreadyAsked { shown_final: false }
    );
    assert!(
        !p.has_deferred(),
        "the drag came back to what renders, so nothing waits"
    );
    assert!(!p.deferred_is_due(false, false));
}

#[test]
fn forgetting_or_superseding_ends_the_wait() {
    let defer = |p: &mut Preview| {
        ticket_of(fit(p, ask(Quality::Interactive)));
        assert_eq!(
            p.ask(
                ask(Quality::Interactive),
                false,
                rendering(),
                || unreachable!()
            ),
            Asking::Deferred
        );
    };
    let mut p = Preview::default();
    defer(&mut p);
    p.forget();
    assert!(!p.has_deferred(), "a forgotten preview waits for nothing");
    defer(&mut p);
    p.supersede();
    assert!(!p.has_deferred(), "a superseded preview waits for nothing");
}

#[test]
fn an_ask_that_reads_back_more_than_the_one_on_record_asks_again_and_one_that_reads_less_is_already_asked()
 {
    use crate::desktop::scopes::LookConsumers;
    let reading = |quality, readbacks| Ask {
        readbacks,
        ..ask(quality)
    };
    let look = ReadbacksWanted::Look(LookConsumers::NONE);
    let pixels = ReadbacksWanted::PixelsAndTheirLook(LookConsumers::NONE);
    let mut p = Preview::default();
    ticket_of(fit(&mut p, reading(Quality::Final, look)));
    let with_pixels = p.ask(reading(Quality::Final, pixels), true, rendering(), || {
        Route::Fit { slow_final: false }
    });
    assert!(
        matches!(with_pixels, Asking::Fit { .. }),
        "full pixels are more than the look being rendered: {with_pixels:?}"
    );
    let asked_twice = p.ask(
        reading(Quality::Final, pixels),
        true,
        rendering(),
        || unreachable!(),
    );
    assert_eq!(
        asked_twice,
        Asking::AlreadyAsked { shown_final: false },
        "the full pixels are already being read back"
    );
    let a_drag_step = p.ask(
        reading(Quality::Interactive, look),
        true,
        rendering(),
        || unreachable!(),
    );
    assert_eq!(
        a_drag_step,
        Asking::AlreadyAsked { shown_final: false },
        "the look comes with the full pixels asked"
    );
    let nothing = p.ask(
        reading(Quality::Final, ReadbacksWanted::Nothing),
        true,
        rendering(),
        || unreachable!(),
    );
    assert_eq!(nothing, Asking::AlreadyAsked { shown_final: false });
}
