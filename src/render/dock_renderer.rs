use super::muelle_surface::{MuelleDockSurface, MuellePalette};
use super::{rgba, GpuContext};
use crate::config::DockPosition;
use crate::physics::magnification::{ComputedSlot, SlotKind};
use crate::platform::to_wide;
use crate::state::dock_state::{DockSlotItem, DockState};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER,
};

pub struct DockRenderer {
    tooltip_fmt: IDWriteTextFormat,
}

#[derive(Debug, Clone, Copy)]
pub struct PillGeometryDips {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub padding: f32,
    pub corner_radius: f32,
}

impl DockRenderer {
    pub fn new(gpu: &GpuContext) -> windows::core::Result<Self> {
        // Muelle's exact tooltip typography: 13px Medium Segoe UI
        let tooltip_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_MEDIUM, 13.0)?;
        unsafe {
            let _ = tooltip_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = tooltip_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
        Ok(Self { tooltip_fmt })
    }

    /// Updates Muelle's single-window GPU GlassSurface + DropShadow + Specular Rim,
    /// then paints crisp Windows icons, 4px indicators, 1px dividers, triangle-caret tooltips & poof!
    pub fn render(
        &self,
        surface: &mut MuelleDockSurface,
        state: &mut DockState,
        win_w_dips: f32,
        win_h_dips: f32,
    ) -> Option<PillGeometryDips> {
        let layout = state.layout.clone()?;
        let dark = state.dark_mode;
        let vis = state.visibility_slide.value.clamp(0.0, 1.0);
        let pos = state.config.position;
        let scale = (surface.dpi / 96.0).max(1.0);

        // Ensure Muelle's Windows.UI.Composition glass material matches current theme/material/edge
        surface.ensure_material(state.config.glass_material, dark, pos);

        // Muelle floats ~10 DIPs off the screen edge so the 22px DropShadow breathes underneath
        let edge_margin = 10.0_f32;
        let slide_distance = layout.pill_thickness + edge_margin + 30.0;
        let hidden_offset = (1.0 - vis) * slide_distance;
        // Exact Muelle pill corner radius: `layout.height * 0.36`!
        let radius = layout.pill_thickness * 0.36;

        let pill = match pos {
            DockPosition::Bottom => {
                let bottom = win_h_dips - edge_margin + hidden_offset;
                let top = bottom - layout.pill_thickness;
                PillGeometryDips {
                    left: layout.pill_start,
                    top,
                    right: layout.pill_start + layout.pill_length,
                    bottom,
                    padding: layout.padding,
                    corner_radius: radius,
                }
            }
            DockPosition::Left => {
                let left = edge_margin - hidden_offset;
                let right = left + layout.pill_thickness;
                PillGeometryDips {
                    left,
                    top: layout.pill_start,
                    right,
                    bottom: layout.pill_start + layout.pill_length,
                    padding: layout.padding,
                    corner_radius: radius,
                }
            }
            DockPosition::Right => {
                let right = win_w_dips - edge_margin + hidden_offset;
                let left = right - layout.pill_thickness;
                PillGeometryDips {
                    left,
                    top: layout.pill_start,
                    right,
                    bottom: layout.pill_start + layout.pill_length,
                    padding: layout.padding,
                    corner_radius: radius,
                }
            }
        };

        // Update GPU compositor glass pill + Gaussian DropShadow + 4-stop specular rim on the EXACT SAME frame!
        surface.update_glass_plate(
            pill.left * scale,
            pill.top * scale,
            (pill.right - pill.left) * scale,
            (pill.bottom - pill.top) * scale,
            pill.corner_radius * scale,
            vis > 0.02,
        );

        let pal = MuellePalette::resolve(state.config.glass_material, dark);

        // Pre-upload needed icon bitmaps before BeginDraw
        let mut slot_bitmaps = Vec::with_capacity(state.slots.len());
        let mut badge_bitmaps = Vec::with_capacity(state.slots.len());
        let squircle = state.config.macos_squircle_icons;
        for item in &state.slots {
            match item {
                DockSlotItem::PinnedApp { app, windows, .. } => {
                    let fb_hwnd = windows.first().map(|w| w.hwnd);
                    let img = state
                        .icon_cache
                        .get_or_load_path(&app.path, fb_hwnd, squircle, dark);
                    let key = format!(
                        "app:{}|sq:{}|dk:{}",
                        app.path.to_ascii_lowercase(),
                        squircle as u8,
                        dark as u8
                    );
                    slot_bitmaps.push(surface.upload_bitmap_cached(&key, &img));
                    badge_bitmaps.push(None);
                }
                DockSlotItem::RunningApp { exe_path, windows, .. } => {
                    let fb_hwnd = windows.first().map(|w| w.hwnd);
                    let img = state
                        .icon_cache
                        .get_or_load_path(exe_path, fb_hwnd, squircle, dark);
                    let key = format!(
                        "app:{}|sq:{}|dk:{}",
                        exe_path.to_ascii_lowercase(),
                        squircle as u8,
                        dark as u8
                    );
                    slot_bitmaps.push(surface.upload_bitmap_cached(&key, &img));
                    badge_bitmaps.push(None);
                }
                DockSlotItem::MinimizedWindow { window } => {
                    let app_img = state.icon_cache.get_or_load_path(
                        &window.exe_path,
                        Some(window.hwnd),
                        squircle,
                        dark,
                    );
                    let app_key = format!(
                        "app:{}|sq:{}|dk:{}",
                        window.exe_path.to_ascii_lowercase(),
                        squircle as u8,
                        dark as u8
                    );
                    let badge = surface.upload_bitmap_cached(&app_key, &app_img);
                    if let Some(thumb) = state.thumbnail_cache.get(&window.hwnd) {
                        let tkey = format!("thumb:{}", window.hwnd);
                        slot_bitmaps.push(surface.upload_bitmap_cached(&tkey, thumb));
                    } else {
                        slot_bitmaps.push(badge.clone());
                    }
                    badge_bitmaps.push(badge);
                }
                DockSlotItem::FolderStack { folder, .. } => {
                    let img = state.icon_cache.get_folder_icon(&folder.path);
                    let key = format!("win:folder:{}", folder.path.to_ascii_lowercase());
                    slot_bitmaps.push(surface.upload_bitmap_cached(&key, &img));
                    badge_bitmaps.push(None);
                }
                DockSlotItem::ControlMenu => {
                    let img = state.icon_cache.get_control_center_icon(dark);
                    let key = if dark { "macos:cc:dark" } else { "macos:cc:light" };
                    slot_bitmaps.push(surface.upload_bitmap_cached(key, &img));
                    badge_bitmaps.push(None);
                }
                DockSlotItem::Trash { status } => {
                    let img = state.icon_cache.get_trash_icon(status.is_empty());
                    let key = if status.is_empty() {
                        "trash:empty"
                    } else {
                        "trash:full"
                    };
                    slot_bitmaps.push(surface.upload_bitmap_cached(key, &img));
                    badge_bitmaps.push(None);
                }
                DockSlotItem::Separator { .. } | DockSlotItem::ExternalDragGap => {
                    slot_bitmaps.push(None);
                    badge_bitmaps.push(None);
                }
            }
        }

        let dc = surface.d2d_context.clone();
        unsafe {
            dc.BeginDraw();
            dc.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));

