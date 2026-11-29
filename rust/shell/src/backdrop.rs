// Dithered temple backdrop behind the empty chat landing, ported from the web
// client's EmptyChatBackdrop.tsx (upstream commit bfb3bd3551). The pipeline is
// the same: the temple scene is resized to cover the pane at one canvas pixel
// per dot cell, blurred, unsharp-masked (light), tone-mapped through the same
// smoothstep levels, ordered-dithered with the classic 8x8 Bayer matrix and
// de-strayed; dots print in the theme accent (softened toward white in light
// mode). The gradient style ports the same drifting density field; its static haze stays cached while dots repaint at upstream cadence.

use gpui_kit::RenderImage;
use std::sync::OnceLock;

const CELL_PX: f32 = 2.0;
const SCENE_ASPECT: f32 = 9.0 / 16.0;
const SCENE_MIN_WIDTH_PX: f32 = 1600.0;
const SHARPEN_RADIUS_CELLS: f32 = 4.0;
const LIGHT_INK_SOFTEN: f32 = 0.28;
const GROUND_DIM: (f32, f32, f32, f32, f32) = (0.55, 0.6, 0.16, 0.07, 0.18);
const STRAY_RADIUS_CELLS: i32 = 2;

// Upstream ripple constants (EmptyChatBackdrop.tsx): rings expand at 0.5px/ms,
// live 2.4s, band 26px with angular wobble; light mode clears dots (pale ring),
// dark adds them lit toward the accent highlight.
pub const RIPPLE_SPEED_PX_PER_MS: f32 = 0.5;
pub const RIPPLE_BAND_PX: f32 = 26.0;
pub const RIPPLE_LIFETIME_MS: f32 = 2400.0;
pub const RIPPLE_WOBBLE_PX: f32 = 22.0;
pub const RIPPLE_STRENGTH: f32 = 0.7;
pub const RIPPLE_TROUGH_STRENGTH: f32 = 0.6;
pub const RIPPLE_TROUGH_LAG_PX: f32 = 30.0;
pub const RIPPLE_REACH_PX: f32 = RIPPLE_BAND_PX * 2.5 + RIPPLE_WOBBLE_PX + RIPPLE_TROUGH_LAG_PX;
pub const RIPPLE_SETTLED: f32 = 0.04;

struct Levels {
    low: f32,
    high: f32,
    max: f32,
    fade_from: f32,
    fade: f32,
    thin_from: f32,
    thin_to: f32,
    dot: f32,
    invert: bool,
    blur: f32,
    sharpen: f32,
    sharpen_from: f32,
    sharpen_to: f32,
    thin_right: f32,
    quiet_floor: f32,
}

const DARK_LEVELS: Levels = Levels {
    low: 0.14,
    high: 0.9,
    max: 0.85,
    fade_from: 0.0,
    fade: 0.12,
    thin_from: 1.0,
    thin_to: 1.0,
    // Upstream SCENE_LEVELS.dark invert:false — confirmed against a settled
    // Electron capture: the night sky stays black with sparse dots, the
    // bright temple stone inks densely. (Earlier mid-fade captures misled
    // the inversion analysis.)
    dot: 0.8,
    invert: false,
    blur: 0.6,
    sharpen: 0.0,
    sharpen_from: 0.0,
    sharpen_to: 0.0,
    thin_right: 0.0,
    quiet_floor: 0.6,
};

const LIGHT_LEVELS: Levels = Levels {
    low: 0.6,
    high: 0.8,
    max: 1.0,
    fade_from: 0.0,
    fade: 0.12,
    thin_from: 0.7,
    thin_to: 0.7,
    dot: 1.0,
    invert: true,
    blur: 0.6,
    sharpen: 1.6,
    sharpen_from: 0.24,
    sharpen_to: 0.36,
    thin_right: 0.45,
    quiet_floor: 0.6,
};

const BAYER_8: [u8; 64] = {
    let vals = [
        0u32, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26, 12, 44, 4, 36, 14, 46, 6,
        38, 60, 28, 52, 20, 62, 30, 54, 22, 3, 35, 11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17,
        57, 25, 15, 47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29, 53, 21,
    ];
    let mut out = [0u8; 64];
    let mut i = 0;
    while i < 64 {
        out[i] = (((vals[i] as f32 + 0.5) / 64.0) * 255.0).round() as u8;
        i += 1;
    }
    out
};

fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn scene() -> &'static image::RgbaImage {
    static SCENE: OnceLock<image::RgbaImage> = OnceLock::new();
    SCENE.get_or_init(|| {
        let bytes = include_bytes!("../assets/empty-chat-scene.jpg");
        image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
            .expect("scene jpeg decodes")
            .to_rgba8()
    })
}

