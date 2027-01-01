//! The midnight look: colors, type, and the shapes that egui does not have.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Painter,
    Rect, Response, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2,
};

pub const BASE: Color32 = Color32::from_rgb(28, 44, 94);
pub const CARD: Color32 = Color32::from_rgb(20, 33, 75);
pub const WELL: Color32 = Color32::from_rgb(12, 21, 52);
pub const RAISED: Color32 = Color32::from_rgb(46, 66, 130);
/// The one light surface, for the pass and for what to do next.
pub const MOON: Color32 = Color32::from_rgb(203, 218, 255);
pub const INK: Color32 = Color32::from_rgb(238, 243, 255);
pub const MUTED: Color32 = Color32::from_rgb(166, 183, 226);
pub const MINT: Color32 = Color32::from_rgb(140, 232, 194);
pub const CORAL: Color32 = Color32::from_rgb(255, 180, 168);

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [
        (
            "Montserrat",
            include_bytes!("../assets/fonts/Montserrat-Regular.ttf").as_slice(),
        ),
        (
            "Montserrat Bold",
            include_bytes!("../assets/fonts/Montserrat-Bold.ttf").as_slice(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(bytes).into());
    }
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let with = |name: &str| [vec![name.to_owned()], fallback.clone()].concat();
    fonts
        .families
        .insert(FontFamily::Proportional, with("Montserrat"));
    fonts.families.insert(bold(), with("Montserrat Bold"));
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = vec2(8.0, 8.0);
    style.spacing.scroll = egui::style::ScrollStyle::floating();
    style.interaction.selectable_labels = false;
    style.visuals.override_text_color = Some(INK);
    style.visuals.selection.bg_fill = RAISED;
    ctx.set_global_style(style);
}

fn bold() -> FontFamily {
    FontFamily::Name("Montserrat Bold".into())
}

pub fn text(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(value).size(size).color(color)
}

pub fn strong(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(value)
        .font(FontId::new(size, bold()))
        .color(color)
}

/// A rounded button. The light one is the main action of its area.
pub fn button(ui: &mut Ui, label: &str, main: bool) -> Response {
    let (fill, ink) = if main { (MOON, CARD) } else { (RAISED, INK) };
    pill(ui, label, fill, ink, vec2(0.0, 34.0))
}

pub fn pill(ui: &mut Ui, label: &str, fill: Color32, ink: Color32, least: Vec2) -> Response {
    padded(ui, label, fill, ink, least, 32.0)
}

