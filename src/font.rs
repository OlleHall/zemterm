//! Font discovery (fontdb), glyph rasterization (swash) and glyph caching.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::process::Command;
use std::rc::Rc;
use std::thread;

use fontdb::{Database, Family, ID, Query, Stretch, Style as FStyle, Weight};
use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::{Angle, Format, Transform};
use swash::{CacheKey, FontRef};

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;

enum FontBytes {
    Mapped(memmap2::Mmap),
    Owned(Vec<u8>),
}

impl FontBytes {
    fn bytes(&self) -> &[u8] {
        match self {
            FontBytes::Mapped(m) => m,
            FontBytes::Owned(v) => v,
        }
    }
}

/// Font data, memory-mapped from the font file when possible.
pub struct Face {
    data: FontBytes,
    offset: u32,
    key: CacheKey,
    /// Value of the `wght` axis to use for bold if this is a variable font.
    wght_axis: bool,
}

impl Face {
    fn font_ref(&self) -> FontRef<'_> {
        FontRef { data: self.data.bytes(), offset: self.offset, key: self.key }
    }

    fn has_char(&self, c: char) -> bool {
        self.font_ref().charmap().map(c) != 0
    }
}

pub struct Glyph {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    /// RGBA data instead of an alpha mask.
    pub color: bool,
    pub data: Vec<u8>,
    pub advance: f32,
}

#[derive(Clone)]
struct FaceSlot {
    face: Rc<Face>,
    synth_bold: bool,
    synth_italic: bool,
    /// Use `wght=700` on a variable font.
    var_bold: bool,
}

/// A font family at a specific pixel size, with cell metrics for the terminal grid.
pub struct FontSet {
    pub px: f32,
    slots: [FaceSlot; 4],
    pub cell_w: i32,
    pub cell_h: i32,
    /// Baseline offset from the top of a cell.
    pub baseline: i32,
    pub underline_pos: i32,
    pub underline_thickness: i32,
    pub strike_pos: i32,
}

pub type SetId = usize;

// One budget across all sizes and font families. Missing glyphs count too.
const MAX_GLYPHS: usize = 32_768;
const MAX_BITMAP_BYTES: usize = 32 << 20;
type GlyphKey = (SetId, char, u8);

#[derive(Default)]
struct GlyphCache {
    entries: HashMap<GlyphKey, Option<Rc<Glyph>>>,
    order: VecDeque<GlyphKey>,
    bytes: usize,
}

impl GlyphCache {
    /// Called only on a cache miss. Eviction in insertion order keeps hits cheap.
    fn insert(&mut self, key: GlyphKey, glyph: Option<Rc<Glyph>>) {
        let size = |g: &Option<Rc<Glyph>>| g.as_ref().map_or(0, |g| g.data.capacity());
        let bytes = size(&glyph);
        if bytes > MAX_BITMAP_BYTES {
            return;
        }
        while self.order.len() >= MAX_GLYPHS || self.bytes + bytes > MAX_BITMAP_BYTES {
            let oldest = self.order.pop_front().unwrap();
            self.bytes -= size(&self.entries.remove(&oldest).unwrap());
        }
        self.bytes += bytes;
        self.order.push_back(key);
        self.entries.insert(key, glyph);
    }
}

pub struct FontLibrary {
    glyphs: GlyphCache,
    db: Database,
    faces: HashMap<ID, Rc<Face>>,
    sets: Vec<FontSet>,
    set_index: HashMap<(String, u32), SetId>,
    fallback_order: Vec<ID>,
    fallback_cache: HashMap<char, Option<ID>>,
    scaler: ScaleContext,
    /// Lower-case family name -> display name.
    families: BTreeMap<String, String>,
    mono_families: Vec<String>,
    pub default_mono: String,
    pub ui_family: String,
}

const FALLBACKS: &[&str] = &[
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Liberation Mono",
    "Hack",
    "Noto Sans Symbols",
    "Noto Sans Symbols 2",
    "Noto Sans Math",
    "Symbols Nerd Font",
    "Noto Color Emoji",
    "Noto Emoji",
    "Noto Sans CJK SC",
    "Noto Sans CJK JP",
    "Noto Sans Mono CJK SC",
    "Droid Sans Fallback",
    "WenQuanYi Micro Hei",
    "DejaVu Sans",
    "Noto Sans",
    "FreeMono",
    "FreeSerif",
    "Symbola",
    "Unifont",
];

