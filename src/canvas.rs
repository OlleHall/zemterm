//! Software drawing primitives on a 0x00RRGGBB pixel buffer.

use crate::font::{FontLibrary, Glyph, SetId};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x as f64 && y >= self.y as f64 && x < self.right() as f64 && y < self.bottom() as f64
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        Rect::new(x, y, (r - x).max(0), (b - y).max(0))
    }

    /// Smallest rect containing both (an empty rect counts as nothing).
    pub fn union(&self, o: &Rect) -> Rect {
        if self.w <= 0 || self.h <= 0 {
            return *o;
        }
        if o.w <= 0 || o.h <= 0 {
            return *self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }

    pub fn inset(&self, d: i32) -> Rect {
        Rect::new(self.x + d, self.y + d, (self.w - 2 * d).max(0), (self.h - 2 * d).max(0))
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

#[inline]
pub fn blend(dst: u32, src: u32, a: u32) -> u32 {
    if a == 0 {
        return dst;
    }
    if a >= 255 {
        return src;
    }
    let inv = 255 - a;
    let rb = (((src & 0xff00ff) * a + (dst & 0xff00ff) * inv + 0x80_0080) >> 8) & 0xff00ff;
    let g = (((src & 0xff00) * a + (dst & 0xff00) * inv + 0x8000) >> 8) & 0xff00;
    rb | g
}

/// Mix two colors, `t` = 0..=255 amount of `b`.
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    blend(a, b, t)
}

pub struct Canvas<'a> {
    pub px: &'a mut [u32],
    pub w: i32,
    pub h: i32,
    clip: Rect,
    /// Extra opacity (0..=255) applied by `blend_fill`, `round_rect` and `glyph`, for fading.
    pub opacity: u32,
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], w: i32, h: i32) -> Canvas<'a> {
        Canvas { px, w, h, clip: Rect::new(0, 0, w, h), opacity: 255 }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r.intersect(&self.bounds());
    }

    pub fn reset_clip(&mut self) {
        self.clip = self.bounds();
    }

    pub fn fill(&mut self, r: Rect, color: u32) {
        let r = r.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let row = (y * self.w) as usize;
            self.px[row + r.x as usize..row + r.right() as usize].fill(color);
        }
    }

    pub fn blend_fill(&mut self, r: Rect, color: u32, alpha: u32) {
        let r = r.intersect(&self.clip);
        let alpha = alpha * self.opacity / 255;
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let row = (y * self.w) as usize;
            for p in &mut self.px[row + r.x as usize..row + r.right() as usize] {
                *p = blend(*p, color, alpha);
            }
        }
    }

    pub fn outline(&mut self, r: Rect, color: u32, t: i32) {
        self.fill(Rect::new(r.x, r.y, r.w, t), color);
        self.fill(Rect::new(r.x, r.bottom() - t, r.w, t), color);
        self.fill(Rect::new(r.x, r.y + t, t, r.h - 2 * t), color);
        self.fill(Rect::new(r.right() - t, r.y + t, t, r.h - 2 * t), color);
    }

    /// Anti-aliased rectangle with rounded corners.
    pub fn round_rect(&mut self, r: Rect, radius: f32, color: u32, alpha: u32) {
        let c = r.intersect(&self.clip);
        let alpha = alpha * self.opacity / 255;
        let (x0, x1) = (r.x as f32 + radius, r.right() as f32 - radius);
        let (y0, y1) = (r.y as f32 + radius, r.bottom() as f32 - radius);
        for y in c.y..c.bottom() {
            let py = y as f32 + 0.5;
            let dy = py - py.clamp(y0, y1);
            let row = (y * self.w) as usize;
            for x in c.x..c.right() {
                let px = x as f32 + 0.5;
                let dx = px - px.clamp(x0, x1);
                let cover = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                if cover > 0.0 {
                    let p = &mut self.px[row + x as usize];
                    *p = blend(*p, color, (cover * alpha as f32) as u32);
                }
            }
        }
    }

    /// Soft drop shadow around a rectangle.
    pub fn shadow(&mut self, r: Rect, size: i32) {
        for i in 1..=size {
            let a = (60 * (size - i + 1) / size / 2).max(1) as u32;
            self.blend_fill(Rect::new(r.x - i, r.bottom() + i - 1, r.w + 2 * i, 1), 0, a);
            self.blend_fill(Rect::new(r.right() + i - 1, r.y - i + 2, 1, r.h + 2 * i - 2), 0, a);
            self.blend_fill(Rect::new(r.x - i, r.y - i + 2, 1, r.h + 2 * i - 2), 0, a / 2);
        }
    }

    /// Draw a glyph with its bitmap's top-left corner at (x, y).
    pub fn glyph(&mut self, g: &Glyph, x: i32, y: i32, color: u32) {
        let clip = self.clip;
        let x0 = x.max(clip.x);
        let x1 = (x + g.width as i32).min(clip.right());
        let y0 = y.max(clip.y);
        let y1 = (y + g.height as i32).min(clip.bottom());
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let gw = g.width as usize;
        for py in y0..y1 {
            let srow = (py - y) as usize * gw;
            let drow = (py * self.w) as usize;
            for px in x0..x1 {
                let si = srow + (px - x) as usize;
                let d = &mut self.px[drow + px as usize];
                if g.color {
                    let s = &g.data[si * 4..si * 4 + 4];
                    let src = (s[0] as u32) << 16 | (s[1] as u32) << 8 | s[2] as u32;
                    *d = blend(*d, src, s[3] as u32 * self.opacity / 255);
                } else {
                    let a = g.data[si] as u32;
                    if a != 0 {
                        *d = blend(*d, color, a * self.opacity / 255);
                    }
                }
            }
        }
    }

    /// Anti-aliased line segment of the given width.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: u32) {
        let hw = width / 2.0;
        let minx = (x0.min(x1) - hw - 1.0).floor() as i32;
        let maxx = (x0.max(x1) + hw + 1.0).ceil() as i32;
        let miny = (y0.min(y1) - hw - 1.0).floor() as i32;
        let maxy = (y0.max(y1) + hw + 1.0).ceil() as i32;
        let r = Rect::new(minx, miny, maxx - minx, maxy - miny).intersect(&self.clip);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let t = (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0);
                let (cx, cy) = (x0 + t * dx, y0 + t * dy);
                let dist = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                let cov = (hw + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let i = (y * self.w + x) as usize;
                    self.px[i] = blend(self.px[i], color, (cov * 255.0) as u32);
                }
            }
        }
    }

    /// Anti-aliased filled circle.
    pub fn disc(&mut self, cx: f32, cy: f32, radius: f32, color: u32) {
        let r = Rect::new(
            (cx - radius - 1.0).floor() as i32,
            (cy - radius - 1.0).floor() as i32,
            (radius * 2.0 + 3.0) as i32,
            (radius * 2.0 + 3.0) as i32,
        )
        .intersect(&self.clip);
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let cov = (radius + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let i = (y * self.w + x) as usize;
                    self.px[i] = blend(self.px[i], color, (cov * 255.0) as u32);
                }
            }
        }
    }

    /// Filled triangle with anti-aliased edges (used for powerline glyphs).
    pub fn triangle(&mut self, p: [(f32, f32); 3], color: u32) {
        let minx = p.iter().map(|v| v.0).fold(f32::MAX, f32::min).floor() as i32;
        let maxx = p.iter().map(|v| v.0).fold(f32::MIN, f32::max).ceil() as i32;
        let miny = p.iter().map(|v| v.1).fold(f32::MAX, f32::min).floor() as i32;
        let maxy = p.iter().map(|v| v.1).fold(f32::MIN, f32::max).ceil() as i32;
        let r = Rect::new(minx, miny, maxx - minx, maxy - miny).intersect(&self.clip);
        let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
        if area.abs() < 1e-3 {
            return;
        }
        let sign = area.signum();
        let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
            let len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt().max(1e-6);
            sign * ((b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)) / len
        };
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let d = edge(p[0], p[1], fx, fy).min(edge(p[1], p[2], fx, fy)).min(edge(p[2], p[0], fx, fy));
                let cov = (d + 0.5).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let i = (y * self.w + x) as usize;
                    self.px[i] = blend(self.px[i], color, (cov * 255.0) as u32);
                }
            }
        }
    }
}