            // Draw foreground content directly over Muelle's GPU GlassSurface!
            let drag_hidden_pinned = state
                .internal_drag
                .as_ref()
                .filter(|d| d.active)
                .map(|d| d.pinned_app_index);

            for (i, (item, slot)) in state.slots.iter().zip(layout.slots.iter()).enumerate() {
                match item {
                    DockSlotItem::Separator { is_resize_divider } => {
                        self.draw_separator(
                            &dc,
                            pill,
                            *slot,
                            pos,
                            pal.separator,
                            *is_resize_divider && state.hovered_divider,
                        );
                    }
                    DockSlotItem::ExternalDragGap => {}
                    _ => {
                        let is_being_dragged = matches!(
                            item,
                            DockSlotItem::PinnedApp { pinned_index, .. } if drag_hidden_pinned == Some(*pinned_index)
                        );
                        if is_being_dragged {
                            continue;
                        }

                        let icon_rect = compute_icon_rect(pill, *slot, pos);
                        let is_drop_target = state
                            .external_drag
                            .as_ref()
                            .and_then(|d| d.drop_on_slot)
                            == Some(i);

                        // Muelle merge/drop target frame (`rgba(80, 150, 255, 230)` accent border)
                        if is_drop_target {
                            let halo = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: icon_rect.left - 4.0,
                                    top: icon_rect.top - 4.0,
                                    right: icon_rect.right + 4.0,
                                    bottom: icon_rect.bottom + 4.0,
                                },
                                radiusX: 12.0,
                                radiusY: 12.0,
                            };
                            let fill = if dark {
                                rgba(1.0, 1.0, 1.0, 46.0 / 255.0)
                            } else {
                                rgba(1.0, 1.0, 1.0, 120.0 / 255.0)
                            };
                            if let Ok(b) = dc.CreateSolidColorBrush(&fill, None) {
                                dc.FillRoundedRectangle(&halo, &b);
                            }
                            if let Ok(b) = dc.CreateSolidColorBrush(
                                &rgba(80.0 / 255.0, 150.0 / 255.0, 1.0, 230.0 / 255.0),
                                None,
                            ) {
                                dc.DrawRoundedRectangle(&halo, &b, 2.0, None);
                            }
                        }

                        // Draw the crisp Windows icon bitmap (NO muddy oval bar underneath — clean like Muelle!)
                        if let Some(bmp) = &slot_bitmaps[i] {
                            if matches!(item, DockSlotItem::MinimizedWindow { .. }) {
                                let card = D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: icon_rect.left + 1.0,
                                        top: icon_rect.top + 3.0,
                                        right: icon_rect.right - 1.0,
                                        bottom: icon_rect.bottom - 3.0,
                                    },
                                    radiusX: 6.0,
                                    radiusY: 6.0,
                                };
                                dc.DrawBitmap(
                                    bmp,
                                    Some(&card.rect),
                                    1.0,
                                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                                    None,
                                    None,
                                );
                                if let Some(badge) = &badge_bitmaps[i] {
                                    let bsize = (icon_rect.right - icon_rect.left) * 0.42;
                                    let brect = D2D_RECT_F {
                                        left: icon_rect.right - bsize * 0.85,
                                        top: icon_rect.bottom - bsize * 0.85,
                                        right: icon_rect.right + bsize * 0.15,
                                        bottom: icon_rect.bottom + bsize * 0.15,
                                    };
                                    dc.DrawBitmap(
                                        badge,
                                        Some(&brect),
                                        1.0,
                                        D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                                        None,
                                        None,
                                    );
                                }
                            } else {
                                dc.DrawBitmap(
                                    bmp,
                                    Some(&icon_rect),
                                    1.0,
                                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                                    None,
                                    None,
                                );
                            }
                        }

                        // Muelle's exact 4px running indicator dot (`y = pill_bottom - 4px - 2px`)
                        if state.config.show_running_indicators && item.is_running() {
                            self.draw_running_dot(&dc, pill, *slot, pos, pal.indicator);
                        }
                    }
                }
            }

            // Muelle triangle-caret Tooltip Pill (or live Size pill while dragging resize divider!)
            if state.resize_drag.is_some() {
                if let Some((div_idx, _)) = state
                    .slots
                    .iter()
                    .enumerate()
                    .find(|(_, it)| matches!(it, DockSlotItem::Separator { is_resize_divider: true }))
                {
                    if let Some(slot) = layout.slots.get(div_idx) {
                        let anchor = D2D_RECT_F {
                            left: slot.center_main - 20.0,
                            top: pill.top,
                            right: slot.center_main + 20.0,
                            bottom: pill.bottom,
                        };
                        let lbl = format!("Dock Size: {:.0} px", state.config.icon_size);
                        self.draw_muelle_tooltip(&dc, &lbl, anchor, pos, dark, win_w_dips);
                    }
                }
            } else if state.internal_drag.is_none() && vis > 0.85 {
                if let Some(hidx) = layout.hovered_index {
                    if let (Some(item), Some(slot)) = (state.slots.get(hidx), layout.slots.get(hidx)) {
                        if let Some(label) = item.tooltip_label() {
                            let icon_rect = compute_icon_rect(pill, *slot, pos);
                            self.draw_muelle_tooltip(&dc, &label, icon_rect, pos, dark, win_w_dips);
                        }
                    }
                }
            }

            // Dragged icon ghost + Muelle "Remove" pill (opacity 0.55 when removing!)
            if let Some(drag) = &state.internal_drag {
                if drag.active {
                    let s = layout.effective_base_size * 1.06;
                    let rect = D2D_RECT_F {
                        left: drag.current_x - s * 0.5,
                        top: drag.current_y - s * 0.5,
                        right: drag.current_x + s * 0.5,
                        bottom: drag.current_y + s * 0.5,
                    };
                    if let Some(idx) = state.slots.iter().position(|it| {
                        matches!(it, DockSlotItem::PinnedApp { pinned_index, .. } if *pinned_index == drag.pinned_app_index)
                    }) {
                        if let Some(bmp) = &slot_bitmaps[idx] {
                            let opacity = if drag.will_remove { 0.55 } else { 0.94 };
                            dc.DrawBitmap(
                                bmp,
                                Some(&rect),
                                opacity,
                                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                                None,
                                None,
                            );
                        }
                    }
                    if drag.will_remove {
                        self.draw_muelle_tooltip(
                            &dc,
                            "Remove",
                            rect,
                            DockPosition::Bottom,
                            dark,
                            win_w_dips,
                        );
                    }
                }
            }

            // Poof smoke clouds
            for poof in &state.poofs {
                for puff in poof.puffs() {
                    let el = D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: poof.screen_x + puff.offset_x,
                            y: poof.screen_y + puff.offset_y,
                        },
                        radiusX: puff.radius,
                        radiusY: puff.radius,
                    };
                    if let Ok(b) = dc.CreateSolidColorBrush(
                        &rgba(0.95, 0.96, 0.98, puff.opacity),
                        None,
                    ) {
                        dc.FillEllipse(&el, &b);
                    }
                }
            }

            let _ = dc.EndDraw(None, None);
        }

        Some(pill)
    }

    unsafe fn draw_separator(
        &self,
        dc: &ID2D1DeviceContext,
        pill: PillGeometryDips,
        slot: ComputedSlot,
        pos: DockPosition,
        sep_col: windows::UI::Color,
        highlighted: bool,
    ) {
        let color: D2D1_COLOR_F = if highlighted {
            rgba(0.31, 0.59, 1.0, 0.92)
        } else {
            rgba(
                sep_col.R as f32 / 255.0,
                sep_col.G as f32 / 255.0,
                sep_col.B as f32 / 255.0,
                sep_col.A as f32 / 255.0,
            )
        };
        let Ok(brush) = dc.CreateSolidColorBrush(&color, None) else {
            return;
        };
        let thickness = if highlighted { 2.0 } else { 1.0 };
        let inset = pill.padding + (pill.bottom - pill.top - pill.padding * 2.0) * 0.1;
        match pos {
            DockPosition::Bottom => {
                let x = slot.center_main;
                dc.DrawLine(
                    D2D_POINT_2F { x, y: pill.top + inset },
                    D2D_POINT_2F { x, y: pill.bottom - inset },
                    &brush,
                    thickness,
                    None,
                );
            }
            DockPosition::Left | DockPosition::Right => {
                let y = slot.center_main;
                let h_inset = pill.padding + (pill.right - pill.left - pill.padding * 2.0) * 0.1;
                dc.DrawLine(
                    D2D_POINT_2F { x: pill.left + h_inset, y },
                    D2D_POINT_2F { x: pill.right - h_inset, y },
                    &brush,
                    thickness,
                    None,
                );
            }
        }
    }

    unsafe fn draw_running_dot(
        &self,
        dc: &ID2D1DeviceContext,
        pill: PillGeometryDips,
        slot: ComputedSlot,
        pos: DockPosition,
        ind_col: windows::UI::Color,
    ) {
        let color = rgba(
            ind_col.R as f32 / 255.0,
            ind_col.G as f32 / 255.0,
            ind_col.B as f32 / 255.0,
            ind_col.A as f32 / 255.0,
        );
        let Ok(brush) = dc.CreateSolidColorBrush(&color, None) else {
            return;
        };
        // Exact Muelle indicator placement: 4px diameter, 2px from pill outer edge (`center = 4px from edge`)
        let pt = match pos {
            DockPosition::Bottom => D2D_POINT_2F {
                x: slot.center_main,
                y: pill.bottom - 4.0,
            },
            DockPosition::Left => D2D_POINT_2F {
                x: pill.left + 4.0,
                y: slot.center_main,
            },
            DockPosition::Right => D2D_POINT_2F {
                x: pill.right - 4.0,
                y: slot.center_main,
            },
        };
        dc.FillEllipse(
            &D2D1_ELLIPSE {
                point: pt,
                radiusX: 2.0,
                radiusY: 2.0,
            },
            &brush,
        );
    }

    /// Muelle's exact app-name tooltip pill (`pad_x=11, pad_y=5, arrow=6, radius=7, sharp PathGeometry triangle`).
    unsafe fn draw_muelle_tooltip(
        &self,
        dc: &ID2D1DeviceContext,
        text: &str,
        icon_rect: D2D_RECT_F,
        pos: DockPosition,
        dark: bool,
        win_w_dips: f32,
    ) {
        let display = if text.chars().count() > 36 {
            let truncated: String = text.chars().take(35).collect();
            format!("{}…", truncated)
        } else {
            text.to_string()
        };

        let body_w = (display.chars().count() as f32 * 7.2 + 22.0).clamp(52.0, 270.0);
        let body_h = 27.0_f32;
        let arrow = 6.0_f32;
        let gap = 8.0_f32;

        let (box_rect, base_a, base_b, tip) = match pos {
            DockPosition::Bottom => {
                let icon_cx = (icon_rect.left + icon_rect.right) * 0.5;
                let cx = icon_cx.clamp(
                    body_w * 0.5 + 8.0,
                    (win_w_dips - body_w * 0.5 - 8.0).max(body_w * 0.5 + 8.0),
                );
                let top = (icon_rect.top - body_h - arrow - gap).max(4.0);
                let br = D2D_RECT_F {
                    left: cx - body_w * 0.5,
                    top,
                    right: cx + body_w * 0.5,
                    bottom: top + body_h,
                };
                let ax = icon_cx.clamp(br.left + 10.0, br.right - 10.0);
                (
                    br,
                    D2D_POINT_2F { x: ax - arrow, y: br.bottom - 1.0 },
                    D2D_POINT_2F { x: ax + arrow, y: br.bottom - 1.0 },
                    D2D_POINT_2F { x: ax, y: br.bottom + arrow },
                )
            }
            DockPosition::Left => {
                let cy = (icon_rect.top + icon_rect.bottom) * 0.5;
                let left = icon_rect.right + arrow + gap;
                let br = D2D_RECT_F {
                    left,
                    top: cy - body_h * 0.5,
                    right: left + body_w,
                    bottom: cy + body_h * 0.5,
                };
                (
                    br,
                    D2D_POINT_2F { x: br.left + 1.0, y: cy - arrow },
                    D2D_POINT_2F { x: br.left + 1.0, y: cy + arrow },
                    D2D_POINT_2F { x: br.left - arrow, y: cy },
                )
            }
            DockPosition::Right => {
                let cy = (icon_rect.top + icon_rect.bottom) * 0.5;
                let right = icon_rect.left - arrow - gap;
                let br = D2D_RECT_F {
                    left: right - body_w,
                    top: cy - body_h * 0.5,
                    right,
                    bottom: cy + body_h * 0.5,
                };
                (
                    br,
                    D2D_POINT_2F { x: br.right - 1.0, y: cy - arrow },
                    D2D_POINT_2F { x: br.right - 1.0, y: cy + arrow },
                    D2D_POINT_2F { x: br.right + arrow, y: cy },
                )
            }
        };

        let (fill, ink) = if !dark {
            (rgba(0.96, 0.96, 0.97, 0.92), rgba(0.0, 0.0, 0.0, 0.88))
        } else {
            (rgba(0.13, 0.13, 0.14, 0.86), rgba(1.0, 1.0, 1.0, 0.95))
        };

        if let Ok(fill_b) = dc.CreateSolidColorBrush(&fill, None) {
            let rr = D2D1_ROUNDED_RECT {
                rect: box_rect,
                radiusX: 7.0,
                radiusY: 7.0,
            };
            dc.FillRoundedRectangle(&rr, &fill_b);

            if let Ok(factory) = dc.GetFactory() {
                if let Ok(path) = factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(base_a, D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddLine(base_b);
                        sink.AddLine(tip);
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        dc.FillGeometry(&path, &fill_b, None);
                    }
                }
            }
        }

        if let Ok(tb) = dc.CreateSolidColorBrush(&ink, None) {
            let wide = to_wide(&display);
            dc.DrawText(
                &wide[..wide.len().saturating_sub(1)],
                &self.tooltip_fmt,
                &box_rect,
                &tb,
                Default::default(),
                Default::default(),
            );
        }
    }
}

