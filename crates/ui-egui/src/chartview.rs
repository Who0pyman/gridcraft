//! Floating objects on the sheet: charts (rendered by `gridcraft-chart` into primitives that
//! we paint with egui), pictures and shapes.

use std::collections::HashMap;
use std::sync::Mutex;

use egui::epaint::{PathShape, PathStroke};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use gridcraft_chart::{HAlign, Prim, VAlign};
use gridcraft_engine::model::{Anchor, Color, ShapeKind, Sheet, Workbook};

use crate::SheetApp;
use crate::grid::Geo;
use crate::theme;

fn rgba(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

struct EguiMeasure<'a> {
    painter: &'a Painter,
    z: f32,
}

impl gridcraft_chart::Measure for EguiMeasure<'_> {
    fn text_width(&self, text: &str, size: f32, bold: bool) -> f32 {
        let font = if bold { theme::ui_bold(size * self.z) } else { theme::ui_font(size * self.z) };
        self.painter.layout_no_wrap(text.to_string(), font, Color32::BLACK).size().x / self.z.max(0.01)
    }
}

/// Paints chart primitives at `origin`, scaled by `z`.
pub fn paint_prims(p: &Painter, origin: Pos2, prims: &[Prim], z: f32) {
    let pt = |x: f32, y: f32| pos2(origin.x + x * z, origin.y + y * z);
    for prim in prims {
        match prim {
            Prim::Rect { x, y, w, h, fill, stroke, radius } => {
                let r = Rect::from_min_size(pt(*x, *y), vec2(w * z, h * z));
                if let Some(f) = fill {
                    p.rect_filled(r, radius * z, rgba(*f));
                }
                if let Some((c, wd)) = stroke {
                    p.rect_stroke(r, radius * z, Stroke::new(wd * z.max(0.5), rgba(*c)), StrokeKind::Inside);
                }
            }
            Prim::Line { pts, color, width, dash } => {
                let v: Vec<Pos2> = pts.iter().map(|q| pt(q[0], q[1])).collect();
                if v.len() < 2 {
                    continue;
                }
                if *dash {
                    p.extend(egui::Shape::dashed_line(&v, Stroke::new(width * z.max(0.5), rgba(*color)), 4.0 * z, 3.0 * z));
                } else {
                    p.add(PathShape::line(v, PathStroke::new(width * z.max(0.5), rgba(*color))));
                }
            }
            Prim::Polygon { pts, fill, stroke } => {
                let v: Vec<Pos2> = pts.iter().map(|q| pt(q[0], q[1])).collect();
                if v.len() < 3 {
                    continue;
                }
                // Polygons may be concave (areas): triangulate as a fan from the first point
                // when convex, else draw through a mesh of the closed path.
                let shape = PathShape { points: v.clone(), closed: true, fill: rgba(*fill), stroke: PathStroke::NONE };
                if is_convex(&v) {
                    p.add(shape);
                } else {
                    p.add(egui::Shape::mesh(area_mesh(&v, rgba(*fill))));
                }
                if let Some((c, w)) = stroke {
                    p.add(PathShape::closed_line(v, PathStroke::new(w * z.max(0.5), rgba(*c))));
                }
            }
            Prim::Wedge { cx, cy, r_outer, r_inner, a0, a1, fill, stroke } => {
                let c = pt(*cx, *cy);
                let steps = (((a1 - a0).abs() / 0.05).ceil() as usize).clamp(2, 400);
                let at = |a: f32, r: f32| pos2(c.x + r * z * a.sin(), c.y - r * z * a.cos());
                let mut mesh = egui::Mesh::default();
                let col = rgba(*fill);
                for i in 0..=steps {
                    let a = a0 + (a1 - a0) * i as f32 / steps as f32;
                    mesh.colored_vertex(at(a, *r_outer), col);
                    mesh.colored_vertex(if *r_inner > 0.0 { at(a, *r_inner) } else { c }, col);
                }
                for i in 0..steps as u32 {
                    let b = i * 2;
                    mesh.add_triangle(b, b + 1, b + 2);
                    mesh.add_triangle(b + 1, b + 3, b + 2);
                }
                p.add(egui::Shape::mesh(mesh));
                if let Some((sc, w)) = stroke {
                    let mut outline: Vec<Pos2> = (0..=steps).map(|i| at(a0 + (a1 - a0) * i as f32 / steps as f32, *r_outer)).collect();
                    if *r_inner > 0.0 {
                        outline.extend((0..=steps).rev().map(|i| at(a0 + (a1 - a0) * i as f32 / steps as f32, *r_inner)));
                    } else {
                        outline.push(c);
                    }
                    p.add(PathShape::closed_line(outline, PathStroke::new(w * z.max(0.5), rgba(*sc))));
                }
            }
            Prim::Circle { cx, cy, r, fill, stroke } => {
                if let Some(f) = fill {
                    p.circle_filled(pt(*cx, *cy), r * z, rgba(*f));
                }
                if let Some((c, w)) = stroke {
                    p.circle_stroke(pt(*cx, *cy), r * z, Stroke::new(w * z.max(0.5), rgba(*c)));
                }
            }
            Prim::Text { x, y, text, size, color, bold, align, valign, rotation } => {
                let font: FontId = if *bold { theme::ui_bold(size * z) } else { theme::ui_font(size * z) };
                let galley = p.layout_no_wrap(text.clone(), font, rgba(*color));
                let sz = galley.size();
                let ax = match align {
                    HAlign::Left => 0.0,
                    HAlign::Center => 0.5,
                    HAlign::Right => 1.0,
                };
                let ay = match valign {
                    VAlign::Top => 0.0,
                    VAlign::Middle => 0.5,
                    VAlign::Bottom => 1.0,
                };
                let anchor = pt(*x, *y);
                if *rotation == 0.0 {
                    p.galley(pos2(anchor.x - sz.x * ax, anchor.y - sz.y * ay), galley, rgba(*color));
                } else {
                    // Rotate about the anchor: offset the galley origin by the rotated alignment.
                    let (s, c) = rotation.sin_cos();
                    let off = vec2(-sz.x * ax, -sz.y * ay);
                    let rot = vec2(off.x * c - off.y * s, off.x * s + off.y * c);
                    let mut shape = egui::epaint::TextShape::new(anchor + rot, galley, rgba(*color));
                    shape.angle = *rotation;
                    p.add(shape);
                }
            }
        }
    }
}

