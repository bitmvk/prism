use crate::exif;
use prism_core::edit::{EditRecord, SourceId};
use rune::FileHandle;
use std::ops::Range;

pub(crate) const FORMAT_VERSION: u32 = 1;

pub(crate) mod xmp_ns {
    pub(crate) const PRISM: &str = "https://github.com/bitmvk/prism/ns/xmp/1.0/";
    pub(crate) const CONTAINER: &str = "http://ns.google.com/photos/1.0/container/";
    pub(crate) const ITEM: &str = "http://ns.google.com/photos/1.0/container/item/";
    pub(crate) const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
}
use xmp_ns::{CONTAINER as NS_CONTAINER, ITEM as NS_ITEM, PRISM as NS_PRISM, RDF as NS_RDF};

mod prism_prop {
    pub(super) const VERSION: &str = "Version";
    pub(super) const RECORD_ENCODING: &str = "RecordEncoding";
    pub(super) const SOURCE_ID: &str = "SourceId";
}

mod item_prop {
    pub(super) const CONTAINER_ELEMENT: &str = "Item";
    pub(super) const SEMANTIC: &str = "Semantic";
    pub(super) const LENGTH: &str = "Length";
    pub(super) const PADDING: &str = "Padding";
}

pub(crate) mod jpeg_marker {
    pub(crate) const PREFIX: u8 = 0xFF;
    pub(crate) const SOI: [u8; 2] = [PREFIX, 0xD8];
    pub(crate) const EOI: [u8; 2] = [PREFIX, EOI_CODE];
    pub(crate) const EOI_CODE: u8 = 0xD9;
    pub(crate) const SOS_CODE: u8 = 0xDA;
    pub(crate) const APP0_CODE: u8 = 0xE0;
    pub(crate) const APP1_CODE: u8 = 0xE1;
    pub(crate) const SOF_CODES: std::ops::RangeInclusive<u8> = 0xC0..=0xCF;
    pub(crate) const DHT_CODE: u8 = 0xC4;
    pub(crate) const JPG_CODE: u8 = 0xC8;
    pub(crate) const DAC_CODE: u8 = 0xCC;
}
use jpeg_marker::PREFIX as MARKER_PREFIX;

const MARKER_BYTES: usize = 2;
const SEGMENT_LENGTH_FIELD_BYTES: usize = 2;
const MAX_SEGMENT_PAYLOAD: usize = u16::MAX as usize - SEGMENT_LENGTH_FIELD_BYTES;

const XMP_APP1_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
pub(crate) const EXIF_APP1_HEADER: &[u8] = b"Exif\0\0";

const PRIMARY_SEMANTIC: &str = "Primary";
const PRIMARY_MIME: &str = "image/jpeg";
const ORIGINAL_SEMANTIC: &str = "PrismOriginal";
const EDIT_SEMANTIC: &str = "PrismEdit";
const EDIT_MIME: &str = "application/zstd";
const RECORD_ENCODING: &str = "zstd";

const RECORD_JSON_CAP_BYTES: usize = 16 << 20;
const RECORD_JSON_CAP_BYTES_IN_TESTS: usize = 1 << 20;
const MAX_RECORD_JSON: usize = if cfg!(test) {
    RECORD_JSON_CAP_BYTES_IN_TESTS
} else {
    RECORD_JSON_CAP_BYTES
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Segment {
    pub(crate) marker: u8,
    marker_offset: usize,
    payload_start: usize,
    end: usize,
}

impl Segment {
    pub(crate) fn payload<'a>(&self, jpeg: &'a [u8]) -> &'a [u8] {
        &jpeg[self.payload_start..self.end]
    }

    fn is_exif_or_xmp(&self, jpeg: &[u8]) -> bool {
        let p = self.payload(jpeg);
        self.marker == jpeg_marker::APP1_CODE
            && (p.starts_with(EXIF_APP1_HEADER) || p.starts_with(XMP_APP1_HEADER))
    }
}

fn skip_fill_bytes(jpeg: &[u8], mut at: usize) -> usize {
    while jpeg.get(at) == Some(&MARKER_PREFIX) && jpeg.get(at + 1) == Some(&MARKER_PREFIX) {
        at += 1;
    }
    at
}

pub(crate) fn header_segments_before_sos(jpeg: &[u8]) -> impl Iterator<Item = Segment> + '_ {
    let mut at = if jpeg.starts_with(&jpeg_marker::SOI) {
        MARKER_BYTES
    } else {
        jpeg.len()
    };
    std::iter::from_fn(move || {
        at = skip_fill_bytes(jpeg, at);
        let (&ff, &marker) = (jpeg.get(at)?, jpeg.get(at + 1)?);
        if ff != MARKER_PREFIX || marker == jpeg_marker::SOS_CODE || marker == jpeg_marker::EOI_CODE
        {
            return None;
        }
        let len = u16::from_be_bytes([*jpeg.get(at + 2)?, *jpeg.get(at + 3)?]) as usize;
        let end = (at + MARKER_BYTES)
            .checked_add(len)
            .filter(|&e| len >= SEGMENT_LENGTH_FIELD_BYTES && e <= jpeg.len())?;
        let seg = Segment {
            marker,
            marker_offset: at,
            payload_start: at + MARKER_BYTES + SEGMENT_LENGTH_FIELD_BYTES,
            end,
        };
        at = end;
        Some(seg)
    })
}