fn fc_match(pattern: &str) -> Option<String> {
    let out = Command::new("fc-match").args(["-f", "%{family[0]}", pattern]).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!s.is_empty()).then_some(s)
}

impl FontLibrary {
    pub fn new() -> FontLibrary {
        // fc-match knows the desktop's preferred fonts; run it while the database loads.
        let fc_mono = thread::spawn(|| fc_match("monospace"));
        let fc_sans = thread::spawn(|| fc_match("sans-serif"));
        let mut db = Database::new();
        db.load_system_fonts();

        let mut families = BTreeMap::new();
        let mut mono = BTreeMap::new();
        for face in db.faces() {
            if let Some((name, _)) = face.families.first() {
                families.entry(name.to_lowercase()).or_insert_with(|| name.clone());
                if face.monospaced {
                    mono.entry(name.to_lowercase()).or_insert_with(|| name.clone());
                }
            }
        }

        let mut lib = FontLibrary {
            glyphs: GlyphCache::default(),
            db,
            faces: HashMap::new(),
            sets: Vec::new(),
            set_index: HashMap::new(),
            fallback_order: Vec::new(),
            fallback_cache: HashMap::new(),
            scaler: ScaleContext::new(),
            families,
            mono_families: mono.into_values().collect(),
            default_mono: String::new(),
            ui_family: String::new(),
        };

        let pick = |lib: &FontLibrary, fc: Option<String>, prefs: &[&str]| -> String {
            fc.and_then(|f| lib.canonical_family(&f))
                .or_else(|| prefs.iter().find_map(|p| lib.canonical_family(p)))
                .or_else(|| lib.mono_families.first().cloned())
                .or_else(|| lib.families.values().next().cloned())
                .unwrap_or_default()
        };
        lib.default_mono = pick(
            &lib,
            fc_mono.join().ok().flatten(),
            &["Hack", "DejaVu Sans Mono", "Noto Sans Mono", "Liberation Mono", "Ubuntu Mono"],
        );
        lib.ui_family =
            pick(&lib, fc_sans.join().ok().flatten(), &["Noto Sans", "DejaVu Sans", "Liberation Sans", "Cantarell"]);

        lib.fallback_order =
            FALLBACKS.iter().filter_map(|name| lib.query(name, false, false).map(|(id, _, _)| id)).collect();
        lib
    }

    /// Monospace families, sorted.
    pub fn mono_families(&self) -> &[String] {
        &self.mono_families
    }

    /// All families, sorted.
    pub fn all_families(&self) -> Vec<String> {
        self.families.values().cloned().collect()
    }

    pub fn canonical_family(&self, name: &str) -> Option<String> {
        self.families.get(&name.trim().to_lowercase()).cloned()
    }

    /// Resolve a configured family name ("" means the system default).
    pub fn resolve_family(&self, name: &str) -> String {
        let n = name.trim();
        if n.is_empty() || n.eq_ignore_ascii_case("monospace") {
            return self.default_mono.clone();
        }
        self.canonical_family(n).unwrap_or_else(|| self.default_mono.clone())
    }

    fn query(&self, family: &str, bold: bool, italic: bool) -> Option<(ID, bool, bool)> {
        let families = [Family::Name(family)];
        let q = Query {
            families: &families,
            weight: if bold { Weight::BOLD } else { Weight::NORMAL },
            stretch: Stretch::Normal,
            style: if italic { FStyle::Italic } else { FStyle::Normal },
        };
        let id = self.db.query(&q)?;
        let info = self.db.face(id)?;
        Some((id, info.weight.0 >= 600, info.style != FStyle::Normal))
    }

    fn load(&mut self, id: ID) -> Option<Rc<Face>> {
        if let Some(f) = self.faces.get(&id) {
            return Some(f.clone());
        }
        let (source, index) = self.db.face_source(id)?;
        let mapped = match &source {
            fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => File::open(path)
                .ok()
                // SAFETY: font files are not expected to change while mapped (as in fontdb).
                .and_then(|f| unsafe { memmap2::Mmap::map(&f) }.ok())
                .map(FontBytes::Mapped),
            fontdb::Source::Binary(_) => None,
        };
        let data = match mapped {
            Some(m) => m,
            None => FontBytes::Owned(self.db.with_face_data(id, |data, _| data.to_vec())?),
        };
        let (offset, key, wght_axis) = {
            let font = FontRef::from_index(data.bytes(), index as usize)?;
            let wght = u32::from_be_bytes(*b"wght");
            let has_wght = font.variations().any(|v| v.tag() == wght && v.max_value() >= 700.0);
            (font.offset, font.key, has_wght)
        };
        let face = Rc::new(Face { data, offset, key, wght_axis });
        self.faces.insert(id, face.clone());
        Some(face)
    }

