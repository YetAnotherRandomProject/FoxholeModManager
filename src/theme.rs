//! Look & feel: dark, flat, square-cornered theme, system fonts, and small painted widgets
//! (icons are drawn with lines so they never depend on a font having the glyph).

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Pos2, Rect, Response,
    RichText, Sense, Shadow, Stroke, StrokeKind, TextStyle, Ui, Vec2, pos2, vec2,
};
use std::sync::Arc;

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const BG: Color32 = rgb(0x13, 0x15, 0x18);
pub const SURFACE: Color32 = rgb(0x1b, 0x1e, 0x22);
pub const SURFACE_HI: Color32 = rgb(0x23, 0x27, 0x2c);
pub const BORDER: Color32 = rgb(0x2e, 0x33, 0x39);
pub const TEXT: Color32 = rgb(0xe4, 0xe7, 0xeb);
pub const TEXT_WEAK: Color32 = rgb(0x95, 0x9d, 0xa6);
pub const ACCENT: Color32 = rgb(0xe8, 0xa3, 0x3d);
pub const ACCENT_BG: Color32 = rgb(0x4a, 0x35, 0x16);
pub const WARN: Color32 = rgb(0xff, 0x8a, 0x3d);
pub const ERROR: Color32 = rgb(0xef, 0x53, 0x50);
pub const OK: Color32 = rgb(0x5c, 0xc0, 0x7a);
pub const INFO: Color32 = rgb(0x5a, 0xa9, 0xf5);

pub const ROW_HEIGHT: f32 = 46.0;

const SEMIBOLD: &str = "semibold";
const DISPLAY: &str = "display";

pub fn install(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_fonts(fonts());
    ctx.all_styles_mut(style);
}

fn read_first(candidates: &[&str]) -> Option<Vec<u8>> {
    candidates.iter().find_map(|p| std::fs::read(p).ok())
}

fn fonts() -> FontDefinitions {
    let mut f = FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let win = |name: &str| format!(r"{windir}\Fonts\{name}");
    let (regular, semibold, display) = if cfg!(windows) {
        (
            read_first(&[&win("segoeui.ttf")]),
            read_first(&[&win("seguisb.ttf"), &win("segoeuib.ttf")]),
            read_first(&[&win("bahnschrift.ttf")]),
        )
    } else {
        (
            read_first(&[
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
            ]),
            read_first(&[
                "/usr/share/fonts/truetype/noto/NotoSans-SemiBold.ttf",
                "/usr/share/fonts/noto/NotoSans-SemiBold.ttf",
                "/usr/share/fonts/google-noto/NotoSans-SemiBold.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            ]),
            None,
        )
    };
    let mut base = f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(b) = regular {
        f.font_data.insert("ui".into(), Arc::new(FontData::from_owned(b)));
        base.insert(0, "ui".into());
    }
    let mut semi = base.clone();
    if let Some(b) = semibold {
        f.font_data.insert("ui_sb".into(), Arc::new(FontData::from_owned(b)));
        semi.insert(0, "ui_sb".into());
    }
    let mut disp = semi.clone();
    if let Some(b) = display {
        f.font_data.insert("ui_display".into(), Arc::new(FontData::from_owned(b)));
        disp.insert(0, "ui_display".into());
    }
    f.families.insert(FontFamily::Proportional, base);
    f.families.insert(FontFamily::Name(SEMIBOLD.into()), semi);
    f.families.insert(FontFamily::Name(DISPLAY.into()), disp);
    f
}

fn style(s: &mut egui::Style) {
    use FontFamily::*;
    s.text_styles = [
        (TextStyle::Small, FontId::new(12.5, Proportional)),
        (TextStyle::Body, FontId::new(14.5, Proportional)),
        (TextStyle::Button, FontId::new(14.5, Proportional)),
        (TextStyle::Heading, FontId::new(20.0, Name(DISPLAY.into()))),
        (TextStyle::Monospace, FontId::new(13.0, Monospace)),
    ]
    .into();

    let sp = &mut s.spacing;
    sp.item_spacing = vec2(8.0, 8.0);
    sp.button_padding = vec2(12.0, 5.0);
    sp.interact_size = vec2(36.0, 28.0);
    sp.window_margin = Margin::same(16);
    sp.menu_margin = Margin::same(6);
    sp.icon_width = 18.0;
    sp.icon_width_inner = 10.0;
    sp.icon_spacing = 8.0;
    sp.indent = 18.0;

    let v = &mut s.visuals;
    v.dark_mode = true;
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.faint_bg_color = SURFACE;
    v.extreme_bg_color = rgb(0x0e, 0x10, 0x12);
    v.text_edit_bg_color = Some(rgb(0x0e, 0x10, 0x12));
    v.weak_text_color = Some(TEXT_WEAK);
    v.hyperlink_color = INFO;
    v.warn_fg_color = WARN;
    v.error_fg_color = ERROR;
    v.window_corner_radius = CornerRadius::same(3);
    v.menu_corner_radius = CornerRadius::same(3);
    v.window_stroke = Stroke::new(1.0, BORDER);
    let shadow = Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(140) };
    v.window_shadow = shadow;
    v.popup_shadow = shadow;
    v.selection.bg_fill = ACCENT_BG;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.collapsing_header_frame = false;
    v.striped = false;

    let w = &mut v.widgets;
    for (wv, fill, weak, stroke, fg) in [
        (&mut w.noninteractive, SURFACE, SURFACE, BORDER, Stroke::new(1.0, TEXT)),
        (&mut w.inactive, rgb(0x2a, 0x2f, 0x35), rgb(0x26, 0x2a, 0x30), rgb(0x35, 0x3b, 0x42), Stroke::new(1.0, TEXT)),
        (&mut w.hovered, rgb(0x32, 0x38, 0x3f), rgb(0x30, 0x35, 0x3c), rgb(0x58, 0x60, 0x6a), Stroke::new(1.5, Color32::WHITE)),
        (&mut w.active, rgb(0x3a, 0x40, 0x48), rgb(0x3a, 0x40, 0x48), ACCENT, Stroke::new(2.0, Color32::WHITE)),
        (&mut w.open, rgb(0x2a, 0x2f, 0x35), rgb(0x26, 0x2a, 0x30), rgb(0x58, 0x60, 0x6a), Stroke::new(1.0, TEXT)),
    ] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = weak;
        wv.bg_stroke = Stroke::new(1.0, stroke);
        wv.fg_stroke = fg;
        wv.corner_radius = CornerRadius::same(2);
        wv.expansion = 0.0;
    }
}

