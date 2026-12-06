//! Non-destructive export: exported JPEGs that Prism can open again with their edits.
//!
//! The exported JPEG is a normal photo with Prism's data after it, declared in its XMP the way
//! Google's Motion Photo and Ultra HDR files declare theirs (a `Container:Directory` of items
//! with `Item:Semantic`, `Item:Mime` and `Item:Length`). Viewers show the JPEG; Prism reads
//! the items. A JPEG, PNG, WebP or HEIC/AVIF original is embedded (the file is
//! self-contained); a raw original is linked by its library content key. The layout is
//! documented in `docs/formats/reeditable-jpeg.md`; keep the two in step, and keep reading
//! every version ever written.
//!
//! [`finish`] turns the engine's JPEG into the exported file (EXIF always; the container
//! when asked). [`read`] finds a container in a file being opened. Files are untrusted: every
//! length and offset is checked, the record's decompression is bounded, and anything
//! inconsistent makes [`read`] fail so the caller opens the JPEG itself. (The caller also
//! validates the record against the engine before using it.)

use crate::exif;
use prism_core::edit::{EditRecord, SourceId};
use rune::FileHandle;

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
/// The largest edit record's JSON, written or read: the writer refuses to embed a larger one,
/// the reader stops decompressing past it (and refuses frames that declare more, or a larger
/// window). Tests lower it to stay quick.
const MAX_RECORD_JSON: usize = if cfg!(test) { 1 << 20 } else { 16 << 20 };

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

/// What an export knows of the opened photo's original file. Its bytes are not kept: an
/// export that embeds it reads them again from `file`.
pub(crate) struct Original {
    /// Its content key ([`crate::content_key`]).
    pub(crate) id: SourceId,
    /// Its MIME type when a re-editable export embeds it (JPEG, PNG, WebP, HEIC/AVIF); `None`
    /// for a raw, which re-editable exports link instead.
    pub(crate) embed: Option<&'static str>,
    /// Its EXIF as a TIFF block ([`exif::extract`]).
    pub(crate) exif: Option<Vec<u8>>,
    /// The file it was opened from: the original itself, or a re-editable export with the
    /// original inside. `None` when it can't be read again.
    pub(crate) file: Option<FileHandle>,
}

impl Original {
    /// The original whose bytes are `bytes`, with content key `id`, opened from `file`.
    pub(crate) fn new(id: SourceId, bytes: &[u8], file: Option<FileHandle>) -> Self {
        Self {
            id,
            embed: embeddable_mime(bytes),
            exif: exif::extract(bytes),
            file,
        }
    }

    /// The original's bytes, read again from its file (inside it, when the file is a
    /// re-editable export), as long as they are still what was opened.
    fn bytes(&self) -> Result<Vec<u8>, String> {
        let file = self
            .file
            .as_ref()
            .ok_or("the original can't be read again")?;
        let mut bytes = file
            .read_bytes()
            .map_err(|e| format!("the original can't be read again ({e})"))?;
        if let Ok(Some((original, _))) = locate(&bytes) {
            bytes = bytes[original].to_vec();
        }
        if crate::content_key(&bytes) != self.id {
            return Err("the original changed since it was opened".into());
        }
        Ok(bytes)
    }
}

/// The MIME type of a photo file the container embeds; `None` for anything else (camera raws,
/// TIFF). Looks at the first 12 bytes only.
pub(crate) fn embeddable_mime(b: &[u8]) -> Option<&'static str> {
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
    /// Keep the original's GPS position in the exported image's EXIF.
    pub(crate) keep_location: bool,
}

/// What to tell the user about an export.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notice {
    /// One or more sentences.
    pub(crate) text: String,
    /// Something was left out (else it is information only).
    pub(crate) warning: bool,
}