/// Width of a string in the given (UI) font set.
pub fn text_width(fonts: &mut FontLibrary, set: SetId, s: &str) -> i32 {
    text_width_styled(fonts, set, s, 0)
}

pub fn text_width_styled(fonts: &mut FontLibrary, set: SetId, s: &str, style: u8) -> i32 {
    s.chars().map(|c| fonts.glyph(set, c, style).map_or(0.0, |g| g.advance)).sum::<f32>().round() as i32
}

/// Draw a string with its baseline at `baseline`. Returns the advance width.
pub fn draw_text(
    cv: &mut Canvas<'_>,
    fonts: &mut FontLibrary,
    set: SetId,
    x: i32,
    baseline: i32,
    s: &str,
    color: u32,
) -> i32 {
    draw_styled(cv, fonts, set, x, baseline, s, color, 0)
}

#[allow(clippy::too_many_arguments)]
fn draw_styled(
    cv: &mut Canvas<'_>,
    fonts: &mut FontLibrary,
    set: SetId,
    x: i32,
    baseline: i32,
    s: &str,
    color: u32,
    style: u8,
) -> i32 {
    let mut pen = x as f32;
    for c in s.chars() {
        if let Some(g) = fonts.glyph(set, c, style) {
            cv.glyph(&g, pen.round() as i32 + g.left, baseline - g.top, color);
            pen += g.advance;
        }
    }
    (pen - x as f32).round() as i32
}

