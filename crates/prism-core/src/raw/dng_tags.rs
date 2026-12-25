use crate::calibration::{CameraCalibration, MeasuredIlluminant};
use crate::dng::Opcodes;
use crate::geom::Mat3;
use crate::noise::NoiseModel;
use rawler::RawImage;
use rawler::decoders::{Decoder, FormatHint, WellKnownIFD};
use rawler::formats::tiff::{IFD, Value};
use rawler::imgop::xyz::Illuminant;
use rawler::tags::DngTag;
use std::rc::Rc;

const CAMERA_CALIBRATION_SIGNATURE: u16 = 50931;
const PROFILE_CALIBRATION_SIGNATURE: u16 = 50932;
const D65_KELVIN: f64 = 6504.0;

#[derive(Default)]
pub(super) struct DngTags {
    ifds_in_reading_order: Vec<Rc<IFD>>,
}

struct CalibrationTags {
    illuminant: DngTag,
    color_matrix: DngTag,
    forward_matrix: DngTag,
    camera_calibration: DngTag,
}

const CALIBRATION_SLOTS: [CalibrationTags; 3] = [
    CalibrationTags {
        illuminant: DngTag::CalibrationIlluminant1,
        color_matrix: DngTag::ColorMatrix1,
        forward_matrix: DngTag::ForwardMatrix1,
        camera_calibration: DngTag::CameraCalibration1,
    },
    CalibrationTags {
        illuminant: DngTag::CalibrationIlluminant2,
        color_matrix: DngTag::ColorMatrix2,
        forward_matrix: DngTag::ForwardMatrix2,
        camera_calibration: DngTag::CameraCalibration2,
    },
    CalibrationTags {
        illuminant: DngTag::CalibrationIlluminant3,
        color_matrix: DngTag::ColorMatrix3,
        forward_matrix: DngTag::ForwardMatrix3,
        camera_calibration: DngTag::CameraCalibration3,
    },
];

impl DngTags {
    pub(super) fn of(decoder: &dyn Decoder) -> Self {
        let ifd = |known| decoder.ifd(known).ok().flatten();
        let raw_tags = ifd(WellKnownIFD::VirtualDngRawTags);
        if raw_tags.is_none() && decoder.format_hint() != FormatHint::DNG {
            return Self::default();
        }
        Self {
            ifds_in_reading_order: [
                raw_tags,
                ifd(WellKnownIFD::Raw),
                ifd(WellKnownIFD::VirtualDngRootTags),
                ifd(WellKnownIFD::Root),
            ]
            .into_iter()
            .flatten()
            .collect(),
        }
    }

    pub(super) fn is_dng(&self) -> bool {
        !self.ifds_in_reading_order.is_empty()
    }

    fn value(&self, tag: u16) -> Option<&Value> {
        self.ifds_in_reading_order
            .iter()
            .find_map(|ifd| ifd.entries().get(&tag))
            .map(|entry| &entry.value)
    }

    pub(super) fn opcodes(&self) -> Opcodes {
        let list = |tag: DngTag| match self.value(tag as u16) {
            Some(Value::Undefined(bytes) | Value::Byte(bytes)) => bytes.as_slice(),
            _ => &[],
        };
        Opcodes::parsed(list(DngTag::OpcodeList2), list(DngTag::OpcodeList3))
    }

    fn numbers(&self, tag: DngTag) -> Option<Vec<f64>> {
        let value = self.value(tag as u16)?;
        Some(match value {
            Value::Double(numbers) => numbers.clone(),
            other => (0..other.count())
                .map(|i| f64::from(other.force_f32(i)))
                .collect(),
        })
    }

    fn matrix(&self, tag: DngTag) -> Option<Mat3> {
        row_major_matrix(&self.numbers(tag)?)
    }

    pub(super) fn noise_profile(&self) -> Option<NoiseModel> {
        NoiseModel::from_dng_noise_profile(&self.numbers(DngTag::NoiseProfile)?)
    }

    fn profile_belongs_to_this_camera_body(&self) -> bool {
        let signature = |tag| match self.value(tag) {
            Some(Value::Ascii(text)) => text.first().cloned().unwrap_or_default(),
            Some(Value::Byte(bytes)) => String::from_utf8_lossy(bytes)
                .trim_end_matches('\0')
                .to_string(),
            _ => String::new(),
        };
        signature(CAMERA_CALIBRATION_SIGNATURE) == signature(PROFILE_CALIBRATION_SIGNATURE)
    }

    fn measured_illuminants(&self) -> Vec<MeasuredIlluminant> {
        let balance = self
            .numbers(DngTag::AnalogBalance)
            .and_then(|b| b.first_chunk::<3>().copied())
            .filter(|b| b.iter().all(|v| v.is_finite() && *v > 0.0))
            .map_or(Mat3::IDENTITY, Mat3::diag);
        let of_this_body = self.profile_belongs_to_this_camera_body();
        let measured: Vec<(Option<f64>, MeasuredIlluminant)> = CALIBRATION_SLOTS
            .iter()
            .filter_map(|tags| {
                let kelvin = self
                    .numbers(tags.illuminant)
                    .and_then(|v| Illuminant::try_from(*v.first()? as u16).ok())
                    .and_then(illuminant_kelvin);
                let individual = of_this_body
                    .then(|| self.matrix(tags.camera_calibration))
                    .flatten()
                    .unwrap_or(Mat3::IDENTITY);
                let measurement = MeasuredIlluminant {
                    kelvin: kelvin.unwrap_or(D65_KELVIN),
                    color_matrix: self.matrix(tags.color_matrix)?,
                    forward_matrix: self.matrix(tags.forward_matrix),
                    individual_calibration: balance.mul(&individual),
                };
                Some((kelvin, measurement))
            })
            .collect();
        known_or_first(measured)
    }