/// The exported file for the engine's `jpeg` of `rec`: the original's EXIF (see
/// [`exif::for_export`]) and, with [`Options::reeditable`], the container. Never fails: what
/// can't be added is left out, and the returned notice says what and why.
pub(crate) fn finish(
    jpeg: Vec<u8>,
    original: Option<&Original>,
    rec: &EditRecord,
    opts: Options,
) -> (Vec<u8>, Option<Notice>) {
    // (sentence, warning)
    let mut notes: Vec<(String, bool)> = Vec::new();
    let exif = original.and_then(|o| o.exif.as_deref()).and_then(|t| {
        let patched =
            jpeg_size(&jpeg).and_then(|(w, h)| exif::for_export(t, w, h, opts.keep_location));
        let Some(t) = patched else {
            notes.push(("The original's EXIF couldn't be copied.".into(), true));
            return None;
        };
        if t.len() + EXIF_HEADER.len() > MAX_SEGMENT {
            notes.push(("The original's EXIF is too large to copy.".into(), true));
            return None;
        }
        Some(t)
    });
    let container = match (opts.reeditable, original) {
        (false, _) => None,
        (true, None) => {
            notes.push(("Not re-editable: the original is unknown.".into(), true));
            None
        }
        (true, Some(o)) => match container(o, rec) {
            Ok(c) => {
                let gps = o.exif.as_deref().is_some_and(exif::has_gps);
                if c.embedded && gps && !opts.keep_location {
                    notes.push(("The embedded original keeps its location.".into(), false));
                }
                Some(c)
            }
            Err(e) => {
                notes.push((format!("Not re-editable: {e}."), true));
                None
            }
        },
    };
    let notice = (!notes.is_empty()).then(|| Notice {
        text: notes
            .iter()
            .map(|n| n.0.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        warning: notes.iter().any(|n| n.1),
    });
    (assemble(&jpeg, exif.as_deref(), container.as_ref()), notice)
}

/// The XMP packet and the bytes after the JPEG.
struct Container {
    xmp: Vec<u8>,
    items: Vec<Vec<u8>>,
    /// The original is one of the items.
    embedded: bool,
}

fn container(o: &Original, rec: &EditRecord) -> Result<Container, String> {
    let json = serde_json::to_vec(rec).map_err(|e| format!("the edits can't be saved ({e})"))?;
    if json.len() > MAX_RECORD_JSON {
        return Err(format!(
            "the edits are too large to embed ({} MB)",
            json.len() >> 20
        ));
    }
    let record = ruzstd::encoding::compress_to_vec(
        json.as_slice(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    let mut items = Vec::new();
    let mut entries = Vec::new();
    if let Some(mime) = o.embed {
        let bytes = o.bytes()?;
        entries.push((ORIGINAL, mime, bytes.len()));
        items.push(bytes);
    }
    let embedded = !items.is_empty();
    entries.push((EDIT, EDIT_MIME, record.len()));
    items.push(record);
    let xmp = xmp_packet(&o.id, &entries);
    if xmp.len() + XMP_HEADER.len() > MAX_SEGMENT {
        return Err("its metadata is too large".into());
    }
    Ok(Container {
        xmp,
        items,
        embedded,
    })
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
    /// The original is in the file, at this byte range; its content key is `source`
    /// (checked).
    Embedded {
        original: std::ops::Range<usize>,
        source: SourceId,
        record: EditRecord,
    },
    /// The original is the library photo with this content key.
    Linked {
        source: SourceId,
        record: EditRecord,
    },
}

/// The container in `file`: `Ok(None)` when it has none (any file that isn't a JPEG with
/// Prism's XMP), `Err` when it has one that can't be used (damaged, truncated, an original
/// that isn't the one named, from a newer Prism); the caller then opens the JPEG itself.
pub(crate) fn read(file: &[u8]) -> Result<Option<Found>, String> {
    let (original, Layout { source, record }) = match locate(file) {
        Ok(None) => return Ok(None),
        Ok(Some((o, l))) => (Some(o), l),
        Err(Linked(l)) => (None, l),
        Err(Bad(e)) => return Err(e),
    };
    let record = decode_record(&file[record])?;
    Ok(Some(match original {
        Some(original) => {
            let source = source.ok_or("no original named")?;
            if crate::content_key(&file[original.clone()]) != source {
                return Err("its original isn't the one it names".into());
            }
            Found::Embedded {
                original,
                source,
                record,
            }
        }
        None => Found::Linked {
            source: source.ok_or("no original named")?,
            record,
        },
    }))
}

/// Where a container's items are: the record's range and the named original.
struct Layout {
    source: Option<SourceId>,
    record: std::ops::Range<usize>,
}

/// Why [`locate`] found no embedded original.
enum NotEmbedded {
    /// A valid container without one.
    Linked(Layout),
    Bad(String),
}
use NotEmbedded::{Bad, Linked};

impl From<&str> for NotEmbedded {
    fn from(e: &str) -> Self {
        Bad(e.into())
    }
}

impl From<String> for NotEmbedded {
    fn from(e: String) -> Self {
        Bad(e)
    }
}

/// The embedded original's range and the container's layout in `file`: `Ok(None)` without a
/// container, `Err(Linked)` for a container without an original. Reads the XMP and checks
/// the item arithmetic only (not the record or the original's key).
fn locate(file: &[u8]) -> Result<Option<(std::ops::Range<usize>, Layout)>, NotEmbedded> {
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
    // A property of `n` in attribute form (as written) or element form (as some tools
    // rewrite it), trimmed.
    let prop = |n: roxmltree::Node, ns: &str, name: &str| -> Option<String> {
        n.attribute((ns, name))
            .map(|v| v.trim().to_string())
            .or_else(|| {
                n.children()
                    .find(|c| c.tag_name().namespace() == Some(ns) && c.tag_name().name() == name)
                    .and_then(|c| c.text())
                    .map(|t| t.trim().to_string())
            })
    };
    // A `prism:` field anywhere in the packet: rewriters may split the fields over several
    // `rdf:Description`s.
    let field = |name: &str| {
        doc.descendants()
            .filter(|n| n.is_element())
            .find_map(|n| prop(n, NS_PRISM, name))
    };
    let Some(version) = field("Version") else {
        return Ok(None);
    };
    match version.parse::<u32>() {
        Ok(VERSION) => {}
        Ok(v) if v > VERSION => {
            return Err(format!("it was saved by a newer Prism (format {v})").into());
        }
        _ => return Err(format!("unknown format version \"{version}\"").into()),
    }
    let encoding = field("RecordEncoding").unwrap_or_default();
    if encoding != RECORD_ENCODING {
        return Err(format!("unknown edit encoding \"{encoding}\"").into());
    }
    let source = field("SourceId").map(SourceId);
    // The directory's items in file order, anywhere in the packet: (semantic, length,
    // padding). Padding is the bytes after an item, before the next one.
    let number = |n: roxmltree::Node, name: &str| -> Result<Option<u64>, NotEmbedded> {
        prop(n, NS_ITEM, name)
            .map(|v| {
                v.parse::<u64>()
                    .map_err(|_| Bad(format!("a bad item {name}")))
            })
            .transpose()
    };
    let items = doc
        .descendants()
        .filter(|n| n.tag_name().namespace() == Some(NS_CONTAINER) && n.tag_name().name() == "Item")
        .map(|n| {
            Ok((
                prop(n, NS_ITEM, "Semantic").unwrap_or_default(),
                number(n, "Length")?,
                number(n, "Padding")?.unwrap_or(0),
            ))
        })
        .collect::<Result<Vec<_>, NotEmbedded>>()?;
    if items.first().map(|i| i.0.as_str()) != Some("Primary") {
        return Err("its first item isn't the photo".into());
    }
    // The primary's padding and the items after it fill the end of the file, in order.
    let mut tail: u64 = items[0].2;
    for (_, len, pad) in &items[1..] {
        tail = tail
            .checked_add(len.ok_or("an item without a length")?)
            .and_then(|t| t.checked_add(*pad))
            .ok_or("bad item lengths")?;
    }
    let len = file.len() as u64;
    if tail >= len {
        return Err("the file is truncated".into());
    }
    // The primary JPEG ends where its padding starts.
    let end = (len - tail) as usize;
    if end < 4 || file[end - 2..end] != [0xFF, 0xD9] {
        return Err("the file is truncated or was changed".into());
    }
    let mut at = end + items[0].2 as usize;
    let (mut original, mut record) = (None, None);
    for (semantic, l, pad) in &items[1..] {
        let range = at..at + l.unwrap_or(0) as usize;
        at = range.end + *pad as usize;
        match semantic.as_str() {
            ORIGINAL if original.is_none() => original = Some(range),
            EDIT if record.is_none() => record = Some(range),
            ORIGINAL | EDIT => return Err("duplicate items".into()),
            // Others (a future gain map, …) are skipped.
            _ => {}
        }
    }
    let layout = Layout {
        source,
        record: record.ok_or("no edits in it")?,
    };
    match original {
        Some(o) => Ok(Some((o, layout))),
        None => Err(Linked(layout)),
    }
}

/// The edit record from its item's bytes (one zstd frame of JSON), decompressed a block at a
/// time and stopped past [`MAX_RECORD_JSON`]. A frame that declares a larger window or
/// content size is refused before anything is allocated.
fn decode_record(bytes: &[u8]) -> Result<EditRecord, String> {
    use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
    let bad = |e: &dyn std::fmt::Display| format!("the edits can't be read ({e})");
    let (window, content) = zstd_frame_limits(bytes).ok_or("the edits can't be read")?;
    if window > MAX_RECORD_JSON as u64 || content.is_some_and(|c| c > MAX_RECORD_JSON as u64) {
        return Err("the edits are too large".into());
    }
    let mut src = bytes;
    let mut dec = FrameDecoder::new();
    dec.init(&mut src).map_err(|e| bad(&e))?;
    let mut json = Vec::new();
    loop {
        let done = dec
            .decode_blocks(&mut src, BlockDecodingStrategy::UptoBlocks(1))
            .map_err(|e| bad(&e))?;
        if let Some(out) = dec.collect() {
            json.extend_from_slice(&out);
        }
        if json.len() + dec.can_collect() > MAX_RECORD_JSON {
            return Err("the edits are too large".into());
        }
        if done {
            break;
        }
    }
    if let Some(out) = dec.collect() {
        json.extend_from_slice(&out);
    }
    if json.len() > MAX_RECORD_JSON {
        return Err("the edits are too large".into());
    }
    serde_json::from_slice(&json).map_err(|e| bad(&e))
}

/// A zstd frame header's window size and declared content size (RFC 8878 §3.1.1.1), read
/// before decoding so a hostile frame can't make the decoder allocate its window.
fn zstd_frame_limits(b: &[u8]) -> Option<(u64, Option<u64>)> {
    if b.get(..4)? != [0x28, 0xB5, 0x2F, 0xFD] {
        return None;
    }
    let fhd = *b.get(4)?;
    let single = fhd & 0x20 != 0;
    let dict_len = [0, 1, 2, 4][(fhd & 3) as usize];
    let fcs_len = match fhd >> 6 {
        0 if single => 1,
        0 => 0,
        1 => 2,
        2 => 4,
        _ => 8,
    };
    let mut at = 5;
    let window = if single {
        None
    } else {
        let wd = *b.get(at)?;
        at += 1;
        let base = 1u64 << (10 + (wd >> 3));
        Some(base + (base / 8) * (wd & 7) as u64)
    };
    at += dict_len;
    let fcs = b.get(at..at + fcs_len)?;
    let mut v = [0u8; 8];
    v[..fcs_len].copy_from_slice(fcs);
    let content = (fcs_len > 0).then(|| u64::from_le_bytes(v) + if fcs_len == 2 { 256 } else { 0 });
    // A single-segment frame's window is its content size.
    Some((window.or(content)?, content))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::content_key;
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

    fn record(id: &SourceId) -> EditRecord {
        let mut r = EditRecord::new(SourceRef {
            id: id.clone(),
            content_hash: 7,
        });
        r.next_id = 42;
        r
    }

    /// The original `bytes`, as an open of the file holding them would describe it.
    pub(crate) fn original(bytes: &[u8]) -> Original {
        let file = FileHandle::from_bytes("original".to_string(), bytes.to_vec());
        Original::new(content_key(bytes), bytes, Some(file))
    }

    fn reeditable() -> Options {
        Options {
            reeditable: true,
            keep_location: false,
        }
    }

    /// A self-contained export of `original` with an empty record.
    pub(crate) fn export_of(original_bytes: &[u8]) -> Vec<u8> {
        let o = original(original_bytes);
        finish(jpeg(16, 16, None), Some(&o), &record(&o.id), reeditable()).0
    }

    /// A container like `finish` writes, around the items given as they are (no checks).
    pub(crate) fn container_around(source: &SourceId, original: &[u8], record: &[u8]) -> Vec<u8> {
        let xmp = xmp_packet(
            source,
            &[
                (ORIGINAL, "image/jpeg", original.len()),
                (EDIT, EDIT_MIME, record.len()),
            ],
        );
        let c = Container {
            xmp,
            items: vec![original.to_vec(), record.to_vec()],
            embedded: true,
        };
        assemble(&jpeg(16, 16, None), None, Some(&c))
    }

    /// `rec` as a record item.
    pub(crate) fn record_item(rec: &EditRecord) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(
            serde_json::to_vec(rec).unwrap().as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        )
    }

    #[test]
    fn an_embedded_original_and_its_record_come_back() {
        let original_bytes = jpeg(32, 24, Some(&exif::tests::sample_tiff()));
        let o = original(&original_bytes);
        assert_eq!(o.embed, Some("image/jpeg"));
        let rec = record(&o.id);
        let export = jpeg(64, 48, None);
        let (file, notice) = finish(export.clone(), Some(&o), &rec, reeditable());
        // The sample has GPS, which the embedded original keeps.
        assert_eq!(
            notice,
            Some(Notice {
                text: "The embedded original keeps its location.".into(),
                warning: false
            })
        );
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
                source,
                record,
            } => {
                assert_eq!(&file[r], original_bytes.as_slice());
                assert_eq!(source, o.id);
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
        // Exported again from the export itself: the same original is embedded.
        let again = Original::new(
            o.id.clone(),
            &original_bytes,
            Some(FileHandle::from_bytes("e.jpg".to_string(), file.clone())),
        );
        let (file2, _) = finish(export, Some(&again), &rec, reeditable());
        assert!(matches!(read(&file2), Ok(Some(Found::Embedded { .. }))));
    }

    #[test]
    fn an_original_changed_since_it_was_opened_is_not_embedded() {
        let bytes = jpeg(8, 8, None);
        let mut o = original(&bytes);
        o.file = Some(FileHandle::from_bytes(
            "o.jpg".to_string(),
            jpeg(9, 9, None),
        ));
        let export = jpeg(16, 16, None);
        let (file, notice) = finish(export.clone(), Some(&o), &record(&o.id), reeditable());
        let n = notice.unwrap();
        assert!(n.warning && n.text.contains("changed"), "{n:?}");
        assert_eq!(file, export);
    }

    #[test]
    fn a_raw_original_is_linked() {
        let o = Original {
            id: SourceId("photo-raw".into()),
            embed: None,
            exif: None,
            file: None,
        };
        let rec = record(&o.id);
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
        let o = original(&jpeg(8, 8, Some(&exif::tests::sample_tiff())));
        let export = jpeg(16, 16, None);
        let (file, notice) = finish(export.clone(), Some(&o), &record(&o.id), Options::default());
        assert_eq!(notice, None);
        assert!(read(&file).unwrap().is_none());
        assert!(exif::jpeg_exif(&file).is_some());
        assert!(!file.windows(XMP_HEADER.len()).any(|w| w == XMP_HEADER));
        // Without EXIF to copy, the engine's bytes are untouched.
        let bare = original(&jpeg(8, 8, None));
        let (file, _) = finish(
            export.clone(),
            Some(&bare),
            &record(&bare.id),
            Options::default(),
        );
        assert_eq!(file, export);
    }

    #[test]
    fn damaged_containers_fail_without_panicking() {
        let file = export_of(&jpeg(8, 8, None));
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
        // Byte offsets (the file isn't text, so no lossy string search).
        let find = |pat: &[u8]| file.windows(pat.len()).position(|w| w == pat).unwrap();
        // A flipped byte inside the original: it is no longer the one named.
        let (original, _) = locate(&file).ok().flatten().unwrap();
        let mut flipped = file.clone();
        flipped[original.start + 20] ^= 1;
        assert!(read(&flipped).unwrap_err().contains("isn't the one"));
        // A hostile length.
        let at = find(b"Item:Length=\"") + 13;
        let mut huge = file.clone();
        huge[at..at + 1].copy_from_slice(b"9");
        let _ = read(&huge);
        // Newer and unreadable format versions.
        let v = find(b"prism:Version=\"1\"") + 15;
        let mut newer = file.clone();
        newer[v] = b'9';
        assert!(read(&newer).unwrap_err().contains("newer"));
        newer[v] = b'x';
        assert!(read(&newer).unwrap_err().contains("unknown format version"));
    }

    #[test]
    fn padding_and_split_descriptions_are_read() {
        let bytes = jpeg(8, 8, None);
        let file = export_of(&bytes);
        let (orig, layout) = locate(&file).ok().flatten().unwrap();
        let rec_bytes = file[layout.record.clone()].to_vec();
        // The same items with 3 bytes of padding after the primary and after the original, and
        // the prism: fields in a Description of their own (as some XMP rewriters write).
        let id = content_key(&bytes);
        let xmp = format!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{NS_RDF}\">\
<rdf:Description rdf:about=\"\" xmlns:prism=\"{NS_PRISM}\">\
<prism:Version> 1 </prism:Version><prism:RecordEncoding>zstd </prism:RecordEncoding>\
<prism:SourceId> {} </prism:SourceId></rdf:Description>\
<rdf:Description rdf:about=\"\" xmlns:Container=\"{NS_CONTAINER}\" xmlns:Item=\"{NS_ITEM}\">\
<Container:Directory><rdf:Seq>\
<rdf:li><Container:Item Item:Semantic=\"Primary\" Item:Mime=\"image/jpeg\" Item:Padding=\"3\"/></rdf:li>\
<rdf:li><Container:Item Item:Semantic=\"PrismOriginal\" Item:Mime=\"image/jpeg\" Item:Length=\"{}\" Item:Padding=\"3\"/></rdf:li>\
<rdf:li><Container:Item Item:Semantic=\"PrismEdit\" Item:Mime=\"application/zstd\" Item:Length=\"{}\"/></rdf:li>\
</rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>",
            id.0,
            orig.len(),
            rec_bytes.len()
        );
        let c = Container {
            xmp: xmp.into_bytes(),
            items: vec![],
            embedded: true,
        };
        let mut out = assemble(&jpeg(16, 16, None), None, Some(&c));
        out.extend_from_slice(&[0; 3]);
        out.extend_from_slice(&bytes);
        out.extend_from_slice(&[0; 3]);
        out.extend_from_slice(&rec_bytes);
        match read(&out).unwrap().unwrap() {
            Found::Embedded {
                original, source, ..
            } => {
                assert_eq!(&out[original], bytes.as_slice());
                assert_eq!(source, id);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn decompression_bombs_are_refused() {
        // A ratio bomb: far more JSON than the cap, from a tiny frame.
        let zeros = vec![b' '; MAX_RECORD_JSON * 3];
        let bomb = ruzstd::encoding::compress_to_vec(
            zeros.as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        assert!(bomb.len() < 64 << 10);
        assert!(decode_record(&bomb).unwrap_err().contains("too large"));
        // A wide-window bomb: the header asks for a 2 GB window; refused before decoding.
        // magic, descriptor (no single segment, no size), window descriptor 2^31, then one
        // last RLE block of 1 byte.
        let wide = [
            0x28,
            0xB5,
            0x2F,
            0xFD,
            0x00,
            0x15 << 3,
            0x03,
            0x00,
            0x00,
            b' ',
        ];
        assert_eq!(zstd_frame_limits(&wide).unwrap().0, 1 << 31);
        assert!(decode_record(&wide).unwrap_err().contains("too large"));
        // A declared content size above the cap.
        let mut declared = vec![0x28, 0xB5, 0x2F, 0xFD, 0xA0];
        declared.extend_from_slice(&(MAX_RECORD_JSON as u32 * 2).to_le_bytes());
        assert!(decode_record(&declared).unwrap_err().contains("too large"));
        assert!(decode_record(b"not zstd").is_err());
        // Random frames after a valid header never panic.
        let mut x = 0x9E3779B97F4A7C15u64;
        for _ in 0..200 {
            let mut f = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x40];
            for _ in 0..64 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                f.push(x as u8);
            }
            let _ = decode_record(&f);
        }
    }

    #[test]
    fn an_oversized_record_exports_a_plain_jpeg_and_says_why() {
        let o = original(&jpeg(8, 8, None));
        let mut rec = record(&o.id);
        let data = vec![0.5f32; MAX_RECORD_JSON / 3];
        rec.blobs.insert(
            prism_core::params::BlobRef("big".into()),
            prism_core::tool::Blob {
                width: data.len() as u32,
                height: 1,
                channels: 1,
                data: data.into(),
            },
        );
        let export = jpeg(16, 16, None);
        let (file, notice) = finish(export.clone(), Some(&o), &rec, reeditable());
        let n = notice.unwrap();
        assert!(n.warning && n.text.contains("too large"), "{n:?}");
        assert_eq!(file, export);
    }
}