/// Bilinear resize of the scene into the cell-resolution grid area, matching
/// the canvas drawImage(dst) upstream: the scene covers [scene_w x scene_h]
/// cells placed at (left, top) in cell units; out-of-scene cells stay empty
/// (alpha 0) exactly like the cleared canvas.
fn draw_scene_cells(
    cols: usize,
    rows: usize,
    left: f32,
    top: f32,
    scene_w: f32,
    scene_h: f32,
) -> Vec<f32> {
    // returns luminance-per-cell with alpha folded in: -1 marks empty cells
    let scene = scene();
    let (sw, sh) = (scene.width() as f32, scene.height() as f32);
    let mut lum = vec![-1.0f32; cols * rows];
    // cell (col,row) samples the scene at its center in scene-cell space
    for row in 0..rows {
        for col in 0..cols {
            let cx = col as f32 + 0.5;
            let cy = row as f32 + 0.5;
            // The browser's high-quality drawImage scale samples the scene
            // bilinearly at each canvas pixel's exact fractional position
            // (the scene is upscaled slightly at typical pane sizes, so no
            // area averaging happens). Measured against the live Electron
            // canvas cell-for-cell: bilinear fractional sampling reproduces
            // 98.8% of the ordered-dither dots; exact area averaging lands
            // near 89% because it kills the noise spikes the dither needs.
            let sx = (cx - left) / scene_w * sw - 0.5;
            let sy = (cy - top) / scene_h * sh - 0.5;
            if sx < 0.0 || sy < 0.0 || sx + 1.0 >= sw || sy + 1.0 >= sh {
                continue;
            }
            let x0 = sx.floor() as usize;
            let y0 = sy.floor() as usize;
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let px = |x: usize, y: usize| -> f32 {
                let p = scene.get_pixel(x as u32, y as u32).0;
                (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0
            };
            let v00 = px(x0, y0);
            let v01 = px(x0 + 1, y0);
            let v10 = px(x0, y0 + 1);
            let v11 = px(x0 + 1, y0 + 1);
            lum[row * cols + col] = v00 * (1.0 - fx) * (1.0 - fy)
                + v01 * fx * (1.0 - fy)
                + v10 * (1.0 - fx) * fy
                + v11 * fx * fy;
        }
    }
    lum
}

/// Separable Gaussian-ish blur over the luminance grid (empty cells act as
/// transparent: they contribute nothing and renormalize the kernel, matching
/// canvas edge behavior closely enough for a blur this small).
fn blur_lum(src: &[f32], cols: usize, rows: usize, radius: f32) -> Vec<f32> {
    if radius <= 0.01 {
        return src.to_vec();
    }
    // canvas blur(N) is a Gaussian with sigma = N (measured against Chrome)
    let sigma = radius.max(0.2);
    let spread = (sigma * 3.0).ceil() as i32;
    let kernel: Vec<f32> = (-spread..=spread)
        .map(|i| (-0.5 * (i as f32 / sigma).powi(2)).exp())
        .collect();
    let pass = |input: &[f32], horizontal: bool| -> Vec<f32> {
        let mut out = vec![-1.0f32; cols * rows];
        for row in 0..rows {
            for col in 0..cols {
                let mut acc = 0.0f32;
                let mut wsum = 0.0f32;
                for (ki, kv) in kernel.iter().enumerate() {
                    let off = ki as i32 - spread;
                    let (x, y) = if horizontal {
                        (col as i32 + off, row as i32)
                    } else {
                        (col as i32, row as i32 + off)
                    };
                    if x < 0 || y < 0 || x >= cols as i32 || y >= rows as i32 {
                        continue;
                    }
                    let v = input[y as usize * cols + x as usize];
                    if v < 0.0 {
                        continue;
                    }
                    acc += v * kv;
                    wsum += kv;
                }
                if src[row * cols + col] >= 0.0 && wsum > 0.0 {
                    out[row * cols + col] = acc / wsum;
                }
            }
        }
        out
    };
    let tmp = pass(src, true);
    pass(&tmp, false)
}

/// Rects in px the landing UI occupies: dots dim behind them (upstream measures
/// the DOM; the shell passes its own layout zones).
#[derive(Clone)]
pub struct BackdropSpec {
    /// Upstream EmptyChatBackdrop style. `true` selects the drifting gradient;
    /// `false` selects the dithered temple scene.
    pub gradient: bool,
    pub width: f32,
    pub height: f32,
    pub dark: bool,
    pub accent_rgb: [u8; 3],
    /// (x, y, w, h) quiet zones in logical px, container coords.
    pub quiet: Vec<(f32, f32, f32, f32)>,
    /// Device scale factor: the bitmap is rasterized at logical*scale so dots
    /// stay crisp instead of being bilinear-smoothed by the renderer.
    pub scale: f32,
    /// Multiplier on every dot's alpha — the shell atmosphere prints at a
    /// fraction of the landing canvas's weight (upstream .app-shell-atmosphere
    /// opacity: 0.35 light, 0.8 dark chrome, 0.6 dark full-window).
    pub alpha_scale: f32,
    /// Upstream .app-shell-atmosphere clip-path in normal window mode: the
    /// texture prints only in the top strip, the rail and the 3px outer gaps
    /// — never behind the content surface. Value: (rail_width, top_strip, gap)
    /// in logical px. None = full-window atmosphere.
    pub chrome_clip: Option<(f32, f32, f32)>,
}

const QUIET_PADDING_PX: f32 = 12.0;
const QUIET_FEATHER_PX: f32 = 72.0;

fn quiet_factor(x: f32, y: f32, zones: &[(f32, f32, f32, f32)], floor: f32) -> f32 {
    let mut factor = 1.0f32;
    for &(zx, zy, zw, zh) in zones {
        let dx = (zx - QUIET_PADDING_PX - x)
            .max(0.0)
            .max(x - (zx + zw) - QUIET_PADDING_PX);
        let dy = (zy - QUIET_PADDING_PX - y)
            .max(0.0)
            .max(y - (zy + zh) - QUIET_PADDING_PX);
        factor = factor.min(smoothstep(
            0.0,
            QUIET_FEATHER_PX,
            (dx * dx + dy * dy).sqrt(),
        ));
    }
    floor + (1.0 - floor) * factor
}

// Gradient-style constants from upstream EmptyChatBackdrop.tsx. The native
// raster currently uses the settled t=0 frame; animation can re-evaluate the
// same density function later without changing geometry or cache identity.
const GRADIENT_BLOBS: [(f32, f32, f32, f32); 3] = [
    (0.15, -0.05, 0.45, 0.9),
    (0.6, 0.0, 0.4, 0.75),
    (1.0, 0.15, 0.32, 0.6),
];
const GRADIENT_PATCH_PX: f32 = 260.0;
const GRADIENT_DETAIL_PX: f32 = 110.0;
const GRADIENT_PATCHINESS: f32 = 0.85;
const GRADIENT_FLOOR_Y: f32 = 0.6;
const GRADIENT_MAX_DENSITY: f32 = 0.62;
const GRADIENT_MIN_OPACITY: f32 = 0.2;
const GRADIENT_HAZE_STRENGTH: f32 = 0.18;
const GRADIENT_SEED: i32 = 17;
const GRADIENT_COS: f32 = 0.8253356;
const GRADIENT_SIN: f32 = 0.5646425;
const GRADIENT_PATCH_DRIFT_X: f32 = 0.035;
const GRADIENT_PATCH_DRIFT_Y: f32 = -0.02;
const GRADIENT_DETAIL_DRIFT_X: f32 = -0.06;
const GRADIENT_DETAIL_DRIFT_Y: f32 = 0.03;
const GRADIENT_WAVE_LENGTH_PX: f32 = 95.0;
const GRADIENT_WAVE_SPEED: f32 = 0.55;
const GRADIENT_WAVE_DEPTH: f32 = 0.38;
const GRADIENT_LATTICE_CELLS: usize = 6;

fn gradient_hash2(x: i32, y: i32) -> f32 {
    let mut h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263))
        .wrapping_add(GRADIENT_SEED);
    h = (h ^ ((h as u32) >> 13) as i32).wrapping_mul(1_274_126_177);
    (((h as u32) ^ ((h as u32) >> 16)) as f32) / 4_294_967_296.0
}