/// A pill with this much room beside its label.
pub fn padded(
    ui: &mut Ui,
    label: &str,
    fill: Color32,
    ink: Color32,
    least: Vec2,
    room: f32,
) -> Response {
    let text = ui
        .painter()
        .layout_no_wrap(label.into(), FontId::new(13.0, bold()), ink);
    let size = (text.size() + vec2(room, 14.0)).max(least);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let ctx = ui.ctx();
    let hover = ctx.animate_bool_with_time_and_easing(
        response.id.with("hover"),
        response.hovered() && enabled,
        0.14,
        egui::emath::easing::cubic_out,
    );
    let press = ctx.animate_bool_with_time_and_easing(
        response.id.with("press"),
        response.is_pointer_button_down_on() && enabled,
        0.08,
        egui::emath::easing::cubic_out,
    );
    let lift = 1.0 + 0.12 * hover - 0.26 * press;
    let visual = rect.translate(vec2(0.0, -1.5 * hover + 2.0 * press));
    let radius = CornerRadius::same((size.y / 2.0).min(17.0) as u8);
    let painter = ui.painter();
    painter.rect_filled(visual, radius, fill.gamma_multiply_rgb(lift));
    focus_ring(painter, visual, radius, &response);
    painter.galley(visual.center() - text.size() / 2.0, text, ink);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn button_width(ui: &Ui, label: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(label.into(), FontId::new(13.0, bold()), INK)
        .size()
        .x
        + 32.0
}

pub fn pill_layout(
    ui: &Ui,
    label: &str,
    least: Vec2,
    room: f32,
) -> (std::sync::Arc<egui::Galley>, Vec2) {
    let text = ui.painter().layout_no_wrap(
        label.into(),
        FontId::new(13.0, bold()),
        Color32::PLACEHOLDER,
    );
    let size = (text.size() + vec2(room, 14.0)).max(least);
    (text, size)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let channel = |from: u8, to: u8| egui::lerp(f32::from(from)..=f32::from(to), t).round() as u8;
    Color32::from_rgb(
        channel(a.r(), b.r()),
        channel(a.g(), b.g()),
        channel(a.b(), b.b()),
    )
}

pub fn slide_towards(ctx: &egui::Context, current: &mut f32, target: f32, speed: f32) {
    let diff = target - *current;
    if diff.abs() <= 0.25 {
        *current = target;
        return;
    }
    let dt = ctx.input(|input| input.stable_dt).min(0.05);
    let factor = 1.0 - (-speed * dt).exp();
    *current += diff * factor;
    ctx.request_repaint();
}

#[derive(Clone, Copy, Default)]
struct ScrollMemory {
    target: f32,
    current: f32,
    max_offset: f32,
    rect: Option<Rect>,
}

/// Vertical scroll area with smooth damped sliding for wheel and trackpad input.
pub fn smooth_scroll<R>(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    max_height: Option<f32>,
    auto_shrink: bool,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::scroll_area::ScrollAreaOutput<R> {
    let id = ui.make_persistent_id(id_salt);
    let mut mem = ui
        .ctx()
        .data_mut(|data| data.get_temp::<ScrollMemory>(id))
        .unwrap_or_default();

    if let Some(rect) = mem.rect
        && ui.is_enabled()
        && ui.rect_contains_pointer(rect)
        && ui.ctx().dragged_id().is_none()
    {
        let delta = ui.input(|input| {
            if input.smooth_scroll_delta.y != 0.0 {
                input.smooth_scroll_delta.y
            } else if ui.style().always_scroll_the_only_direction {
                input.smooth_scroll_delta.x
            } else {
                0.0
            }
        });
        let can_up = mem.target > 0.0 && delta > 0.0;
        let can_down = mem.target < mem.max_offset && delta < 0.0;
        if delta != 0.0 && (can_up || can_down) {
            ui.input_mut(|input| {
                input.smooth_scroll_delta = Vec2::ZERO;
            });
            mem.target = (mem.target - delta * 1.15).clamp(0.0, mem.max_offset);
        }
    }

    slide_towards(ui.ctx(), &mut mem.current, mem.target, 15.0);

    let mut area = egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink(auto_shrink)
        .vertical_scroll_offset(mem.current)
        .scroll_source(
            egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::DRAG,
        );
    if let Some(max_height) = max_height {
        area = area.max_height(max_height);
    }
    let output = area.show(ui, add_contents);

    let max_offset = (output.content_size.y - output.inner_rect.height()).max(0.0);
    let expected = mem.current.clamp(0.0, max_offset);
    if (output.state.offset.y - expected).abs() > 0.01 {
        mem.current = output.state.offset.y;
        mem.target = output.state.offset.y;
    } else {
        mem.current = expected;
        mem.target = mem.target.clamp(0.0, max_offset);
    }
    mem.max_offset = max_offset;
    mem.rect = Some(output.inner_rect);
    ui.ctx().data_mut(|data| data.insert_temp(id, mem));
    output
}

pub trait Brighten {
    fn gamma_multiply_rgb(self, by: f32) -> Self;
}

impl Brighten for Color32 {
    fn gamma_multiply_rgb(self, by: f32) -> Self {
        let channel = |value: u8| (f32::from(value) * by).min(255.0) as u8;
        Self::from_rgb(channel(self.r()), channel(self.g()), channel(self.b()))
    }
}

pub fn focus_ring(painter: &Painter, rect: Rect, radius: CornerRadius, response: &Response) {
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(3.0),
            radius + CornerRadius::same(3),
            Stroke::new(2.0_f32, INK),
            egui::StrokeKind::Middle,
        );
    }
}

/// The pass, torn along its perforation by `gap`. Returns its two halves.
pub fn pass(painter: &Painter, rect: Rect, stub: f32, gap: f32) -> (Rect, Rect) {
    let top = Rect::from_min_size(rect.min, vec2(rect.width(), stub));
    let bottom = Rect::from_min_max(pos2(rect.left(), top.bottom()), rect.max)
        .translate(vec2(gap * 0.35, gap));
    let round = 30;
    let above = CornerRadius {
        nw: round,
        ne: round,
        sw: 0,
        se: 0,
    };
    let below = CornerRadius {
        nw: 0,
        ne: 0,
        sw: round,
        se: round,
    };
    painter.rect_filled(top, above, MOON);
    painter.rect_filled(bottom, below, MOON);
    for (half, y) in [(top, top.bottom()), (bottom, bottom.top())] {
        for x in [half.left(), half.right()] {
            painter.circle_filled(pos2(x, y), 11.0, BASE);
        }
        let mut x = half.left() + 24.0;
        while x < half.right() - 18.0 {
            painter.circle_filled(pos2(x, y), 2.6, BASE);
            x += 11.0;
        }
    }
    (top, bottom)
}

pub fn centered(painter: &Painter, at: egui::Pos2, value: &str, size: f32, color: Color32) {
    painter.text(
        at,
        Align2::CENTER_CENTER,
        value,
        FontId::new(size, bold()),
        color,
    );
}