    pub(super) fn calibration(&self, raw: &RawImage) -> Option<CameraCalibration> {
        CameraCalibration::from_measurements(&self.measured_illuminants())
            .or_else(|| CameraCalibration::from_measurements(&catalogued_illuminants(raw)))
    }
}

fn known_or_first(measured: Vec<(Option<f64>, MeasuredIlluminant)>) -> Vec<MeasuredIlluminant> {
    let known: Vec<MeasuredIlluminant> = measured
        .iter()
        .filter(|(kelvin, _)| kelvin.is_some())
        .map(|(_, m)| *m)
        .collect();
    match known.is_empty() {
        true => measured.first().map(|(_, m)| *m).into_iter().collect(),
        false => known,
    }
}

fn catalogued_illuminants(raw: &RawImage) -> Vec<MeasuredIlluminant> {
    let mut by_illuminant: Vec<_> = raw.color_matrix.iter().collect();
    by_illuminant.sort_by_key(|(illuminant, _)| **illuminant as u16);
    let measured = by_illuminant
        .into_iter()
        .filter_map(|(illuminant, matrix)| {
            let kelvin = illuminant_kelvin(*illuminant);
            let numbers: Vec<f64> = matrix.iter().map(|v| f64::from(*v)).collect();
            let measurement = MeasuredIlluminant {
                kelvin: kelvin.unwrap_or(D65_KELVIN),
                color_matrix: row_major_matrix(&numbers)?,
                forward_matrix: None,
                individual_calibration: Mat3::IDENTITY,
            };
            Some((kelvin, measurement))
        })
        .collect();
    known_or_first(measured)
}

fn row_major_matrix(numbers: &[f64]) -> Option<Mat3> {
    let (rows, _) = numbers.as_chunks::<3>();
    let matrix = Mat3(*rows.first_chunk::<3>()?);
    matrix
        .0
        .iter()
        .flatten()
        .all(|v| v.is_finite())
        .then_some(matrix)
}

fn illuminant_kelvin(i: Illuminant) -> Option<f64> {
    use Illuminant as I;
    Some(match i {
        I::A | I::Tungsten => 2856.0,
        I::IsoStudioTungsten => 3200.0,
        I::WhiteFluorescent => 3450.0,
        I::Fluorescent | I::CoolWhiteFluorescent => 4150.0,
        I::B => 4874.0,
        I::D50 | I::DaylightWhiteFluorescent => 5003.0,
        I::D55 | I::Daylight | I::FineWeather | I::Flash => 5503.0,
        I::DaylightFluorescent => 6430.0,
        I::D65 | I::CloudyWeather => D65_KELVIN,
        I::C => 6774.0,
        I::D75 | I::Shade => 7504.0,
        I::Unknown => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawler::formats::tiff::Entry;

    fn ifd_with(tag: DngTag, value: Value) -> Rc<IFD> {
        let mut ifd = IFD::default();
        let entry = Entry {
            tag: tag as u16,
            value,
            embedded: None,
        };
        ifd.entries.insert(tag as u16, entry);
        Rc::new(ifd)
    }

    #[test]
    fn a_tag_missing_from_the_raw_ifd_is_read_from_the_root_ifd() {
        let forward: Vec<f64> = (0..9).map(|i| f64::from(i) * 0.1).collect();
        let tags = DngTags {
            ifds_in_reading_order: vec![
                ifd_with(DngTag::NoiseProfile, Value::Double(vec![1e-4, 1e-6])),
                ifd_with(DngTag::ForwardMatrix1, Value::Double(forward)),
            ],
        };
        assert!(tags.noise_profile().is_some());
        assert_eq!(tags.matrix(DngTag::ForwardMatrix1).unwrap().0[2][2], 0.8);
        assert!(tags.matrix(DngTag::ForwardMatrix2).is_none());
    }

    #[test]
    fn a_calibration_made_for_another_body_is_ignored() {
        let numbers = |v: &[f64]| Value::Double(v.to_vec());
        let color = [0.8, -0.25, -0.09, -0.5, 1.35, 0.16, -0.12, 0.25, 0.66];
        let body = [1.1, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.9];
        let mut tags = DngTags {
            ifds_in_reading_order: vec![
                ifd_with(DngTag::ColorMatrix1, numbers(&color)),
                ifd_with(DngTag::CameraCalibration1, numbers(&body)),
            ],
        };
        let applied = tags.measured_illuminants()[0].individual_calibration;
        assert_eq!(applied, Mat3::diag([1.1, 1.0, 0.9]));
        tags.ifds_in_reading_order.push(ifd_with(
            DngTag::CameraCalibrationSignature,
            Value::Ascii(rawler::formats::tiff::TiffAscii::new("another body")),
        ));
        let ignored = tags.measured_illuminants()[0].individual_calibration;
        assert_eq!(ignored, Mat3::IDENTITY);
    }
}
