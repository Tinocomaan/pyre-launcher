//! Visual foundation for Pyre: bundled fonts, textures, gradient painters,
//! rounded-corner masking and custom-painted controls.

use eframe::egui::{
    self, Color32, ColorImage, FontData, FontFamily, FontId, Painter, Pos2, Rect, Response, Rounding,
    Sense, Stroke, TextureHandle, TextureOptions, TextStyle, Ui, Vec2,
};

pub const HERO_BYTES: &[u8] = include_bytes!("../assets/hero.png");
pub const ICON_BYTES: &[u8] = include_bytes!("../assets/icon.png");

pub struct Art {
    pub hero: TextureHandle,
    pub icon: TextureHandle,
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "pyre_sans".into(),
        FontData::from_static(include_bytes!("../assets/fonts/segoeui.ttf")),
    );
    fonts.font_data.insert(
        "pyre_semibold".into(),
        FontData::from_static(include_bytes!("../assets/fonts/seguisb.ttf")),
    );
    fonts.font_data.insert(
        "pyre_bold".into(),
        FontData::from_static(include_bytes!("../assets/fonts/segoeuib.ttf")),
    );
    fonts.font_data.insert(
        "pyre_mono".into(),
        FontData::from_static(include_bytes!("../assets/fonts/consola.ttf")),
    );

    // Prepending keeps egui's built-in emoji/symbol fallbacks available.
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "pyre_sans".into());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "pyre_mono".into());

    let defaults = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let mut semibold = vec!["pyre_semibold".to_string(), "pyre_sans".to_string()];
    semibold.extend(defaults.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name("semibold".into()), semibold);

    let mut bold = vec!["pyre_bold".to_string(), "pyre_semibold".to_string(), "pyre_sans".to_string()];
    bold.extend(defaults.iter().cloned());
    fonts.families.insert(FontFamily::Name("bold".into()), bold);

    ctx.set_fonts(fonts);
    ctx.style_mut(|s| {
        s.text_styles
            .insert(TextStyle::Body, FontId::new(14.5, FontFamily::Proportional));
        s.text_styles
            .insert(TextStyle::Button, FontId::new(14.0, FontFamily::Proportional));
        s.text_styles
            .insert(TextStyle::Small, FontId::new(11.5, FontFamily::Proportional));
        s.text_styles
            .insert(TextStyle::Heading, FontId::new(20.0, FontFamily::Proportional));
        s.text_styles
            .insert(TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace));
    });
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

// ---------------------------------------------------------------------------
// Textures
// ---------------------------------------------------------------------------

fn decode(bytes: &[u8]) -> Result<(Vec<u8>, usize, usize), String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("art decode: {e}"))?
        .to_rgba8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    Ok((img.into_raw(), w, h))
}

pub fn load_art(ctx: &egui::Context) -> Art {
    let fallback = || {
        let c = ColorImage::new([2, 2], Color32::from_rgb(30, 26, 40));
        ctx.load_texture("pyre_fallback", c, TextureOptions::LINEAR)
    };
    let hero = match decode(HERO_BYTES) {
        Ok((rgba, w, h)) => ctx.load_texture(
            "pyre_hero",
            ColorImage::from_rgba_unmultiplied([w, h], &rgba),
            TextureOptions::LINEAR,
        ),
        Err(_) => fallback(),
    };
    let icon = match decode(ICON_BYTES) {
        Ok((rgba, w, h)) => ctx.load_texture(
            "pyre_icon",
            ColorImage::from_rgba_unmultiplied([w, h], &rgba),
            TextureOptions::LINEAR,
        ),
        Err(_) => fallback(),
    };
    Art { hero, icon }
}

pub fn icon_data() -> egui::IconData {
    match decode(ICON_BYTES) {
        Ok((rgba, w, h)) => egui::IconData {
            rgba,
            width: w as u32,
            height: h as u32,
        },
        Err(_) => egui::IconData {
            rgba: vec![255, 98, 38, 255].repeat(16),
            width: 4,
            height: 4,
        },
    }
}

// ---------------------------------------------------------------------------
// Color helpers
// ---------------------------------------------------------------------------

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

pub fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// Pick a readable foreground color (near-black or near-white) for a filled background.
pub fn text_on(bg: Color32) -> Color32 {
    let lum = 0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32;
    if lum > 150.0 {
        Color32::from_rgb(18, 12, 9)
    } else {
        Color32::from_rgb(255, 252, 248)
    }
}

// ---------------------------------------------------------------------------
// Gradients
// ---------------------------------------------------------------------------

fn quad(painter: &Painter, p: [Pos2; 4], c: [Color32; 4]) {
    let uv = egui::epaint::WHITE_UV;
    let mut mesh = egui::Mesh::default();
    mesh.texture_id = egui::TextureId::default();
    for i in 0..4 {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: p[i],
            uv,
            color: c[i],
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::mesh(mesh));
}

pub fn paint_gradient_v(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    quad(
        painter,
        [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()],
        [top, top, bottom, bottom],
    );
}

