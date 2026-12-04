//! Non-destructive export: exported JPEGs that Prism can open again with their edits.
//!
//! The exported JPEG is a normal photo with Prism's data after it, declared in its XMP the way
//! Google's Motion Photo and Ultra HDR files declare theirs (a `Container:Directory` of items
//! with `Item:Semantic`, `Item:Mime` and `Item:Length`). Viewers show the JPEG; Prism reads
//! the items. A JPEG, PNG or HEIC original is embedded (the file is self-contained); a raw
//! original is linked by its library content key. The layout is documented in
//! `docs/formats/reeditable-jpeg.md`; keep the two in step, and keep reading every version
//! ever written.
//!
//! [`finish`] turns the engine's JPEG into the exported file (EXIF always; the container
//! when asked). [`read`] finds a container in a file being opened. Hostile files must not
//! panic or read out of bounds: every length and offset is checked, and anything inconsistent
//! makes [`read`] fail so the caller opens the JPEG itself.

use crate::exif;
use prism_core::edit::{EditRecord, SourceId};
use std::io::Read;
use std::sync::Arc;

/// Version of the container (`prism:Version`); bump it when the layout changes meaning.
pub(crate) const VERSION: u32 = 1;
const NS_PRISM: &str = "https://github.com/bitmvk/prism/ns/xmp/1.0/";
const NS_CONTAINER: &str = "http://ns.google.com/photos/1.0/container/";
const NS_ITEM: &str = "http://ns.google.com/photos/1.0/container/item/";
const NS_RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
/// The headers of XMP and EXIF APP1 segments.
const XMP_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const EXIF_HEADER: &[u8] = b"Exif\0\0";
/// Item semantics of Prism's items.
const ORIGINAL: &str = "PrismOriginal";
const EDIT: &str = "PrismEdit";
/// The edit record item: the record's JSON, compressed as one zstd frame.
const EDIT_MIME: &str = "application/zstd";
const RECORD_ENCODING: &str = "zstd";
/// An APP segment's payload is at most this long (its 16-bit length counts itself).
const MAX_SEGMENT: usize = 65533;
/// A compressed record larger than this is not embedded (the export is then plain). Tests
/// lower it to stay quick.
const MAX_RECORD: usize = if cfg!(test) { 1 << 20 } else { 64 << 20 };
/// Reading stops a record that decompresses past this (a hostile file's zstd bomb).
const MAX_RECORD_JSON: u64 = 512 << 20;

/// One JPEG header segment: its marker and where its payload lies.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Segment {
    pub(crate) marker: u8,
    /// The marker's offset.
    start: usize,
    /// The payload's range (after the 2-byte length).
    body: (usize, usize),
}

impl Segment {
    pub(crate) fn payload<'a>(&self, jpeg: &'a [u8]) -> &'a [u8] {
        &jpeg[self.body.0..self.body.1]
    }

    /// The offset just past the segment.
    fn end(&self) -> usize {
        self.body.1
    }
}

/// The header segments of `jpeg` (after SOI, up to but not including SOS), stopping at the
/// first one that doesn't fit.
pub(crate) fn segments(jpeg: &[u8]) -> impl Iterator<Item = Segment> + '_ {
    let mut at = if jpeg.starts_with(&[0xFF, 0xD8]) {
        2
    } else {
        jpeg.len()
    };
    std::iter::from_fn(move || {
        // Fill bytes (0xFF) may pad between segments.
        while jpeg.get(at) == Some(&0xFF) && jpeg.get(at + 1) == Some(&0xFF) {
            at += 1;
        }
        let (&ff, &marker) = (jpeg.get(at)?, jpeg.get(at + 1)?);
        if ff != 0xFF || marker == 0xDA || marker == 0xD9 {
            return None;
        }
        let len = u16::from_be_bytes([*jpeg.get(at + 2)?, *jpeg.get(at + 3)?]) as usize;
        let end = (at + 2)
            .checked_add(len)
            .filter(|&e| len >= 2 && e <= jpeg.len())?;
        let seg = Segment {
            marker,
            start: at,
            body: (at + 4, end),
        };
        at = end;
        Some(seg)
    })
}

