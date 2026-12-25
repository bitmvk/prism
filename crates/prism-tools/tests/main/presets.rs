use crate::common::*;
use prism_core::edit::{EditRecord, InstanceId, StackEntry};
use prism_core::{Combine, Engine, Place, PresetId, RenderScale, Size};

fn photo(eng: &Engine) -> Photo {
    wide_gamut_record(eng, "under-a-preset", Size::new(24, 16), |x, y| {
        [0.02 * x as f32, 0.04 * y as f32, 0.3]
    })
}

fn preset_tools(eng: &Engine) -> Photo {
    let mut rec = photo(eng);
    push(eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    let warmer = inst(eng, &mut rec, "bitmvk.white_balance", |p| {
        p.set("temperature", 9000.0f32)
    });
    let left_half = everything_right_of(eng, &mut rec, 0.5);
    let masked_part = masked(
        &mut rec,
        "right",
        vec![prism_core::MaskLayer {
            combine: Combine::Add,
            ..left_half
        }],
        vec![StackEntry::Tool(warmer)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(Place::Stack, StackEntry::Masked(masked_part))
    });
    rec
}

fn with_the_preset(eng: &Engine, tools: &EditRecord, amount: f32) -> (Photo, InstanceId) {
    let mut rec = photo(eng);
    let id = rec.edit(eng.registry(), |rec| {
        let group = rec.preset(
            PresetId("warm".into()),
            "Warm",
            tools.stack(),
            tools.blobs(),
        );
        let id = group.id();
        rec.push(Place::Stack, group);
        rec.find_mask_stack_mut(id).unwrap().opacity = amount;
        id
    });
    (rec, id)
}

fn pixels(eng: &Engine, rec: &EditRecord) -> Vec<[f32; 4]> {
    working_pixels(eng, rec, RenderScale::SOURCE).0
}

#[test]
fn a_preset_at_full_amount_looks_like_its_tools_without_the_group() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let tools = preset_tools(&eng);
    let (rec, _) = with_the_preset(&eng, &tools, 1.0);
    assert_eq!(pixels(&eng, &rec), pixels(&eng, &tools));
}

#[test]
fn a_presets_amount_mixes_it_with_the_photo_under_it() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let tools = preset_tools(&eng);
    let (under, full) = (pixels(&eng, &photo(&eng)), pixels(&eng, &tools));
    let (rec, _) = with_the_preset(&eng, &tools, 0.25);
    for ((mixed, under), full) in pixels(&eng, &rec).iter().zip(&under).zip(&full) {
        for c in 0..3 {
            let wanted = under[c] + 0.25 * (full[c] - under[c]);
            assert!(
                (mixed[c] - wanted).abs() < 1e-4,
                "{mixed:?} between {under:?} and {full:?}"
            );
        }
    }
    let (rec, _) = with_the_preset(&eng, &tools, 0.0);
    assert_eq!(pixels(&eng, &rec), under);
}

#[test]
fn a_saved_record_opens_with_its_preset_group() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let (rec, id) = with_the_preset(&eng, &preset_tools(&eng), 0.5);
    let opened = reopen(&eng, &rec);
    let group = opened.find_mask_stack(id).expect("the group");
    assert_eq!(group.preset(), Some(&PresetId("warm".into())));
    assert_eq!(group.name.as_deref(), Some("Warm"));
    assert_eq!(pixels(&eng, &opened), pixels(&eng, &rec));
}
