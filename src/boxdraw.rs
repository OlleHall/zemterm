//! Procedural rendering of box drawing, block elements and powerline glyphs so that they
//! connect seamlessly between cells regardless of the font.

use crate::canvas::{Canvas, Rect};

/// Line weights per direction (up, right, down, left): 0 none, 1 light, 2 heavy, 3 double.
fn lines(c: char) -> Option<[u8; 4]> {
    const T: [[u8; 4]; 128] = [
        [0, 1, 0, 1],
        [0, 2, 0, 2],
        [1, 0, 1, 0],
        [2, 0, 2, 0], // 2500 ─ ━ │ ┃
        [9, 9, 9, 9],
        [9, 9, 9, 9],
        [9, 9, 9, 9],
        [9, 9, 9, 9], // 2504 dashed
        [9, 9, 9, 9],
        [9, 9, 9, 9],
        [9, 9, 9, 9],
        [9, 9, 9, 9], // 2508 dashed
        [0, 1, 1, 0],
        [0, 2, 1, 0],
        [0, 1, 2, 0],
        [0, 2, 2, 0], // 250C ┌ ┍ ┎ ┏
        [0, 0, 1, 1],
        [0, 0, 1, 2],
        [0, 0, 2, 1],
        [0, 0, 2, 2], // 2510 ┐ ┑ ┒ ┓
        [1, 1, 0, 0],
        [1, 2, 0, 0],
        [2, 1, 0, 0],
        [2, 2, 0, 0], // 2514 └ ┕ ┖ ┗
        [1, 0, 0, 1],
        [1, 0, 0, 2],
        [2, 0, 0, 1],
        [2, 0, 0, 2], // 2518 ┘ ┙ ┚ ┛
        [1, 1, 1, 0],
        [1, 2, 1, 0],
        [2, 1, 1, 0],
        [1, 1, 2, 0], // 251C ├ ┝ ┞ ┟
        [2, 1, 2, 0],
        [2, 2, 1, 0],
        [1, 2, 2, 0],
        [2, 2, 2, 0], // 2520 ┠ ┡ ┢ ┣
        [1, 0, 1, 1],
        [1, 0, 1, 2],
        [2, 0, 1, 1],
        [1, 0, 2, 1], // 2524 ┤ ┥ ┦ ┧
        [2, 0, 2, 1],
        [2, 0, 1, 2],
        [1, 0, 2, 2],
        [2, 0, 2, 2], // 2528 ┨ ┩ ┪ ┫
        [0, 1, 1, 1],
        [0, 1, 1, 2],
        [0, 2, 1, 1],
        [0, 2, 1, 2], // 252C ┬ ┭ ┮ ┯
        [0, 1, 2, 1],
        [0, 1, 2, 2],
        [0, 2, 2, 1],
        [0, 2, 2, 2], // 2530 ┰ ┱ ┲ ┳
        [1, 1, 0, 1],
        [1, 1, 0, 2],
        [1, 2, 0, 1],
        [1, 2, 0, 2], // 2534 ┴ ┵ ┶ ┷
        [2, 1, 0, 1],
        [2, 1, 0, 2],
        [2, 2, 0, 1],
        [2, 2, 0, 2], // 2538 ┸ ┹ ┺ ┻
        [1, 1, 1, 1],
        [1, 1, 1, 2],
        [1, 2, 1, 1],
        [1, 2, 1, 2], // 253C ┼ ┽ ┾ ┿
        [2, 1, 1, 1],
        [1, 1, 2, 1],
        [2, 1, 2, 1],
        [2, 1, 1, 2], // 2540 ╀ ╁ ╂ ╃
        [2, 2, 1, 1],
        [1, 1, 2, 2],
        [1, 2, 2, 1],
        [2, 2, 1, 2], // 2544 ╄ ╅ ╆ ╇
        [1, 2, 2, 2],
        [2, 1, 2, 2],
        [2, 2, 2, 1],
        [2, 2, 2, 2], // 2548 ╈ ╉ ╊ ╋
        [9, 9, 9, 9],
        [9, 9, 9, 9],
        [9, 9, 9, 9],
        [9, 9, 9, 9], // 254C dashed
        [0, 3, 0, 3],
        [3, 0, 3, 0],
        [0, 3, 1, 0],
        [0, 1, 3, 0], // 2550 ═ ║ ╒ ╓
        [0, 3, 3, 0],
        [0, 0, 1, 3],
        [0, 0, 3, 1],
        [0, 0, 3, 3], // 2554 ╔ ╕ ╖ ╗
        [1, 3, 0, 0],
        [3, 1, 0, 0],
        [3, 3, 0, 0],
        [1, 0, 0, 3], // 2558 ╘ ╙ ╚ ╛
        [3, 0, 0, 1],
        [3, 0, 0, 3],
        [1, 3, 1, 0],
        [3, 1, 3, 0], // 255C ╜ ╝ ╞ ╟
        [3, 3, 3, 0],
        [1, 0, 1, 3],
        [3, 0, 3, 1],
        [3, 0, 3, 3], // 2560 ╠ ╡ ╢ ╣
        [0, 3, 1, 3],
        [0, 1, 3, 1],
        [0, 3, 3, 3],
        [1, 3, 0, 3], // 2564 ╤ ╥ ╦ ╧
        [3, 1, 0, 1],
        [3, 3, 0, 3],
        [1, 3, 1, 3],
        [3, 1, 3, 1], // 2568 ╨ ╩ ╪ ╫
        [3, 3, 3, 3],
        [0, 1, 1, 0],
        [0, 0, 1, 1],
        [1, 0, 0, 1], // 256C ╬ ╭ ╮ ╯
        [1, 1, 0, 0],
        [9, 9, 9, 9],
        [9, 9, 9, 9],
        [9, 9, 9, 9], // 2570 ╰ ╱ ╲ ╳
        [0, 0, 0, 1],
        [1, 0, 0, 0],
        [0, 1, 0, 0],
        [0, 0, 1, 0], // 2574 ╴ ╵ ╶ ╷
        [0, 0, 0, 2],
        [2, 0, 0, 0],
        [0, 2, 0, 0],
        [0, 0, 2, 0], // 2578 ╸ ╹ ╺ ╻
        [0, 2, 0, 1],
        [1, 0, 2, 0],
        [0, 1, 0, 2],
        [2, 0, 1, 0], // 257C ╼ ╽ ╾ ╿
    ];
    let i = (c as u32).checked_sub(0x2500)? as usize;
    let e = *T.get(i)?;
    (e[0] != 9).then_some(e)
}