/// The pixel size in `jpeg`'s frame header.
fn jpeg_size(jpeg: &[u8]) -> Option<(u32, u32)> {
    let sof = segments(jpeg)
        .find(|s| matches!(s.marker, 0xC0..=0xCF) && !matches!(s.marker, 0xC4 | 0xC8 | 0xCC))?;
    let p = sof.payload(jpeg);
    let h = u16::from_be_bytes([*p.get(1)?, *p.get(2)?]);
    let w = u16::from_be_bytes([*p.get(3)?, *p.get(4)?]);
    Some((w as u32, h as u32))
}

/// What an export knows of the opened photo's original file.
#[derive(Debug)]
pub(crate) struct Original {
    /// Its content key (the library's record key, [`crate::content_key`]).
    pub(crate) id: SourceId,
    /// The MIME type and bytes of an original small enough to embed (JPEG, PNG, HEIC/AVIF,
    /// WebP); `None` for a raw, which re-editable exports link instead.
    pub(crate) embed: Option<(&'static str, Arc<Vec<u8>>)>,
    /// Its EXIF as a TIFF block ([`exif::extract`]).
    pub(crate) exif: Option<Vec<u8>>,
}

impl Original {
    /// The original whose bytes are `bytes`, with content key `id`.
    pub(crate) fn new(id: SourceId, bytes: Arc<Vec<u8>>) -> Self {
        let exif = exif::extract(&bytes);
        Self {
            id,
            embed: embeddable_mime(&bytes).map(|m| (m, bytes)),
            exif,
        }
    }
}

/// The MIME type of a photo file the container embeds; `None` for anything else (camera raws).
fn embeddable_mime(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if b.get(4..8) == Some(b"ftyp") {
        return match b.get(8..12)? {
            b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => {
                Some("image/heic")
            }
            b"avif" | b"avis" => Some("image/avif"),
            _ => None,
        };
    }
    None
}

/// Export choices from Settings.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Options {
    /// Non-destructive export: add the container.
    pub(crate) reeditable: bool,
    /// Keep the original's GPS position in the EXIF.
    pub(crate) keep_location: bool,
}

/// The exported file for the engine's `jpeg` of `rec`: the original's EXIF (see
/// [`exif::for_export`]) and, with [`Options::reeditable`], the container. Never fails: what
/// can't be added is left out, and the returned notice says what and why.
pub(crate) fn finish(
    jpeg: Vec<u8>,
    original: Option<&Original>,
    rec: &EditRecord,
    opts: Options,
) -> (Vec<u8>, Option<String>) {
    let mut notes = Vec::new();
    let exif = original.and_then(|o| o.exif.as_deref()).and_then(|t| {
        let (w, h) = jpeg_size(&jpeg)?;
        let t = exif::for_export(t, w, h, opts.keep_location)?;
        if t.len() + EXIF_HEADER.len() > MAX_SEGMENT {
            notes.push("the original's EXIF is too large to copy".to_string());
            return None;
        }
        Some(t)
    });
    let container = match (opts.reeditable, original) {
        (false, _) => None,
        (true, None) => {
            notes.push("not re-editable: the original is unknown".into());
            None
        }
        (true, Some(o)) => match container(o, rec) {
            Ok(c) => Some(c),
            Err(e) => {
                notes.push(format!("not re-editable: {e}"));
                None
            }
        },
    };
    let notice = (!notes.is_empty()).then(|| notes.join("; "));
    (assemble(&jpeg, exif.as_deref(), container.as_ref()), notice)
}

/// The XMP packet and the bytes after the JPEG.
struct Container {
    xmp: Vec<u8>,
    items: Vec<Arc<Vec<u8>>>,
}