/// Shorten a string with an ellipsis so it fits in `max` pixels.
pub fn elide(fonts: &mut FontLibrary, set: SetId, s: &str, max: i32) -> String {
    elide_styled(fonts, set, s, max, 0)
}

fn elide_styled(fonts: &mut FontLibrary, set: SetId, s: &str, max: i32, style: u8) -> String {
    if text_width_styled(fonts, set, s, style) <= max {
        return s.to_string();
    }
    let ell = text_width_styled(fonts, set, "…", style);
    let mut w = 0.0f32;
    let mut out = String::new();
    for c in s.chars() {
        let a = fonts.glyph(set, c, style).map_or(0.0, |g| g.advance);
        if (w + a).round() as i32 + ell > max {
            break;
        }
        w += a;
        out.push(c);
    }
    out.push('…');
    out
}

/// Draw text vertically centered in `r`, elided to fit. Returns the drawn width.
pub fn draw_text_in(
    cv: &mut Canvas<'_>,
    fonts: &mut FontLibrary,
    set: SetId,
    r: Rect,
    s: &str,
    color: u32,
    center: bool,
) -> i32 {
    draw_text_in_styled(cv, fonts, set, r, s, color, center, 0)
}

/// `draw_text_in` with a font style (`font::BOLD` / `font::ITALIC`).
#[allow(clippy::too_many_arguments)]
pub fn draw_text_in_styled(
    cv: &mut Canvas<'_>,
    fonts: &mut FontLibrary,
    set: SetId,
    r: Rect,
    s: &str,
    color: u32,
    center: bool,
    style: u8,
) -> i32 {
    let (line_h, baseline) = {
        let f = fonts.get(set);
        (f.cell_h, f.baseline)
    };
    let text = elide_styled(fonts, set, s, r.w, style);
    let w = text_width_styled(fonts, set, &text, style);
    let x = if center { r.x + (r.w - w) / 2 } else { r.x };
    let y = r.y + (r.h - line_h) / 2 + baseline;
    draw_styled(cv, fonts, set, x, y, &text, color, style)
}