fn gradient_noise(x: f32, y: f32) -> f32 {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = smoothstep(0.0, 1.0, x - x0 as f32);
    let fy = smoothstep(0.0, 1.0, y - y0 as f32);
    let top = gradient_hash2(x0, y0) + (gradient_hash2(x0 + 1, y0) - gradient_hash2(x0, y0)) * fx;
    let bottom = gradient_hash2(x0, y0 + 1)
        + (gradient_hash2(x0 + 1, y0 + 1) - gradient_hash2(x0, y0 + 1)) * fx;
    top + (bottom - top) * fy
}

/// Static part of upstream's drifting gradient: blob glow, vertical falloff
/// and quiet zones. Motion is written over this base for each frame.
#[derive(Clone)]
pub struct GradientBase {
    base: Vec<f32>,
    active_rows: usize,
}

fn compute_gradient_base(spec: &BackdropSpec, cols: usize, rows: usize) -> GradientBase {
    let width = cols as f32 * CELL_PX;
    let height = rows as f32 * CELL_PX;
    let diagonal_squared = width * width + height * height;
    let blobs: Vec<(f32, f32, f32, f32)> = GRADIENT_BLOBS
        .iter()
        .map(|&(x, y, radius, strength)| {
            (
                x * width,
                y * height,
                -1.6 / (radius * radius * diagonal_squared),
                strength,
            )
        })
        .collect();
    let quiet_floor = 0.6;
    let mut base = vec![0.0f32; cols * rows];
    let mut active_rows = 0usize;
    for row in 0..rows {
        let y = row as f32 * CELL_PX + CELL_PX / 2.0;
        let falloff = 1.0 - smoothstep(0.0, height * GRADIENT_FLOOR_Y, y);
        if falloff == 0.0 {
            break;
        }
        active_rows = row + 1;
        for col in 0..cols {
            let x = col as f32 * CELL_PX + CELL_PX / 2.0;
            let mut glow = 0.0f32;
            for &(bx, by, decay, strength) in &blobs {
                let dx = x - bx;
                let dy = y - by;
                glow += strength * ((dx * dx + dy * dy) * decay).exp();
            }
            let quiet = if spec.quiet.is_empty() {
                1.0
            } else {
                quiet_factor(x, y, &spec.quiet, quiet_floor)
            };
            base[row * cols + col] = glow.min(1.0) * falloff * quiet;
        }
    }
    GradientBase { base, active_rows }
}

fn write_gradient_density_at(
    cols: usize,
    gradient: &GradientBase,
    seconds: f32,
    density: &mut [u8],
) {
    let step = GRADIENT_LATTICE_CELLS;
    let lattice_cols = cols.div_ceil(step) + 1;
    let lattice_rows = gradient.active_rows.div_ceil(step) + 1;
    let mut lattice = vec![0.0f32; lattice_cols * lattice_rows];
    let patch_dx = seconds * GRADIENT_PATCH_DRIFT_X;
    let patch_dy = seconds * GRADIENT_PATCH_DRIFT_Y;
    let detail_dx = seconds * GRADIENT_DETAIL_DRIFT_X;
    let detail_dy = seconds * GRADIENT_DETAIL_DRIFT_Y;
    let wave_phase = seconds * GRADIENT_WAVE_SPEED;
    for ly in 0..lattice_rows {
        let y = (ly * step) as f32 * CELL_PX;
        for lx in 0..lattice_cols {
            let x = (lx * step) as f32 * CELL_PX;
            let u = x * GRADIENT_COS - y * GRADIENT_SIN;
            let v = x * GRADIENT_SIN + y * GRADIENT_COS;
            let noise =
                0.65 * gradient_noise(
                    u / GRADIENT_PATCH_PX + patch_dx,
                    v / GRADIENT_PATCH_PX + patch_dy,
                ) + 0.35
                    * gradient_noise(
                        u / GRADIENT_DETAIL_PX + 31.0 + detail_dx,
                        v / GRADIENT_DETAIL_PX + 7.0 + detail_dy,
                    );
            let patch =
                1.0 - GRADIENT_PATCHINESS + GRADIENT_PATCHINESS * smoothstep(0.3, 0.72, noise);
            let band = 0.5 + 0.5 * (u / GRADIENT_WAVE_LENGTH_PX - wave_phase + noise * 4.0).sin();
            lattice[ly * lattice_cols + lx] =
                patch * (1.0 - GRADIENT_WAVE_DEPTH + GRADIENT_WAVE_DEPTH * band);
        }
    }

    for row in 0..gradient.active_rows {
        let ly = row / step;
        let fy = (row - ly * step) as f32 / step as f32;
        let top = ly * lattice_cols;
        let bottom = (ly + 1).min(lattice_rows - 1) * lattice_cols;
        for col in 0..cols {
            let index = row * cols + col;
            let level = gradient.base[index];
            if level == 0.0 {
                density[index] = 0;
                continue;
            }
            let lx = col / step;
            let fx = (col - lx * step) as f32 / step as f32;
            let lx1 = (lx + 1).min(lattice_cols - 1);
            let upper = lattice[top + lx] + (lattice[top + lx1] - lattice[top + lx]) * fx;
            let lower = lattice[bottom + lx] + (lattice[bottom + lx1] - lattice[bottom + lx]) * fx;
            let motion = upper + (lower - upper) * fy;
            density[index] = (255.0 * GRADIENT_MAX_DENSITY * level * motion).round() as u8;
        }
    }
}