fn container(o: &Original, rec: &EditRecord) -> Result<Container, String> {
    let json = serde_json::to_vec(rec).map_err(|e| format!("the edits can't be saved ({e})"))?;
    let record = ruzstd::encoding::compress_to_vec(
        json.as_slice(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    if record.len() > MAX_RECORD {
        return Err(format!(
            "the edits are too large to embed ({} MB)",
            record.len() >> 20
        ));
    }
    let mut items = Vec::new();
    let mut entries = Vec::new();
    if let Some((mime, bytes)) = &o.embed {
        entries.push((ORIGINAL, *mime, bytes.len()));
        items.push(bytes.clone());
    }
    entries.push((EDIT, EDIT_MIME, record.len()));
    items.push(Arc::new(record));
    let xmp = xmp_packet(&o.id, &entries);
    if xmp.len() + XMP_HEADER.len() > MAX_SEGMENT {
        return Err("its metadata is too large".into());
    }
    Ok(Container { xmp, items })
}

/// The XMP packet: the container directory (`Primary` first, then `entries` as
/// `(semantic, mime, length)`, in file order) and the `prism:` fields.
fn xmp_packet(source: &SourceId, entries: &[(&str, &str, usize)]) -> Vec<u8> {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;")
    };
    let mut items = String::from(
        "     <rdf:li rdf:parseType=\"Resource\">\n      <Container:Item Item:Semantic=\"Primary\" Item:Mime=\"image/jpeg\"/>\n     </rdf:li>\n",
    );
    for (semantic, mime, len) in entries {
        items += &format!(
            "     <rdf:li rdf:parseType=\"Resource\">\n      <Container:Item Item:Semantic=\"{semantic}\" Item:Mime=\"{mime}\" Item:Length=\"{len}\"/>\n     </rdf:li>\n"
        );
    }
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"{NS_RDF}\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:Container=\"{NS_CONTAINER}\"\n\
    xmlns:Item=\"{NS_ITEM}\"\n\
    xmlns:prism=\"{NS_PRISM}\"\n\
    prism:Version=\"{VERSION}\"\n\
    prism:RecordEncoding=\"{RECORD_ENCODING}\"\n\
    prism:SourceId=\"{}\">\n\
   <Container:Directory>\n\
    <rdf:Seq>\n\
{items}\
    </rdf:Seq>\n\
   </Container:Directory>\n\
  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>",
        esc(&source.0)
    )
    .into_bytes()
}

