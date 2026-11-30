//! Minimal ICC support for matrix/TRC RGB profiles: parse (for sources and display
//! profiles) and write (embedded in exports). LUT-based profiles are not supported.

use crate::color::{Chromaticity, ColorSpace, IccParametric, Primaries, TransferFn, bradford};
use crate::geom::Mat3;
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum IccError {
    #[error("ICC profile is truncated or malformed")]
    Malformed,
    #[error("ICC profile is not a matrix/TRC RGB profile (missing tag {0})")]
    MissingTag(&'static str),
}

const D50: Chromaticity = Chromaticity::D50;

fn be_u32(b: &[u8], at: usize) -> Result<u32, IccError> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes(s.try_into().unwrap()))
        .ok_or(IccError::Malformed)
}
fn be_u16(b: &[u8], at: usize) -> Result<u16, IccError> {
    b.get(at..at + 2)
        .map(|s| u16::from_be_bytes(s.try_into().unwrap()))
        .ok_or(IccError::Malformed)
}
fn s15(b: &[u8], at: usize) -> Result<f64, IccError> {
    Ok(be_u32(b, at)? as i32 as f64 / 65536.0)
}

fn tag<'a>(b: &'a [u8], sig: &[u8; 4]) -> Result<Option<&'a [u8]>, IccError> {
    let count = be_u32(b, 128)? as usize;
    for i in 0..count {
        let e = 132 + i * 12;
        if b.get(e..e + 4).ok_or(IccError::Malformed)? == sig {
            let (off, len) = (be_u32(b, e + 4)? as usize, be_u32(b, e + 8)? as usize);
            return b.get(off..off + len).map(Some).ok_or(IccError::Malformed);
        }
    }
    Ok(None)
}

fn xyz(t: &[u8]) -> Result<[f64; 3], IccError> {
    if t.get(0..4) != Some(b"XYZ ") {
        return Err(IccError::Malformed);
    }
    Ok([s15(t, 8)?, s15(t, 12)?, s15(t, 16)?])
}

fn trc(t: &[u8]) -> Result<TransferFn, IccError> {
    match t.get(0..4).ok_or(IccError::Malformed)? {
        b"curv" => {
            let n = be_u32(t, 8)? as usize;
            match n {
                0 => Ok(TransferFn::Linear),
                1 => Ok(TransferFn::Gamma(be_u16(t, 12)? as f64 / 256.0)),
                _ => {
                    let table: Result<Vec<f32>, _> = (0..n)
                        .map(|i| be_u16(t, 12 + 2 * i).map(|v| v as f32 / 65535.0))
                        .collect();
                    Ok(TransferFn::Table(Arc::from(table?)))
                }
            }
        }
        b"para" => {
            let function = be_u16(t, 8)? as u8;
            let nparams = [1, 3, 4, 5, 7]
                .get(function as usize)
                .copied()
                .ok_or(IccError::Malformed)?;
            let mut p = [0.0f64; 7];
            for (i, v) in p.iter_mut().enumerate().take(nparams) {
                *v = s15(t, 12 + 4 * i)?;
            }
            let para = IccParametric {
                function,
                g: p[0],
                a: p[1],
                b: p[2],
                c: p[3],
                d: p[4],
                e: p[5],
                f: p[6],
            };
            if function == 0 {
                return Ok(TransferFn::Gamma(para.g));
            }
            // Recognize the sRGB curve so it uses the exact analytic path.
            let srgb = function == 3
                && (para.g - 2.4).abs() < 1e-3
                && (para.a - 1.0 / 1.055).abs() < 1e-3
                && (para.c - 1.0 / 12.92).abs() < 1e-3;
            Ok(if srgb {
                TransferFn::Srgb
            } else {
                TransferFn::Parametric(para)
            })
        }
        _ => Err(IccError::Malformed),
    }
}

fn chroma(v: [f64; 3]) -> Chromaticity {
    let s = v[0] + v[1] + v[2];
    Chromaticity::new(v[0] / s, v[1] / s)
}

pub fn parse(b: &[u8]) -> Result<ColorSpace, IccError> {
    if b.len() < 132 || &b[36..40] != b"acsp" {
        return Err(IccError::Malformed);
    }
    let need = |sig: &'static str| -> Result<&[u8], IccError> {
        tag(b, sig.as_bytes().try_into().unwrap())?.ok_or(IccError::MissingTag(sig))
    };
    let (r, g, bl) = (
        xyz(need("rXYZ")?)?,
        xyz(need("gXYZ")?)?,
        xyz(need("bXYZ")?)?,
    );
    // Colorants are adapted to D50. Undo that adaptation to recover the real primaries.
    let (unadapt, white) = match tag(b, b"chad")? {
        Some(t) => {
            let mut m = [[0.0; 3]; 3];
            for (i, row) in m.iter_mut().enumerate() {
                for (j, v) in row.iter_mut().enumerate() {
                    *v = s15(t, 8 + 4 * (i * 3 + j))?;
                }
            }
            let inv = Mat3(m).inverse().ok_or(IccError::Malformed)?;
            let w = chroma(inv.apply(D50.to_xyz()));
            (inv, w)
        }
        None => {
            let w = tag(b, b"wtpt")?
                .map(xyz)
                .transpose()?
                .map(chroma)
                .unwrap_or(D50);
            (bradford(w, D50).inverse().unwrap(), w)
        }
    };
    let primaries = Primaries {
        r: chroma(unadapt.apply(r)),
        g: chroma(unadapt.apply(g)),
        b: chroma(unadapt.apply(bl)),
        white,
    };
    Ok(ColorSpace {
        name: "icc".into(),
        primaries,
        transfer: trc(need("rTRC")?)?,
    })
}