fn compute_gradient_density_at(
    spec: &BackdropSpec,
    cols: usize,
    rows: usize,
    seconds: f32,
) -> (Vec<u8>, GradientBase) {
    let gradient = compute_gradient_base(spec, cols, rows);
    let mut density = vec![0u8; cols * rows];
    write_gradient_density_at(cols, &gradient, seconds, &mut density);
    (density, gradient)
}

fn compute_gradient_density(spec: &BackdropSpec, cols: usize, rows: usize) -> Vec<u8> {
    compute_gradient_density_at(spec, cols, rows, 0.0).0
}

/// Rewrites a cached gradient field for the animation time in seconds. The
/// expensive static base is retained; only the motion lattice and active rows
/// are recomputed, matching upstream writeGradientDensity.
pub fn write_gradient_density_live(field: &mut BackdropField, seconds: f32) {
    let Some(gradient) = &field.gradient_base else {
        return;
    };
    write_gradient_density_at(field.cols, gradient, seconds, &mut field.density);
}

/// Builds the dot field and renders it into a BGRA bitmap at logical
/// resolution (each cell is 2x2 px; the dot circle is anti-aliased by
/// coverage). Returns None when nothing would show.
#[derive(Clone)]
pub struct BackdropField {
    pub density: Vec<u8>,
    pub dots: Vec<u8>,
    pub cols: usize,
    pub rows: usize,
    pub ink: [u8; 3],
    pub gradient_base: Option<GradientBase>,
}

/// Density pipeline + ordered dither + stray cleanup, cacheable per geometry:
/// the expensive part (scene sampling, blurs) runs once per resize, while
/// ripples re-dither cheaply per frame from the cached density.
pub fn compute_backdrop_field(spec: &BackdropSpec) -> Option<BackdropField> {
    let width = spec.width;
    let height = spec.height;
    if width < 8.0 || height < 8.0 {
        return None;
    }
    let cols = (width / CELL_PX).ceil() as usize;
    let rows = (height / CELL_PX).ceil() as usize;
    let levels = if spec.dark {
        &DARK_LEVELS
    } else {
        &LIGHT_LEVELS
    };

    if spec.gradient {
        let (density, gradient_base) = compute_gradient_density_at(spec, cols, rows, 0.0);
        let mut dots = vec![0u8; cols * rows];
        for row in 0..rows {
            for col in 0..cols {
                let index = row * cols + col;
                if density[index] > BAYER_8[(row & 7) * 8 + (col & 7)] {
                    dots[index] = 1;
                }
            }
        }
        return Some(BackdropField {
            density,
            dots,
            cols,
            rows,
            ink: spec.accent_rgb,
            gradient_base: Some(gradient_base),
        });
    }

    let scene_w = width.max(SCENE_MIN_WIDTH_PX).max(height / SCENE_ASPECT);
    let scene_h = scene_w * SCENE_ASPECT;
    let left = (width - scene_w) / 2.0;
    let top = height - scene_h;
    // to cell units
    let cleft = left / CELL_PX;
    let ctop = top / CELL_PX;
    let cscene_w = scene_w / CELL_PX;
    let cscene_h = scene_h / CELL_PX;

    let base = draw_scene_cells(cols, rows, cleft, ctop, cscene_w, cscene_h);
    let blurred = blur_lum(&base, cols, rows, levels.blur);
    let wide = if levels.sharpen > 0.0 {
        Some(blur_lum(&base, cols, rows, SHARPEN_RADIUS_CELLS))
    } else {
        None
    };

    // density per cell
    let mut density = vec![0u8; cols * rows];
    let fade_start = top + scene_h * levels.fade_from;
    let fade_end = top + scene_h * levels.fade;
    for row in 0..rows {
        let y = row as f32 * CELL_PX + CELL_PX / 2.0;
        let thin = 1.0 - (1.0 - levels.thin_to) * smoothstep(height * levels.thin_from, height, y);
        let row_bottom = smoothstep(height * 0.45, height * 0.8, y);
        let sharpen = levels.sharpen
            * smoothstep(
                top + scene_h * levels.sharpen_from,
                top + scene_h * levels.sharpen_to,
                y,
            );
        let fade = smoothstep(fade_start, fade_end, y) * thin;
        if fade == 0.0 {
            continue;
        }
        for col in 0..cols {
            let index = row * cols + col;
            let mut luminance = blurred[index];
            if luminance < 0.0 {
                continue;
            }
            if let Some(w) = &wide {
                let around = w[index];
                if around >= 0.0 {
                    luminance += sharpen * (luminance - around);
                }
            }
            let tone = smoothstep(
                levels.low,
                levels.high,
                if levels.invert {
                    1.0 - luminance
                } else {
                    luminance
                },
            );
            if tone == 0.0 {
                continue;
            }
            // (No tone gamma: with exact fractional bilinear sampling the
            // field reproduces the upstream canvas dot-for-dot — the earlier
            // powf(2.1) hack compensated the wrong area-average sampling.)
            let right = if levels.thin_right > 0.0 {
                1.0 - levels.thin_right
                    * row_bottom
                    * smoothstep(width * 0.35, width * 0.85, col as f32 * CELL_PX)
            } else {
                1.0
            };
            let gx = (col as f32 * CELL_PX - width * GROUND_DIM.0) / (width * GROUND_DIM.2);
            let gy = (y - height * GROUND_DIM.1) / (height * GROUND_DIM.3);
            let ground = 1.0 - GROUND_DIM.4 * (-(gx * gx + gy * gy)).exp();
            let quiet = if spec.quiet.is_empty() {
                1.0
            } else {
                quiet_factor(col as f32 * CELL_PX, y, &spec.quiet, levels.quiet_floor)
            };
            density[index] =
                (255.0 * levels.max * tone * fade * quiet * right * ground).round() as u8;
        }
    }

    // ordered dither + stray cleanup
    let mut dots = vec![0u8; cols * rows];
    for row in 0..rows {
        for col in 0..cols {
            let index = row * cols + col;
            // BAYER_8 is already normalized to 0..255 thresholds the way
            // upstream does (Math.round(((v + 0.5) / 64) * 255)); the compare
            // is density > threshold, one binary cell pixel, no radius.
            if density[index] > BAYER_8[(row & 7) * 8 + (col & 7)] {
                dots[index] = 1;
            }
        }
    }
    let mut clean = dots.clone();
    for row in 0..rows {
        for col in 0..cols {
            let index = row * cols + col;
            if dots[index] == 0 {
                continue;
            }
            let mut lonely = true;
            'outer: for dy in -STRAY_RADIUS_CELLS..=STRAY_RADIUS_CELLS {
                let yy = row as i32 + dy;
                if yy < 0 || yy >= rows as i32 {
                    continue;
                }
                for dx in -STRAY_RADIUS_CELLS..=STRAY_RADIUS_CELLS {
                    let xx = col as i32 + dx;
                    if (dx != 0 || dy != 0) && xx >= 0 && xx < cols as i32 {
                        if dots[yy as usize * cols + xx as usize] == 1 {
                            lonely = false;
                            break 'outer;
                        }
                    }
                }
            }
            if lonely {
                clean[index] = 0;
            }
        }
    }

    // ink color: light mode softens the accent toward white. Dark keeps the
    // accent raw — upstream dims nothing on the landing canvas; the
    // brightness(0.75) saturate(0.6) filter applies only to the full-window
    // atmosphere layer in dark mode, whose caller passes a pre-dimmed accent.
    let ink = if !spec.dark {
        spec.accent_rgb
            .map(|c| (c as f32 + (255.0 - c as f32) * LIGHT_INK_SOFTEN).round() as u8)
    } else {
        spec.accent_rgb
    };

    Some(BackdropField {
        density: density.clone(),
        dots: clean,
        cols,
        rows,
        ink,
        gradient_base: None,
    })
}