fn is_convex(v: &[Pos2]) -> bool {
    let n = v.len();
    let mut sign = 0.0f32;
    for i in 0..n {
        let a = v[i];
        let b = v[(i + 1) % n];
        let c = v[(i + 2) % n];
        let cross = (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x);
        if cross.abs() > 1e-3 {
            if sign == 0.0 {
                sign = cross.signum();
            } else if cross.signum() != sign {
                return false;
            }
        }
    }
    true
}

/// Area charts produce "mountain" polygons whose bottom edge is a straight baseline: fill them
/// as vertical strips (exact for such shapes, acceptable for others).
fn area_mesh(v: &[Pos2], col: Color32) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    let n = v.len();
    if n < 3 {
        return mesh;
    }
    let half = n / 2;
    for i in 0..half.saturating_sub(1) {
        let a = v[i];
        let b = v[i + 1];
        let c = v[n - 2 - i];
        let d = v[n - 1 - i];
        let base = mesh.vertices.len() as u32;
        for q in [a, b, c, d] {
            mesh.colored_vertex(q, col);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    mesh
}

pub(crate) fn anchor_rect(geo: &Geo, sh: &Sheet, a: &Anchor) -> Rect {
    let x = geo.x(sh, a.cell.col) + a.dx * geo.z;
    let y = geo.y(sh, a.cell.row) + a.dy * geo.z;
    Rect::from_min_size(pos2(x, y), vec2(a.width * geo.z, a.height.max(1.0) * geo.z))
}

/// Excel's transparent text labels have no border. DrawingML omits <a:ln>
/// for these shapes, which the importer represents as Color::Auto. Giving
/// such labels a dark default outline incorrectly frames every tract name.
fn shape_outline(kind: ShapeKind, line: Color, wb: &Workbook) -> Stroke {
    if kind == ShapeKind::TextBox && line == Color::Auto {
        Stroke::NONE
    } else {
        let rgba = line.resolve(&wb.theme).map(theme::color32).unwrap_or(Color32::DARK_GRAY);
        Stroke::new(1.0, rgba)
    }
}

static TEXTURES: std::sync::LazyLock<Mutex<HashMap<(u32, usize), egui::TextureHandle>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Position rendered text using the imported DrawingML anchor rectangle.
/// The label's anchor must remain untouched when opening an Excel workbook.
fn drawing_text_position(rect: Rect, galley: egui::Vec2, textbox: bool, centered_h: bool, centered_v: bool) -> Pos2 {
    if !textbox {
        return rect.center() - galley / 2.0;
    }
    let x = if centered_h { rect.center().x - galley.x / 2.0 } else { rect.left() + 4.0 };
    let y = if centered_v { rect.center().y - galley.y / 2.0 } else { rect.top() + 4.0 };
    pos2(x, y)
}

/// Excel draws later DrawingML objects over earlier ones. Imported objects
/// receive increasing IDs in source order, regardless of object category.
#[derive(Clone, Copy)]
enum DrawObject<'a> {
    Shape(&'a gridcraft_engine::model::Shape),
    Image(&'a gridcraft_engine::model::Image),
    Chart(&'a gridcraft_engine::model::Chart),
}

impl DrawObject<'_> {
    fn id(self) -> u32 {
        match self {
            DrawObject::Shape(o) => o.id,
            DrawObject::Image(o) => o.id,
            DrawObject::Chart(o) => o.id,
        }
    }
}
fn objects_in_excel_order(sh: &Sheet) -> Vec<DrawObject<'_>> {
    let mut objects = Vec::with_capacity(sh.shapes.len() + sh.images.len() + sh.charts.len());
    objects.extend(sh.shapes.iter().map(DrawObject::Shape));
    objects.extend(sh.images.iter().map(DrawObject::Image));
    objects.extend(sh.charts.iter().map(DrawObject::Chart));
    objects.sort_by_key(|object| object.id());
    objects
}

pub fn paint_objects(app: &SheetApp, p: &Painter, geo: &Geo, wb: &Workbook, si: usize, sh: &Sheet) {
    for object in objects_in_excel_order(sh) {
        match object {
            DrawObject::Shape(sp) => {
        let r = anchor_rect(geo, sh, &sp.anchor);
        if !r.intersects(p.clip_rect()) {
            continue;
        }
        let base_fill = sp.fill.resolve(&wb.theme).map(theme::color32).unwrap_or(Color32::TRANSPARENT);
        let fill = if base_fill == Color32::TRANSPARENT {
            base_fill
        } else {
            Color32::from_rgba_unmultiplied(
                base_fill.r(), base_fill.g(), base_fill.b(),
                (255.0 * sp.fill_opacity.clamp(0.0, 1.0)).round() as u8
            )
        };
        let line = sp.line.resolve(&wb.theme).map(theme::color32).unwrap_or(Color32::DARK_GRAY);
        let outline = shape_outline(sp.kind, sp.line, wb);
        match sp.kind {
            ShapeKind::Rectangle | ShapeKind::TextBox => {
                p.rect_filled(r, 0.0, fill);
                p.rect_stroke(r, 0.0, outline, StrokeKind::Inside);
            }
            ShapeKind::RoundedRectangle => {
                p.rect_filled(r, 10.0 * geo.z, fill);
                p.rect_stroke(r, 10.0 * geo.z, Stroke::new(1.0, line), StrokeKind::Inside);
            }
            ShapeKind::Ellipse => {
                let pts: Vec<Pos2> = (0..64)
                    .map(|i| {
                        let a = i as f32 / 64.0 * std::f32::consts::TAU;
                        pos2(r.center().x + r.width() / 2.0 * a.cos(), r.center().y + r.height() / 2.0 * a.sin())
                    })
                    .collect();
                p.add(PathShape::convex_polygon(pts, fill, Stroke::new(1.0, line)));
            }
            ShapeKind::Triangle => {
                p.add(PathShape::convex_polygon(vec![pos2(r.center().x, r.top()), r.right_bottom(), r.left_bottom()], fill, Stroke::new(1.0, line)));
            }
            ShapeKind::Ink => {
                let w = gridcraft_engine::cmd::draw::ink_width(sp) * geo.z;
                let pts: Vec<Pos2> =
                    gridcraft_engine::cmd::draw::ink_points(sp).iter().map(|q| pos2(r.left() + q[0] * geo.z, r.top() + q[1] * geo.z)).collect();
                if pts.len() >= 2 {
                    let col = if w > 8.0 { line.gamma_multiply(0.45) } else { line };
                    p.add(PathShape::line(pts, PathStroke::new(w, col)));
                }
                continue;
            }
            ShapeKind::Icon => {
                if let Some(icon) = crate::icons::from_name(&sp.text) {
                    crate::icons::paint(p, r, icon, if fill == Color32::TRANSPARENT { Color32::BLACK } else { fill });
                }
                continue;
            }
            ShapeKind::Line | ShapeKind::Arrow => {
                p.line_segment([r.left_top(), r.right_bottom()], Stroke::new(2.0, line));
                if sp.kind == ShapeKind::Arrow {
                    let d = (r.right_bottom() - r.left_top()).normalized();
                    let n = vec2(-d.y, d.x);
                    let tip = r.right_bottom();
                    p.add(PathShape::convex_polygon(vec![tip, tip - d * 10.0 + n * 5.0, tip - d * 10.0 - n * 5.0], line, Stroke::NONE));
                }
            }
        }
        if !sp.text.is_empty() && !app.editing_text_box(sp.id) {
            let mut job = if sp.rich_runs.is_empty() {
                egui::text::LayoutJob::simple(
                    sp.text.clone(),
                    FontId::new(14.0 * geo.z, egui::FontFamily::Name(theme::CELL.into())),
                    if sp.kind == ShapeKind::TextBox { Color32::BLACK } else { Color32::WHITE },
                    (r.width() - 8.0).max(1.0),
                )
            } else {
                let mut job = egui::text::LayoutJob::default();
                job.wrap.max_width = (r.width() - 8.0).max(1.0);
                for run in &sp.rich_runs {
                    let color = run.color.resolve(&wb.theme).map(theme::color32).unwrap_or(Color32::BLACK);
                    // DrawingML font sizes are in points; egui uses screen pixels.
                    let px = run.size_pt.clamp(4.0, 72.0) * (96.0 / 72.0) * geo.z;
                    let font = if run.bold {
                        theme::ui_bold(px)
                    } else {
                        FontId::new(px, egui::FontFamily::Name(theme::CELL.into()))
                    };
                    job.append(&run.text, 0.0, egui::text::TextFormat { font_id: font, color, ..Default::default() });
                }
                job
            };
            // Excel DrawingML's <a:pPr algn="ctr"/> and <a:bodyPr
            // anchor="ctr"/> are distinct. Preserve both for plats with
            // centered LOT / TRACT labels; Well Data text remains top-aligned.
            if sp.text_hcenter {
                job.halign = egui::Align::Center;
            }
            let g = p.layout_job(job);
            // Paragraph alignment alone centers text *within the galley*.
            // The galley itself was always pinned to the left of its text
            // box, shifting every centered Excel lot/tract label sideways.
            // Place the galley from DrawingML's box center as well.
            let pos = drawing_text_position(
                r, g.size(),
                sp.kind == ShapeKind::TextBox,
                sp.text_hcenter, sp.text_vcenter,
            );
            p.galley(pos, g, Color32::BLACK);
        }
        if sp.kind == ShapeKind::TextBox && app.selected_chart == Some(sp.id) {
            selection_frame(p, r);
        }

            }
            DrawObject::Image(im) => {
        let r = anchor_rect(geo, sh, &im.anchor);
        if !r.intersects(p.clip_rect()) {
            continue;
        }
        let key = (im.id, im.data.len());
        let mut cache = TEXTURES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !cache.contains_key(&key)
            && let Ok(img) = image::load_from_memory(&im.data)
        {
            let rgba = img.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let ci = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            let tex = p.ctx().load_texture(format!("img{}", im.id), ci, egui::TextureOptions::LINEAR);
            cache.insert(key, tex);
        }
        if let Some(tex) = cache.get(&key) {
            p.image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            p.rect_filled(r, 0.0, Color32::from_gray(230));
        }
        if app.selected_chart == Some(im.id) {
            selection_frame(p, r);
        }

            }
            DrawObject::Chart(ch) => {
        let r = anchor_rect(geo, sh, &ch.anchor);
        if !r.intersects(p.clip_rect()) {
            continue;
        }
        // Soft shadow + white card.
        p.rect_filled(r.translate(vec2(0.0, 1.5)), 2.0, Color32::from_black_alpha(18));
        p.rect_filled(r, 0.0, Color32::WHITE);
        let data = gridcraft_chart::resolve(wb, si, ch);
        let m = EguiMeasure { painter: p, z: geo.z };
        let prims = gridcraft_chart::render(ch, &data, ch.anchor.width, ch.anchor.height, &m);
        paint_prims(&p.with_clip_rect(r.intersect(p.clip_rect())), r.min, &prims, geo.z);
        if app.selected_chart == Some(ch.id) {
            selection_frame(p, r);
            // Highlight the source data like Excel does.
            for s in &ch.series {
                if let Ok(gridcraft_engine::formula::Expr::Ref(rf)) = gridcraft_engine::formula::parse(&s.values)
                    && rf.sheet_name().is_none_or(|n| n.eq_ignore_ascii_case(&sh.name))
                {
                    let rr = geo.range_rect(sh, rf.range());
                    p.rect_stroke(rr, 0.0, Stroke::new(1.5, Color32::from_rgb(0x2E, 0x6F, 0xD8)), StrokeKind::Inside);
                }
            }
        }

            }
        }
    }
}

fn selection_frame(p: &Painter, r: Rect) {
    p.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::from_gray(120)), StrokeKind::Outside);
    for c in [r.left_top(), r.center_top(), r.right_top(), r.left_center(), r.right_center(), r.left_bottom(), r.center_bottom(), r.right_bottom()] {
        p.circle_filled(c, 4.0, Color32::WHITE);
        p.circle_stroke(c, 4.0, Stroke::new(1.0, Color32::from_gray(100)));
    }
    let _ = Align2::CENTER_CENTER;
}