fn is_frame_header(marker: u8) -> bool {
    jpeg_marker::SOF_CODES.contains(&marker)
        && !matches!(
            marker,
            jpeg_marker::DHT_CODE | jpeg_marker::JPG_CODE | jpeg_marker::DAC_CODE
        )
}

fn frame_size_px(jpeg: &[u8]) -> Option<(u32, u32)> {
    let sof = header_segments_before_sos(jpeg).find(|s| is_frame_header(s.marker))?;
    let p = sof.payload(jpeg);
    let h = u16::from_be_bytes([*p.get(1)?, *p.get(2)?]);
    let w = u16::from_be_bytes([*p.get(3)?, *p.get(4)?]);
    Some((w as u32, h as u32))
}

pub(crate) struct Original {
    pub(crate) id: SourceId,
    pub(crate) embed_mime: Option<&'static str>,
    pub(crate) exif_tiff: Option<Vec<u8>>,
    pub(crate) opened_from: Option<FileHandle>,
}

impl Original {
    pub(crate) fn new(id: SourceId, bytes: &[u8], opened_from: Option<FileHandle>) -> Self {
        Self {
            id,
            embed_mime: embeddable_mime(bytes),
            exif_tiff: exif::extract(bytes),
            opened_from,
        }
    }

    fn reread_unchanged_bytes(&self) -> Result<Vec<u8>, String> {
        let file = self
            .opened_from
            .as_ref()
            .ok_or("the original can't be read again")?;
        let mut bytes = file
            .read_bytes()
            .map_err(|e| format!("the original can't be read again ({e})"))?;
        if let Ok(Some((original, _))) = locate_items(&bytes) {
            bytes = bytes[original].to_vec();
        }
        if crate::content_key(&bytes) != self.id {
            return Err("the original changed since it was opened".into());
        }
        Ok(bytes)
    }
}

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

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Options {
    pub(crate) reeditable: bool,
    pub(crate) keep_location: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notice {
    pub(crate) text: String,
    pub(crate) warning: bool,
}

impl Notice {
    fn warn(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            warning: true,
        }
    }

    fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            warning: false,
        }
    }

    fn joined(notes: &[Notice]) -> Option<Notice> {
        (!notes.is_empty()).then(|| Notice {
            text: notes
                .iter()
                .map(|n| n.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            warning: notes.iter().any(|n| n.warning),
        })
    }
}

pub(crate) fn finish(
    jpeg: Vec<u8>,
    original: Option<&Original>,
    rec: &EditRecord,
    opts: Options,
) -> (Vec<u8>, Option<Notice>) {
    let mut notes: Vec<Notice> = Vec::new();
    let exif = original.and_then(|o| o.exif_tiff.as_deref()).and_then(|t| {
        let patched = frame_size_px(&jpeg)
            .and_then(|(w, h)| exif::for_export(t, w, h, opts.keep_location));
        let Some(t) = patched else {
            notes.push(Notice::warn("The original's EXIF couldn't be copied."));
            return None;
        };
        if t.len() + EXIF_APP1_HEADER.len() > MAX_SEGMENT_PAYLOAD {
            notes.push(Notice::warn("The original's EXIF is too large to copy."));
            return None;
        }
        Some(t)
    });
    let container = match (opts.reeditable, original) {
        (false, _) => None,
        (true, None) => {
            notes.push(Notice::warn("Not re-editable: the original is unknown."));
            None
        }
        (true, Some(o)) => match container(o, rec) {
            Ok(c) => {
                let gps = o.exif_tiff.as_deref().is_some_and(exif::has_gps);
                if c.embeds_original && gps && !opts.keep_location {
                    notes.push(Notice::info("The embedded original keeps its location."));
                }
                Some(c)
            }
            Err(e) => {
                notes.push(Notice::warn(format!("Not re-editable: {e}.")));
                None
            }
        },
    };
    (
        assemble(&jpeg, exif.as_deref(), container.as_ref()),
        Notice::joined(&notes),
    )
}

struct Container {
    xmp: Vec<u8>,
    items_after_eoi: Vec<Vec<u8>>,
    embeds_original: bool,
}

struct DirectoryEntry<'a> {
    semantic: &'a str,
    mime: &'a str,
    length: usize,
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
    if let Some(mime) = o.embed_mime {
        let bytes = o.reread_unchanged_bytes()?;
        entries.push(DirectoryEntry {
            semantic: ORIGINAL_SEMANTIC,
            mime,
            length: bytes.len(),
        });
        items.push(bytes);
    }
    let embeds_original = !items.is_empty();
    entries.push(DirectoryEntry {
        semantic: EDIT_SEMANTIC,
        mime: EDIT_MIME,
        length: record.len(),
    });
    items.push(record);
    let xmp = xmp_packet(&o.id, &entries);
    if xmp.len() + XMP_APP1_HEADER.len() > MAX_SEGMENT_PAYLOAD {
        return Err("its metadata is too large".into());
    }
    Ok(Container {
        xmp,
        items_after_eoi: items,
        embeds_original,
    })
}

