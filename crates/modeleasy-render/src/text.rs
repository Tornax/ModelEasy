//! Texto con la fuente que trae egui (Hack), para etiquetar las vistas.

use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};

use crate::canvas::Canvas;

fn font() -> FontRef<'static> {
    FontRef::try_from_slice(epaint_default_fonts::HACK_REGULAR).expect("fuente Hack válida")
}

/// Ancho en píxeles de un texto.
pub fn text_width(text: &str, size: f32) -> f32 {
    let font = font();
    let scaled = font.as_scaled(PxScale::from(size));
    text.chars().map(|c| scaled.h_advance(font.glyph_id(c))).sum()
}

/// Escribe `text` con la esquina superior izquierda en (x, y).
pub fn draw_text(canvas: &mut Canvas, text: &str, x: f32, y: f32, size: f32, color: [f32; 3]) {
    let font = font();
    let scale = PxScale::from(size);
    let scaled = font.as_scaled(scale);
    let mut caret = x;
    for c in text.chars() {
        let id = font.glyph_id(c);
        let glyph = id.with_scale_and_position(scale, point(caret, y + scaled.ascent()));
        caret += scaled.h_advance(id);
        if let Some(outline) = font.outline_glyph(glyph) {
            let b = outline.px_bounds();
            outline.draw(|gx, gy, coverage| {
                canvas.blend(b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32, color, coverage);
            });
        }
    }
}

/// Texto con un fondo semitransparente para que se lea sobre cualquier cosa.
pub fn draw_label(canvas: &mut Canvas, text: &str, x: f32, y: f32, size: f32) {
    let w = text_width(text, size);
    canvas.fill_rect(x as i32 - 4, y as i32 - 2, w as i32 + 8, size as i32 + 6, [0.0; 3], 0.45);
    draw_text(canvas, text, x, y, size, [0.92, 0.92, 0.92]);
}
