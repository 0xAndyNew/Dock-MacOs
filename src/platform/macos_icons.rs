use super::icon_extractor::IconImage;
use std::f32::consts::PI;

const ICON_SZ: u32 = 160;

/// Evaluates a smooth anti-aliased macOS Big Sur / Sequoia superellipse (squircle, n=4.6) alpha mask.
#[inline]
fn squircle_mask(x: f32, y: f32, half: f32, rad: f32) -> f32 {
    let nx = ((x - half) / rad).abs();
    let ny = ((y - half) / rad).abs();
    let d = (nx.powf(4.6) + ny.powf(4.6)).powf(1.0 / 4.6);
    ((1.015 - d) * 34.0).clamp(0.0, 1.0)
}

#[inline]
fn blend_premul(dst: &mut [u8], r: f32, g: f32, b: f32, a: f32) {
    let a = a.clamp(0.0, 1.0);
    if a <= 0.0001 {
        return;
    }
    let inv = 1.0 - a;
    let db = dst[0] as f32 / 255.0;
    let dg = dst[1] as f32 / 255.0;
    let dr = dst[2] as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;

    let ob = (b * a + db * inv).clamp(0.0, 1.0);
    let og = (g * a + dg * inv).clamp(0.0, 1.0);
    let or = (r * a + dr * inv).clamp(0.0, 1.0);
    let oa = (a + da * inv).clamp(0.0, 1.0);

    dst[0] = (ob * 255.0) as u8;
    dst[1] = (og * 255.0) as u8;
    dst[2] = (or * 255.0) as u8;
    dst[3] = (oa * 255.0) as u8;
}