/// The topmost object under `p`: (kind, id, rect).
pub fn hit(app: &SheetApp, geo: &Geo, sh: &Sheet, p: Pos2) -> Option<(&'static str, u32, Rect)> {
    let _ = app;
    // Hit-testing follows the exact reverse of the paint order, not categories.
    for object in objects_in_excel_order(sh).into_iter().rev() {
        let (kind, id, rect) = match object {
            DrawObject::Chart(ch) => ("chart", ch.id, anchor_rect(geo, sh, &ch.anchor)),
            DrawObject::Image(im) => ("image", im.id, anchor_rect(geo, sh, &im.anchor)),
            DrawObject::Shape(sp) => ("shape", sp.id, anchor_rect(geo, sh, &sp.anchor)),
        };
        let extra = if kind == "chart" { 4.0 } else if kind == "shape" { 3.0 } else { 0.0 };
        if rect.expand(extra).contains(p) && geo.cells.contains(p) {
            return Some((kind, id, rect));
        }
    }
    None
}

#[cfg(test)]
mod rendering_regressions {
    use super::*;


    #[test]
    fn centered_plat_text_is_positioned_at_original_excel_anchor_center() {
        // Actual Plat oneCellAnchor: col=0, colOff=209550 EMU (22px),
        // extent cx=1924050 EMU (202px). Lot 4 must be centered at x=123,
        // not drawn against its box's x=22 left edge.
        let bbox = Rect::from_min_size(pos2(22.0, 100.0), vec2(202.0, 85.0));
        let text = vec2(65.0, 33.0);
        let position = drawing_text_position(bbox, text, true, true, true);
        assert!((position.x + text.x / 2.0 - 123.0).abs() < 0.01);
        assert!((position.y + text.y / 2.0 - bbox.center().y).abs() < 0.01);
        let top_left = drawing_text_position(bbox, text, true, false, false);
        assert_eq!(top_left, pos2(26.0, 104.0));
    }

