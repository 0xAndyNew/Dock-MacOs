//! Muelle-identical continuous elastic-band Dock magnification model.
//!
//! Local stretch at distance `d` is `1 + a * f(d / R)` where `f(d) = 1 - 3d² + 2d³`
//! is the inverted smoothstep polynomial. Its closed-form integral
//! `F(u) = (|u| - |u|³ + |u|⁴/2) * sign(u)` positions every icon independently without
//! overlap, edge drift, or jitter, while expanding both dock ends symmetrically!

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    Icon,
    Separator,
    DragGap,
}

#[derive(Debug, Clone, Copy)]
pub struct SlotSpec {
    pub kind: SlotKind,
    pub presence: f32,
    pub bounce_offset: f32,
}

impl SlotSpec {
    pub fn icon(presence: f32, bounce_offset: f32) -> Self {
        Self {
            kind: SlotKind::Icon,
            presence: presence.clamp(0.0, 1.0),
            bounce_offset,
        }
    }

    pub fn separator() -> Self {
        Self {
            kind: SlotKind::Separator,
            presence: 1.0,
            bounce_offset: 0.0,
        }
    }

    pub fn drag_gap(presence: f32) -> Self {
        Self {
            kind: SlotKind::DragGap,
            presence: presence.clamp(0.0, 1.0),
            bounce_offset: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ComputedSlot {
    pub kind: SlotKind,
    /// Center position along the Dock's main axis (X for bottom, Y for left/right)
    pub center_main: f32,
    /// Visual size of this slot (width & height for icons; 1px thickness for separator)
    pub visual_size: f32,
    /// Magnification factor (1.0 .. max_scale)
    pub scale: f32,
    /// Upward lift above the resting icon baseline (only launch bounce; icons grow strictly upward from base!)
    pub lift_cross: f32,
}

#[derive(Debug, Clone)]
pub struct DockLayoutResult {
    pub slots: Vec<ComputedSlot>,
    /// Effective base icon size after auto-shrinking to fit the monitor width
    pub effective_base_size: f32,
    /// Gap between adjacent icons (Muelle default: 12 DIPs at 48px icon size)
    pub gap: f32,
    /// Pill inner padding (Muelle default: 9 DIPs at 48px icon size)
    pub padding: f32,
    /// Pill start coordinate along main axis
    pub pill_start: f32,
    /// Pill total length along main axis
    pub pill_length: f32,
    /// Pill thickness along cross axis (`effective_base_size + 2 * padding`)
    pub pill_thickness: f32,
    /// Index of the hovered icon slot (if mouse is over a valid icon)
    pub hovered_index: Option<usize>,
}

/// Inverted smoothstep: `f(d) = 1 - 3d² + 2d³` (1 at cursor, 0 for d >= 1).
#[inline]
fn falloff(d: f32) -> f32 {
    let d = d.abs().min(1.0);
    1.0 - 3.0 * d * d + 2.0 * d * d * d
}

/// Exact analytical integral of `falloff` from 0 to `u`, clamped to ±1/2.
#[inline]
fn falloff_integral(u: f32) -> f32 {
    let d = u.abs().min(1.0);
    (d - d * d * d + d * d * d * d * 0.5).copysign(u)
}

/// Computes the effective resting base icon size (after crowding auto-shrink)
/// used by both the layout engine and pinned-Dock work-area reservation.
pub fn compute_effective_base_size(
    specs: &[SlotSpec],
    requested_base_size: f32,
    max_available_length: f32,
) -> f32 {
    let gap_ratio = 12.0_f32 / 48.0;
    let pad_ratio = 9.0_f32 / 48.0;
    let sep_margin_ratio = 7.0_f32 / 48.0;
    let sep_line_w = 1.0_f32;

    let safe_max_len = (max_available_length - 28.0).max(120.0);
    let mut icon_count = 0.0_f32;
    let mut sep_count = 0.0_f32;
    for s in specs {
        match s.kind {
            SlotKind::Icon | SlotKind::DragGap => icon_count += s.presence,
            SlotKind::Separator => sep_count += s.presence,
        }
    }
    let total_items = (icon_count + sep_count).max(1.0);
    // Resting length = icon_count * base + sep_count * (1 + 2*sep_margin_ratio*base) + (total_items - 1) * gap_ratio * base + 2 * pad_ratio * base
    let base_coeff = icon_count
        + sep_count * (2.0 * sep_margin_ratio)
        + (total_items - 1.0).max(0.0) * gap_ratio
        + 2.0 * pad_ratio;
    let fixed_px = sep_count * sep_line_w;

    if base_coeff > 0.0 {
        let max_fit = ((safe_max_len - fixed_px) / base_coeff).max(20.0);
        requested_base_size.min(max_fit)
    } else {
        requested_base_size
    }
}

/// Computes Muelle's exact elastic-band macOS Dock layout with closed-form integral positioning.
pub fn compute_dock_layout(
    specs: &[SlotSpec],
    mouse_main: Option<f32>,
    hover_blend: f32,
    requested_base_size: f32,
    magnification_enabled: bool,
    max_scale: f32,
    influence_radius_icons: f32,
    dock_center_main: f32,
    max_available_length: f32,
) -> DockLayoutResult {
    // Muelle's exact proportional ratios (icon=48, gap=12, padding=9, sep=1+2*7=15)
    let gap_ratio = 12.0_f32 / 48.0;
    let pad_ratio = 9.0_f32 / 48.0;
    let sep_margin_ratio = 7.0_f32 / 48.0;
    let sep_line_w = 1.0_f32;

    // 1. Auto-shrink base icon size if crowded so the resting + expanded Dock never overflows the monitor
    let safe_max_len = (max_available_length - 28.0).max(120.0);
    let effective_base_size =
        compute_effective_base_size(specs, requested_base_size, max_available_length);

    let gap = (effective_base_size * gap_ratio).max(5.0);
    let padding = (effective_base_size * pad_ratio).max(6.0);
    let sep_margin = (effective_base_size * sep_margin_ratio).max(4.0);
    let sep_slot_w = sep_line_w + 2.0 * sep_margin;

    // 2. Build resting slot rects (local coordinates starting at 0.0)
    let mut rest_centers = Vec::with_capacity(specs.len());
    let mut rest_widths = Vec::with_capacity(specs.len());
    let mut x = padding;
    for (idx, s) in specs.iter().enumerate() {
        let w = match s.kind {
            SlotKind::Icon | SlotKind::DragGap => effective_base_size * s.presence,
            SlotKind::Separator => sep_slot_w * s.presence,
        };
        rest_centers.push(x + w * 0.5);
        rest_widths.push(w);
        x += w;
        if idx + 1 < specs.len() {
            x += gap;
        }
    }
    let rest_width = x + padding;
    let rest_origin = dock_center_main - rest_width * 0.5;

    // 3. Apply Muelle's exact closed-form elastic-band magnification!
    let eff_max_scale = if magnification_enabled {
        max_scale.clamp(1.0, 2.5)
    } else {
        1.0
    };
    let amount = hover_blend.clamp(0.0, 1.0);
    let range = ((effective_base_size + gap) * influence_radius_icons.max(1.5)).max(1.0);

    // Cap strength so expanded dock never exceeds `safe_max_len`
    let max_growth = (eff_max_scale - 1.0) * range;
    let growth_cap = (safe_max_len - rest_width).max(0.0);
    let capped_max_scale = if max_growth > growth_cap && range > 0.0 {
        1.0 + growth_cap / range
    } else {
        eff_max_scale
    };

    let strength = if specs.is_empty() || mouse_main.is_none() {
        0.0
    } else {
        (capped_max_scale - 1.0) * amount
    };

    let cursor_local = mouse_main.map(|m| m - rest_origin).unwrap_or(rest_width * 0.5);
    let shift_of = |pos: f32| strength * range * falloff_integral((pos - cursor_local) / range);

    let (shift_left, shift_right) = (shift_of(0.0), shift_of(rest_width));
    let centering = -(shift_left + shift_right) * 0.5;

    let pill_left_local = shift_left + centering;
    let pill_right_local = rest_width + shift_right + centering;
    let pill_start = rest_origin + pill_left_local;
    let pill_length = (pill_right_local - pill_left_local).max(padding * 2.0);
    let pill_thickness = effective_base_size + 2.0 * padding;

    let mut slots = Vec::with_capacity(specs.len());
    for (i, spec) in specs.iter().enumerate() {
        let rc = rest_centers[i];
        let center_local = rc + shift_of(rc) + centering;
        let scale = match spec.kind {
            SlotKind::Icon => 1.0 + strength * falloff((rc - cursor_local) / range),
            SlotKind::Separator | SlotKind::DragGap => 1.0,
        };
        let visual_size = match spec.kind {
            SlotKind::Icon => rest_widths[i] * scale,
            SlotKind::Separator => sep_line_w,
            SlotKind::DragGap => rest_widths[i],
        };
        // In Muelle, icons grow strictly upward from the exact shared baseline (no artificial extra lift!),
        // plus any launch bounce offset.
        slots.push(ComputedSlot {
            kind: spec.kind,
            center_main: rest_origin + center_local,
            visual_size,
            scale,
            lift_cross: spec.bounce_offset,
        });
    }

    // 4. Hit-test using Muelle's exact `icon_at` (slot width + half adjacent gap on both sides)
    let hovered_index = mouse_main.and_then(|mx| {
        let mut best: Option<(usize, f32)> = None;
        for (i, slot) in slots.iter().enumerate() {
            if slot.kind != SlotKind::Icon {
                continue;
            }
            let half = slot.visual_size * 0.5 + gap * 0.5;
            let dist = (mx - slot.center_main).abs();
            if dist <= half && best.map_or(true, |(_, bd)| dist < bd) {
                best = Some((i, dist));
            }
        }
        best.map(|(idx, _)| idx)
    });

    DockLayoutResult {
        slots,
        effective_base_size,
        gap,
        padding,
        pill_start,
        pill_length,
        pill_thickness,
        hovered_index,
    }
}