/// Rasterizes the dot field into the device-resolution BGRA bitmap. With
/// ripples non-empty (x, y, phase_a, phase_b, age_ms in pane coordinates) the
/// dither is re-evaluated live inside ring reach, matching upstream paintCell.
fn rasterize_backdrop_rgba_impl(
    spec: &BackdropSpec,
    field: &BackdropField,
    ripples: &[(f32, f32, f32, f32, f32)],
    include_haze: bool,
    include_dots: bool,
) -> Option<image::RgbaImage> {
    let width = spec.width;
    let height = spec.height;
    let cols = field.cols;
    let rows = field.rows;
    let levels = if spec.dark {
        &DARK_LEVELS
    } else {
        &LIGHT_LEVELS
    };
    let ink = field.ink;
    // Upstream renders one bitmap pixel per cell and the browser upscales it
    // with `image-rendering: pixelated` (nearest, crisp), then intersects a
    // per-cell radial mask: a circle of `dot` px radius solid, fading to
    // transparent over the next 0.4 px, tiled every CELL_PX. Drawing the
    // cells bitmap stretched in gpui instead bilinear-smears every dot into
    // pale mush, so we rasterize the final composite at device resolution:
    // each active cell paints its circle directly, no scaling involved.
    let scale = spec.scale.max(1.0);
    let w_px = (width * scale).ceil() as usize;
    let h_px = (height * scale).ceil() as usize;
    let mut buf = vec![0u8; w_px * h_px * 4];
    let dot_r = levels.dot * scale;
    let aa = 0.4 * scale;
    let reach = (dot_r + aa).ceil() as i32;

    if spec.gradient && include_haze {
        // CSS haze behind the gradient dots: three accent radial glows with
        // the same blob anchors as the density field, masked away toward the
        // bottom. This is part of the cached still raster, so it costs no
        // per-frame work after the first render.
        let diag2 = width * width + height * height;
        for py in 0..h_px {
            let y = (py as f32 + 0.5) / scale;
            let mask = (1.0 - y / (height * 0.7)).clamp(0.0, 1.0);
            if mask <= 0.0 {
                continue;
            }
            for px_ in 0..w_px {
                let x = (px_ as f32 + 0.5) / scale;
                let mut alpha = 0.0f32;
                for &(bx, by, radius, strength) in &GRADIENT_BLOBS {
                    let cx = bx * width;
                    let cy = by * height;
                    let dx = x - cx;
                    let dy = y - cy;
                    alpha = alpha.max(
                        GRADIENT_HAZE_STRENGTH
                            * strength
                            * (-1.6 * (dx * dx + dy * dy) / (radius * radius * diag2)).exp(),
                    );
                }
                alpha *= mask * spec.alpha_scale;
                if alpha <= 0.001 {
                    continue;
                }
                let idx = (py * w_px + px_) * 4;
                let ia = (alpha * 255.0).round() as u8;
                if ia > buf[idx + 3] {
                    buf[idx] = spec.accent_rgb[2];
                    buf[idx + 1] = spec.accent_rgb[1];
                    buf[idx + 2] = spec.accent_rgb[0];
                    buf[idx + 3] = ia;
                }
            }
        }
    }
    // light sky mask: dot opacity fades in over the top 42% of the pane
    // (upstream LIGHT_SKY_MASK intersecting the dot mask).
    'dot_rows: for row in 0..rows {
        for col in 0..cols {
            if !include_dots {
                break 'dot_rows;
            }
            let cell_index = row * cols + col;
            let mut dot_on = if spec.gradient {
                field.density[cell_index] as f32 > BAYER_8[(row & 7) * 8 + (col & 7)] as f32
            } else {
                field.dots[cell_index] == 1
            };
            if !ripples.is_empty() {
                let x = col as f32 * CELL_PX + CELL_PX / 2.0;
                let y = row as f32 * CELL_PX + CELL_PX / 2.0;
                let mut value = field.density[cell_index] as f32 / 255.0;
                let mut disturbance = 0.0f32;
                let crest_sign = if spec.dark { 1.0f32 } else { -1.0f32 };
                for &(rx, ry, pa, pb, age) in ripples {
                    let radius = age * RIPPLE_SPEED_PX_PER_MS;
                    let dx = x - rx;
                    let dy = y - ry;
                    let distance = (dx * dx + dy * dy).sqrt();
                    if (distance - radius).abs() > RIPPLE_REACH_PX {
                        continue;
                    }
                    let angle = dy.atan2(dx);
                    let wobble = RIPPLE_WOBBLE_PX
                        * (0.6 * (angle * 3.0 + pa + age / 400.0).sin()
                            + 0.4 * (angle * 5.0 + pb).sin());
                    let offset = (distance + wobble - radius) / RIPPLE_BAND_PX;
                    let trough_offset = offset + RIPPLE_TROUGH_LAG_PX / RIPPLE_BAND_PX;
                    let life = 1.0 - age / RIPPLE_LIFETIME_MS;
                    let fade = life * life;
                    let ring = (-offset * offset).exp() * fade;
                    let trough = (-trough_offset * trough_offset).exp() * fade;
                    let delta =
                        crest_sign * (RIPPLE_STRENGTH * ring - RIPPLE_TROUGH_STRENGTH * trough);
                    value += delta;
                    disturbance += delta.abs();
                }
                // Upstream: settled cells keep the cleaned still dots; inside a
                // ring the ordered dither runs live on the distorted value.
                if disturbance >= RIPPLE_SETTLED {
                    dot_on = value * 255.0 > BAYER_8[(row & 7) * 8 + (col & 7)] as f32;
                }
            }
            if !dot_on {
                continue;
            }
            let cy = row as f32 * CELL_PX + CELL_PX / 2.0;
            let sky_alpha = if !spec.dark && !spec.gradient {
                (cy / (height * 0.42)).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if sky_alpha <= 0.0 {
                continue;
            }
            // cell center in device px
            let ccx = (col as f32 * CELL_PX + CELL_PX / 2.0) * scale;
            let ccy = cy * scale;
            let cx0 = (ccx.round() as i32 - reach).max(0);
            let cx1 = (ccx.round() as i32 + reach).min(w_px as i32 - 1);
            let cy0 = (ccy.round() as i32 - reach).max(0);
            let cy1 = (ccy.round() as i32 + reach).min(h_px as i32 - 1);
            for py in cy0..=cy1 {
                for px_ in cx0..=cx1 {
                    let dx = px_ as f32 + 0.5 - ccx;
                    let dy = py as f32 + 0.5 - ccy;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let cover = if dist <= dot_r {
                        1.0
                    } else {
                        ((dot_r + aa - dist) / aa).clamp(0.0, 1.0)
                    };
                    if cover <= 0.0 {
                        continue;
                    }
                    let density_alpha = if spec.gradient {
                        let level = (field.density[cell_index] as f32
                            / (255.0 * GRADIENT_MAX_DENSITY))
                            .min(1.0);
                        GRADIENT_MIN_OPACITY + (1.0 - GRADIENT_MIN_OPACITY) * level
                    } else {
                        1.0
                    };
                    let a = 255.0 * sky_alpha * cover * spec.alpha_scale * density_alpha;
                    let idx = (py as usize * w_px + px_ as usize) * 4;
                    // Straight (non-premultiplied) alpha, same byte order as
                    // before: gpui premultiplies during texture upload
                    // itself, so premultiplying here squared the alpha and
                    // printed faint sky dots as dark grey noise. Max-merge
                    // so overlapping cell circles never exceed full ink.
                    let ia = a.round() as u8;
                    if ia > buf[idx + 3] {
                        buf[idx] = ink[2];
                        buf[idx + 1] = ink[1];
                        buf[idx + 2] = ink[0];
                        buf[idx + 3] = ia;
                    }
                }
            }
        }
    }

    if let Some((rail_w, top_h, gap)) = spec.chrome_clip {
        // Zero every pixel inside the content rect: x in [rail_w, w-gap),
        // y in [top_h, h-gap) — the polygon hole of the upstream clip-path.
        let x0 = (rail_w * scale) as usize;
        let y0 = (top_h * scale) as usize;
        let x1 = ((width - gap) * scale) as usize;
        let y1 = ((height - gap) * scale) as usize;
        for py in y0..y1.min(h_px) {
            for px_ in x0..x1.min(w_px) {
                buf[(py * w_px + px_) * 4 + 3] = 0;
            }
        }
    }

    image::RgbaImage::from_raw(w_px as u32, h_px as u32, buf)
}