    #[test]
    fn excel_pictures_underneath_plat_labels_keep_their_drawing_order() {
        use gridcraft_engine::model::{Anchor, Image, Shape};
        let mut sheet = Sheet::new("Plat");
        sheet.shapes.push(Shape {
            id: 12, kind: ShapeKind::TextBox, anchor: Anchor::default(),
            fill: Color::Auto, fill_opacity: 1.0, line: Color::Auto,
            text: "LOT 4".into(), rich_runs: Vec::new(),
            text_hcenter: true, text_vcenter: true,
        });
        sheet.images.push(Image {
            id: 11, anchor: Anchor::default(), data: Vec::new(),
            mime: "image/png".into(), alt: String::new(),
        });
        let ordered = objects_in_excel_order(&sheet);
        assert_eq!(ordered.iter().map(|o| o.id()).collect::<Vec<_>>(), vec![11, 12]);
        assert!(matches!(ordered[0], DrawObject::Image(_)));
        assert!(matches!(ordered[1], DrawObject::Shape(_)));
    }
    #[test]
    fn excel_plat_textboxes_do_not_gain_fake_borders() {
        let wb = Workbook::new();
        assert_eq!(shape_outline(ShapeKind::TextBox, Color::Auto, &wb).width, 0.0);
        assert_eq!(shape_outline(ShapeKind::TextBox, Color::Rgb(0x0070C0), &wb).width, 1.0);
        assert_eq!(shape_outline(ShapeKind::Rectangle, Color::Auto, &wb).width, 1.0);
    }
}
