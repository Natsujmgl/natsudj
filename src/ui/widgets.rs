use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

use crate::analysis::loader::TrackData;
use crate::analysis::waveform::WaveformPeak;

pub const DECK_A_COLOR: Color32 = Color32::from_rgb(56, 168, 255);
pub const DECK_B_COLOR: Color32 = Color32::from_rgb(245, 75, 85);
pub const CUE_COLOR: Color32 = Color32::from_rgb(255, 208, 48);
pub const BG_DARK: Color32 = Color32::from_rgb(18, 20, 26);
pub const PANEL_BG: Color32 = Color32::from_rgb(26, 29, 37);

const PARALLEL_WINDOW_SECS: f64 = 14.0;

/// Formats seconds as `MM:SS.d`.
pub fn format_time(secs: f64) -> String {
    let clamped = secs.max(0.0);
    let total_tenths = (clamped * 10.0).floor() as u64;
    let tenths = total_tenths % 10;
    let total_secs = total_tenths / 10;
    let mins = total_secs / 60;
    let rem_secs = total_secs % 60;
    format!("{mins:02}:{rem_secs:02}.{tenths}")
}

/// Computes a frequency-modulated color from the deck base color and 3-band energy.
fn modulate_wave_color(base: Color32, bin: WaveformPeak) -> Color32 {
    let brightness = (0.45 + bin.peak * 0.55).clamp(0.35, 1.0);
    let high_boost = (bin.high * 0.55).clamp(0.0, 0.45);
    let mid_boost = (bin.mid * 0.25).clamp(0.0, 0.25);

    let r = ((base.r() as f32 / 255.0) * brightness + high_boost * 0.8 + mid_boost * 0.3)
        .clamp(0.0, 1.0);
    let g = ((base.g() as f32 / 255.0) * brightness + high_boost * 0.8 + mid_boost * 0.45)
        .clamp(0.0, 1.0);
    let b = ((base.b() as f32 / 255.0) * brightness + high_boost * 0.8 + bin.low * 0.15)
        .clamp(0.0, 1.0);

    Color32::from_rgb((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

/// Renders a ~14 s sliding parallel waveform centered on a fixed white playhead.
/// Returns `Some(target_frame)` when dragged horizontally to scrub.
pub fn parallel_waveform(
    ui: &mut egui::Ui,
    track: Option<&TrackData>,
    pos_frame: f64,
    cue_frame: f64,
    base_color: Color32,
    height: f32,
) -> Option<f64> {
    let desired = Vec2::new(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, 4.0, Color32::from_rgb(13, 15, 20));
    painter.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, Color32::from_rgb(42, 46, 58)));

    let center_y = rect.center().y;
    let center_x = rect.center().x;
    painter.line_segment(
        [Pos2::new(rect.left(), center_y), Pos2::new(rect.right(), center_y)],
        Stroke::new(1.0_f32, Color32::from_rgb(35, 38, 48)),
    );

    let Some(track) = track else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No track loaded",
            egui::FontId::proportional(12.0),
            Color32::from_rgb(95, 102, 118),
        );
        return None;
    };

    if track.waveform.is_empty() || track.total_frames == 0 || track.duration_secs <= 0.0 {
        return None;
    }

    let sr = track.sample_rate as f64;
    let current_secs = pos_frame / sr;
    let half_window = PARALLEL_WINDOW_SECS * 0.5;
    let start_secs = current_secs - half_window;
    let end_secs = current_secs + half_window;

    let half_h = (rect.height() * 0.44).max(2.0);
    let num_cols = (rect.width() / 3.0).floor().max(1.0) as usize;
    let col_w = rect.width() / num_cols as f32;

    for col in 0..num_cols {
        let t_norm = (col as f64 + 0.5) / num_cols as f64;
        let t_secs = start_secs + t_norm * PARALLEL_WINDOW_SECS;
        if t_secs < 0.0 || t_secs > track.duration_secs {
            continue;
        }
        let bin_f = (t_secs / track.duration_secs) * (track.waveform.len() as f64);
        let bin_idx = (bin_f as usize).min(track.waveform.len() - 1);
        let bin = track.waveform[bin_idx];

        let amp = (bin.peak * half_h).max(1.5);
        let x = rect.left() + (col as f32 + 0.5) * col_w;
        let color = modulate_wave_color(base_color, bin);
        painter.line_segment(
            [Pos2::new(x, center_y - amp), Pos2::new(x, center_y + amp)],
            Stroke::new((col_w - 0.7).max(1.2), color),
        );
    }

    // Yellow CUE marker if inside visible window.
    let cue_secs = cue_frame / sr;
    if cue_secs >= start_secs && cue_secs <= end_secs {
        let cue_x = rect.left()
            + (((cue_secs - start_secs) / PARALLEL_WINDOW_SECS) as f32) * rect.width();
        painter.line_segment(
            [Pos2::new(cue_x, rect.top() + 2.0), Pos2::new(cue_x, rect.bottom() - 2.0)],
            Stroke::new(2.0_f32, CUE_COLOR),
        );
    }

    // Fixed center white playhead.
    painter.line_segment(
        [Pos2::new(center_x, rect.top()), Pos2::new(center_x, rect.bottom())],
        Stroke::new(2.0_f32, Color32::WHITE),
    );

    if response.dragged() {
        let dx = response.drag_delta().x;
        if dx.abs() > 0.0 {
            let delta_secs = -(dx as f64 / rect.width().max(1.0) as f64) * PARALLEL_WINDOW_SECS;
            let max_frame = track.total_frames.saturating_sub(1) as f64;
            let new_frame = (pos_frame + delta_secs * sr).clamp(0.0, max_frame);
            return Some(new_frame);
        }
    }

    None
}