    /// Pixel size for a point size at the given scale factor.
    pub fn px_for(size_pt: f32, scale: f64) -> f32 {
        (size_pt * scale as f32 * 96.0 / 72.0).max(2.0)
    }

    /// Get (or create) the font set for a family at a point size and scale factor.
    pub fn set(&mut self, family: &str, size_pt: f32, scale: f64) -> SetId {
        let family = self.resolve_family(family);
        let px = Self::px_for(size_pt, scale);
        let key = (family.clone(), (px * 64.0).round() as u32);
        if let Some(&id) = self.set_index.get(&key) {
            return id;
        }
        let set = self.build_set(&family, px);
        self.sets.push(set);
        let id = self.sets.len() - 1;
        self.set_index.insert(key, id);
        id
    }

    pub fn get(&self, id: SetId) -> &FontSet {
        &self.sets[id]
    }

    fn build_set(&mut self, family: &str, px: f32) -> FontSet {
        let mut slots: Vec<FaceSlot> = Vec::with_capacity(4);
        let regular_id = self
            .query(family, false, false)
            .map(|q| q.0)
            .or_else(|| self.fallback_order.first().copied())
            .or_else(|| self.db.faces().next().map(|f| f.id))
            .expect("no fonts found on the system");
        let regular = self.load(regular_id).expect("could not read a font");
        for style in 0..4u8 {
            let bold = style & BOLD != 0;
            let italic = style & ITALIC != 0;
            let slot = match self.query(family, bold, italic) {
                Some((id, real_bold, real_italic)) if id != regular_id || style == 0 => {
                    let face = self.load(id).unwrap_or_else(|| regular.clone());
                    let var_bold = bold && !real_bold && face.wght_axis;
                    FaceSlot {
                        face,
                        synth_bold: bold && !real_bold && !var_bold,
                        synth_italic: italic && !real_italic,
                        var_bold,
                    }
                },
                _ => FaceSlot {
                    face: regular.clone(),
                    synth_bold: bold && !regular.wght_axis,
                    synth_italic: italic,
                    var_bold: bold && regular.wght_axis,
                },
            };
            slots.push(slot);
        }

        let font = regular.font_ref();
        let m = font.metrics(&[]).scale(px);
        let gm = font.glyph_metrics(&[]).scale(px);
        let cmap = font.charmap();
        let mut adv = gm.advance_width(cmap.map('M'));
        if adv <= 0.0 {
            adv = gm.advance_width(cmap.map('0'));
        }
        if adv <= 0.0 {
            adv = if m.average_width > 0.0 { m.average_width } else { px * 0.6 };
        }
        let ascent = m.ascent.abs();
        let descent = m.descent.abs();
        let leading = m.leading.max(0.0);
        let cell_h = (ascent + descent + leading).ceil().max(1.0) as i32;
        let baseline = (ascent + leading / 2.0).round() as i32;
        let thickness = m.stroke_size.round().max(1.0) as i32;
        let mut ul = baseline + (-m.underline_offset).round().max(1.0) as i32;
        if ul + thickness > cell_h {
            ul = cell_h - thickness;
        }
        let strike_off = if m.strikeout_offset > 0.0 { m.strikeout_offset } else { m.x_height / 2.0 };
        FontSet {
            px,
            slots: [slots[0].clone(), slots[1].clone(), slots[2].clone(), slots[3].clone()],
            cell_w: adv.round().max(1.0) as i32,
            cell_h,
            baseline,
            underline_pos: ul,
            underline_thickness: thickness,
            strike_pos: baseline - strike_off.round() as i32,
        }
    }