fn render_image(img: image::RgbaImage) -> std::sync::Arc<RenderImage> {
    std::sync::Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        img
    ),]))
}

pub fn rasterize_backdrop_rgba(
    spec: &BackdropSpec,
    field: &BackdropField,
    ripples: &[(f32, f32, f32, f32, f32)],
) -> Option<image::RgbaImage> {
    rasterize_backdrop_rgba_impl(spec, field, ripples, true, true)
}

/// Gradient animation overlay: only the ordered-dither dots, without the
/// static haze that the cached base layer already paints.
pub fn rasterize_backdrop_dots_rgba(
    spec: &BackdropSpec,
    field: &BackdropField,
    ripples: &[(f32, f32, f32, f32, f32)],
) -> Option<image::RgbaImage> {
    rasterize_backdrop_rgba_impl(spec, field, ripples, false, true)
}

fn rasterize_gradient_haze_rgba(
    spec: &BackdropSpec,
    field: &BackdropField,
) -> Option<image::RgbaImage> {
    rasterize_backdrop_rgba_impl(spec, field, &[], true, false)
}

pub fn rasterize_backdrop(
    spec: &BackdropSpec,
    field: &BackdropField,
    ripples: &[(f32, f32, f32, f32, f32)],
) -> Option<std::sync::Arc<RenderImage>> {
    rasterize_backdrop_rgba(spec, field, ripples).map(render_image)
}