/// Frames any extracted Windows app icon inside an authentic macOS Sequoia squircle tile
/// (glossy frosted backdrop, crisp 1px specular glass edge, centered high-DPI app emblem).
pub fn frame_in_macos_squircle(src: &IconImage, dark_mode: bool) -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    let rad = half * 0.88;

    // 1. Draw subtle macOS Sequoia squircle glass tile base + top specular sheen
    for y in 0..size {
        let fy = y as f32 + 0.5;
        let vt = (fy - (half - rad)) / (rad * 2.0);
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let mask = squircle_mask(fx, fy, half, rad);
            if mask <= 0.0 {
                continue;
            }
            let inner = squircle_mask(fx, fy, half, rad - 1.8);
            let rim = (mask - inner).clamp(0.0, 1.0);

            let (r, g, b) = if dark_mode {
                // Deep macOS Sequoia slate-obsidian squircle tile
                let top = 0.23_f32;
                let bot = 0.13_f32;
                let base = top + (bot - top) * vt.clamp(0.0, 1.0);
                (base, base + 0.006, base + 0.022)
            } else {
                // Clean macOS Sequoia pearl-white squircle tile
                let top = 0.99_f32;
                let bot = 0.90_f32;
                let base = top + (bot - top) * vt.clamp(0.0, 1.0);
                (base, base, (base + 0.015).min(1.0))
            };

            let idx = ((y * size + x) * 4) as usize;
            blend_premul(&mut bgra[idx..idx + 4], r, g, b, mask * 0.96);

            // Subtle upper glossy glass highlight
            if vt < 0.45 && vt > 0.0 {
                let gloss = (1.0 - vt / 0.45) * if dark_mode { 0.09 } else { 0.22 };
                blend_premul(&mut bgra[idx..idx + 4], 1.0, 1.0, 1.0, gloss * mask);
            }
            // Crisp specular edge highlight
            if rim > 0.02 {
                let rim_a = rim * if dark_mode { 0.28 } else { 0.55 };
                blend_premul(&mut bgra[idx..idx + 4], 1.0, 1.0, 1.0, rim_a);
            }
        }
    }

    // 2. Composite the extracted Windows app icon centered at ~68% of squircle size with bilinear sampling
    if src.width > 0 && src.height > 0 {
        let inset = size as f32 * 0.175;
        let dst_span = size as f32 - inset * 2.0;
        let x0 = inset.floor() as u32;
        let y0 = inset.floor() as u32;
        let x1 = (size as f32 - inset).ceil() as u32;
        let y1 = (size as f32 - inset).ceil() as u32;

        for y in y0..y1.min(size) {
            let v = ((y as f32 - inset) / dst_span).clamp(0.0, 1.0) * (src.height - 1) as f32;
            let sy0 = v.floor() as u32;
            let sy1 = (sy0 + 1).min(src.height - 1);
            let fy = v - sy0 as f32;

            for x in x0..x1.min(size) {
                let u = ((x as f32 - inset) / dst_span).clamp(0.0, 1.0) * (src.width - 1) as f32;
                let sx0 = u.floor() as u32;
                let sx1 = (sx0 + 1).min(src.width - 1);
                let fx = u - sx0 as f32;

                let sample = |sx: u32, sy: u32| -> [f32; 4] {
                    let i = ((sy * src.width + sx) * 4) as usize;
                    [
                        src.premul_bgra[i] as f32 / 255.0,
                        src.premul_bgra[i + 1] as f32 / 255.0,
                        src.premul_bgra[i + 2] as f32 / 255.0,
                        src.premul_bgra[i + 3] as f32 / 255.0,
                    ]
                };

                let p00 = sample(sx0, sy0);
                let p10 = sample(sx1, sy0);
                let p01 = sample(sx0, sy1);
                let p11 = sample(sx1, sy1);

                let mut c = [0.0_f32; 4];
                for ch in 0..4 {
                    let top = p00[ch] * (1.0 - fx) + p10[ch] * fx;
                    let bot = p01[ch] * (1.0 - fx) + p11[ch] * fx;
                    c[ch] = top * (1.0 - fy) + bot * fy;
                }

                let alpha = c[3].clamp(0.0, 1.0);
                if alpha > 0.002 {
                    // src is premultiplied -> unpremultiply for blend_premul
                    let r = (c[2] / alpha).clamp(0.0, 1.0);
                    let g = (c[1] / alpha).clamp(0.0, 1.0);
                    let b = (c[0] / alpha).clamp(0.0, 1.0);
                    let idx = ((y * size + x) * 4) as usize;
                    blend_premul(&mut bgra[idx..idx + 4], r, g, b, alpha);
                }
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}

/// Crisp Windows 11 4-pane luminous blue Start logo icon (placed at far left of the Dock).
pub fn windows_start_icon() -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;

    // 4 rounded panes arranged in a 2x2 grid with crisp 5% center gap and Windows 11 diagonal blue gradient
    let margin = 0.11_f32;
    let gap = 0.045_f32;
    let pane = (1.0 - margin * 2.0 - gap) * 0.5;
    let corner_r = 0.055_f32;

    let panes = [
        (margin, margin),
        (margin + pane + gap, margin),
        (margin, margin + pane + gap),
        (margin + pane + gap, margin + pane + gap),
    ];

    for y in 0..size {
        let ny = (y as f32 + 0.5) / s;
        for x in 0..size {
            let nx = (x as f32 + 0.5) / s;
            let mut alpha = 0.0_f32;

            for &(px, py) in &panes {
                let cx = px + pane * 0.5;
                let cy = py + pane * 0.5;
                let hx = pane * 0.5 - corner_r;
                let hy = pane * 0.5 - corner_r;
                let qx = (nx - cx).abs() - hx;
                let qy = (ny - cy).abs() - hy;
                let dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
                    + qx.max(qy).min(0.0)
                    - corner_r;
                let a = ((-dist) * s * 0.95).clamp(0.0, 1.0);
                if a > alpha {
                    alpha = a;
                }
            }

            if alpha > 0.0 {
                // Iconic Windows 11 Start button luminous cyan-to-azure diagonal gradient
                let diag = ((nx + ny) * 0.5).clamp(0.0, 1.0);
                let r = 0.30 - 0.28 * diag;
                let g = 0.80 - 0.34 * diag;
                let b = 0.99 - 0.12 * diag;
                let idx = ((y * size + x) * 4) as usize;
                blend_premul(&mut bgra[idx..idx + 4], r, g, b, alpha);
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}

/// Iconic macOS Sequoia Finder icon (two-tone blue smiling squircle face — used for Explorer!).
pub fn macos_finder_icon() -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    let rad = half * 0.88;

    for y in 0..size {
        let fy = y as f32 + 0.5;
        let ny = (fy - half) / rad; // -1..1
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let mask = squircle_mask(fx, fy, half, rad);
            if mask <= 0.0 {
                continue;
            }
            let nx = (fx - half) / rad; // -1..1
            let idx = ((y * size + x) * 4) as usize;

            // Classic Finder nose-split curve dividing vibrant blue left face & frosty ice-white right face
            let split_x = if ny < 0.14 {
                -0.02 - 0.14 * ((ny + 0.35) * 1.4).sin()
            } else {
                0.08 - (ny - 0.14) * 0.12
            };
            let is_left = nx < split_x;

            let (r, g, b) = if is_left {
                // Vibrant macOS Sequoia Finder sky-to-royal blue gradient
                let t = (ny + 1.0) * 0.5;
                (0.11 + 0.04 * (1.0 - t), 0.52 + 0.24 * (1.0 - t), 0.99)
            } else {
                // Luminous pearl-ice white right half
                let t = (ny + 1.0) * 0.5;
                (0.96 - 0.08 * t, 0.98 - 0.06 * t, 1.0 - 0.03 * t)
            };
            blend_premul(&mut bgra[idx..idx + 4], r, g, b, mask);

            // Subtle shadow along the nose crease
            let crease_dist = (nx - split_x).abs();
            if !is_left && crease_dist < 0.06 && ny > -0.75 && ny < 0.72 {
                let sh = (1.0 - crease_dist / 0.06) * 0.14;
                blend_premul(&mut bgra[idx..idx + 4], 0.05, 0.20, 0.45, sh * mask);
            }

            // Crisp dark-navy Finder eyes (vertical rounded pills)
            let eye_l = (((nx + 0.37) / 0.055).powi(2) + ((ny + 0.22) / 0.14).powi(2)).sqrt();
            let eye_r = (((nx - 0.35) / 0.055).powi(2) + ((ny + 0.22) / 0.14).powi(2)).sqrt();
            if eye_l < 1.0 || eye_r < 1.0 {
                let e = (1.0 - eye_l.min(eye_r)).clamp(0.0, 1.0) * 4.5;
                blend_premul(&mut bgra[idx..idx + 4], 0.08, 0.14, 0.28, e.min(1.0) * mask);
            }

            // Warm macOS Finder smile arc
            if nx.abs() < 0.52 && ny > 0.15 {
                let smile_y = 0.48 - (nx * nx) * 0.78;
                let dist = (ny - smile_y).abs();
                if dist < 0.065 {
                    let s = ((0.065 - dist) / 0.03).clamp(0.0, 1.0);
                    blend_premul(&mut bgra[idx..idx + 4], 0.08, 0.14, 0.28, s * mask);
                }
            }

            // Specular inner rim highlight
            let inner = squircle_mask(fx, fy, half, rad - 1.8);
            let rim = (mask - inner).clamp(0.0, 1.0);
            if rim > 0.02 {
                blend_premul(&mut bgra[idx..idx + 4], 1.0, 1.0, 1.0, rim * 0.45);
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}

/// Iconic macOS Sequoia Control Center / System Menu icon (two precision toggle pills in a frosted squircle!).
pub fn macos_control_center_icon(dark_mode: bool) -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    let rad = half * 0.88;

    for y in 0..size {
        let fy = y as f32 + 0.5;
        let ny = (fy - half) / rad;
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let mask = squircle_mask(fx, fy, half, rad);
            if mask <= 0.0 {
                continue;
            }
            let nx = (fx - half) / rad;
            let idx = ((y * size + x) * 4) as usize;
            let t = (ny + 1.0) * 0.5;

            // Sleek brushed graphite/frosted titanium gradient squircle
            let (r, g, b) = if dark_mode {
                (0.20 - 0.08 * t, 0.21 - 0.08 * t, 0.25 - 0.09 * t)
            } else {
                (0.92 - 0.10 * t, 0.93 - 0.10 * t, 0.96 - 0.08 * t)
            };
            blend_premul(&mut bgra[idx..idx + 4], r, g, b, mask);

            // Top toggle pill (macOS Blue active toggle!)
            let draw_pill = |buf: &mut [u8], cy: f32, active: bool| {
                let dx = nx.abs();
                let dy = (ny - cy).abs();
                let pill_w = 0.52_f32;
                let pill_h = 0.20_f32;
                let cap_x = pill_w - pill_h;
                let dist = if dx <= cap_x {
                    dy - pill_h
                } else {
                    ((dx - cap_x).powi(2) + dy.powi(2)).sqrt() - pill_h
                };
                let p_alpha = ((-dist) * 28.0).clamp(0.0, 1.0);
                if p_alpha > 0.0 {
                    if active {
                        blend_premul(buf, 0.08, 0.54, 1.0, p_alpha * mask);
                    } else {
                        let c = if dark_mode { 0.44 } else { 0.68 };
                        blend_premul(buf, c, c, c + 0.04, p_alpha * mask);
                    }
                }
                // White circular knob inside pill
                let knob_x = if active { cap_x } else { -cap_x };
                let kdist = ((nx - knob_x).powi(2) + (ny - cy).powi(2)).sqrt();
                let k_alpha = ((0.165 - kdist) * 32.0).clamp(0.0, 1.0);
                if k_alpha > 0.0 {
                    blend_premul(buf, 1.0, 1.0, 1.0, k_alpha * mask);
                }
            };

            draw_pill(&mut bgra[idx..idx + 4], -0.28, true);
            draw_pill(&mut bgra[idx..idx + 4], 0.28, false);

            let inner = squircle_mask(fx, fy, half, rad - 1.8);
            let rim = (mask - inner).clamp(0.0, 1.0);
            if rim > 0.02 {
                blend_premul(&mut bgra[idx..idx + 4], 1.0, 1.0, 1.0, rim * 0.42);
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}

/// Iconic macOS Sequoia System Settings gear icon (metallic layered precision gear on brushed silver squircle).
pub fn macos_settings_icon() -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    let rad = half * 0.88;

    for y in 0..size {
        let fy = y as f32 + 0.5;
        let ny = (fy - half) / rad;
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let mask = squircle_mask(fx, fy, half, rad);
            if mask <= 0.0 {
                continue;
            }
            let nx = (fx - half) / rad;
            let idx = ((y * size + x) * 4) as usize;
            let t = (ny + 1.0) * 0.5;

            // Brushed aluminum-silver macOS background
            let bg = 0.86 - 0.24 * t;
            blend_premul(&mut bgra[idx..idx + 4], bg, bg + 0.01, bg + 0.03, mask);

            // Outer dark metallic gear ring with 12 precision teeth
            let r = (nx * nx + ny * ny).sqrt();
            let angle = ny.atan2(nx);
            let teeth = (angle * 12.0).cos().clamp(-1.0, 1.0);
            let outer_r = 0.64 + 0.085 * teeth;
            let inner_hole = 0.24_f32;

            let gear_edge = ((outer_r - r) * 32.0).clamp(0.0, 1.0);
            let hole_edge = ((r - inner_hole) * 32.0).clamp(0.0, 1.0);
            let gear_a = (gear_edge * hole_edge).clamp(0.0, 1.0);

            if gear_a > 0.0 {
                let metal = 0.36 - 0.14 * t + 0.08 * (angle + 0.8).cos();
                blend_premul(&mut bgra[idx..idx + 4], metal, metal + 0.01, metal + 0.03, gear_a * mask);
            }

            // Inner bright silver mechanical ring
            if r > 0.31 && r < 0.44 {
                let ring_a = ((0.44 - r).min(r - 0.31) * 40.0).clamp(0.0, 1.0);
                let shine = 0.78 - 0.16 * t;
                blend_premul(&mut bgra[idx..idx + 4], shine, shine, shine + 0.02, ring_a * 0.85 * mask);
            }

            let inner = squircle_mask(fx, fy, half, rad - 1.8);
            let rim = (mask - inner).clamp(0.0, 1.0);
            if rim > 0.02 {
                blend_premul(&mut bgra[idx..idx + 4], 1.0, 1.0, 1.0, rim * 0.52);
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}

/// Iconic macOS Sequoia vibrant sky-blue Folder Stack icon (with curved folder tab and glass sheen!).
pub fn macos_folder_icon() -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;

    for y in 0..size {
        let ny = (y as f32 + 0.5) / s; // 0..1
        for x in 0..size {
            let nx = (x as f32 + 0.5) / s; // 0..1
            let idx = ((y * size + x) * 4) as usize;

            // Back folder plate with top-left tab
            let tab_top = if nx < 0.42 {
                0.15
            } else if nx < 0.50 {
                0.15 + ((nx - 0.42) / 0.08) * 0.075
            } else {
                0.225
            };
            let in_back = nx > 0.08 && nx < 0.92 && ny > tab_top && ny < 0.84;
            if in_back {
                let corner_pad = ((nx - 0.08).min(0.92 - nx).min(ny - tab_top).min(0.84 - ny) * 28.0).clamp(0.0, 1.0);
                let grad = ((ny - 0.15) / 0.70).clamp(0.0, 1.0);
                blend_premul(
                    &mut bgra[idx..idx + 4],
                    0.22 + 0.04 * (1.0 - grad),
                    0.66 - 0.10 * grad,
                    0.98 - 0.04 * grad,
                    corner_pad,
                );
            }

            // Crisp white paper sheet peeking subtly between folder back and front (signature macOS detail!)
            if nx > 0.14 && nx < 0.86 && ny > 0.245 && ny < 0.34 {
                blend_premul(&mut bgra[idx..idx + 4], 0.97, 0.98, 1.0, 0.82);
            }

            // Front vibrant macOS sky-blue folder flap
            let front_top = 0.285;
            if nx > 0.07 && nx < 0.93 && ny > front_top && ny < 0.86 {
                let edge = ((nx - 0.07).min(0.93 - nx).min(ny - front_top).min(0.86 - ny) * 26.0).clamp(0.0, 1.0);
                let grad = ((ny - front_top) / (0.86 - front_top)).clamp(0.0, 1.0);
                let r = 0.36 - 0.16 * grad;
                let g = 0.79 - 0.18 * grad;
                let b = 0.99 - 0.04 * grad;
                blend_premul(&mut bgra[idx..idx + 4], r, g, b, edge);

                // Crisp top rim highlight on the front flap
                if ny < front_top + 0.022 {
                    blend_premul(&mut bgra[idx..idx + 4], 1.0, 1.0, 1.0, 0.45 * edge);
                }
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}

/// Authentic macOS Sequoia frosted glass/mesh cylindrical Trash bin (Empty vs. Full with crumpled white paper!).
pub fn macos_trash_icon(is_empty: bool) -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;

    for y in 0..size {
        let ny = (y as f32 + 0.5) / s;
        for x in 0..size {
            let nx = (x as f32 + 0.5) / s;
            let idx = ((y * size + x) * 4) as usize;
            let dx = nx - 0.5;

            // Crumpled white papers peeking above rim when Trash is NOT empty!
            if !is_empty && ny > 0.12 && ny < 0.52 {
                let blobs = [
                    (-0.14_f32, 0.27_f32, 0.12_f32),
                    (0.02, 0.22, 0.14),
                    (0.15, 0.28, 0.11),
                    (-0.06, 0.34, 0.13),
                    (0.08, 0.35, 0.12),
                ];
                for &(bx, by, br) in &blobs {
                    let d = ((dx - bx).powi(2) + (ny - by).powi(2)).sqrt();
                    if d < br {
                        let a = ((br - d) * 32.0).clamp(0.0, 1.0);
                        let shade = 0.96 - ((ny - (by - br)) / (2.0 * br)).clamp(0.0, 1.0) * 0.14;
                        blend_premul(&mut bgra[idx..idx + 4], shade, shade, shade + 0.01, a);
                    }
                }
            }

            // Tapered cylindrical frosted glass/mesh basket body
            if ny >= 0.20 && ny <= 0.89 {
                let vt = (ny - 0.20) / 0.69;
                let half_w = 0.32 - vt * 0.075;
                let edge_dist = half_w - dx.abs();
                if edge_dist > 0.0 {
                    let body_a = (edge_dist * 45.0).clamp(0.0, 1.0);
                    // Cylindrical metallic sheen across X
                    let cyl = (dx / half_w * PI * 0.5).cos().max(0.0);
                    let base = 0.72 + 0.18 * cyl - 0.10 * vt;

                    // Vertical sleek macOS Sequoia glass ribs
                    let rib = ((dx * 48.0).cos() * 0.5 + 0.5).powf(3.0);
                    let alpha = (0.48 + 0.26 * rib) * body_a;
                    blend_premul(&mut bgra[idx..idx + 4], base, base + 0.01, base + 0.03, alpha);

                    // Top metallic elliptical lip
                    let lip_dist = ((dx / half_w).powi(2) + ((ny - 0.215) / 0.048).powi(2)).sqrt();
                    if lip_dist > 0.82 && lip_dist < 1.04 {
                        blend_premul(&mut bgra[idx..idx + 4], 0.96, 0.97, 0.99, 0.92);
                    }

                    // Bottom metallic base band
                    if ny > 0.83 {
                        blend_premul(&mut bgra[idx..idx + 4], 0.84, 0.86, 0.90, 0.85 * body_a);
                    }
                }
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}

/// Iconic macOS Sequoia Terminal squircle icon (obsidian charcoal with brushed bezel and crisp `>_`).
pub fn macos_terminal_icon() -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    let rad = half * 0.88;

    for y in 0..size {
        let fy = y as f32 + 0.5;
        let ny = (fy - half) / rad;
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let mask = squircle_mask(fx, fy, half, rad);
            if mask <= 0.0 {
                continue;
            }
            let nx = (fx - half) / rad;
            let idx = ((y * size + x) * 4) as usize;

            // Brushed silver outer squircle bezel
            let inner_screen = squircle_mask(fx, fy, half, rad * 0.87);
            blend_premul(&mut bgra[idx..idx + 4], 0.82, 0.84, 0.87, mask);
            if inner_screen > 0.0 {
                let t = (ny + 1.0) * 0.5;
                let bg = 0.14 - 0.05 * t;
                blend_premul(&mut bgra[idx..idx + 4], bg, bg, bg + 0.015, inner_screen);
            }

            // Crisp `>` chevron prompt
            if nx > -0.58 && nx < -0.18 && ny > -0.45 && ny < 0.05 {
                let cy = -0.20;
                let target_x = -0.22 - (ny - cy).abs() * 1.15;
                if (nx - target_x).abs() < 0.065 {
                    blend_premul(&mut bgra[idx..idx + 4], 0.97, 0.98, 1.0, mask);
                }
            }
            // Crisp `_` cursor bar
            if nx > -0.12 && nx < 0.28 && ny > -0.04 && ny < 0.06 {
                blend_premul(&mut bgra[idx..idx + 4], 0.97, 0.98, 1.0, mask);
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}


/// Sleek macOS squircle icon for the hidden background System Tray (`^` chevron + 3 mini dots).
pub fn macos_tray_icon(dark_mode: bool) -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    let rad = half * 0.88;

    let dist_seg = |px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32| -> f32 {
        let abx = bx - ax;
        let aby = by - ay;
        let denom = (abx * abx + aby * aby).max(1e-6);
        let t = (((px - ax) * abx + (py - ay) * aby) / denom).clamp(0.0, 1.0);
        let cx = ax + abx * t;
        let cy = ay + aby * t;
        ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
    };

    for y in 0..size {
        let fy = y as f32 + 0.5;
        let ny = (fy - half) / rad;
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let mask = squircle_mask(fx, fy, half, rad);
            if mask <= 0.0 {
                continue;
            }
            let nx = (fx - half) / rad;
            let idx = ((y * size + x) * 4) as usize;
            let vt = ((ny + 1.0) * 0.5).clamp(0.0, 1.0);

            let (r, g, b) = if dark_mode {
                let v = 0.25 - 0.09 * vt;
                (v, v + 0.01, v + 0.03)
            } else {
                let v = 0.96 - 0.08 * vt;
                (v, v, (v + 0.02).min(1.0))
            };
            blend_premul(&mut bgra[idx..idx + 4], r, g, b, mask * 0.96);

            // Crisp specular outer rim
            let inner = squircle_mask(fx, fy, half, rad - 1.8);
            let rim = (mask - inner).clamp(0.0, 1.0);
            if rim > 0.02 {
                blend_premul(
                    &mut bgra[idx..idx + 4],
                    1.0,
                    1.0,
                    1.0,
                    rim * if dark_mode { 0.26 } else { 0.60 },
                );
            }

            // Upward chevron `^` centered slightly above middle
            let d1 = dist_seg(nx, ny, -0.34, 0.06, 0.0, -0.28);
            let d2 = dist_seg(nx, ny, 0.0, -0.28, 0.34, 0.06);
            let dc = d1.min(d2);
            let chev_a = ((0.085 - dc) * 38.0).clamp(0.0, 1.0);
            if chev_a > 0.0 {
                let (cr, cg, cb) = if dark_mode {
                    (0.95, 0.97, 1.0)
                } else {
                    (0.14, 0.16, 0.22)
                };
                blend_premul(&mut bgra[idx..idx + 4], cr, cg, cb, chev_a * mask);
            }

            // 3 subtle macOS blue indicator dots underneath representing background tray apps
            for &dx_dot in &[-0.28_f32, 0.0, 0.28] {
                let dd = ((nx - dx_dot).powi(2) + (ny - 0.34).powi(2)).sqrt();
                let da = ((0.082 - dd) * 38.0).clamp(0.0, 1.0);
                if da > 0.0 {
                    blend_premul(&mut bgra[idx..idx + 4], 0.12, 0.56, 1.0, da * 0.92 * mask);
                }
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}


/// Crisp macOS squircle Spotlight Search magnifying-glass icon for the Dock.
pub fn macos_spotlight_icon(dark_mode: bool) -> IconImage {
    let size = ICON_SZ;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    let rad = half * 0.88;

    let dist_seg = |px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32| -> f32 {
        let abx = bx - ax;
        let aby = by - ay;
        let denom = (abx * abx + aby * aby).max(1e-6);
        let t = (((px - ax) * abx + (py - ay) * aby) / denom).clamp(0.0, 1.0);
        let cx = ax + abx * t;
        let cy = ay + aby * t;
        ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
    };

    for y in 0..size {
        let fy = y as f32 + 0.5;
        let ny = (fy - half) / rad;
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let mask = squircle_mask(fx, fy, half, rad);
            if mask <= 0.0 {
                continue;
            }
            let nx = (fx - half) / rad;
            let idx = ((y * size + x) * 4) as usize;
            let vt = ((ny + 1.0) * 0.5).clamp(0.0, 1.0);

            // macOS vibrant sky-to-sapphire blue gradient squircle
            let (r, g, b) = if dark_mode {
                (0.08 + 0.04 * (1.0 - vt), 0.44 - 0.14 * vt, 0.96 - 0.16 * vt)
            } else {
                (0.16 + 0.10 * (1.0 - vt), 0.56 - 0.16 * vt, 0.99 - 0.12 * vt)
            };
            blend_premul(&mut bgra[idx..idx + 4], r, g, b, mask * 0.98);

            // Subtle upper gloss sheen
            if vt < 0.45 {
                let gloss = (1.0 - vt / 0.45) * 0.20;
                blend_premul(&mut bgra[idx..idx + 4], 1.0, 1.0, 1.0, gloss * mask);
            }

            // Specular rim
            let inner = squircle_mask(fx, fy, half, rad - 1.8);
            let rim = (mask - inner).clamp(0.0, 1.0);
            if rim > 0.02 {
                blend_premul(&mut bgra[idx..idx + 4], 1.0, 1.0, 1.0, rim * 0.42);
            }

            // Crisp white magnifying glass ring (centered slightly upper-left)
            let cx = -0.09_f32;
            let cy = -0.09_f32;
            let ring_r = 0.30_f32;
            let d_ring = (((nx - cx).powi(2) + (ny - cy).powi(2)).sqrt() - ring_r).abs();
            let ring_a = ((0.068 - d_ring) * 38.0).clamp(0.0, 1.0);

            // Handle extending toward lower-right
            let d_handle = dist_seg(nx, ny, 0.13, 0.13, 0.41, 0.41);
            let handle_a = ((0.075 - d_handle) * 38.0).clamp(0.0, 1.0);

            let glyph_a = ring_a.max(handle_a);
            if glyph_a > 0.0 {
                blend_premul(&mut bgra[idx..idx + 4], 1.0, 1.0, 1.0, glyph_a * mask);
            }
        }
    }

    IconImage {
        width: size,
        height: size,
        premul_bgra: bgra,
    }
}