// ------------------------------------------------------------ text helpers

pub fn semibold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(FontFamily::Name(SEMIBOLD.into())).size(size)
}

pub fn display(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(FontFamily::Name(DISPLAY.into())).size(size)
}

pub fn weak(text: impl Into<String>) -> RichText {
    RichText::new(text).color(TEXT_WEAK)
}

/// Small uppercase section title.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(semibold(text.to_uppercase(), 12.0).color(TEXT_WEAK).extra_letter_spacing(0.8));
}

// ------------------------------------------------------------ widgets

/// Small colored tag: square, tinted background.
pub fn chip(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        FontId::new(12.0, FontFamily::Name(SEMIBOLD.into())),
        color,
    );
    let pad = vec2(7.0, 3.0);
    let (rect, resp) = ui.allocate_exact_size(galley.size() + pad * 2.0, Sense::click());
    let bg = color.gamma_multiply(if resp.hovered() { 0.28 } else { 0.16 });
    ui.painter().rect(rect, CornerRadius::same(2), bg, Stroke::new(1.0, color.gamma_multiply(0.45)), StrokeKind::Inside);
    ui.painter().galley(rect.min + pad, galley, color);
    resp
}

/// Filled accent button for the main action of a view.
pub fn primary(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Button::new(semibold(text, 14.5).color(rgb(0x1a, 0x12, 0x05))).fill(ACCENT))
}

/// Button tinted with a color (destructive actions...).
pub fn tinted(ui: &mut Ui, text: &str, color: Color32) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(color))
            .fill(color.gamma_multiply(0.12))
            .stroke(Stroke::new(1.0, color.gamma_multiply(0.5))),
    )
}

#[derive(Clone, Copy)]
pub enum Icon {
    Close,
    Grip,
    Trash,
    Refresh,
    Folder,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
}

/// Square icon button, painted with lines.
pub fn icon_button(ui: &mut Ui, icon: Icon, hover: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(2), SURFACE_HI);
    }
    let color = if resp.hovered() { Color32::WHITE } else { TEXT_WEAK };
    paint_icon(ui, rect.shrink(8.0), icon, color);
    if hover.is_empty() { resp } else { resp.on_hover_text(hover) }
}