/// Renders a clickable/draggable full-track overview waveform bar.
/// Returns `Some(target_frame)` on click or drag.
pub fn overview_waveform(
    ui: &mut egui::Ui,
    track: Option<&TrackData>,
    pos_frame: f64,
    cue_frame: f64,
    base_color: Color32,
    height: f32,
) -> Option<f64> {
    let desired = Vec2::new(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, 3.0, Color32::from_rgb(13, 15, 20));
    painter.rect_stroke(rect, 3.0, Stroke::new(1.0_f32, Color32::from_rgb(42, 46, 58)));

    let Some(track) = track else {
        return None;
    };
    if track.waveform.is_empty() || track.total_frames == 0 {
        return None;
    }

    let max_frame = track.total_frames.saturating_sub(1).max(1) as f64;
    let play_ratio = (pos_frame / max_frame).clamp(0.0, 1.0) as f32;
    let cue_ratio = (cue_frame / max_frame).clamp(0.0, 1.0) as f32;

    let bars = (rect.width() / 2.0).floor().max(1.0) as usize;
    let bar_w = rect.width() / bars as f32;
    let center_y = rect.center().y;
    let half_h = (rect.height() * 0.44).max(2.0);

    for i in 0..bars {
        let t = (i as f32 + 0.5) / bars as f32;
        let bin_idx = ((t * track.waveform.len() as f32) as usize).min(track.waveform.len() - 1);
        let bin = track.waveform[bin_idx];
        let amp = (bin.peak * half_h).max(1.0);
        let x = rect.left() + (i as f32 + 0.5) * bar_w;
        let color = if t < play_ratio {
            modulate_wave_color(base_color, bin).gamma_multiply(0.55)
        } else {
            modulate_wave_color(base_color, bin)
        };
        painter.line_segment(
            [Pos2::new(x, center_y - amp), Pos2::new(x, center_y + amp)],
            Stroke::new((bar_w - 0.5).max(1.0), color),
        );
    }

    // Yellow CUE marker.
    let cue_x = rect.left() + cue_ratio * rect.width();
    painter.line_segment(
        [Pos2::new(cue_x, rect.top() + 1.0), Pos2::new(cue_x, rect.bottom() - 1.0)],
        Stroke::new(2.0_f32, CUE_COLOR),
    );

    // White playhead.
    let play_x = rect.left() + play_ratio * rect.width();
    painter.line_segment(
        [Pos2::new(play_x, rect.top()), Pos2::new(play_x, rect.bottom())],
        Stroke::new(2.0_f32, Color32::WHITE),
    );

    if response.clicked() || response.dragged() {
        if let Some(pointer) = response.interact_pointer_pos() {
            let norm = ((pointer.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
            return Some(norm * max_frame);
        }
    }

    None
}

/// Renders a segmented vertical VU meter (green / yellow / red).
pub fn vu_meter(ui: &mut egui::Ui, level: f32, size: Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, 2.0, Color32::from_rgb(14, 16, 20));
    let segments = 16usize;
    let gap = 1.5f32;
    let seg_h = ((rect.height() - gap * (segments as f32 + 1.0)) / segments as f32).max(2.0);
    let clamped = level.clamp(0.0, 1.0);

    for i in 0..segments {
        let thresh = (i as f32 + 0.5) / segments as f32;
        let active = clamped >= thresh;
        let y_bottom = rect.bottom() - gap - (i as f32) * (seg_h + gap);
        let seg_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 2.0, y_bottom - seg_h),
            Pos2::new(rect.right() - 2.0, y_bottom),
        );

        let lit_color = if thresh >= 0.9 {
            Color32::from_rgb(245, 65, 65)
        } else if thresh >= 0.7 {
            Color32::from_rgb(245, 200, 45)
        } else {
            Color32::from_rgb(55, 210, 95)
        };

        let color = if active {
            lit_color
        } else {
            lit_color.gamma_multiply(0.15)
        };
        painter.rect_filled(seg_rect, 1.0, color);
    }
}

/// Compact EQ band row with horizontal slider (double-click resets to 1.0) and Kill button.
pub fn eq_band_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    killed: &mut bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(34.0, 18.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(egui::RichText::new(label).size(11.0).strong());
            },
        );

        let slider_resp = ui.add(
            egui::Slider::new(value, 0.0..=2.0)
                .show_value(false)
                .step_by(0.01),
        );
        if slider_resp.double_clicked() {
            *value = 1.0;
            changed = true;
        } else if slider_resp.changed() {
            changed = true;
        }

        let kill_btn = egui::Button::new(egui::RichText::new("K").size(10.5).strong())
            .min_size(Vec2::new(22.0, 18.0))
            .fill(if *killed {
                Color32::from_rgb(200, 50, 50)
            } else {
                Color32::from_rgb(44, 48, 58)
            });

        if ui.add(kill_btn).clicked() {
            *killed = !*killed;
            changed = true;
        }
    });
    changed
}