pub fn paint_gradient_h(painter: &Painter, rect: Rect, left: Color32, right: Color32) {
    quad(
        painter,
        [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()],
        [left, right, right, left],
    );
}

/// Vertical gradient clipped to a rounded rectangle.
pub fn paint_gradient_rounded(painter: &Painter, rect: Rect, radius: f32, top: Color32, bottom: Color32) {
    let r = radius.min(rect.height() * 0.5).min(rect.width() * 0.5);
    painter.rect_filled(rect, Rounding::same(r), bottom);
    let h = rect.height();
    if h <= 1.0 || r <= 0.5 {
        if r <= 0.5 {
            paint_gradient_v(painter, rect, top, bottom);
        }
        return;
    }
    let step = (h / 40.0).clamp(1.5, 6.0);
    let mut y = 0.0_f32;
    while y < h {
        let y1 = (y + step).min(h);
        let inset = |yy: f32| -> f32 {
            if yy < r {
                r - (r * r - (r - yy) * (r - yy)).max(0.0).sqrt()
            } else if yy > h - r {
                r - (r * r - (yy - (h - r)) * (yy - (h - r))).max(0.0).sqrt()
            } else {
                0.0
            }
        };
        let i = inset(y).max(inset(y1));
        let band = Rect::from_min_max(
            Pos2::new(rect.left() + i, rect.top() + y),
            Pos2::new(rect.right() - i, rect.top() + y1 + 0.6),
        );
        if band.width() > 1.0 {
            paint_gradient_v(painter, band, mix(top, bottom, y / h), mix(top, bottom, y1 / h));
        }
        y = y1;
    }
}

// ---------------------------------------------------------------------------
// Rounded image corners (egui has no rounded image primitive; we mask corners)
// ---------------------------------------------------------------------------

fn corner_cut(painter: &Painter, corner: Pos2, center: Pos2, a0: f32, a1: f32, r: f32, bg: Color32) {
    let n = 12;
    let uv = egui::epaint::WHITE_UV;
    let mut mesh = egui::Mesh::default();
    mesh.texture_id = egui::TextureId::default();
    mesh.vertices.push(egui::epaint::Vertex { pos: corner, uv, color: bg });
    for i in 0..=n {
        let t = a0 + (a1 - a0) * (i as f32 / n as f32);
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(center.x + t.cos() * r, center.y + t.sin() * r),
            uv,
            color: bg,
        });
    }
    for i in 1..=n {
        mesh.indices.extend_from_slice(&[0, i as u32, (i + 1) as u32]);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Cover the four corners of `rect` with `bg`, leaving a rounded-rectangle hole.
pub fn round_corners(painter: &Painter, rect: Rect, radius: f32, bg: Color32) {
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    if r <= 0.5 {
        return;
    }
    let pi = std::f32::consts::PI;
    // top-left: arc from top edge (-90deg) to left edge (-180deg)
    corner_cut(painter, rect.left_top(), Pos2::new(rect.left() + r, rect.top() + r), -pi * 0.5, -pi, r, bg);
    // top-right: -90deg -> 0deg
    corner_cut(painter, rect.right_top(), Pos2::new(rect.right() - r, rect.top() + r), -pi * 0.5, 0.0, r, bg);
    // bottom-right: 0deg -> 90deg
    corner_cut(painter, rect.right_bottom(), Pos2::new(rect.right() - r, rect.bottom() - r), 0.0, pi * 0.5, r, bg);
    // bottom-left: 90deg -> 180deg
    corner_cut(painter, rect.left_bottom(), Pos2::new(rect.left() + r, rect.bottom() - r), pi * 0.5, pi, r, bg);
}

/// Paint a texture filling `rect` (cover-cropped) with rounded corners masked in `bg`.
pub fn paint_cover_image(painter: &Painter, rect: Rect, tex: &TextureHandle, radius: f32, bg: Color32) {
    let size = tex.size();
    let (iw, ih) = (size[0] as f32, size[1] as f32);
    let img_aspect = iw / ih.max(1.0);
    let rect_aspect = rect.width() / rect.height().max(1.0);
    let uv = if img_aspect > rect_aspect {
        let frac = rect_aspect / img_aspect;
        let u0 = (1.0 - frac) * 0.5;
        Rect::from_min_max(Pos2::new(u0, 0.0), Pos2::new(u0 + frac, 1.0))
    } else {
        let frac = img_aspect / rect_aspect;
        // Bias the crop toward the bottom so the emblem base stays in frame.
        let v0 = (1.0 - frac) * 0.75;
        Rect::from_min_max(Pos2::new(0.0, v0), Pos2::new(1.0, v0 + frac))
    };
    painter.image(tex.id(), rect, uv, Color32::WHITE);
    round_corners(painter, rect, radius, bg);
}

/// Center-crop a texture to fill `rect`, masking the corners in `bg`. Used for
/// project icons where cropping from the middle keeps the subject intact.
pub fn paint_rounded_image(painter: &Painter, rect: Rect, tex: &TextureHandle, radius: f32, bg: Color32) {
    let size = tex.size();
    let (iw, ih) = (size[0] as f32, size[1] as f32);
    let img_aspect = iw / ih.max(1.0);
    let rect_aspect = rect.width() / rect.height().max(1.0);
    let uv = if img_aspect > rect_aspect {
        let frac = rect_aspect / img_aspect;
        let u0 = (1.0 - frac) * 0.5;
        Rect::from_min_max(Pos2::new(u0, 0.0), Pos2::new(u0 + frac, 1.0))
    } else {
        let frac = img_aspect / rect_aspect;
        let v0 = (1.0 - frac) * 0.5;
        Rect::from_min_max(Pos2::new(0.0, v0), Pos2::new(1.0, v0 + frac))
    };
    painter.image(tex.id(), rect, uv, Color32::WHITE);
    round_corners(painter, rect, radius, bg);
}

pub fn paint_texture(painter: &Painter, rect: Rect, tex: &TextureHandle) {
    let full = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));
    painter.image(tex.id(), rect, full, Color32::WHITE);
}