fn put_s15(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&((v * 65536.0).round() as i32).to_be_bytes());
}

fn xyz_tag(v: [f64; 3]) -> Vec<u8> {
    let mut t = b"XYZ \0\0\0\0".to_vec();
    v.iter().for_each(|&c| put_s15(&mut t, c));
    t
}

fn mluc(text: &str) -> Vec<u8> {
    let utf16: Vec<u8> = text.encode_utf16().flat_map(|c| c.to_be_bytes()).collect();
    let mut t = b"mluc\0\0\0\0".to_vec();
    t.extend_from_slice(&1u32.to_be_bytes());
    t.extend_from_slice(&12u32.to_be_bytes());
    t.extend_from_slice(b"enUS");
    t.extend_from_slice(&(utf16.len() as u32).to_be_bytes());
    t.extend_from_slice(&28u32.to_be_bytes());
    t.extend_from_slice(&utf16);
    t
}

fn trc_tag(tf: &TransferFn) -> Vec<u8> {
    let para = |p: IccParametric| {
        let mut t = b"para\0\0\0\0".to_vec();
        t.extend_from_slice(&(p.function as u16).to_be_bytes());
        t.extend_from_slice(&[0, 0]);
        let vals = [p.g, p.a, p.b, p.c, p.d, p.e, p.f];
        let n = [1, 3, 4, 5, 7][p.function as usize];
        vals[..n].iter().for_each(|&v| put_s15(&mut t, v));
        t
    };
    let table = |f: &dyn Fn(f64) -> f64| {
        let mut t = b"curv\0\0\0\0".to_vec();
        t.extend_from_slice(&4096u32.to_be_bytes());
        for i in 0..4096 {
            let v = f(i as f64 / 4095.0).clamp(0.0, 1.0);
            t.extend_from_slice(&((v * 65535.0).round() as u16).to_be_bytes());
        }
        t
    };
    match tf {
        TransferFn::Linear => b"curv\0\0\0\0\0\0\0\0".to_vec(),
        TransferFn::Gamma(g) => para(IccParametric {
            function: 0,
            g: *g,
            a: 0.,
            b: 0.,
            c: 0.,
            d: 0.,
            e: 0.,
            f: 0.,
        }),
        TransferFn::Srgb => para(IccParametric {
            function: 3,
            g: 2.4,
            a: 1.0 / 1.055,
            b: 0.055 / 1.055,
            c: 1.0 / 12.92,
            d: 0.04045,
            e: 0.,
            f: 0.,
        }),
        TransferFn::Parametric(p) => para(*p),
        // PQ/HLG/tables: sampled curve. Absolute-luminance semantics of PQ are not
        // expressible in a matrix/TRC profile; HDR exports should rely on CICP instead.
        other => table(&|v| other.decode(v)),
    }
}

/// Writes an ICC v4 matrix/TRC display profile describing `space`.
pub fn write(space: &ColorSpace) -> Vec<u8> {
    let to_d50 = bradford(space.primaries.white, D50);
    let m = to_d50.mul(&space.primaries.to_xyz());
    let col = |i: usize| [m.0[0][i], m.0[1][i], m.0[2][i]];
    let mut chad = b"sf32\0\0\0\0".to_vec();
    to_d50
        .0
        .iter()
        .flatten()
        .for_each(|&v| put_s15(&mut chad, v));
    let trc = trc_tag(&space.transfer);
    let tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"desc", mluc(&space.name)),
        (b"cprt", mluc("No copyright")),
        (b"wtpt", xyz_tag(D50.to_xyz())),
        (b"chad", chad),
        (b"rXYZ", xyz_tag(col(0))),
        (b"gXYZ", xyz_tag(col(1))),
        (b"bXYZ", xyz_tag(col(2))),
        (b"rTRC", trc.clone()),
        (b"gTRC", trc.clone()),
        (b"bTRC", trc),
    ];
    let mut body = Vec::new();
    let mut table = Vec::new();
    let data_start = 128 + 4 + tags.len() * 12;
    for (sig, data) in &tags {
        let off = data_start + body.len();
        table.extend_from_slice(*sig);
        table.extend_from_slice(&(off as u32).to_be_bytes());
        table.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
        while body.len() % 4 != 0 {
            body.push(0);
        }
    }
    let total = data_start + body.len();
    let mut h = vec![0u8; 128];
    h[0..4].copy_from_slice(&(total as u32).to_be_bytes());
    h[8..12].copy_from_slice(&0x0430_0000u32.to_be_bytes());
    h[12..16].copy_from_slice(b"mntr");
    h[16..20].copy_from_slice(b"RGB ");
    h[20..24].copy_from_slice(b"XYZ ");
    h[36..40].copy_from_slice(b"acsp");
    let mut ill = Vec::new();
    D50.to_xyz().iter().for_each(|&v| put_s15(&mut ill, v));
    h[68..80].copy_from_slice(&ill);
    let mut out = h;
    out.extend_from_slice(&(tags.len() as u32).to_be_bytes());
    out.extend_from_slice(&table);
    out.extend_from_slice(&body);
    out
}