pub fn chevron(painter: &Painter, center: egui::Pos2, size: f32, color: Color32, direction: f32) {
    painter.line(
        vec![
            center + vec2(-size * 0.3 * direction, -size * 0.6),
            center + vec2(size * 0.3 * direction, 0.0),
            center + vec2(-size * 0.3 * direction, size * 0.6),
        ],
        Stroke::new(2.0_f32, color),
    );
}

pub fn check(painter: &Painter, center: egui::Pos2, color: Color32) {
    painter.line(
        vec![
            center + vec2(-4.5, 0.5),
            center + vec2(-1.3, 3.8),
            center + vec2(4.8, -3.4),
        ],
        Stroke::new(2.0_f32, color),
    );
}

/// A number in a circle, or a check mark once the step is done.
pub fn marker(ui: &mut Ui, number: usize, done: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
    let painter = ui.painter();
    if done {
        painter.circle_stroke(rect.center(), 11.5, Stroke::new(1.5_f32, MINT));
        check(painter, rect.center(), MINT);
    } else {
        painter.circle_filled(rect.center(), 12.0, RAISED);
        centered(painter, rect.center(), &number.to_string(), 12.0, INK);
    }
}

/// Moves and resizes the window, which has no system frame. Returns nothing to draw below it.
pub fn window_frame(ui: &mut Ui, bar_height: f32) {
    use egui::{
        CursorIcon::{ResizeHorizontal, ResizeNeSw, ResizeNwSe, ResizeVertical},
        PointerButton,
        ResizeDirection::*,
        ViewportCommand,
    };

    let window = ui.max_rect();
    let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
    let mut bar = window;
    bar.set_height(bar_height);
    let drag = ui.interact(bar, ui.id().with("drag"), Sense::click_and_drag());
    if drag.double_clicked_by(PointerButton::Primary) {
        ui.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    } else if drag.drag_started_by(PointerButton::Primary) {
        ui.send_viewport_cmd(ViewportCommand::StartDrag);
    }
    for (index, label, command) in [
        (0.0, "Close", ViewportCommand::Close),
        (1.0, "Maximize", ViewportCommand::Maximized(!maximized)),
        (2.0, "Minimize", ViewportCommand::Minimized(true)),
    ] {
        let center = pos2(window.right() - 34.0 - index * 36.0, bar.center().y);
        let rect = Rect::from_center_size(center, vec2(30.0, 30.0));
        let response = ui.interact(rect, ui.id().with(label), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        let painter = ui.painter();
        if response.hovered() {
            painter.circle_filled(center, 15.0, CARD);
        }
        focus_ring(painter, rect, CornerRadius::same(15), &response);
        let line = Stroke::new(1.6_f32, MUTED);
        match label {
            "Close" => {
                painter.line_segment([center - vec2(4.5, 4.5), center + vec2(4.5, 4.5)], line);
                painter.line_segment([center + vec2(4.5, -4.5), center + vec2(-4.5, 4.5)], line);
            }
            "Maximize" => {
                let square = Rect::from_center_size(center, vec2(9.0, 9.0));
                painter.rect_stroke(square, 2, line, egui::StrokeKind::Middle);
            }
            _ => {
                painter.line_segment([center - vec2(5.0, 0.0), center + vec2(5.0, 0.0)], line);
            }
        }
        if response.clicked() {
            ui.send_viewport_cmd(command);
        }
    }
    if maximized {
        return;
    }
    let inner = window.shrink(6.0);
    let x = [window.left(), inner.left(), inner.right(), window.right()];
    let y = [window.top(), inner.top(), inner.bottom(), window.bottom()];
    for (column, row, direction, cursor) in [
        (1, 0, North, ResizeVertical),
        (1, 2, South, ResizeVertical),
        (0, 1, West, ResizeHorizontal),
        (2, 1, East, ResizeHorizontal),
        (0, 0, NorthWest, ResizeNwSe),
        (2, 0, NorthEast, ResizeNeSw),
        (0, 2, SouthWest, ResizeNeSw),
        (2, 2, SouthEast, ResizeNwSe),
    ] {
        let edge = Rect::from_min_max(pos2(x[column], y[row]), pos2(x[column + 1], y[row + 1]));
        let id = ui.id().with(("resize", direction as u8));
        let response = ui.interact(edge, id, Sense::drag()).on_hover_cursor(cursor);
        if response.drag_started_by(PointerButton::Primary) {
            ui.send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_interpolates_and_clamps() {
        let a = Color32::from_rgb(0, 100, 200);
        let b = Color32::from_rgb(100, 200, 0);
        assert_eq!(mix(a, b, -0.5), a);
        assert_eq!(mix(a, b, 1.5), b);
        assert_eq!(mix(a, b, 0.5), Color32::from_rgb(50, 150, 100));
    }

    #[test]
    fn slide_towards_snaps_within_threshold() {
        let ctx = egui::Context::default();
        let mut value = 10.1;
        slide_towards(&ctx, &mut value, 10.0, 15.0);
        assert_eq!(value, 10.0);
    }
}