pub fn rasterize_backdrop_dots(
    spec: &BackdropSpec,
    field: &BackdropField,
    ripples: &[(f32, f32, f32, f32, f32)],
) -> Option<std::sync::Arc<RenderImage>> {
    rasterize_backdrop_dots_rgba(spec, field, ripples).map(render_image)
}

fn backdrop_cache_key_layered(spec: &BackdropSpec, layer: u32) -> u64 {
    // Bump when the scene pipeline or byte format changes; cached pixels are
    // allowed to survive app restarts, not raster algorithm changes.
    const BACKDROP_CACHE_VERSION: f32 = 2.0;
    fn bits(hash: &mut u64, value: f32) {
        for byte in value.to_bits().to_le_bytes() {
            *hash ^= u64::from(byte);
            *hash = hash.wrapping_mul(0x1000_0000_01b3);
        }
    }
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    bits(&mut hash, BACKDROP_CACHE_VERSION);
    bits(&mut hash, layer as f32);
    bits(&mut hash, spec.width);
    bits(&mut hash, spec.height);
    bits(&mut hash, spec.scale);
    bits(&mut hash, spec.alpha_scale);
    bits(&mut hash, if spec.dark { 1.0 } else { 0.0 });
    bits(&mut hash, if spec.gradient { 1.0 } else { 0.0 });
    for channel in spec.accent_rgb {
        bits(&mut hash, f32::from(channel));
    }
    for &(x, y, w, h) in &spec.quiet {
        bits(&mut hash, x);
        bits(&mut hash, y);
        bits(&mut hash, w);
        bits(&mut hash, h);
    }
    if let Some((rail, top, gap)) = spec.chrome_clip {
        bits(&mut hash, rail);
        bits(&mut hash, top);
        bits(&mut hash, gap);
    }
    hash
}

fn backdrop_cache_key(spec: &BackdropSpec) -> u64 {
    backdrop_cache_key_layered(spec, 0)
}

fn backdrop_cache_path(spec: &BackdropSpec) -> std::path::PathBuf {
    crate::cache_io::userdata_cache_path("backdrop-cache")
        .join(format!("{:016x}.png", backdrop_cache_key(spec)))
}

fn fast_backdrop_cache_path(spec: &BackdropSpec) -> std::path::PathBuf {
    fast_backdrop_cache_path_layered(spec, 0)
}

fn backdrop_cache_path_layered(spec: &BackdropSpec, layer: u32) -> std::path::PathBuf {
    crate::cache_io::userdata_cache_path("backdrop-cache").join(format!(
        "{:016x}.png",
        backdrop_cache_key_layered(spec, layer)
    ))
}

fn fast_backdrop_cache_path_layered(spec: &BackdropSpec, layer: u32) -> std::path::PathBuf {
    crate::cache_io::userdata_cache_path("backdrop-cache").join(format!(
        "{:016x}.rgba.lz4",
        backdrop_cache_key_layered(spec, layer)
    ))
}

fn read_cached_backdrop_layered(
    spec: &BackdropSpec,
    layer: u32,
) -> Option<std::sync::Arc<RenderImage>> {
    let expected_w = (spec.width * spec.scale.max(1.0)).ceil() as u32;
    let expected_h = (spec.height * spec.scale.max(1.0)).ceil() as u32;
    if let Ok(bytes) = std::fs::read(fast_backdrop_cache_path_layered(spec, layer)) {
        if bytes.len() > 20 && &bytes[..8] == b"SYNBKDR1" {
            let width = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
            let height = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
            let raw_len = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
            if width == expected_w
                && height == expected_h
                && raw_len == width as usize * height as usize * 4
                && bytes.len() > 24
            {
                let mut raw = vec![0_u8; raw_len];
                if let Ok(written) = lz4_flex::block::decompress_into(&bytes[24..], &mut raw) {
                    if written == raw_len {
                        if let Some(img) = image::RgbaImage::from_raw(width, height, raw) {
                            return Some(render_image(img));
                        }
                    }
                }
            }
        }
    }
    // Backward compatibility with the first PNG-backed cache format.
    let bytes = std::fs::read(backdrop_cache_path_layered(spec, layer)).ok()?;
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    if img.width() != expected_w || img.height() != expected_h {
        return None;
    }
    // Upgrade PNG entries in the background; the next launch takes the LZ4 path.
    let cache_spec = spec.clone();
    let cache_img = img.clone();
    let _ = std::thread::Builder::new()
        .name("synara-backdrop-cache-upgrade".into())
        .spawn(move || write_fast_backdrop_layered(&cache_spec, &cache_img, layer));
    Some(render_image(img))
}

fn read_cached_backdrop(spec: &BackdropSpec) -> Option<std::sync::Arc<RenderImage>> {
    read_cached_backdrop_layered(spec, 0)
}

fn write_atomic(path: &std::path::Path, bytes: &[u8]) {
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let tmp = parent.join(format!(
        ".{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("backdrop")
    ));
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(tmp, path);
    } else {
        let _ = std::fs::remove_file(tmp);
    }
}

fn field_cache_path(spec: &BackdropSpec) -> std::path::PathBuf {
    crate::cache_io::userdata_cache_path("backdrop-cache")
        .join(format!("{:016x}.field", backdrop_cache_key(spec)))
}

fn write_fast_backdrop_layered(spec: &BackdropSpec, img: &image::RgbaImage, layer: u32) {
    let raw = img.as_raw();
    let mut encoded = Vec::with_capacity(20 + raw.len() / 2);
    encoded.extend_from_slice(b"SYNBKDR1");
    encoded.extend_from_slice(&img.width().to_le_bytes());
    encoded.extend_from_slice(&img.height().to_le_bytes());
    encoded.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    encoded.extend_from_slice(&lz4_flex::block::compress_prepend_size(raw));
    write_atomic(&fast_backdrop_cache_path_layered(spec, layer), &encoded);
}