// ---------------------------------------------------------------------------
// Painted controls
// ---------------------------------------------------------------------------

/// Draw a rounded pill at `pos` (left-top). Returns its width.
pub fn paint_pill(
    painter: &Painter,
    pos: Pos2,
    text: &str,
    font: FontId,
    text_color: Color32,
    fill: Color32,
    stroke: Option<Color32>,
    dot: Option<Color32>,
) -> f32 {
    let galley = painter.layout_no_wrap(text.to_string(), font, text_color);
    let dot_w = if dot.is_some() { 13.0 } else { 0.0 };
    let w = galley.size().x + 22.0 + dot_w;
    let h = galley.size().y + 11.0;
    let rect = Rect::from_min_size(pos, Vec2::new(w, h));
    painter.rect_filled(rect, Rounding::same(h * 0.5), fill);
    if let Some(sc) = stroke {
        painter.rect_stroke(rect, Rounding::same(h * 0.5), Stroke::new(1.0_f32, sc));
    }
    if let Some(dc) = dot {
        painter.circle_filled(Pos2::new(pos.x + 13.0, pos.y + h * 0.5), 3.2, dc);
    }
    let tx = pos.x + 11.0 + dot_w;
    let ty = pos.y + (h - galley.size().y) * 0.5;
    painter.galley(Pos2::new(tx, ty), galley, text_color);
    w
}

pub struct ButtonStyle {
    pub top: Color32,
    pub bottom: Color32,
    pub text: Color32,
    pub radius: f32,
    pub height: f32,
    /// 0.0 fills the available width.
    pub width: f32,
    pub glow: bool,
}

/// Custom-painted gradient button with hover lift and soft under-glow.
pub fn gradient_button(
    ui: &mut Ui,
    text: &str,
    enabled: bool,
    st: &ButtonStyle,
    disabled_fill: Color32,
    disabled_text: Color32,
) -> Response {
    let w = if st.width > 0.0 { st.width } else { ui.available_width() };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, st.height), sense);
    let hovered = enabled && resp.hovered();
    let held = enabled && resp.is_pointer_button_down_on();
    let painter = ui.painter();

    if enabled {
        let (top, bottom) = if hovered {
            (mix(st.top, Color32::WHITE, 0.12), mix(st.bottom, Color32::WHITE, 0.08))
        } else if held {
            (mix(st.top, Color32::BLACK, 0.06), mix(st.bottom, Color32::BLACK, 0.08))
        } else {
            (st.top, st.bottom)
        };
        if st.glow {
            let glow_rect = Rect::from_min_max(
                Pos2::new(rect.left(), rect.top() + 5.0),
                Pos2::new(rect.right(), rect.bottom() + 8.0),
            );
            painter.rect_filled(
                glow_rect,
                Rounding::same(st.radius),
                with_alpha(st.bottom, if hovered { 96 } else { 52 }),
            );
        }
        let r = if held { rect.translate(Vec2::new(0.0, 1.0)) } else { rect };
        paint_gradient_rounded(painter, r, st.radius, top, bottom);
        painter.rect_stroke(
            r.shrink(0.5),
            Rounding::same(st.radius),
            Stroke::new(1.0_f32, with_alpha(Color32::WHITE, 42)),
        );
        let galley = painter.layout_no_wrap(text.to_string(), bold(17.0), st.text);
        painter.galley(r.center() - galley.size() * 0.5, galley, st.text);
    } else {
        painter.rect_filled(rect, Rounding::same(st.radius), disabled_fill);
        painter.rect_stroke(
            rect.shrink(0.5),
            Rounding::same(st.radius),
            Stroke::new(1.0_f32, with_alpha(Color32::WHITE, 14)),
        );
        let galley = painter.layout_no_wrap(text.to_string(), bold(17.0), disabled_text);
        painter.galley(rect.center() - galley.size() * 0.5, galley, disabled_text);
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}