/// Try to draw `c` procedurally into the cell. Returns false if the font should be used.
pub fn draw(cv: &mut Canvas<'_>, c: char, cell: Rect, color: u32, bg: u32) -> bool {
    let cp = c as u32;
    match cp {
        0x2500..=0x257f => match lines(c) {
            Some(w) => {
                draw_lines(cv, w, cell, color);
                true
            },
            None => false,
        },
        0x2580..=0x259f => {
            draw_block(cv, cp, cell, color, bg);
            true
        },
        0xe0b0..=0xe0b3 => {
            draw_powerline(cv, cp, cell, color);
            true
        },
        _ => false,
    }
}

fn draw_lines(cv: &mut Canvas<'_>, w: [u8; 4], cell: Rect, color: u32) {
    let [up, right, down, left] = w;
    let l = ((cell.w as f32 / 8.0).round() as i32).max(1);
    let heavy = (l * 2).max(l + 1);
    let lf = l as f32;
    let half = lf / 2.0;
    // Distance from the center to each rail of a double line.
    let d = lf;
    let odd = 0.5 * (l % 2) as f32;
    let cx = (cell.x + cell.w / 2) as f32 + odd;
    let cy = (cell.y + cell.h / 2) as f32 + odd;
    let thick = |wt: u8| match wt {
        1 | 3 => l,
        2 => heavy,
        _ => 0,
    };
    let hmax = thick(left).max(thick(right)) as f32 / 2.0;
    let vmax = thick(up).max(thick(down)) as f32 / 2.0;
    let hdouble = left == 3 || right == 3;
    let vdouble = up == 3 || down == 3;

    let hseg = |cv: &mut Canvas<'_>, y: f32, xa: f32, xb: f32, t: i32| {
        let yy = (y - t as f32 / 2.0).round() as i32;
        let (a, b) = (xa.min(xb).round() as i32, xa.max(xb).round() as i32);
        cv.fill(Rect::new(a, yy, b - a, t), color);
    };
    let vseg = |cv: &mut Canvas<'_>, x: f32, ya: f32, yb: f32, t: i32| {
        let xx = (x - t as f32 / 2.0).round() as i32;
        let (a, b) = (ya.min(yb).round() as i32, ya.max(yb).round() as i32);
        cv.fill(Rect::new(xx, a, t, b - a), color);
    };

    // Vertical arms: dir -1 = up, +1 = down. Inner ends are expressed relative to the center.
    for (wt, dir, opposite, edge) in [(up, -1.0f32, down, cell.y as f32), (down, 1.0f32, up, cell.bottom() as f32)] {
        if wt == 0 {
            continue;
        }
        if wt == 3 {
            for (side, adj) in [(-1.0f32, left), (1.0f32, right)] {
                let end = match adj {
                    3 => cy + dir * (d - half),
                    1 | 2 => cy - dir * half,
                    _ if opposite != 0 => cy - dir * half,
                    _ if hdouble => cy - dir * (d + half),
                    _ => cy - dir * hmax,
                };
                vseg(cv, cx + side * d, end, edge, l);
            }
        } else {
            let end = if opposite != 0 {
                cy - dir * hmax
            } else if hdouble {
                if left != 0 && right != 0 { cy + dir * (d - half) } else { cy - dir * (d + half) }
            } else {
                cy - dir * hmax
            };
            vseg(cv, cx, end, edge, thick(wt));
        }
    }

    // Horizontal arms: dir -1 = left, +1 = right.
    for (wt, dir, opposite, edge) in [(left, -1.0f32, right, cell.x as f32), (right, 1.0f32, left, cell.right() as f32)]
    {
        if wt == 0 {
            continue;
        }
        if wt == 3 {
            for (side, adj) in [(-1.0f32, up), (1.0f32, down)] {
                let end = match adj {
                    3 => cx + dir * (d - half),
                    1 | 2 => cx - dir * half,
                    _ if opposite != 0 => cx - dir * half,
                    _ if vdouble => cx - dir * (d + half),
                    _ => cx - dir * vmax,
                };
                hseg(cv, cy + side * d, end, edge, l);
            }
        } else {
            let end = if opposite != 0 {
                cx - dir * vmax
            } else if vdouble {
                if up != 0 && down != 0 { cx + dir * (d - half) } else { cx - dir * (d + half) }
            } else {
                cx - dir * vmax
            };
            hseg(cv, cy, end, edge, thick(wt));
        }
    }
}