fn xmp_packet(source: &SourceId, entries_after_primary: &[DirectoryEntry]) -> Vec<u8> {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;")
    };
    let mut items = format!(
        "     <rdf:li rdf:parseType=\"Resource\">\n      <Container:Item Item:Semantic=\"{PRIMARY_SEMANTIC}\" Item:Mime=\"{PRIMARY_MIME}\"/>\n     </rdf:li>\n",
    );
    for DirectoryEntry {
        semantic,
        mime,
        length,
    } in entries_after_primary
    {
        items += &format!(
            "     <rdf:li rdf:parseType=\"Resource\">\n      <Container:Item Item:Semantic=\"{semantic}\" Item:Mime=\"{mime}\" Item:Length=\"{length}\"/>\n     </rdf:li>\n"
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
prism:Version=\"{FORMAT_VERSION}\"\n\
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

fn app1_segment(header: &[u8], body: &[u8]) -> Vec<u8> {
    let mut seg = vec![MARKER_PREFIX, jpeg_marker::APP1_CODE];
    seg.extend_from_slice(
        &((header.len() + body.len() + SEGMENT_LENGTH_FIELD_BYTES) as u16).to_be_bytes(),
    );
    seg.extend_from_slice(header);
    seg.extend_from_slice(body);
    seg
}

fn assemble(jpeg: &[u8], exif: Option<&[u8]>, container: Option<&Container>) -> Vec<u8> {
    let segs: Vec<Segment> = header_segments_before_sos(jpeg).collect();
    if segs.is_empty() {
        return jpeg.to_vec();
    }
    let trailer_len = container.map_or(0, |c| c.items_after_eoi.iter().map(|i| i.len()).sum());
    let two_app1_segments = 2 * (MARKER_BYTES + u16::MAX as usize);
    let mut out = Vec::with_capacity(jpeg.len() + trailer_len + two_app1_segments);
    out.extend_from_slice(&jpeg[..MARKER_BYTES]);
    let mut after_jfif = MARKER_BYTES;
    if segs[0].marker == jpeg_marker::APP0_CODE {
        out.extend_from_slice(&jpeg[MARKER_BYTES..segs[0].end]);
        after_jfif = segs[0].end;
    }
    if let Some(t) = exif {
        out.extend_from_slice(&app1_segment(EXIF_APP1_HEADER, t));
    }
    if let Some(c) = container {
        out.extend_from_slice(&app1_segment(XMP_APP1_HEADER, &c.xmp));
    }
    for s in segs.iter().filter(|s| s.marker_offset >= after_jfif) {
        if s.is_exif_or_xmp(jpeg) {
            continue;
        }
        out.extend_from_slice(&jpeg[s.marker_offset..s.end]);
    }
    let scan_start = segs.last().map_or(after_jfif, |s| s.end.max(after_jfif));
    out.extend_from_slice(&jpeg[scan_start..]);
    if let Some(c) = container {
        for item in &c.items_after_eoi {
            out.extend_from_slice(item);
        }
    }
    out
}

#[derive(Debug)]
pub(crate) enum Found {
    Embedded {
        original: Range<usize>,
        source: SourceId,
        record: EditRecord,
    },
    Linked {
        source: SourceId,
        record: EditRecord,
    },
}

pub(crate) fn read(file: &[u8]) -> Result<Option<Found>, String> {
    let (original, Layout { source, record }) = match locate_items(file) {
        Ok(None) => return Ok(None),
        Ok(Some((o, l))) => (Some(o), l),
        Err(Linked(l)) => (None, l),
        Err(Bad(e)) => return Err(e),
    };
    let record = decode_record_within_cap(&file[record])?;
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

struct Layout {
    source: Option<SourceId>,
    record: Range<usize>,
}

enum NotEmbedded {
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

struct DirectoryItem {
    semantic: String,
    length: Option<u64>,
    padding_after: u64,
}

fn prism_xmp_payload(file: &[u8]) -> Option<&[u8]> {
    header_segments_before_sos(file).find_map(|s| {
        let p = s.payload(file);
        (s.marker == jpeg_marker::APP1_CODE && p.starts_with(XMP_APP1_HEADER))
            .then(|| &p[XMP_APP1_HEADER.len()..])
            .filter(|x| x.windows(NS_PRISM.len()).any(|w| w == NS_PRISM.as_bytes()))
    })
}

fn attribute_or_element_trimmed(n: roxmltree::Node, ns: &str, name: &str) -> Option<String> {
    n.attribute((ns, name))
        .map(|v| v.trim().to_string())
        .or_else(|| {
            n.children()
                .find(|c| c.tag_name().namespace() == Some(ns) && c.tag_name().name() == name)
                .and_then(|c| c.text())
                .map(|t| t.trim().to_string())
        })
}

fn prism_prop_in_any_description(doc: &roxmltree::Document, name: &str) -> Option<String> {
    doc.descendants()
        .filter(|n| n.is_element())
        .find_map(|n| attribute_or_element_trimmed(n, NS_PRISM, name))
}

fn directory_items_in_file_order(
    doc: &roxmltree::Document,
) -> Result<Vec<DirectoryItem>, NotEmbedded> {
    let number = |n: roxmltree::Node, name: &str| -> Result<Option<u64>, NotEmbedded> {
        attribute_or_element_trimmed(n, NS_ITEM, name)
            .map(|v| {
                v.parse::<u64>()
                    .map_err(|_| Bad(format!("a bad item {name}")))
            })
            .transpose()
    };
    doc.descendants()
        .filter(|n| {
            n.tag_name().namespace() == Some(NS_CONTAINER)
                && n.tag_name().name() == item_prop::CONTAINER_ELEMENT
        })
        .map(|n| {
            Ok(DirectoryItem {
                semantic: attribute_or_element_trimmed(n, NS_ITEM, item_prop::SEMANTIC)
                    .unwrap_or_default(),
                length: number(n, item_prop::LENGTH)?,
                padding_after: number(n, item_prop::PADDING)?.unwrap_or(0),
            })
        })
        .collect()
}

fn trailer_len_from_primary_padding(items: &[DirectoryItem]) -> Result<u64, NotEmbedded> {
    let mut tail: u64 = items[0].padding_after;
    for item in &items[1..] {
        tail = tail
            .checked_add(item.length.ok_or("an item without a length")?)
            .and_then(|t| t.checked_add(item.padding_after))
            .ok_or("bad item lengths")?;
    }
    Ok(tail)
}

fn locate_items(file: &[u8]) -> Result<Option<(Range<usize>, Layout)>, NotEmbedded> {
    let Some(xmp) = prism_xmp_payload(file) else {
        return Ok(None);
    };
    let xmp = std::str::from_utf8(xmp).map_err(|_| "its metadata isn't text")?;
    let doc = roxmltree::Document::parse(xmp).map_err(|e| format!("bad metadata: {e}"))?;
    let field = |name: &str| prism_prop_in_any_description(&doc, name);
    let Some(version) = field(prism_prop::VERSION) else {
        return Ok(None);
    };
    match version.parse::<u32>() {
        Ok(FORMAT_VERSION) => {}
        Ok(v) if v > FORMAT_VERSION => {
            return Err(format!("it was saved by a newer Prism (format {v})").into());
        }
        _ => return Err(format!("unknown format version \"{version}\"").into()),
    }
    let encoding = field(prism_prop::RECORD_ENCODING).unwrap_or_default();
    if encoding != RECORD_ENCODING {
        return Err(format!("unknown edit encoding \"{encoding}\"").into());
    }
    let source = field(prism_prop::SOURCE_ID).map(SourceId);
    let items = directory_items_in_file_order(&doc)?;
    if items.first().map(|i| i.semantic.as_str()) != Some(PRIMARY_SEMANTIC) {
        return Err("its first item isn't the photo".into());
    }
    let tail = trailer_len_from_primary_padding(&items)?;
    let len = file.len() as u64;
    if tail >= len {
        return Err("the file is truncated".into());
    }
    let primary_end = (len - tail) as usize;
    if primary_end < 4 || file[primary_end - 2..primary_end] != jpeg_marker::EOI {
        return Err("the file is truncated or was changed".into());
    }
    let mut at = primary_end + items[0].padding_after as usize;
    let (mut original, mut record) = (None, None);
    for item in &items[1..] {
        let range = at..at + item.length.unwrap_or(0) as usize;
        at = range.end + item.padding_after as usize;
        match item.semantic.as_str() {
            ORIGINAL_SEMANTIC if original.is_none() => original = Some(range),
            EDIT_SEMANTIC if record.is_none() => record = Some(range),
            ORIGINAL_SEMANTIC | EDIT_SEMANTIC => return Err("duplicate items".into()),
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

fn decode_record_within_cap(bytes: &[u8]) -> Result<EditRecord, String> {
    use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
    let bad = |e: &dyn std::fmt::Display| format!("the edits can't be read ({e})");
    let limits = zstd_frame_limits(bytes).ok_or("the edits can't be read")?;
    if limits.window > MAX_RECORD_JSON as u64
        || limits
            .content
            .is_some_and(|c| c > MAX_RECORD_JSON as u64)
    {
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

mod rfc8878 {
    pub(super) const MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
    pub(super) const SINGLE_SEGMENT_FLAG: u8 = 0x20;
    pub(super) const DICT_ID_BYTES: [usize; 4] = [0, 1, 2, 4];
    pub(super) const WINDOW_LOG_MIN: u8 = 10;
    pub(super) const TWO_BYTE_CONTENT_SIZE_OFFSET: u64 = 256;
}

struct ZstdFrameLimits {
    window: u64,
    content: Option<u64>,
}

fn zstd_frame_limits(b: &[u8]) -> Option<ZstdFrameLimits> {
    use rfc8878::*;
    if b.get(..4)? != MAGIC {
        return None;
    }
    let descriptor = *b.get(4)?;
    let single_segment = descriptor & SINGLE_SEGMENT_FLAG != 0;
    let dict_len = DICT_ID_BYTES[(descriptor & 3) as usize];
    let content_size_len = match descriptor >> 6 {
        0 if single_segment => 1,
        0 => 0,
        1 => 2,
        2 => 4,
        _ => 8,
    };
    let mut at = 5;
    let described_window = if single_segment {
        None
    } else {
        let wd = *b.get(at)?;
        at += 1;
        let base = 1u64 << (WINDOW_LOG_MIN + (wd >> 3));
        Some(base + (base / 8) * (wd & 7) as u64)
    };
    at += dict_len;
    let field = b.get(at..at + content_size_len)?;
    let mut v = [0u8; 8];
    v[..content_size_len].copy_from_slice(field);
    let content = (content_size_len > 0).then(|| {
        u64::from_le_bytes(v)
            + if content_size_len == 2 {
                TWO_BYTE_CONTENT_SIZE_OFFSET
            } else {
                0
            }
    });
    let window = if single_segment {
        content?
    } else {
        described_window?
    };
    Some(ZstdFrameLimits { window, content })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::content_key;
    use prism_core::edit::SourceRef;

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

    pub(crate) fn export_of(original_bytes: &[u8]) -> Vec<u8> {
        let o = original(original_bytes);
        finish(jpeg(16, 16, None), Some(&o), &record(&o.id), reeditable()).0
    }

    pub(crate) fn container_around(source: &SourceId, original: &[u8], record: &[u8]) -> Vec<u8> {
        let xmp = xmp_packet(
            source,
            &[
                DirectoryEntry {
                    semantic: ORIGINAL_SEMANTIC,
                    mime: "image/jpeg",
                    length: original.len(),
                },
                DirectoryEntry {
                    semantic: EDIT_SEMANTIC,
                    mime: EDIT_MIME,
                    length: record.len(),
                },
            ],
        );
        let c = Container {
            xmp,
            items_after_eoi: vec![original.to_vec(), record.to_vec()],
            embeds_original: true,
        };
        assemble(&jpeg(16, 16, None), None, Some(&c))
    }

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
        assert_eq!(o.embed_mime, Some("image/jpeg"));
        let rec = record(&o.id);
        let export = jpeg(64, 48, None);
        let (file, notice) = finish(export.clone(), Some(&o), &rec, reeditable());
        assert_eq!(
            notice,
            Some(Notice {
                text: "The embedded original keeps its location.".into(),
                warning: false
            }),
            "the sample has GPS, which the embedded original keeps"
        );
        let img = image::load_from_memory(&file).unwrap();
        assert_eq!((img.width(), img.height()), (64, 48));
        assert_eq!(
            img.to_rgb8().into_raw(),
            image::load_from_memory(&export)
                .unwrap()
                .to_rgb8()
                .into_raw(),
            "any viewer sees the export's pixels"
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
        let t = exif::jpeg_exif(&file).unwrap();
        assert!(
            exif::tests::field(t, Some(0x8825), 0x0002).is_none(),
            "the exported image's EXIF drops GPS"
        );
        assert_eq!(exif::tests::field(t, None, 0x010F).unwrap(), b"Canon\0");
        assert_eq!(
            exif::tests::field(t, Some(0x8769), 0xA002).unwrap(),
            64u32.to_le_bytes(),
            "the copied EXIF is sized to the export"
        );
        let again = Original::new(
            o.id.clone(),
            &original_bytes,
            Some(FileHandle::from_bytes("e.jpg".to_string(), file.clone())),
        );
        let (file2, _) = finish(export, Some(&again), &rec, reeditable());
        assert!(
            matches!(read(&file2), Ok(Some(Found::Embedded { .. }))),
            "exported again from the export itself, the same original is embedded"
        );
    }

    #[test]
    fn an_original_changed_since_it_was_opened_is_not_embedded() {
        let bytes = jpeg(8, 8, None);
        let mut o = original(&bytes);
        o.opened_from = Some(FileHandle::from_bytes(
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
            embed_mime: None,
            exif_tiff: None,
            opened_from: None,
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
        assert!(!file.windows(XMP_APP1_HEADER.len()).any(|w| w == XMP_APP1_HEADER));
        let bare = original(&jpeg(8, 8, None));
        let (file, _) = finish(
            export.clone(),
            Some(&bare),
            &record(&bare.id),
            Options::default(),
        );
        assert_eq!(file, export, "without EXIF to copy, the engine's bytes are untouched");
    }

    #[test]
    fn damaged_containers_fail_without_panicking() {
        let file = export_of(&jpeg(8, 8, None));
        let xmp_end = header_segments_before_sos(&file).find(|s| s.marker == jpeg_marker::APP1_CODE).unwrap().end;
        for cut in (xmp_end..file.len()).step_by(7) {
            assert!(read(&file[..cut]).is_err(), "truncated at {cut}: never a container with wrong bytes");
        }
        for cut in 0..xmp_end {
            let _ = read(&file[..cut]);
        }
        let mut longer = file.clone();
        longer.extend_from_slice(b"trailer");
        assert!(read(&longer).is_err(), "another app appended a trailer");
        for i in (0..file.len()).step_by(3) {
            let mut bad = file.clone();
            bad[i] ^= 0x55;
            let _ = read(&bad);
        }
        let find = |pat: &[u8]| file.windows(pat.len()).position(|w| w == pat).unwrap();
        let (original, _) = locate_items(&file).ok().flatten().unwrap();
        let mut flipped = file.clone();
        flipped[original.start + 20] ^= 1;
        assert!(read(&flipped).unwrap_err().contains("isn't the one"));
        let at = find(b"Item:Length=\"") + 13;
        let mut huge = file.clone();
        huge[at..at + 1].copy_from_slice(b"9");
        let _ = read(&huge);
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
        let (orig, layout) = locate_items(&file).ok().flatten().unwrap();
        let rec_bytes = file[layout.record.clone()].to_vec();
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
            items_after_eoi: vec![],
            embeds_original: true,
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
        let zeros = vec![b' '; MAX_RECORD_JSON * 3];
        let bomb = ruzstd::encoding::compress_to_vec(
            zeros.as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        assert!(bomb.len() < 64 << 10);
        assert!(
            decode_record_within_cap(&bomb).unwrap_err().contains("too large"),
            "a ratio bomb: far more JSON than the cap, from a tiny frame"
        );
        let descriptor_multi_segment_without_content_size = 0x00;
        let window_descriptor_2_pow_31 = (31 - rfc8878::WINDOW_LOG_MIN) << 3;
        let last_rle_block_header_of_1_byte = [0x03, 0x00, 0x00];
        let mut wide = rfc8878::MAGIC.to_vec();
        wide.extend_from_slice(&[
            descriptor_multi_segment_without_content_size,
            window_descriptor_2_pow_31,
        ]);
        wide.extend_from_slice(&last_rle_block_header_of_1_byte);
        wide.push(b' ');
        assert_eq!(zstd_frame_limits(&wide).unwrap().window, 1 << 31);
        assert!(
            decode_record_within_cap(&wide).unwrap_err().contains("too large"),
            "a 2 GB window is refused before decoding"
        );
        let mut declared = vec![0x28, 0xB5, 0x2F, 0xFD, 0xA0];
        declared.extend_from_slice(&(MAX_RECORD_JSON as u32 * 2).to_le_bytes());
        assert!(
            decode_record_within_cap(&declared).unwrap_err().contains("too large"),
            "a declared content size above the cap"
        );
        assert!(decode_record_within_cap(b"not zstd").is_err());
        let mut x = 0x9E3779B97F4A7C15u64;
        for _ in 0..200 {
            let mut f = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x40];
            for _ in 0..64 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                f.push(x as u8);
            }
            let _ = decode_record_within_cap(&f);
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

    #[test]
    fn format_constants_are_pinned_since_files_carry_them() {
        assert_eq!(FORMAT_VERSION, 1);
        assert_eq!(NS_PRISM, "https://github.com/bitmvk/prism/ns/xmp/1.0/");
        assert_eq!(NS_CONTAINER, "http://ns.google.com/photos/1.0/container/");
        assert_eq!(NS_ITEM, "http://ns.google.com/photos/1.0/container/item/");
        assert_eq!(XMP_APP1_HEADER, b"http://ns.adobe.com/xap/1.0/\0");
        assert_eq!(EXIF_APP1_HEADER, b"Exif\0\0");
        assert_eq!(
            (PRIMARY_SEMANTIC, ORIGINAL_SEMANTIC, EDIT_SEMANTIC),
            ("Primary", "PrismOriginal", "PrismEdit")
        );
        assert_eq!((EDIT_MIME, RECORD_ENCODING), ("application/zstd", "zstd"));
        assert_eq!(MAX_SEGMENT_PAYLOAD, 65533, "an APP segment's 16-bit length counts itself");
        assert_eq!(
            RECORD_JSON_CAP_BYTES,
            16 << 20,
            "writer and reader share one 16 MB cap on the record's JSON"
        );
    }

    #[test]
    fn the_xmp_packet_is_pinned_byte_for_byte() {
        let xmp = xmp_packet(
            &SourceId("photo-3f2a9c0d1e7b4a55-4123456".into()),
            &[
                DirectoryEntry {
                    semantic: ORIGINAL_SEMANTIC,
                    mime: "image/jpeg",
                    length: 4123456,
                },
                DirectoryEntry {
                    semantic: EDIT_SEMANTIC,
                    mime: EDIT_MIME,
                    length: 1834,
                },
            ],
        );
        let expected = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">
<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
<rdf:Description rdf:about=\"\"
xmlns:Container=\"http://ns.google.com/photos/1.0/container/\"
xmlns:Item=\"http://ns.google.com/photos/1.0/container/item/\"
xmlns:prism=\"https://github.com/bitmvk/prism/ns/xmp/1.0/\"
prism:Version=\"1\"
prism:RecordEncoding=\"zstd\"
prism:SourceId=\"photo-3f2a9c0d1e7b4a55-4123456\">
<Container:Directory>
<rdf:Seq>
     <rdf:li rdf:parseType=\"Resource\">
      <Container:Item Item:Semantic=\"Primary\" Item:Mime=\"image/jpeg\"/>
     </rdf:li>
     <rdf:li rdf:parseType=\"Resource\">
      <Container:Item Item:Semantic=\"PrismOriginal\" Item:Mime=\"image/jpeg\" Item:Length=\"4123456\"/>
     </rdf:li>
     <rdf:li rdf:parseType=\"Resource\">
      <Container:Item Item:Semantic=\"PrismEdit\" Item:Mime=\"application/zstd\" Item:Length=\"1834\"/>
     </rdf:li>
</rdf:Seq>
</Container:Directory>
</rdf:Description>
</rdf:RDF>
</x:xmpmeta>
<?xpacket end=\"w\"?>";
        assert_eq!(String::from_utf8(xmp).unwrap(), expected);
    }

    #[test]
    fn an_export_is_soi_jfif_exif_xmp_encoder_segments_eoi_then_original_then_record() {
        let original_bytes = jpeg(8, 8, Some(&exif::tests::sample_tiff()));
        let file = export_of(&original_bytes);
        assert_eq!(file[..2], [0xFF, 0xD8]);
        let segs: Vec<Segment> = header_segments_before_sos(&file).collect();
        assert_eq!(segs[0].marker, 0xE0);
        assert!(segs[0].payload(&file).starts_with(b"JFIF\0"));
        assert_eq!(segs[1].marker, 0xE1);
        assert!(segs[1].payload(&file).starts_with(b"Exif\0\0"));
        assert_eq!(segs[2].marker, 0xE1);
        assert!(segs[2].payload(&file).starts_with(b"http://ns.adobe.com/xap/1.0/\0"));
        assert!(
            segs[3..].iter().all(|s| !s.is_exif_or_xmp(&file)),
            "one EXIF and one XMP segment, both right after JFIF"
        );
        let (original, layout) = locate_items(&file).ok().flatten().unwrap();
        assert_eq!(file[original.start - 2..original.start], [0xFF, 0xD9]);
        assert_eq!(&file[original.clone()], original_bytes.as_slice());
        assert_eq!(original.end, layout.record.start, "items are written without padding");
        assert_eq!(layout.record.end, file.len(), "the record item ends the file");
        assert_eq!(file[layout.record.start..][..4], [0x28, 0xB5, 0x2F, 0xFD]);
    }

    fn directory_li(semantic: &str, attributes: &str) -> String {
        format!(
            "<rdf:li rdf:parseType=\"Resource\"><Container:Item Item:Semantic=\"{semantic}\" {attributes}/></rdf:li>"
        )
    }

    fn with_xmp_bytes(xmp: Vec<u8>, trailer: &[u8]) -> Vec<u8> {
        let c = Container {
            xmp,
            items_after_eoi: vec![trailer.to_vec()],
            embeds_original: true,
        };
        assemble(&jpeg(16, 16, None), None, Some(&c))
    }

    fn with_xmp(prism_attributes: &str, directory: &[String], trailer: &[u8]) -> Vec<u8> {
        let xmp = format!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{NS_RDF}\">\
<rdf:Description rdf:about=\"\" xmlns:Container=\"{NS_CONTAINER}\" xmlns:Item=\"{NS_ITEM}\" xmlns:prism=\"{NS_PRISM}\" {prism_attributes}>\
<Container:Directory><rdf:Seq>{}</rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>",
            directory.concat()
        );
        with_xmp_bytes(xmp.into_bytes(), trailer)
    }

    struct HandWritten {
        original: Vec<u8>,
        record: Vec<u8>,
        props: String,
        primary: String,
        original_li: String,
        record_li: String,
    }

    impl HandWritten {
        fn new() -> Self {
            let original = jpeg(8, 8, None);
            let id = content_key(&original);
            let record = record_item(&record(&id));
            Self {
                props: format!(
                    "prism:Version=\"1\" prism:RecordEncoding=\"zstd\" prism:SourceId=\"{}\"",
                    id.0
                ),
                primary: directory_li("Primary", "Item:Mime=\"image/jpeg\""),
                original_li: directory_li(
                    "PrismOriginal",
                    &format!("Item:Mime=\"image/jpeg\" Item:Length=\"{}\"", original.len()),
                ),
                record_li: directory_li(
                    "PrismEdit",
                    &format!("Item:Mime=\"application/zstd\" Item:Length=\"{}\"", record.len()),
                ),
                original,
                record,
            }
        }

        fn embedded_trailer(&self) -> Vec<u8> {
            [self.original.as_slice(), &self.record].concat()
        }

        fn embedded(&self) -> Vec<u8> {
            with_xmp(
                &self.props,
                &[
                    self.primary.clone(),
                    self.original_li.clone(),
                    self.record_li.clone(),
                ],
                &self.embedded_trailer(),
            )
        }
    }

    #[test]
    fn version_1_files_as_the_format_describes_them_are_read() {
        let h = HandWritten::new();
        let file = h.embedded();
        match read(&file).unwrap().unwrap() {
            Found::Embedded { original, .. } => assert_eq!(&file[original], h.original.as_slice()),
            other => panic!("{other:?}"),
        }
        let linked = with_xmp(&h.props, &[h.primary.clone(), h.record_li.clone()], &h.record);
        assert!(matches!(read(&linked), Ok(Some(Found::Linked { .. }))));
    }

    #[test]
    fn unknown_items_such_as_a_gain_map_are_skipped() {
        let h = HandWritten::new();
        let gain_map = [7u8; 5];
        let gain_li = directory_li("GainMap", "Item:Mime=\"image/jpeg\" Item:Length=\"5\"");
        let trailer = [gain_map.as_slice(), &h.original, &h.record].concat();
        let file = with_xmp(
            &h.props,
            &[h.primary.clone(), gain_li, h.original_li.clone(), h.record_li.clone()],
            &trailer,
        );
        match read(&file).unwrap().unwrap() {
            Found::Embedded { original, .. } => assert_eq!(&file[original], h.original.as_slice()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_jpeg_without_prism_version_is_a_plain_photo() {
        assert!(read(&jpeg(8, 8, None)).unwrap().is_none());
        let h = HandWritten::new();
        let props_without_version = h.props.replace("prism:Version=\"1\"", "");
        let file = with_xmp(
            &props_without_version,
            &[h.primary.clone(), h.original_li.clone(), h.record_li.clone()],
            &h.embedded_trailer(),
        );
        assert!(read(&file).unwrap().is_none());
    }

    #[test]
    fn each_reading_rule_rejects_the_container() {
        let h = HandWritten::new();
        let trailer = h.embedded_trailer();
        let all = [h.primary.clone(), h.original_li.clone(), h.record_li.clone()];
        let rejected = |file: &[u8], why: &str, case: &str| {
            let e = read(file).unwrap_err();
            assert!(e.contains(why), "{case}: {e}");
        };

        let mut not_utf8 = format!("<x:xmpmeta xmlns:p=\"{NS_PRISM}\">").into_bytes();
        not_utf8.push(0xFF);
        rejected(&with_xmp_bytes(not_utf8, &trailer), "isn't text", "XMP not UTF-8");
        let malformed = format!("<x:xmpmeta xmlns:p=\"{NS_PRISM}\">").into_bytes();
        rejected(&with_xmp_bytes(malformed, &trailer), "bad metadata", "XMP not well-formed");

        let gzip = h.props.replace("\"zstd\"", "\"gzip\"");
        rejected(&with_xmp(&gzip, &all, &trailer), "unknown edit encoding", "encoding");

        let primary_not_first = [h.original_li.clone(), h.record_li.clone()];
        rejected(
            &with_xmp(&h.props, &primary_not_first, &trailer),
            "first item",
            "first item isn't Primary",
        );

        let record_without_length = directory_li("PrismEdit", "Item:Mime=\"application/zstd\"");
        rejected(
            &with_xmp(
                &h.props,
                &[h.primary.clone(), h.original_li.clone(), record_without_length],
                &trailer,
            ),
            "without a length",
            "item after Primary without a length",
        );

        let padding_not_a_number =
            directory_li("Primary", "Item:Mime=\"image/jpeg\" Item:Padding=\"x\"");
        rejected(
            &with_xmp(
                &h.props,
                &[padding_not_a_number, h.original_li.clone(), h.record_li.clone()],
                &trailer,
            ),
            "bad item Padding",
            "padding isn't a number",
        );

        rejected(
            &with_xmp(&h.props, &[h.primary.clone(), h.original_li.clone()], &h.original),
            "no edits",
            "PrismEdit missing",
        );

        let twice = [h.record.as_slice(), &h.record].concat();
        rejected(
            &with_xmp(
                &h.props,
                &[h.primary.clone(), h.record_li.clone(), h.record_li.clone()],
                &twice,
            ),
            "duplicate",
            "PrismEdit twice",
        );

        let mut cut = h.embedded();
        cut.pop();
        rejected(&cut, "truncated", "lengths don't end the primary at FF D9");

        let other_source = h.props.replace("prism:SourceId=\"photo-", "prism:SourceId=\"photo-0");
        rejected(
            &with_xmp(&other_source, &all, &trailer),
            "isn't the one it names",
            "embedded original's content key isn't prism:SourceId",
        );
    }
}
