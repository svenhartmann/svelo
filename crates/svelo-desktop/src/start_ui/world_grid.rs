//! Screen-space cockpit coordinate grid SVG path generator for the Start
//! World stage (`start_world.slint` Layer 0, ADR 0009).

use std::fmt::Write;

/// Default pixel spacing between cockpit grid lines on the World stage.
pub const DEFAULT_STEP: f64 = 40.0;

/// Upper bound on emitted grid lines per axis so huge viewports or tiny steps
/// never produce runaway SVG paths.
pub const MAX_LINES_PER_AXIS: usize = 128;

/// Compute `(line_count, effective_step)` for interior grid lines strictly
/// inside `(0, len)`, widening `step` when needed to stay within
/// [`MAX_LINES_PER_AXIS`].
fn axis_layout(len: f64, step: f64) -> (usize, f64) {
    if len <= step {
        return (0, step);
    }
    let eff = step.max(len / (MAX_LINES_PER_AXIS as f64 + 1.0));
    let raw = (len / eff).ceil();
    let count = if raw.is_finite() && raw >= 1.0 {
        (raw as usize).saturating_sub(1).min(MAX_LINES_PER_AXIS)
    } else {
        0
    };
    (count, eff)
}

/// Generate a deterministic screen-space SVG path (`M x1 y1 L x2 y2 ...`) of
/// interior vertical and horizontal grid lines for a `width × height` canvas.
///
/// Returns an empty string for non-finite, zero, or negative dimensions/step,
/// or when no interior line fits strictly inside `(0, width)` or `(0, height)`.
pub fn grid_path(width: f64, height: f64, step: f64) -> String {
    if !width.is_finite()
        || !height.is_finite()
        || !step.is_finite()
        || width <= 0.0
        || height <= 0.0
        || step <= 0.0
    {
        return String::new();
    }
    let (vx, sx) = axis_layout(width, step);
    let (hy, sy) = axis_layout(height, step);
    let mut out = String::with_capacity((vx + hy) * 28);
    for i in 1..=vx {
        let x = i as f64 * sx;
        if x > 0.0 && x < width {
            let _ = write!(out, "M {x:.1} 0 L {x:.1} {height:.1} ");
        }
    }
    for j in 1..=hy {
        let y = j as f64 * sy;
        if y > 0.0 && y < height {
            let _ = write!(out, "M 0 {y:.1} L {width:.1} {y:.1} ");
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}
