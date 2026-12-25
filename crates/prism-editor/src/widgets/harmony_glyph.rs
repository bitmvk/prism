use super::*;
use prism_core::tool::Caller;

const SIZE: f32 = 20.0;
const LINE_W: f32 = 1.2;
const DOT_R: f32 = 2.0;
const TIED_REACH: f32 = 0.72;
const LOOSE_DOTS: [(f32, f32); 3] = [(205.0, 0.55), (330.0, 0.45), (75.0, 0.7)];

pub(crate) fn harmony_glyph(
    s: &State,
    id: InstanceId,
    path: &ParamPath,
    option: &EnumOption,
) -> Option<El> {
    let hues = tied_hues(s, id, path, option)?;
    Some(el().size(SIZE, SIZE).a11y_hidden().shape_with(move |_, _| {
        let c = [SIZE * 0.5; 2];
        let r = SIZE * 0.5 - 1.0;
        let mut ring = circle(c, r);
        ring.push(ring[0]);
        let mut shape = Shape::new().stroke(ring, LINE_W, Color::WHITE.alpha(0.5));
        for hue in &hues {
            let at = wheel_point(*hue, TIED_REACH, c, r);
            shape = shape
                .stroke(vec![c, at], LINE_W, Color::WHITE)
                .fill(circle(at, DOT_R), Color::WHITE);
        }
        if hues.is_empty() {
            for (hue, reach) in LOOSE_DOTS {
                let at = wheel_point(hue, reach, c, r);
                shape = shape.fill(circle(at, DOT_R), Color::WHITE);
            }
        }
        shape
    }))
}

fn tied_hues(s: &State, id: InstanceId, path: &ParamPath, option: &EnumOption) -> Option<Vec<f32>> {
    let inst = s.find_instance(id)?;
    let def = s.engine.get()?.registry().tool(inst.tool())?;
    let ParamKind::Enum {
        options, default, ..
    } = def.params.kind_at(path)?
    else {
        return None;
    };
    let tones = (options.iter().map(|o| &o.one_wheel)).find(|tones| !tones.is_empty())?;
    if option.key == *default {
        return Some(Vec::new());
    }
    let mut params = inst.params().clone();
    let chosen = ParamValue::Enum(option.key.clone());
    if params.at(path) != Some(&chosen) {
        let ctx = s.tool_ctx_cached(inst)?;
        def.apply_param(Caller::Gesture, &mut params, &ctx, path, chosen)
            .ok()?;
    }
    let hue_of = |tone: &String| Some(params.at_as::<WheelVal>(&ParamPath::key(tone))?.hue);
    tones.iter().map(hue_of).collect()
}
