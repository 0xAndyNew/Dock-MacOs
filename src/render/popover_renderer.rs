use super::{rgba, CompositionSurface, GpuContext};
use crate::platform::to_wide;
use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};

#[derive(Debug, Clone)]
pub enum PopoverRow {
    Action {
        id: usize,
        label: String,
        checked: bool,
        destructive: bool,
        disabled: bool,
    },
    Header(String),
    Separator,
}

pub struct PopoverRenderer {
    item_fmt: IDWriteTextFormat,
    header_fmt: IDWriteTextFormat,
}

impl PopoverRenderer {
    pub fn new(gpu: &GpuContext) -> windows::core::Result<Self> {
        let item_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_NORMAL, 13.0)?;
        let header_fmt = gpu.create_text_format("Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.5)?;
        unsafe {
            let _ = item_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = item_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = header_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = header_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
        Ok(Self {
            item_fmt,
            header_fmt,
        })
    }

    pub fn measure_menu(rows: &[PopoverRow]) -> (f32, f32) {
        let mut max_chars = 16usize;
        let mut h = 12.0_f32;
        for r in rows {
            match r {
                PopoverRow::Action { label, .. } => {
                    max_chars = max_chars.max(label.chars().count() + 4);
                    h += 28.0;
                }
                PopoverRow::Header(label) => {
                    max_chars = max_chars.max(label.chars().count() + 2);
                    h += 22.0;
                }
                PopoverRow::Separator => {
                    h += 10.0;
                }
            }
        }
        let w = (max_chars as f32 * 7.6 + 34.0).clamp(185.0, 320.0);
        (w, h)
    }

    /// Renders a macOS Sonoma frosted popover menu and returns hit-test `(action_id, rect)` pairs.
    pub fn render_menu(
        &self,
        surface: &mut CompositionSurface,
        w_dips: f32,
        h_dips: f32,
        rows: &[PopoverRow],
        hovered_id: Option<usize>,
        dark: bool,
    ) -> Vec<(usize, D2D_RECT_F)> {
        let mut hits = Vec::new();
        let dc = surface.d2d_context.clone();

        let bg = if dark {
            rgba(0.14, 0.14, 0.17, 0.86)
        } else {
            rgba(0.96, 0.96, 0.99, 0.92)
        };
        let border = if dark {
            rgba(1.0, 1.0, 1.0, 0.20)
        } else {
            rgba(0.0, 0.0, 0.0, 0.14)
        };
        let fg = if dark {
            rgba(0.95, 0.95, 0.98, 0.96)
        } else {
            rgba(0.10, 0.10, 0.13, 0.96)
        };
        let muted_fg = if dark {
            rgba(0.65, 0.66, 0.72, 0.90)
        } else {
            rgba(0.42, 0.43, 0.48, 0.90)
        };
        let accent = rgba(0.04, 0.52, 1.0, 0.92); // macOS Ventura/Sonoma highlight blue
        let danger = rgba(1.0, 0.30, 0.28, 0.96);

        unsafe {
            dc.BeginDraw();
            dc.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));

            let card = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w_dips - 0.5,
                    bottom: h_dips - 0.5,
                },
                radiusX: 10.0,
                radiusY: 10.0,
            };
            if let Ok(b) = dc.CreateSolidColorBrush(&bg, None) {
                dc.FillRoundedRectangle(&card, &b);
            }
            if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                dc.DrawRoundedRectangle(&card, &b, 1.0, None);
            }

            let mut y = 6.0_f32;
            for row in rows {
                match row {
                    PopoverRow::Separator => {
                        if let Ok(b) = dc.CreateSolidColorBrush(&border, None) {
                            dc.DrawLine(
                                D2D_POINT_2F { x: 12.0, y: y + 5.0 },
                                D2D_POINT_2F { x: w_dips - 12.0, y: y + 5.0 },
                                &b,
                                1.0,
                                None,
                            );
                        }
                        y += 10.0;
                    }
                    PopoverRow::Header(title) => {
                        let r = D2D_RECT_F {
                            left: 14.0,
                            top: y,
                            right: w_dips - 14.0,
                            bottom: y + 22.0,
                        };
                        if let Ok(b) = dc.CreateSolidColorBrush(&muted_fg, None) {
                            let w = to_wide(title);
                            dc.DrawText(
                                &w[..w.len().saturating_sub(1)],
                                &self.header_fmt,
                                &r,
                                &b,
                                Default::default(),
                                Default::default(),
                            );
                        }
                        y += 22.0;
                    }
                    PopoverRow::Action {
                        id,
                        label,
                        checked,
                        destructive,
                        disabled,
                    } => {
                        let r = D2D_RECT_F {
                            left: 6.0,
                            top: y,
                            right: w_dips - 6.0,
                            bottom: y + 28.0,
                        };
                        let is_hovered = !disabled && hovered_id == Some(*id);
                        if is_hovered {
                            let hl_col = if *destructive { danger } else { accent };
                            if let Ok(b) = dc.CreateSolidColorBrush(&hl_col, None) {
                                dc.FillRoundedRectangle(
                                    &D2D1_ROUNDED_RECT { rect: r, radiusX: 6.0, radiusY: 6.0 },
                                    &b,
                                );
                            }
                        }

                        let txt_col = if *disabled {
                            muted_fg
                        } else if is_hovered {
                            rgba(1.0, 1.0, 1.0, 0.99)
                        } else if *destructive {
                            danger
                        } else {
                            fg
                        };

                        let text = if *checked {
                            format!("✓  {}", label)
                        } else {
                            format!("    {}", label)
                        };
                        let tr = D2D_RECT_F {
                            left: r.left + 8.0,
                            top: r.top,
                            right: r.right - 8.0,
                            bottom: r.bottom,
                        };
                        if let Ok(b) = dc.CreateSolidColorBrush(&txt_col, None) {
                            let w = to_wide(&text);
                            dc.DrawText(
                                &w[..w.len().saturating_sub(1)],
                                &self.item_fmt,
                                &tr,
                                &b,
                                Default::default(),
                                Default::default(),
                            );
                        }

                        if !disabled {
                            hits.push((*id, r));
                        }
                        y += 28.0;
                    }
                }
            }

            let _ = dc.EndDraw(None, None);
        }

        hits
    }
}
