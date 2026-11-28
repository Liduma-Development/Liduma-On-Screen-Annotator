use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use tiny_skia::{
    BlendMode, Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapMut, Stroke as SkiaStroke,
    Transform,
};

use crate::theme::Rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tool {
    Pen,
    Highlighter,
    Arrow,
    Line,
    Rect,
    Circle,
    Eraser,
}

impl Tool {
    pub const ALL: [Tool; 7] = [
        Tool::Pen,
        Tool::Highlighter,
        Tool::Arrow,
        Tool::Line,
        Tool::Rect,
        Tool::Circle,
        Tool::Eraser,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Pen => "Pen",
            Tool::Highlighter => "Highlight",
            Tool::Arrow => "Arrow",
            Tool::Line => "Line",
            Tool::Rect => "Rect",
            Tool::Circle => "Circle",
            Tool::Eraser => "Eraser",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Tool::Pen => "PEN",
            Tool::Highlighter => "HI",
            Tool::Arrow => "ARR",
            Tool::Line => "LIN",
            Tool::Rect => "BOX",
            Tool::Circle => "CIR",
            Tool::Eraser => "ERA",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum EraserMode {
    /// Immediately delete any whole stroke or shape touched by the eraser.
    #[default]
    Instant,
    /// Classic pixel-level brush eraser.
    Pixel,
}

impl EraserMode {
    pub fn label(self) -> &'static str {
        match self {
            EraserMode::Instant => "Instant",
            EraserMode::Pixel => "Pixel",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            EraserMode::Instant => EraserMode::Pixel,
            EraserMode::Pixel => EraserMode::Instant,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct TrailPoint {
    pub x: f32,
    pub y: f32,
    /// 0.0 = oldest (faded), 1.0 = newest (at cursor).
    pub freshness: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Annotation {
    pub tool: Tool,
    pub color: Rgba,
    pub width: f32,
    pub points: Vec<Point>,
}

#[derive(Debug, Clone)]
pub enum HistoryEntry {
    Added,
    Erased(usize, Annotation),
}

#[derive(Debug, Clone)]
pub struct CanvasState {
    pub strokes: Vec<Annotation>,
    pub redo_stack: Vec<Annotation>,
    pub undo_ops: Vec<HistoryEntry>,
    pub redo_ops: Vec<HistoryEntry>,
    pub active: Option<Annotation>,
    pub tool: Tool,
    pub eraser_mode: EraserMode,
    pub color: Rgba,
    pub width: f32,
}

impl CanvasState {
    pub fn new(default_color: Rgba) -> Self {
        Self {
            strokes: Vec::new(),
            redo_stack: Vec::new(),
            undo_ops: Vec::new(),
            redo_ops: Vec::new(),
            active: None,
            tool: Tool::Pen,
            eraser_mode: EraserMode::Instant,
            color: default_color,
            width: 4.0,
        }
    }

    pub fn begin_stroke(&mut self, x: f32, y: f32) {
        self.active = Some(Annotation {
            tool: self.tool,
            color: self.color,
            width: self.width,
            points: vec![Point { x, y }],
        });
    }

    pub fn extend_stroke(&mut self, x: f32, y: f32) {
        let Some(active) = &mut self.active else {
            return;
        };
        match active.tool {
            Tool::Pen | Tool::Highlighter | Tool::Eraser => {
                if let Some(last) = active.points.last() {
                    let dx = x - last.x;
                    let dy = y - last.y;
                    if dx * dx + dy * dy < 4.0 {
                        return;
                    }
                }
                active.points.push(Point { x, y });
            }
            Tool::Arrow | Tool::Line | Tool::Rect | Tool::Circle => {
                if active.points.len() == 1 {
                    active.points.push(Point { x, y });
                } else if let Some(last) = active.points.last_mut() {
                    *last = Point { x, y };
                }
            }
        }
    }

    pub fn end_stroke(&mut self) -> bool {
        if let Some(mut active) = self.active.take() {
            if active.points.len() == 1 {
                // Single click creates a dot
                let p = active.points[0];
                active.points.push(Point {
                    x: p.x + 0.1,
                    y: p.y + 0.1,
                });
            }
            self.strokes.push(active);
            self.undo_ops.push(HistoryEntry::Added);
            self.redo_stack.clear();
            self.redo_ops.clear();
            true
        } else {
            false
        }
    }

    /// Instant-erase any whole stroke/shape touched at `(x, y)`. Returns true if anything was removed.
    pub fn erase_at(&mut self, x: f32, y: f32) -> bool {
        let radius = (self.width * 1.5).max(12.0);
        let mut removed = false;
        let mut idx = self.strokes.len();
        while idx > 0 {
            idx -= 1;
            if self.strokes[idx].tool != Tool::Eraser
                && hit_test_annotation(&self.strokes[idx], x, y, radius)
            {
                let ann = self.strokes.remove(idx);
                self.undo_ops.push(HistoryEntry::Erased(idx, ann));
                self.redo_stack.clear();
                self.redo_ops.clear();
                removed = true;
            }
        }
        removed
    }

    pub fn undo(&mut self) -> bool {
        match self.undo_ops.pop() {
            Some(HistoryEntry::Added) => {
                if let Some(s) = self.strokes.pop() {
                    self.redo_stack.push(s);
                    self.redo_ops.push(HistoryEntry::Added);
                    return true;
                }
            }
            Some(HistoryEntry::Erased(idx, ann)) => {
                let pos = idx.min(self.strokes.len());
                self.strokes.insert(pos, ann);
                self.redo_ops.push(HistoryEntry::Erased(pos, self.strokes[pos].clone()));
                return true;
            }
            None => {}
        }
        false
    }

    pub fn redo(&mut self) -> bool {
        match self.redo_ops.pop() {
            Some(HistoryEntry::Added) => {
                if let Some(s) = self.redo_stack.pop() {
                    self.strokes.push(s);
                    self.undo_ops.push(HistoryEntry::Added);
                    return true;
                }
            }
            Some(HistoryEntry::Erased(idx, _)) => {
                if idx < self.strokes.len() {
                    let ann = self.strokes.remove(idx);
                    self.undo_ops.push(HistoryEntry::Erased(idx, ann));
                    return true;
                }
            }
            None => {}
        }
        false
    }

    pub fn clear(&mut self) -> bool {
        if self.strokes.is_empty() && self.active.is_none() {
            return false;
        }
        self.strokes.clear();
        self.redo_stack.clear();
        self.undo_ops.clear();
        self.redo_ops.clear();
        self.active = None;
        true
    }

    /// Render all committed strokes into `pixmap`.
    pub fn render_committed(&self, pixmap: &mut PixmapMut<'_>) {
        for s in &self.strokes {
            draw_annotation(pixmap, s, Transform::identity());
        }
    }

    /// Render only the active in-progress stroke into `pixmap` with a translation offset.
    pub fn render_active_translated(&self, pixmap: &mut PixmapMut<'_>, dx: f32, dy: f32) {
        if let Some(active) = &self.active {
            draw_annotation(pixmap, active, Transform::from_translate(dx, dy));
        }
    }

    /// Bounding box `(x, y, w, h)` of the active stroke, padded for stroke width & arrowheads.
    pub fn active_bounds(&self, max_w: u32, max_h: u32) -> Option<(i32, i32, i32, i32)> {
        let active = self.active.as_ref()?;
        if active.points.is_empty() {
            return None;
        }
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for p in &active.points {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        let pad = (active.width * 4.0).max(40.0);
        let x0 = (min_x - pad).floor().max(0.0) as i32;
        let y0 = (min_y - pad).floor().max(0.0) as i32;
        let x1 = (max_x + pad).ceil().min(max_w as f32) as i32;
        let y1 = (max_y + pad).ceil().min(max_h as f32) as i32;
        if x1 > x0 && y1 > y0 {
            Some((x0, y0, x1 - x0, y1 - y0))
        } else {
            None
        }
    }
}

fn to_skia_color(rgba: Rgba, alpha_scale: f32) -> Color {
    let a = ((rgba[3] as f32 / 255.0) * alpha_scale).clamp(0.0, 1.0);
    Color::from_rgba(
        rgba[0] as f32 / 255.0,
        rgba[1] as f32 / 255.0,
        rgba[2] as f32 / 255.0,
        a,
    )
    .unwrap_or(Color::WHITE)
}

fn draw_annotation(pixmap: &mut PixmapMut<'_>, ann: &Annotation, transform: Transform) {
    if ann.points.is_empty() {
        return;
    }

    let mut paint = Paint::default();
    paint.anti_alias = true;

    let mut stroke_width = ann.width.max(1.0);
    match ann.tool {
        Tool::Highlighter => {
            paint.set_color(to_skia_color(ann.color, 0.35));
            stroke_width = (ann.width * 3.2).max(12.0);
        }
        Tool::Eraser => {
            paint.set_color(Color::from_rgba8(0, 0, 0, 255));
            paint.blend_mode = BlendMode::DestinationOut;
            stroke_width = (ann.width * 3.0).max(14.0);
        }
        _ => {
            paint.set_color(to_skia_color(ann.color, 1.0));
        }
    }

    let skia_stroke = SkiaStroke {
        width: stroke_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..SkiaStroke::default()
    };

    match ann.tool {
        Tool::Pen | Tool::Highlighter | Tool::Eraser => {
            if let Some(path) = build_smooth_path(&ann.points) {
                pixmap.stroke_path(&path, &paint, &skia_stroke, transform, None);
            }
        }
        Tool::Line => {
            if ann.points.len() >= 2 {
                let p0 = ann.points[0];
                let p1 = *ann.points.last().unwrap();
                let mut pb = PathBuilder::new();
                pb.move_to(p0.x, p0.y);
                pb.line_to(p1.x, p1.y);
                if let Some(path) = pb.finish() {
                    pixmap.stroke_path(&path, &paint, &skia_stroke, transform, None);
                }
            }
        }
        Tool::Arrow => {
            if ann.points.len() >= 2 {
                let p0 = ann.points[0];
                let p1 = *ann.points.last().unwrap();
                let mut pb = PathBuilder::new();
                pb.move_to(p0.x, p0.y);
                pb.line_to(p1.x, p1.y);

                let dx = p1.x - p0.x;
                let dy = p1.y - p0.y;
                let len = (dx * dx + dy * dy).sqrt();
                if len > 4.0 {
                    let angle = dy.atan2(dx);
                    let head_len = (stroke_width * 3.8).clamp(14.0, 36.0);
                    let spread = 0.48_f32;
                    let left_x = p1.x - head_len * (angle - spread).cos();
                    let left_y = p1.y - head_len * (angle - spread).sin();
                    let right_x = p1.x - head_len * (angle + spread).cos();
                    let right_y = p1.y - head_len * (angle + spread).sin();
                    pb.move_to(left_x, left_y);
                    pb.line_to(p1.x, p1.y);
                    pb.line_to(right_x, right_y);
                }

                if let Some(path) = pb.finish() {
                    pixmap.stroke_path(&path, &paint, &skia_stroke, transform, None);
                }
            }
        }
        Tool::Rect => {
            if ann.points.len() >= 2 {
                let p0 = ann.points[0];
                let p1 = *ann.points.last().unwrap();
                let x = p0.x.min(p1.x);
                let y = p0.y.min(p1.y);
                let w = (p0.x - p1.x).abs().max(1.0);
                let h = (p0.y - p1.y).abs().max(1.0);
                if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) {
                    let mut pb = PathBuilder::new();
                    pb.push_rect(rect);
                    if let Some(path) = pb.finish() {
                        pixmap.stroke_path(&path, &paint, &skia_stroke, transform, None);
                    }
                }
            }
        }
        Tool::Circle => {
            if ann.points.len() >= 2 {
                let p0 = ann.points[0];
                let p1 = *ann.points.last().unwrap();
                let x = p0.x.min(p1.x);
                let y = p0.y.min(p1.y);
                let w = (p0.x - p1.x).abs().max(1.0);
                let h = (p0.y - p1.y).abs().max(1.0);
                if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) {
                    let mut pb = PathBuilder::new();
                    pb.push_oval(rect);
                    if let Some(path) = pb.finish() {
                        pixmap.stroke_path(&path, &paint, &skia_stroke, transform, None);
                    }
                }
            }
        }
    }
}

fn build_smooth_path(points: &[Point]) -> Option<tiny_skia::Path> {
    if points.is_empty() {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(points[0].x, points[0].y);
    if points.len() == 1 {
        pb.line_to(points[0].x + 0.1, points[0].y + 0.1);
        return pb.finish();
    }
    if points.len() == 2 {
        pb.line_to(points[1].x, points[1].y);
        return pb.finish();
    }

    for i in 1..points.len() - 1 {
        let mid_x = (points[i].x + points[i + 1].x) * 0.5;
        let mid_y = (points[i].y + points[i + 1].y) * 0.5;
        pb.quad_to(points[i].x, points[i].y, mid_x, mid_y);
    }
    let last = points.last().unwrap();
    pb.line_to(last.x, last.y);
    pb.finish()
}

/// Render a solid colored dot (or eraser ring) on the overlay canvas centered at `(x, y)`
/// underneath the visible system mouse arrow cursor.
pub fn render_pointer_indicator(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    color: Rgba,
    brush_width: f32,
    tool: Tool,
    dx: f32,
    dy: f32,
) {
    let cx = x + dx;
    let cy = y + dy;
    let r = match tool {
        Tool::Highlighter => (brush_width * 1.6).max(6.0),
        Tool::Eraser => (brush_width * 1.5).max(12.0),
        _ => (brush_width * 0.5).max(2.0),
    };

    if tool == Tool::Eraser {
        // Subtle dark outer rim + bright inner ring for eraser
        if let Some(c) = PathBuilder::from_circle(cx, cy, r) {
            let mut p = Paint::default();
            p.anti_alias = true;
            p.set_color(Color::from_rgba8(20, 20, 24, 150));
            let s = SkiaStroke {
                width: 2.5,
                ..SkiaStroke::default()
            };
            pixmap.stroke_path(&c, &p, &s, Transform::identity(), None);

            p.set_color(Color::from_rgba8(255, 255, 255, 220));
            let s_in = SkiaStroke {
                width: 1.2,
                ..SkiaStroke::default()
            };
            pixmap.stroke_path(&c, &p, &s_in, Transform::identity(), None);
        }
        return;
    }

    // Subtle 0.75px contrasting rim so the exact-diameter dot stays visible on any background
    if let Some(halo) = PathBuilder::from_circle(cx, cy, r + 0.75) {
        let mut p = Paint::default();
        p.anti_alias = true;
        p.set_color(Color::from_rgba8(0, 0, 0, 100));
        pixmap.fill_path(
            &halo,
            &p,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    // Solid colored dot matching the drawn line diameter
    if let Some(dot) = PathBuilder::from_circle(cx, cy, r) {
        let mut p = Paint::default();
        p.anti_alias = true;
        p.set_color(to_skia_color(color, 0.95));
        pixmap.fill_path(
            &dot,
            &p,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// Render a smooth, uniform tapered ribbon tail behind the moving eraser pointer (no overlapping circles).
pub fn render_eraser_trail(pixmap: &mut PixmapMut<'_>, trail: &[TrailPoint], dx: f32, dy: f32) {
    if trail.len() < 2 {
        return;
    }

    let n = trail.len();
    let mut left_pts = Vec::with_capacity(n);
    let mut right_pts = Vec::with_capacity(n);

    for i in 0..n {
        let p = trail[i];
        let (tx, ty) = if i == 0 {
            (trail[1].x - p.x, trail[1].y - p.y)
        } else if i == n - 1 {
            (p.x - trail[n - 2].x, p.y - trail[n - 2].y)
        } else {
            (trail[i + 1].x - trail[i - 1].x, trail[i + 1].y - trail[i - 1].y)
        };
        let len = (tx * tx + ty * ty).sqrt().max(1e-4);
        let nx = -ty / len;
        let ny = tx / len;
        let half_w = 0.5 + p.freshness.clamp(0.0, 1.0) * 3.5;

        left_pts.push((p.x + dx + nx * half_w, p.y + dy + ny * half_w));
        right_pts.push((p.x + dx - nx * half_w, p.y + dy - ny * half_w));
    }

    let mut pb = PathBuilder::new();
    pb.move_to(left_pts[0].0, left_pts[0].1);
    for &(lx, ly) in &left_pts[1..] {
        pb.line_to(lx, ly);
    }
    // Smooth tip at the cursor end
    let last = trail[n - 1];
    pb.line_to(last.x + dx, last.y + dy);
    for &(rx, ry) in right_pts.iter().rev() {
        pb.line_to(rx, ry);
    }
    pb.close();

    if let Some(path) = pb.finish() {
        let first = trail[0];
        let head_alpha = (last.freshness.clamp(0.0, 1.0) * 185.0) as u8;
        if head_alpha < 4 {
            return;
        }
        let grad = tiny_skia::LinearGradient::new(
            tiny_skia::Point::from_xy(first.x + dx, first.y + dy),
            tiny_skia::Point::from_xy(last.x + dx, last.y + dy),
            vec![
                tiny_skia::GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 0)),
                tiny_skia::GradientStop::new(1.0, Color::from_rgba8(255, 255, 255, head_alpha)),
            ],
            tiny_skia::SpreadMode::Pad,
            Transform::identity(),
        );
        if let Some(shader) = grad {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.shader = shader;
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

/// Bounding box covering the pointer dot indicator and any active eraser trail.
pub fn indicator_bounds(
    pointer_pos: Option<(f32, f32)>,
    trail: &[TrailPoint],
    brush_width: f32,
    max_w: u32,
    max_h: u32,
) -> Option<(i32, i32, i32, i32)> {
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    let mut any = false;

    if let Some((px, py)) = pointer_pos {
        let pad = (brush_width * 1.4).max(26.0);
        min_x = min_x.min(px - pad);
        min_y = min_y.min(py - pad);
        max_x = max_x.max(px + pad);
        max_y = max_y.max(py + pad);
        any = true;
    }

    for tp in trail {
        let pad = 12.0;
        min_x = min_x.min(tp.x - pad);
        min_y = min_y.min(tp.y - pad);
        max_x = max_x.max(tp.x + pad);
        max_y = max_y.max(tp.y + pad);
        any = true;
    }

    if !any {
        return None;
    }

    let x0 = min_x.floor().max(0.0) as i32;
    let y0 = min_y.floor().max(0.0) as i32;
    let x1 = max_x.ceil().min(max_w as f32) as i32;
    let y1 = max_y.ceil().min(max_h as f32) as i32;
    if x1 > x0 && y1 > y0 {
        Some((x0, y0, x1 - x0, y1 - y0))
    } else {
        None
    }
}

struct SystemCursorImage {
    width: u32,
    height: u32,
    xhot: u32,
    yhot: u32,
    /// Premultiplied RGBA bytes
    rgba: Vec<u8>,
}

fn detect_cursor_theme_name() -> String {
    if let Ok(t) = std::env::var("XCURSOR_THEME") {
        let t = t.trim().to_string();
        if !t.is_empty() {
            return t;
        }
    }
    if let Ok(out) = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "cursor-theme"])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout)
                .trim()
                .trim_matches('\'')
                .trim_matches('"')
                .to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let kde = std::path::PathBuf::from(&home).join(".config/kdeglobals");
        if let Ok(content) = std::fs::read_to_string(kde) {
            for line in content.lines() {
                if let Some(val) = line.trim().strip_prefix("cursorTheme=") {
                    let v = val.trim().to_string();
                    if !v.is_empty() {
                        return v;
                    }
                }
            }
        }
        let default_idx = std::path::PathBuf::from(&home).join(".icons/default/index.theme");
        if let Ok(content) = std::fs::read_to_string(default_idx) {
            for line in content.lines() {
                if let Some(val) = line.trim().strip_prefix("Inherits=") {
                    let v = val.trim().to_string();
                    if !v.is_empty() {
                        return v;
                    }
                }
            }
        }
    }
    "default".to_string()
}

fn load_system_cursor() -> Option<&'static SystemCursorImage> {
    static CURSOR: OnceLock<Option<SystemCursorImage>> = OnceLock::new();
    CURSOR
        .get_or_init(|| {
            let target_size: u32 = std::env::var("XCURSOR_SIZE")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(24);
            let theme_name = detect_cursor_theme_name();
            let theme = xcursor::CursorTheme::load(&theme_name);
            let path = theme
                .load_icon("left_ptr")
                .or_else(|| theme.load_icon("default"))
                .or_else(|| {
                    xcursor::CursorTheme::load("default").load_icon("left_ptr")
                })?;
            let bytes = std::fs::read(path).ok()?;
            let images = xcursor::parser::parse_xcursor(&bytes)?;
            let best = images
                .into_iter()
                .min_by_key(|img| (img.size as i32 - target_size as i32).abs())?;

            // Convert straight RGBA -> premultiplied RGBA
            let mut rgba = best.pixels_rgba;
            for px in rgba.chunks_exact_mut(4) {
                let a = px[3] as u32;
                px[0] = ((px[0] as u32 * a) / 255) as u8;
                px[1] = ((px[1] as u32 * a) / 255) as u8;
                px[2] = ((px[2] as u32 * a) / 255) as u8;
            }
            Some(SystemCursorImage {
                width: best.width,
                height: best.height,
                xhot: best.xhot,
                yhot: best.yhot,
                rgba,
            })
        })
        .as_ref()
}

/// Render a hardware cursor (64x64) with the exact-diameter colored dot (or eraser ring)
/// centered at the hotspot AND the user's real system cursor image composited on top.
pub fn render_dot_cursor(size: u32, color: Rgba, brush_width: f32, tool: Tool) -> Pixmap {
    let mut pixmap = Pixmap::new(size, size).expect("cursor pixmap");
    let center = size as f32 / 2.0;

    // 1. Draw the under-tip dot (exact line diameter) or eraser ring centered at hotspot
    let r = match tool {
        Tool::Highlighter => (brush_width * 1.6).max(6.0),
        Tool::Eraser => (brush_width * 1.5).clamp(10.0, center - 3.0),
        _ => (brush_width * 0.5).clamp(2.5, center - 3.0),
    };

    if tool == Tool::Eraser {
        if let Some(c) = PathBuilder::from_circle(center, center, r) {
            let mut p = Paint::default();
            p.anti_alias = true;
            p.set_color(Color::from_rgba8(20, 20, 24, 160));
            let s = SkiaStroke {
                width: 2.5,
                ..SkiaStroke::default()
            };
            pixmap.stroke_path(&c, &p, &s, Transform::identity(), None);

            p.set_color(Color::from_rgba8(255, 255, 255, 225));
            let s_in = SkiaStroke {
                width: 1.2,
                ..SkiaStroke::default()
            };
            pixmap.stroke_path(&c, &p, &s_in, Transform::identity(), None);
        }
    } else {
        if let Some(halo) = PathBuilder::from_circle(center, center, r + 0.8) {
            let mut p = Paint::default();
            p.anti_alias = true;
            p.set_color(Color::from_rgba8(0, 0, 0, 110));
            pixmap.fill_path(
                &halo,
                &p,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(dot) = PathBuilder::from_circle(center, center, r) {
            let mut p = Paint::default();
            p.anti_alias = true;
            p.set_color(to_skia_color(color, 0.95));
            pixmap.fill_path(
                &dot,
                &p,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    // 2. Composite the user's real system cursor on top (aligned at hotspot)
    if let Some(sys) = load_system_cursor() {
        let ox = (size as i32 / 2) - sys.xhot as i32;
        let oy = (size as i32 / 2) - sys.yhot as i32;
        let dst = pixmap.data_mut();
        let dw = size as i32;
        let dh = size as i32;
        for sy in 0..sys.height as i32 {
            let dy = oy + sy;
            if dy < 0 || dy >= dh {
                continue;
            }
            for sx in 0..sys.width as i32 {
                let dx = ox + sx;
                if dx < 0 || dx >= dw {
                    continue;
                }
                let s_idx = ((sy as u32 * sys.width + sx as u32) * 4) as usize;
                let sa = sys.rgba[s_idx + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let d_idx = ((dy * dw + dx) * 4) as usize;
                let inv_a = 255 - sa;
                dst[d_idx] = (sys.rgba[s_idx] as u32 + (dst[d_idx] as u32 * inv_a) / 255).min(255) as u8;
                dst[d_idx + 1] =
                    (sys.rgba[s_idx + 1] as u32 + (dst[d_idx + 1] as u32 * inv_a) / 255).min(255) as u8;
                dst[d_idx + 2] =
                    (sys.rgba[s_idx + 2] as u32 + (dst[d_idx + 2] as u32 * inv_a) / 255).min(255) as u8;
                dst[d_idx + 3] = (sa + (dst[d_idx + 3] as u32 * inv_a) / 255).min(255) as u8;
            }
        }
        return pixmap;
    }

    // Fallback vector arrow if no system cursor theme is available
    let mut pb = PathBuilder::new();
    pb.move_to(center, center);
    pb.line_to(center, center + 15.5);
    pb.line_to(center + 3.8, center + 12.0);
    pb.line_to(center + 6.8, center + 17.8);
    pb.line_to(center + 9.0, center + 16.7);
    pb.line_to(center + 6.0, center + 11.0);
    pb.line_to(center + 11.0, center + 10.8);
    pb.close();

    if let Some(arrow_path) = pb.finish() {
        let mut outline = Paint::default();
        outline.anti_alias = true;
        outline.set_color(Color::from_rgba8(18, 18, 22, 240));
        let stroke = SkiaStroke {
            width: 2.0,
            line_join: LineJoin::Round,
            ..SkiaStroke::default()
        };
        pixmap.stroke_path(&arrow_path, &outline, &stroke, Transform::identity(), None);

        let mut fill = Paint::default();
        fill.anti_alias = true;
        fill.set_color(Color::from_rgba8(255, 255, 255, 250));
        pixmap.fill_path(
            &arrow_path,
            &fill,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    pixmap
}

fn hit_test_annotation(ann: &Annotation, x: f32, y: f32, radius: f32) -> bool {
    if ann.points.is_empty() {
        return false;
    }
    let tol = radius + ann.width * 0.5;
    let tol_sq = tol * tol;

    match ann.tool {
        Tool::Pen | Tool::Highlighter | Tool::Eraser => {
            if ann.points.len() == 1 {
                let p = ann.points[0];
                return (x - p.x).powi(2) + (y - p.y).powi(2) <= tol_sq;
            }
            ann.points
                .windows(2)
                .any(|w| dist_sq_to_segment(x, y, w[0].x, w[0].y, w[1].x, w[1].y) <= tol_sq)
        }
        Tool::Line | Tool::Arrow => {
            if ann.points.len() < 2 {
                return false;
            }
            let p0 = ann.points[0];
            let p1 = *ann.points.last().unwrap();
            dist_sq_to_segment(x, y, p0.x, p0.y, p1.x, p1.y) <= tol_sq
        }
        Tool::Rect => {
            if ann.points.len() < 2 {
                return false;
            }
            let p0 = ann.points[0];
            let p1 = *ann.points.last().unwrap();
            let min_x = p0.x.min(p1.x);
            let max_x = p0.x.max(p1.x);
            let min_y = p0.y.min(p1.y);
            let max_y = p0.y.max(p1.y);
            dist_sq_to_segment(x, y, min_x, min_y, max_x, min_y) <= tol_sq
                || dist_sq_to_segment(x, y, max_x, min_y, max_x, max_y) <= tol_sq
                || dist_sq_to_segment(x, y, max_x, max_y, min_x, max_y) <= tol_sq
                || dist_sq_to_segment(x, y, min_x, max_y, min_x, min_y) <= tol_sq
        }
        Tool::Circle => {
            if ann.points.len() < 2 {
                return false;
            }
            let p0 = ann.points[0];
            let p1 = *ann.points.last().unwrap();
            let cx = (p0.x + p1.x) * 0.5;
            let cy = (p0.y + p1.y) * 0.5;
            let rx = ((p0.x - p1.x).abs() * 0.5).max(1.0);
            let ry = ((p0.y - p1.y).abs() * 0.5).max(1.0);
            let nx = (x - cx) / rx;
            let ny = (y - cy) / ry;
            let d = (nx * nx + ny * ny).sqrt();
            if d < 1e-4 {
                return rx.min(ry) <= tol;
            }
            let approx_dist = (d - 1.0).abs() * rx.min(ry);
            approx_dist <= tol
        }
    }
}

fn dist_sq_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-6 {
        return (px - ax).powi(2) + (py - ay).powi(2);
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = ax + t * dx;
    let proj_y = ay + t * dy;
    (px - proj_x).powi(2) + (py - proj_y).powi(2)
}

/// Convert tiny-skia's premultiplied RGBA8888 bytes into Wayland `wl_shm` premultiplied ARGB8888 (little-endian BGRA).
pub fn rgba_to_bgra_inplace(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instant_eraser_deletes_whole_circle_and_supports_undo() {
        let mut c = CanvasState::new([233, 100, 58, 255]);
        assert_eq!(c.eraser_mode, EraserMode::Instant);

        // Draw circle 1 around (100,100)..(200,200)
        c.tool = Tool::Circle;
        c.begin_stroke(100.0, 100.0);
        c.extend_stroke(200.0, 200.0);
        c.end_stroke();

        // Draw circle 2 around (400,400)..(500,500)
        c.begin_stroke(400.0, 400.0);
        c.extend_stroke(500.0, 500.0);
        c.end_stroke();
        assert_eq!(c.strokes.len(), 2);

        // Erase touching circle 1's perimeter (150, 100)
        c.tool = Tool::Eraser;
        assert!(c.erase_at(150.0, 100.0));
        assert_eq!(c.strokes.len(), 1);

        // Moving over circle 2's perimeter (450, 400) deletes it too
        assert!(c.erase_at(450.0, 400.0));
        assert_eq!(c.strokes.len(), 0);

        // Undo restores circle 2
        assert!(c.undo());
        assert_eq!(c.strokes.len(), 1);
    }
}