pub fn paint_icon(ui: &Ui, r: Rect, icon: Icon, color: Color32) {
    let p = ui.painter();
    let s = Stroke::new(1.6, color);
    let at = |x: f32, y: f32| pos2(r.left() + r.width() * x, r.top() + r.height() * y);
    match icon {
        Icon::Close => {
            p.line_segment([at(0.0, 0.0), at(1.0, 1.0)], s);
            p.line_segment([at(1.0, 0.0), at(0.0, 1.0)], s);
        }
        Icon::Grip => {
            for x in [0.3, 0.7] {
                for y in [0.1, 0.5, 0.9] {
                    p.circle_filled(at(x, y), 1.7, color);
                }
            }
        }
        Icon::ChevronLeft => {
            p.line_segment([at(0.75, 0.0), at(0.25, 0.5)], Stroke::new(2.5, color));
            p.line_segment([at(0.25, 0.5), at(0.75, 1.0)], Stroke::new(2.5, color));
        }
        Icon::ChevronRight => {
            p.line_segment([at(0.25, 0.0), at(0.75, 0.5)], Stroke::new(2.5, color));
            p.line_segment([at(0.75, 0.5), at(0.25, 1.0)], Stroke::new(2.5, color));
        }
        Icon::ChevronDown => {
            p.line_segment([at(0.0, 0.25), at(0.5, 0.75)], Stroke::new(2.5, color));
            p.line_segment([at(0.5, 0.75), at(1.0, 0.25)], Stroke::new(2.5, color));
        }
        Icon::Trash => {
            p.line_segment([at(0.0, 0.15), at(1.0, 0.15)], s);
            p.line_segment([at(0.35, 0.0), at(0.65, 0.0)], s);
            p.line_segment([at(0.12, 0.15), at(0.2, 1.0)], s);
            p.line_segment([at(0.88, 0.15), at(0.8, 1.0)], s);
            p.line_segment([at(0.2, 1.0), at(0.8, 1.0)], s);
        }
        Icon::Refresh => {
            // open circle with a filled arrow head at its end, following the arc
            let c = r.center();
            let rad = r.width() * 0.45;
            let (start, sweep) = (-1.2_f32, 4.9_f32);
            let pts: Vec<Pos2> = (0..=24).map(|i| c + Vec2::angled(start + sweep * i as f32 / 24.0) * rad).collect();
            p.add(egui::Shape::line(pts, s));
            let a = start + sweep;
            let end = c + Vec2::angled(a) * rad;
            let tangent = vec2(-a.sin(), a.cos());
            let radial = Vec2::angled(a);
            p.add(egui::Shape::convex_polygon(
                vec![end + tangent * 3.5, end - radial * 3.2, end + radial * 3.2],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Folder => {
            p.line_segment([at(0.0, 0.1), at(0.4, 0.1)], s);
            p.line_segment([at(0.4, 0.1), at(0.5, 0.25)], s);
            p.line_segment([at(0.5, 0.25), at(1.0, 0.25)], s);
            p.line_segment([at(1.0, 0.25), at(1.0, 0.95)], s);
            p.line_segment([at(1.0, 0.95), at(0.0, 0.95)], s);
            p.line_segment([at(0.0, 0.95), at(0.0, 0.1)], s);
        }
    }
}

/// Square checkbox without label, drawn to match the theme.
pub fn toggle(ui: &mut Ui, on: bool, hover: &str) -> Response {
    // On/off switch: square track, sliding knob (animated), accent when on.
    let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    let t = ui.ctx().animate_bool_with_time(resp.id, on, 0.12);
    let track = Rect::from_center_size(rect.center(), vec2(38.0, 20.0));
    let off_fill = if resp.hovered() { rgb(0x3a, 0x41, 0x49) } else { rgb(0x30, 0x36, 0x3d) };
    let fill = lerp_color(off_fill, ACCENT, t);
    let p = ui.painter();
    p.rect(track, CornerRadius::same(3), fill, Stroke::new(1.0, lerp_color(rgb(0x45, 0x4c, 0x55), ACCENT, t)), StrokeKind::Inside);
    let knob_w = 16.0;
    let x = egui::lerp(track.left() + 2.0 + knob_w / 2.0..=track.right() - 2.0 - knob_w / 2.0, t);
    let knob = Rect::from_center_size(pos2(x, track.center().y), vec2(knob_w, 16.0));
    let knob_fill = lerp_color(rgb(0x9a, 0xa2, 0xab), rgb(0x1a, 0x12, 0x05), t);
    p.rect_filled(knob, CornerRadius::same(2), if resp.hovered() && t < 0.5 { TEXT } else { knob_fill });
    if hover.is_empty() { resp } else { resp.on_hover_text(hover) }
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Flat tab with an accent underline when selected.
pub fn tab(ui: &mut Ui, selected: bool, text: &str) -> Response {
    let color = if selected { TEXT } else { TEXT_WEAK };
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        FontId::new(15.0, FontFamily::Name(SEMIBOLD.into())),
        color,
    );
    let pad = vec2(14.0, 10.0);
    let (rect, resp) = ui.allocate_exact_size(galley.size() + pad * 2.0, Sense::click());
    let text_color = if resp.hovered() && !selected { TEXT } else { color };
    ui.painter().galley(rect.min + pad, galley, text_color);
    if selected {
        let bar = Rect::from_min_max(pos2(rect.left() + 6.0, rect.bottom() - 3.0), pos2(rect.right() - 6.0, rect.bottom()));
        ui.painter().rect_filled(bar, CornerRadius::ZERO, ACCENT);
    }
    resp
}

/// Thin full-width banner with a colored left edge.
pub fn banner<R>(ui: &mut Ui, color: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let r = egui::Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.35)))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(Margin { left: 14, right: 10, top: 8, bottom: 8 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
    let rect = r.response.rect;
    ui.painter().rect_filled(
        Rect::from_min_max(rect.min, pos2(rect.left() + 3.0, rect.bottom())),
        CornerRadius::ZERO,
        color,
    );
    r.inner
}

/// Panel card used in detail views.
pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(Margin::same(12))
}