    fn fallback_for(&mut self, c: char) -> Option<ID> {
        if let Some(r) = self.fallback_cache.get(&c) {
            return *r;
        }
        let mut found = None;
        for id in self.fallback_order.clone() {
            if self.load(id).is_some_and(|f| f.has_char(c)) {
                found = Some(id);
                break;
            }
        }
        if found.is_none() {
            // Scan everything (without copying font data), preferring regular faces.
            let mut candidates: Vec<(bool, ID)> =
                self.db.faces().map(|f| (!(f.style == FStyle::Normal && f.weight == Weight::NORMAL), f.id)).collect();
            candidates.sort_by_key(|c| c.0);
            for (_, id) in candidates {
                let has = self
                    .db
                    .with_face_data(id, |data, index| {
                        FontRef::from_index(data, index as usize).is_some_and(|f| f.charmap().map(c) != 0)
                    })
                    .unwrap_or(false);
                if has {
                    found = Some(id);
                    break;
                }
            }
        }
        if self.fallback_cache.len() >= MAX_GLYPHS {
            self.fallback_cache.clear();
        }
        self.fallback_cache.insert(c, found);
        found
    }

    /// Rasterized glyph for a character in a set (with font fallback).
    pub fn glyph(&mut self, set: SetId, c: char, style: u8) -> Option<Rc<Glyph>> {
        let key = (set, c, style & 3);
        if let Some(g) = self.glyphs.entries.get(&key) {
            return g.clone();
        }
        let px = self.sets[set].px;
        let slot = self.sets[set].slots[(style & 3) as usize].clone();
        let regular = self.sets[set].slots[0].face.clone();
        let (face, gid, synth_bold, synth_italic, var_bold) = {
            let gid = slot.face.font_ref().charmap().map(c);
            if gid != 0 {
                (slot.face.clone(), gid, slot.synth_bold, slot.synth_italic, slot.var_bold)
            } else if regular.has_char(c) {
                let gid = regular.font_ref().charmap().map(c);
                (regular, gid, style & BOLD != 0, style & ITALIC != 0, false)
            } else {
                match self.fallback_for(c).and_then(|id| self.load(id)) {
                    Some(face) => {
                        let gid = face.font_ref().charmap().map(c);
                        let vb = style & BOLD != 0 && face.wght_axis;
                        (face, gid, style & BOLD != 0 && !vb, style & ITALIC != 0, vb)
                    },
                    None => {
                        self.glyphs.insert(key, None);
                        return None;
                    },
                }
            }
        };
        let glyph = rasterize(&mut self.scaler, &face, gid, px, synth_bold, synth_italic, var_bold).map(Rc::new);
        self.glyphs.insert(key, glyph.clone());
        glyph
    }
}

fn rasterize(
    ctx: &mut ScaleContext,
    face: &Face,
    gid: u16,
    px: f32,
    synth_bold: bool,
    synth_italic: bool,
    var_bold: bool,
) -> Option<Glyph> {
    let font = face.font_ref();
    let builder = ctx.builder(font).size(px).hint(true);
    let mut scaler = if var_bold { builder.variations([("wght", 700.0f32)]).build() } else { builder.build() };
    let mut render = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline]);
    render.format(Format::Alpha);
    if synth_bold {
        render.embolden((px / 28.0).max(0.6));
    }
    if synth_italic {
        render.transform(Some(Transform::skew(Angle::from_degrees(12.0), Angle::ZERO)));
    }
    let advance = font.glyph_metrics(&[]).scale(px).advance_width(gid);
    let empty = Glyph { left: 0, top: 0, width: 0, height: 0, color: false, data: Vec::new(), advance };
    let Some(image) = render.render(&mut scaler, gid) else {
        return Some(empty);
    };
    let p = image.placement;
    let color = image.content == Content::Color;
    let expected = (p.width * p.height) as usize * if color { 4 } else { 1 };
    if p.width == 0 || p.height == 0 || image.data.len() < expected {
        return Some(empty);
    }
    Some(Glyph { left: p.left, top: p.top, width: p.width, height: p.height, color, data: image.data, advance })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_bounds_span_font_sets_and_misses() {
        let mut cache = GlyphCache::default();
        for set in 0..=MAX_GLYPHS {
            cache.insert((set, 'x', 0), None);
        }
        assert_eq!(cache.entries.len(), MAX_GLYPHS);
        assert!(!cache.entries.contains_key(&(0, 'x', 0)));
        let glyph =
            Rc::new(Glyph { left: 0, top: 0, width: 1, height: 1, color: false, advance: 1.0, data: vec![0; 1 << 20] });
        for i in 0..40 {
            cache.insert((i, 'y', 0), Some(glyph.clone()));
        }
        assert_eq!(cache.bytes, MAX_BITMAP_BYTES);
        assert!(!cache.entries.contains_key(&(0, 'y', 0)));
        assert!(cache.entries.contains_key(&(39, 'y', 0)));
    }
}