/// `jpeg` with `exif` and the container's XMP as APP1 segments right after SOI (and after a
/// leading JFIF APP0), any EXIF or XMP segments it had left out, and the container's items
/// after its end.
fn assemble(jpeg: &[u8], exif: Option<&[u8]>, container: Option<&Container>) -> Vec<u8> {
    let segs: Vec<Segment> = segments(jpeg).collect();
    if segs.is_empty() {
        return jpeg.to_vec();
    }
    let extra = container.map_or(0, |c| c.items.iter().map(|i| i.len()).sum());
    let mut out = Vec::with_capacity(jpeg.len() + extra + (2 << 16));
    out.extend_from_slice(&jpeg[..2]);
    let mut rest = 2;
    if segs[0].marker == 0xE0 {
        out.extend_from_slice(&jpeg[2..segs[0].end()]);
        rest = segs[0].end();
    }
    let app1 = |out: &mut Vec<u8>, header: &[u8], body: &[u8]| {
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((header.len() + body.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(header);
        out.extend_from_slice(body);
    };
    if let Some(t) = exif {
        app1(&mut out, EXIF_HEADER, t);
    }
    if let Some(c) = container {
        app1(&mut out, XMP_HEADER, &c.xmp);
    }
    // The encoder's own segments, minus any EXIF/XMP (the engine writes none today).
    for s in segs.iter().filter(|s| s.start >= rest) {
        let p = s.payload(jpeg);
        if s.marker == 0xE1 && (p.starts_with(EXIF_HEADER) || p.starts_with(XMP_HEADER)) {
            continue;
        }
        out.extend_from_slice(&jpeg[s.start..s.end()]);
    }
    let body = segs.last().map_or(rest, |s| s.end().max(rest));
    out.extend_from_slice(&jpeg[body..]);
    if let Some(c) = container {
        for item in &c.items {
            out.extend_from_slice(item);
        }
    }
    out
}

/// A container found in a file being opened.
#[derive(Debug)]
pub(crate) enum Found {
    /// The original is in the file, at this byte range.
    Embedded {
        original: std::ops::Range<usize>,
        record: EditRecord,
    },
    /// The original is the library photo with this content key.
    Linked {
        source: SourceId,
        record: EditRecord,
    },
}

/// The container in `file`: `Ok(None)` when it has none (any file that isn't a JPEG with
/// Prism's XMP), `Err` when it has one that can't be used (damaged, truncated, from a newer
/// Prism); the caller then opens the JPEG itself.
pub(crate) fn read(file: &[u8]) -> Result<Option<Found>, String> {
    let Some(xmp) = segments(file).find_map(|s| {
        let p = s.payload(file);
        (s.marker == 0xE1 && p.starts_with(XMP_HEADER))
            .then(|| &p[XMP_HEADER.len()..])
            .filter(|x| x.windows(NS_PRISM.len()).any(|w| w == NS_PRISM.as_bytes()))
    }) else {
        return Ok(None);
    };
    let xmp = std::str::from_utf8(xmp).map_err(|_| "its metadata isn't text")?;
    let doc = roxmltree::Document::parse(xmp).map_err(|e| format!("bad metadata: {e}"))?;
    // A property in attribute form (as written) or element form (as some tools rewrite it).
    let prop = |n: roxmltree::Node, ns: &str, name: &str| -> Option<String> {
        n.attribute((ns, name)).map(str::to_string).or_else(|| {
            n.children()
                .find(|c| c.tag_name().namespace() == Some(ns) && c.tag_name().name() == name)
                .and_then(|c| c.text())
                .map(|t| t.trim().to_string())
        })
    };
    let Some(desc) = doc
        .descendants()
        .find(|n| n.is_element() && prop(*n, NS_PRISM, "Version").is_some())
    else {
        return Ok(None);
    };
    let version = prop(desc, NS_PRISM, "Version").unwrap_or_default();
    if version.trim() != VERSION.to_string() {
        return Err(format!("it was saved by a newer Prism (format {version})"));
    }
    let encoding = prop(desc, NS_PRISM, "RecordEncoding").unwrap_or_default();
    if encoding != RECORD_ENCODING {
        return Err(format!("unknown edit encoding \"{encoding}\""));
    }
    let source = prop(desc, NS_PRISM, "SourceId").map(SourceId);
    // The directory's items in file order: (semantic, length).
    let items: Vec<(String, Option<u64>)> = desc
        .descendants()
        .filter(|n| n.tag_name().namespace() == Some(NS_CONTAINER) && n.tag_name().name() == "Item")
        .map(|n| {
            let len = prop(n, NS_ITEM, "Length").map(|l| l.parse::<u64>());
            (prop(n, NS_ITEM, "Semantic").unwrap_or_default(), len)
        })
        .map(|(s, l)| match l {
            Some(Err(_)) => Err("a bad item length"),
            Some(Ok(l)) => Ok((s, Some(l))),
            None => Ok((s, None)),
        })
        .collect::<Result<_, _>>()?;
    if items.first().map(|i| i.0.as_str()) != Some("Primary") {
        return Err("its first item isn't the photo".into());
    }
    // The items after the primary image fill the end of the file, in order.
    let mut tail: u64 = 0;
    for (_, len) in &items[1..] {
        tail = tail
            .checked_add(len.ok_or("an item without a length")?)
            .ok_or("bad item lengths")?;
    }
    let len = file.len() as u64;
    if tail >= len {
        return Err("the file is truncated".into());
    }
    let mut at = (len - tail) as usize;
    // The primary JPEG ends right where the items start.
    if at < 4 || file[at - 2..at] != [0xFF, 0xD9] {
        return Err("the file is truncated or was changed".into());
    }
    let (mut original, mut record) = (None, None);
    for (semantic, l) in &items[1..] {
        let range = at..at + l.unwrap_or(0) as usize;
        at = range.end;
        match semantic.as_str() {
            ORIGINAL if original.is_none() => original = Some(range),
            EDIT if record.is_none() => record = Some(range),
            ORIGINAL | EDIT => return Err("duplicate items".into()),
            // Others (a future gain map, …) are skipped.
            _ => {}
        }
    }
    let record = decode_record(&file[record.ok_or("no edits in it")?])?;
    Ok(Some(match original {
        Some(original) => Found::Embedded { original, record },
        None => Found::Linked {
            source: source.ok_or("no original named")?,
            record,
        },
    }))
}

/// The edit record from its item's bytes (zstd-compressed JSON).
fn decode_record(bytes: &[u8]) -> Result<EditRecord, String> {
    let dec = ruzstd::decoding::StreamingDecoder::new(bytes)
        .map_err(|e| format!("the edits can't be read ({e})"))?;
    let mut json = Vec::new();
    dec.take(MAX_RECORD_JSON + 1)
        .read_to_end(&mut json)
        .map_err(|e| format!("the edits can't be read ({e})"))?;
    if json.len() as u64 > MAX_RECORD_JSON {
        return Err("the edits are too large".into());
    }
    serde_json::from_slice(&json).map_err(|e| format!("the edits can't be read ({e})"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use prism_core::edit::SourceRef;

    /// A plain `w × h` JPEG from the `image` encoder (as the engine writes it).
    pub(crate) fn jpeg(w: u32, h: u32, exif: Option<&[u8]>) -> Vec<u8> {
        let img =
            image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 7) as u8, (y * 5) as u8, 90]));
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
            .encode_image(&img)
            .unwrap();
        match exif {
            Some(t) => assemble(&out, Some(t), None),
            None => out,
        }
    }

    fn record(id: &str) -> EditRecord {
        let mut r = EditRecord::new(SourceRef {
            id: SourceId(id.into()),
            content_hash: 7,
        });
        r.next_id = 42;
        r
    }

    fn reeditable() -> Options {
        Options {
            reeditable: true,
            keep_location: false,
        }
    }

    #[test]
    fn an_embedded_original_and_its_record_come_back() {
        let original = jpeg(32, 24, Some(&exif::tests::sample_tiff()));
        let o = Original::new(SourceId("photo-orig".into()), Arc::new(original.clone()));
        assert_eq!(o.embed.as_ref().unwrap().0, "image/jpeg");
        let rec = record("photo-orig");
        let export = jpeg(64, 48, None);
        let (file, notice) = finish(export.clone(), Some(&o), &rec, reeditable());
        assert_eq!(notice, None);
        // Any viewer sees the export's pixels.
        let img = image::load_from_memory(&file).unwrap();
        assert_eq!((img.width(), img.height()), (64, 48));
        assert_eq!(
            img.to_rgb8().into_raw(),
            image::load_from_memory(&export)
                .unwrap()
                .to_rgb8()
                .into_raw()
        );
        match read(&file).unwrap().unwrap() {
            Found::Embedded {
                original: r,
                record,
            } => {
                assert_eq!(&file[r], original.as_slice());
                assert_eq!(record, rec);
            }
            other => panic!("{other:?}"),
        }
        // The copied EXIF: GPS gone, the rest kept, sized to the export.
        let t = exif::jpeg_exif(&file).unwrap();
        assert!(exif::tests::field(t, Some(0x8825), 0x0002).is_none());
        assert_eq!(exif::tests::field(t, None, 0x010F).unwrap(), b"Canon\0");
        assert_eq!(
            exif::tests::field(t, Some(0x8769), 0xA002).unwrap(),
            64u32.to_le_bytes()
        );
    }

    #[test]
    fn a_raw_original_is_linked() {
        let o = Original {
            id: SourceId("photo-raw".into()),
            embed: None,
            exif: None,
        };
        let rec = record("photo-raw");
        let export = jpeg(16, 16, None);
        let (file, _) = finish(export.clone(), Some(&o), &rec, reeditable());
        assert!(file.len() < export.len() + 4096, "only the record is added");
        match read(&file).unwrap().unwrap() {
            Found::Linked { source, record } => {
                assert_eq!(source.0, "photo-raw");
                assert_eq!(record, rec);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn without_the_setting_only_exif_is_added() {
        let original = jpeg(8, 8, Some(&exif::tests::sample_tiff()));
        let o = Original::new(SourceId("photo-o".into()), Arc::new(original));
        let export = jpeg(16, 16, None);
        let (file, notice) = finish(
            export.clone(),
            Some(&o),
            &record("photo-o"),
            Options::default(),
        );
        assert_eq!(notice, None);
        assert!(read(&file).unwrap().is_none());
        assert!(exif::jpeg_exif(&file).is_some());
        assert!(!file.windows(XMP_HEADER.len()).any(|w| w == XMP_HEADER));
        // Without EXIF to copy, the engine's bytes are untouched.
        let bare = Original::new(SourceId("photo-b".into()), Arc::new(jpeg(8, 8, None)));
        let (file, _) = finish(
            export.clone(),
            Some(&bare),
            &record("photo-b"),
            Options::default(),
        );
        assert_eq!(file, export);
    }

    #[test]
    fn damaged_containers_fail_without_panicking() {
        let original = jpeg(8, 8, None);
        let o = Original::new(SourceId("photo-o".into()), Arc::new(original));
        let (file, _) = finish(
            jpeg(16, 16, None),
            Some(&o),
            &record("photo-o"),
            reeditable(),
        );
        // Truncated anywhere after the XMP: never a container with wrong bytes.
        let xmp_end = segments(&file).find(|s| s.marker == 0xE1).unwrap().end();
        for cut in (xmp_end..file.len()).step_by(7) {
            assert!(read(&file[..cut]).is_err(), "cut at {cut}");
        }
        for cut in 0..xmp_end {
            let _ = read(&file[..cut]);
        }
        // Bytes appended (another app adding a trailer) or flipped.
        let mut longer = file.clone();
        longer.extend_from_slice(b"trailer");
        assert!(read(&longer).is_err());
        for i in (0..file.len()).step_by(3) {
            let mut bad = file.clone();
            bad[i] ^= 0x55;
            let _ = read(&bad);
        }
        // A hostile length.
        // Byte offsets (the file isn't text, so no lossy string search).
        let find = |pat: &[u8]| file.windows(pat.len()).position(|w| w == pat).unwrap();
        let at = find(b"Item:Length=\"") + 13;
        let mut huge = file.clone();
        huge[at..at + 1].copy_from_slice(b"9");
        let _ = read(&huge);
        // A newer format version.
        let v = find(b"prism:Version=\"1\"") + 15;
        let mut newer = file.clone();
        newer[v] = b'9';
        assert!(read(&newer).unwrap_err().contains("newer"));
        // A zstd bomb is cut off rather than inflated (checked through the limit).
        assert!(decode_record(b"not zstd").is_err());
    }

    #[test]
    fn an_oversized_record_exports_a_plain_jpeg_and_says_why() {
        let o = Original::new(SourceId("photo-o".into()), Arc::new(jpeg(8, 8, None)));
        let mut rec = record("photo-o");
        // Incompressible blob data, past the cap.
        let mut x = 0x2545F4914F6CDD1Du64;
        let noise: Vec<f32> = (0..MAX_RECORD / 2)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                f32::from_bits((x as u32 & 0x007F_FFFF) | 0x3F00_0000)
            })
            .collect();
        rec.blobs.insert(
            prism_core::params::BlobRef("noise".into()),
            prism_core::tool::Blob {
                width: noise.len() as u32,
                height: 1,
                channels: 1,
                data: noise,
            },
        );
        let export = jpeg(16, 16, None);
        let (file, notice) = finish(export.clone(), Some(&o), &rec, reeditable());
        assert!(notice.unwrap().contains("too large"));
        assert_eq!(file, export);
    }
}
