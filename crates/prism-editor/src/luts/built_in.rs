use super::{OutputSpace, StoredLut};
use crate::blob_files::blob_in;
use crate::shelf::BuiltIn;
use prism_core::lut::{LutDomain, LutSpace};
use prism_core::params::BlobRef;
use prism_core::tool::Blob;
use std::sync::LazyLock;

pub(crate) const CREDIT: &str = "Made from the RawTherapee Film Simulation Collection by Pat David, Pavlov Dmitry and Michael Ezra (CC BY-SA 4.0), resampled for Prism.";

const FILM: &str = "Film";
const BLACK_AND_WHITE: &str = "Black and white";
const CREATIVE: &str = "Creative";

struct Look {
    key: &'static str,
    name: &'static str,
    category: &'static str,
    file: &'static [u8],
    samples: BlobRef,
    points: u32,
}

macro_rules! looks {
    ($($file:literal, $name:literal, $category:expr;)*) => {
        fn looks() -> Vec<Look> {
            vec![$(look(
                $file,
                $name,
                $category,
                include_bytes!(concat!("../../assets/luts/", $file, ".lut")),
            ),)*]
        }
    };
}

looks! {
    "soft_portrait", "Soft portrait", FILM;
    "clean_negative", "Clean negative", FILM;
    "everyday_negative", "Everyday negative", FILM;
    "classic_slide", "Classic slide", FILM;
    "saturated_slide", "Saturated slide", FILM;
    "neutral_slide", "Neutral slide", FILM;
    "grainy_reportage", "Reportage", BLACK_AND_WHITE;
    "soft_gray", "Soft gray", BLACK_AND_WHITE;
    "fine_gray", "Fine gray", BLACK_AND_WHITE;
    "teal_orange", "Teal and orange", CREATIVE;
    "bleach_bypass", "Bleach bypass", CREATIVE;
    "late_sunset", "Late sunset", CREATIVE;
}

static LOOKS: LazyLock<Vec<Look>> = LazyLock::new(looks);

fn unpacked(file: &[u8]) -> Blob {
    blob_in(file).expect("a LUT that ships with the app is whole")
}

fn look(
    key: &'static str,
    name: &'static str,
    category: &'static str,
    file: &'static [u8],
) -> Look {
    let samples = unpacked(file);
    Look {
        key,
        name,
        category,
        file,
        samples: samples.content_ref(),
        points: samples.width,
    }
}

pub(super) fn on_the_shelf() -> Vec<BuiltIn<StoredLut>> {
    let looks = LOOKS.iter().map(|look| BuiltIn {
        key: look.key,
        name: look.name,
        category: look.category,
        content: StoredLut {
            samples: look.samples.clone(),
            domain: LutDomain::default(),
            points: look.points,
            input: LutSpace::Srgb,
            output: OutputSpace::SameAsInput,
        },
    });
    looks.collect()
}

pub(super) fn samples_of(samples: &BlobRef) -> Option<Blob> {
    let look = LOOKS.iter().find(|look| look.samples == *samples)?;
    Some(unpacked(look.file))
}