fn draw_block(cv: &mut Canvas<'_>, cp: u32, c: Rect, color: u32, _bg: u32) {
    let frac_h = |n: i32| (c.h * n + 4) / 8;
    let frac_w = |n: i32| (c.w * n + 4) / 8;
    match cp {
        0x2580 => cv.fill(Rect::new(c.x, c.y, c.w, frac_h(4)), color),
        0x2581..=0x2588 => {
            let h = frac_h((cp - 0x2580) as i32);
            cv.fill(Rect::new(c.x, c.bottom() - h, c.w, h), color);
        },
        0x2589..=0x258f => {
            let w = frac_w((0x2590 - cp) as i32);
            cv.fill(Rect::new(c.x, c.y, w, c.h), color);
        },
        0x2590 => {
            let w = frac_w(4);
            cv.fill(Rect::new(c.right() - w, c.y, w, c.h), color);
        },
        0x2591..=0x2593 => {
            let a = [64, 128, 192][(cp - 0x2591) as usize];
            cv.blend_fill(c, color, a);
        },
        0x2594 => cv.fill(Rect::new(c.x, c.y, c.w, frac_h(1)), color),
        0x2595 => {
            let w = frac_w(1);
            cv.fill(Rect::new(c.right() - w, c.y, w, c.h), color);
        },
        _ => {
            // Quadrants: bit 1 = upper left, 2 = upper right, 4 = lower left, 8 = lower right.
            const Q: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];
            let bits = Q[(cp - 0x2596) as usize];
            let hw = c.w / 2;
            let hh = c.h / 2;
            if bits & 1 != 0 {
                cv.fill(Rect::new(c.x, c.y, hw, hh), color);
            }
            if bits & 2 != 0 {
                cv.fill(Rect::new(c.x + hw, c.y, c.w - hw, hh), color);
            }
            if bits & 4 != 0 {
                cv.fill(Rect::new(c.x, c.y + hh, hw, c.h - hh), color);
            }
            if bits & 8 != 0 {
                cv.fill(Rect::new(c.x + hw, c.y + hh, c.w - hw, c.h - hh), color);
            }
        },
    }
}

fn draw_powerline(cv: &mut Canvas<'_>, cp: u32, c: Rect, color: u32) {
    let (l, r, t, b) = (c.x as f32, c.right() as f32, c.y as f32, c.bottom() as f32);
    let m = (t + b) / 2.0;
    let lw = (c.w as f32 / 8.0).max(1.0);
    match cp {
        0xe0b0 => cv.triangle([(l, t), (r, m), (l, b)], color),
        0xe0b2 => cv.triangle([(r, t), (l, m), (r, b)], color),
        0xe0b1 => {
            cv.line(l, t, r - lw / 2.0, m, lw, color);
            cv.line(r - lw / 2.0, m, l, b, lw, color);
        },
        _ => {
            cv.line(r, t, l + lw / 2.0, m, lw, color);
            cv.line(l + lw / 2.0, m, r, b, lw, color);
        },
    }
}