/// Computes an icon's exact bounding box in local Dock window DIPs (Muelle exact baseline alignment!).
pub fn compute_icon_rect(pill: PillGeometryDips, slot: ComputedSlot, pos: DockPosition) -> D2D_RECT_F {
    let half = slot.visual_size * 0.5;
    match pos {
        DockPosition::Bottom => {
            // Exact Muelle resting baseline: `pill.bottom - padding` (icons grow strictly upward from here!)
            let baseline_bottom = pill.bottom - pill.padding;
            let bottom = baseline_bottom - slot.lift_cross;
            let top = bottom - slot.visual_size;
            D2D_RECT_F {
                left: slot.center_main - half,
                top,
                right: slot.center_main + half,
                bottom,
            }
        }
        DockPosition::Left => {
            let baseline_left = pill.left + pill.padding;
            let left = baseline_left + slot.lift_cross;
            let right = left + slot.visual_size;
            D2D_RECT_F {
                left,
                top: slot.center_main - half,
                right,
                bottom: slot.center_main + half,
            }
        }
        DockPosition::Right => {
            let baseline_right = pill.right - pill.padding;
            let right = baseline_right - slot.lift_cross;
            let left = right - slot.visual_size;
            D2D_RECT_F {
                left,
                top: slot.center_main - half,
                right,
                bottom: slot.center_main + half,
            }
        }
    }
}

/// Hit-test helper: checks whether `(x, y)` in local DIPs hits either the glass pill or any magnified icon.
pub fn hit_test_dock_dips(
    pill: PillGeometryDips,
    slots: &[ComputedSlot],
    pos: DockPosition,
    x: f32,
    y: f32,
) -> bool {
    if x >= pill.left - 2.0 && x <= pill.right + 2.0 && y >= pill.top - 2.0 && y <= pill.bottom + 4.0 {
        return true;
    }
    for slot in slots {
        if slot.kind != SlotKind::Icon {
            continue;
        }
        let r = compute_icon_rect(pill, *slot, pos);
        if x >= r.left - 2.0 && x <= r.right + 2.0 && y >= r.top - 2.0 && y <= r.bottom + 2.0 {
            return true;
        }
    }
    false
}