fn write_fast_backdrop(spec: &BackdropSpec, img: &image::RgbaImage) {
    write_fast_backdrop_layered(spec, img, 0);
}

fn write_cached_backdrop(spec: &BackdropSpec, field: &BackdropField, img: &image::RgbaImage) {
    write_fast_backdrop(spec, img);
    let mut raw = Vec::with_capacity(19 + field.density.len() + field.dots.len());
    raw.extend_from_slice(b"SYNBKDF1");
    raw.extend_from_slice(&(field.cols as u32).to_le_bytes());
    raw.extend_from_slice(&(field.rows as u32).to_le_bytes());
    raw.extend_from_slice(&field.ink);
    raw.extend_from_slice(&field.density);
    raw.extend_from_slice(&field.dots);
    write_atomic(&field_cache_path(spec), &raw);
}

fn read_cached_field(spec: &BackdropSpec) -> Option<BackdropField> {
    let raw = std::fs::read(field_cache_path(spec)).ok()?;
    if raw.len() < 19 || &raw[..8] != b"SYNBKDF1" {
        return None;
    }
    let cols = u32::from_le_bytes(raw[8..12].try_into().ok()?) as usize;
    let rows = u32::from_le_bytes(raw[12..16].try_into().ok()?) as usize;
    let len = cols.checked_mul(rows)?;
    if raw.len() != 19 + len * 2 {
        return None;
    }
    let ink = [raw[16], raw[17], raw[18]];
    let density = raw[19..19 + len].to_vec();
    let dots = raw[19 + len..].to_vec();
    Some(BackdropField {
        density,
        dots,
        cols,
        rows,
        ink,
        gradient_base: spec
            .gradient
            .then(|| compute_gradient_base(spec, cols, rows)),
    })
}

/// Static convenience wrapper: compute + rasterize with no ripples.
pub fn build_backdrop_image(spec: &BackdropSpec) -> Option<std::sync::Arc<RenderImage>> {
    let field = compute_backdrop_field(spec)?;
    rasterize_backdrop(spec, &field, &[])
}

/// Startup path for settled backdrop canvases. The compressed cache is keyed
/// by the full raster spec; geometry/theme changes miss and recompute instead
/// of risking stale pixels.
pub fn build_backdrop_image_cached(spec: &BackdropSpec) -> Option<std::sync::Arc<RenderImage>> {
    if let Some(img) = read_cached_backdrop(spec) {
        return Some(img);
    }
    let field = compute_backdrop_field(spec)?;
    let img = rasterize_backdrop_rgba(spec, &field, &[])?;
    // Compression is only useful to later launches; keep it off the
    // first-frame critical path. If the process exits before the writer
    // finishes, the next launch simply recomputes the deterministic raster.
    let cache_spec = spec.clone();
    let cache_field = field.clone();
    let cache_img = img.clone();
    let _ = std::thread::Builder::new()
        .name("synara-backdrop-cache".into())
        .spawn(move || write_cached_backdrop(&cache_spec, &cache_field, &cache_img));
    Some(render_image(img))
}

/// Cached static haze layer for the animated gradient. Dots are rendered in
/// the per-frame overlay; this layer carries only the CSS-like accent glow.
pub fn build_gradient_haze_cached(spec: &BackdropSpec) -> Option<std::sync::Arc<RenderImage>> {
    if let Some(img) = read_cached_backdrop_layered(spec, 1) {
        return Some(img);
    }
    let field = compute_backdrop_field(spec)?;
    let img = rasterize_gradient_haze_rgba(spec, &field)?;
    let cache_spec = spec.clone();
    let cache_img = img.clone();
    let _ = std::thread::Builder::new()
        .name("synara-backdrop-haze-cache".into())
        .spawn(move || write_fast_backdrop_layered(&cache_spec, &cache_img, 1));
    Some(render_image(img))
}

/// Load the reusable ripple field only when a click ripple actually needs it;
/// startup should not pay the cache read for a static settled backdrop.
pub(crate) fn load_backdrop_field(spec: &BackdropSpec) -> Option<BackdropField> {
    read_cached_field(spec).or_else(|| compute_backdrop_field(spec))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(width: f32, height: f32, gradient: bool) -> BackdropSpec {
        BackdropSpec {
            gradient,
            width,
            height,
            dark: true,
            accent_rgb: [0xf2, 0x61, 0x2d],
            quiet: Vec::new(),
            scale: 1.0,
            alpha_scale: 1.0,
            chrome_clip: None,
        }
    }

    fn density_bounds_pass() -> bool {
        let spec = spec(320.0, 240.0, true);
        let Some(field) = compute_backdrop_field(&spec) else {
            return false;
        };
        field.cols == 160
            && field.rows == 120
            && field.density[..80 * field.cols].iter().any(|&v| v > 0)
            && field.density[73 * field.cols..].iter().all(|&v| v == 0)
            && field.ink == spec.accent_rgb
    }

    fn raster_has_haze_and_faded_dither() -> bool {
        let spec = spec(160.0, 120.0, true);
        let Some(field) = compute_backdrop_field(&spec) else {
            return false;
        };
        let Some(image) = rasterize_backdrop_rgba(&spec, &field, &[]) else {
            return false;
        };
        let mut pixels = image.as_raw().chunks_exact(4);
        pixels.clone().any(|px| px[3] > 0) && pixels.any(|px| px[3] > 0 && px[3] < 255)
    }

    fn cache_keys_differ() -> bool {
        backdrop_cache_key(&spec(160.0, 120.0, false))
            != backdrop_cache_key(&spec(160.0, 120.0, true))
    }

    #[test]
    fn gradient_density_matches_upstream_spatial_bounds() {
        assert!(density_bounds_pass());
    }

    #[test]
    fn gradient_raster_contains_haze_and_faded_dither() {
        assert!(raster_has_haze_and_faded_dither());
    }

    #[test]
    fn gradient_cache_key_is_separate_from_temple() {
        assert!(cache_keys_differ());
    }
}
