//! COLRv1 color glyphs, which Fedora's Noto Color Emoji uses and swash doesn't draw.
use cosmic_text::skrifa::color::{Brush, ColorGlyphFormat, ColorPainter, ColorStop, CompositeMode, Extend, Transform as FontTransform};
use cosmic_text::skrifa::instance::{Location, Size};
use cosmic_text::skrifa::outline::{DrawSettings, OutlinePen};
use cosmic_text::skrifa::raw::types::BoundingBox;
use cosmic_text::skrifa::{FontRef, GlyphId, MetadataProvider};
use cosmic_text::{CacheKey, FontSystem, Placement, SwashContent, SwashImage};
use swash::scale::Source;
use tiny_skia::{
    BlendMode, Color, FillRule, GradientStop, LinearGradient, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, SweepGradient, Transform,
};

pub fn image(fs: &FontSystem, key: CacheKey) -> Option<SwashImage> {
    fs.db().with_face_data(key.font_id, |data, i| draw(&FontRef::from_index(data, i).ok()?, key)).flatten()
}

fn draw(font: &FontRef, key: CacheKey) -> Option<SwashImage> {
    let glyph = font.color_glyphs().get_with_format(GlyphId::from(key.glyph_id), ColorGlyphFormat::ColrV1)?;
    let location = font.axes().location([("wght", f32::from(key.font_weight.0))]);
    let px = f32::from_bits(key.font_size_bits);
    let scale = px / f32::from(font.metrics(Size::unscaled(), &location).units_per_em.max(1));
    let shift = key.x_bin.as_float();
    // A font may leave out the clip box, so guess an area that holds any emoji.
    let area = glyph.bounding_box(&location, Size::new(px)).unwrap_or(BoundingBox { x_min: -px, y_min: -px, x_max: 2.0 * px, y_max: 2.0 * px });
    let (left, top) = ((area.x_min + shift).floor(), area.y_max.ceil());
    let (width, height) = (((area.x_max + shift).ceil() - left) as u32, (top - area.y_min.floor()) as u32);
    let mut painter =
        Painter { font, location: &location, transforms: vec![Transform::from_row(scale, 0.0, 0.0, -scale, shift - left, top)], clips: vec![], layers: vec![Pixmap::new(width, height)?] };
    glyph.paint(&location, &mut painter).ok()?;
    let data = painter.layers.swap_remove(0).take();
    Some(SwashImage { source: Source::ColorOutline(0), content: SwashContent::Color, placement: Placement { left: left as i32, top: top as i32, width, height }, data })
}

struct Painter<'a> {
    font: &'a FontRef<'a>,
    location: &'a Location,
    transforms: Vec<Transform>,
    /// `None` starts a layer, which is clipped only when it merges: clipping its fills too would fade the edges twice.
    clips: Vec<Option<Mask>>,
    layers: Vec<Pixmap>,
}

impl Painter<'_> {
    fn transform(&self) -> Transform {
        self.transforms.last().copied().unwrap_or_default()
    }

    fn outline(&self, glyph: GlyphId) -> Option<Path> {
        let mut pen = Pen(PathBuilder::new());
        self.font.outline_glyphs().get(glyph)?.draw(DrawSettings::unhinted(Size::unscaled(), self.location), &mut pen).ok()?;
        pen.0.finish()?.transform(self.transform())
    }

    fn clip(&mut self, path: Option<&Path>) {
        let size = &self.layers[0];
        let Some(mut mask) = Mask::new(size.width(), size.height()) else { return };
        if let Some(path) = path {
            match self.clips.last() {
                Some(Some(under)) => {
                    mask = under.clone();
                    mask.intersect_path(path, FillRule::Winding, true, Transform::identity());
                }
                _ => mask.fill_path(path, FillRule::Winding, true, Transform::identity()),
            }
        }
        self.clips.push(Some(mask));
    }

    fn paint(&mut self, path: &Path, brush: &Brush) {
        let Some(shader) = self.shader(brush) else { return };
        let paint = Paint { shader, ..Paint::default() };
        if let Some(layer) = self.layers.last_mut() {
            layer.fill_path(path, &paint, FillRule::Winding, Transform::identity(), self.clips.last().and_then(Option::as_ref));
        }
    }

    fn color(&self, index: u16, alpha: f32) -> Color {
        let palettes = self.font.color_palettes();
        let color = palettes.get(0).and_then(|p| p.colors().get(usize::from(index)).copied());
        let mut color = color.map_or(Color::BLACK, |c| Color::from_rgba8(c.red, c.green, c.blue, c.alpha));
        color.apply_opacity(alpha);
        color
    }

    fn shader(&self, brush: &Brush) -> Option<Shader<'static>> {
        let stops = |stops: &[ColorStop]| stops.iter().map(|s| GradientStop::new(s.offset, self.color(s.palette_index, s.alpha))).collect();
        let t = self.transform();
        match *brush {
            Brush::Solid { palette_index, alpha } => Some(Shader::SolidColor(self.color(palette_index, alpha))),
            Brush::LinearGradient { p0, p1, color_stops, extend } => LinearGradient::new(Point::from_xy(p0.x, p0.y), Point::from_xy(p1.x, p1.y), stops(color_stops), spread(extend), t),
            Brush::RadialGradient { c0, r0, c1, r1, color_stops, extend } => RadialGradient::new(Point::from_xy(c0.x, c0.y), r0, Point::from_xy(c1.x, c1.y), r1, stops(color_stops), spread(extend), t),
            Brush::SweepGradient { c0, start_angle, end_angle, color_stops, extend } => {
                // skrifa's angles run clockwise, but the y axis here points up, so flip it around the center.
                let t = t.pre_concat(Transform::from_row(1.0, 0.0, 0.0, -1.0, 0.0, 2.0 * c0.y));
                SweepGradient::new(Point::from_xy(c0.x, c0.y), start_angle, end_angle, stops(color_stops), spread(extend), t)
            }
        }
    }
}

impl ColorPainter for Painter<'_> {
    fn push_transform(&mut self, t: FontTransform) {
        self.transforms.push(self.transform().pre_concat(Transform::from_row(t.xx, t.yx, t.xy, t.yy, t.dx, t.dy)));
    }

    fn pop_transform(&mut self) {
        self.transforms.pop();
    }

    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        let path = self.outline(glyph);
        self.clip(path.as_ref());
    }

    fn push_clip_box(&mut self, b: BoundingBox<f32>) {
        let path = Rect::from_ltrb(b.x_min, b.y_min, b.x_max, b.y_max).and_then(|r| PathBuilder::from_rect(r).transform(self.transform()));
        self.clip(path.as_ref());
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let size = &self.layers[0];
        if let Some(all) = Rect::from_xywh(0.0, 0.0, size.width() as f32, size.height() as f32) {
            self.paint(&PathBuilder::from_rect(all), &brush);
        }
    }

    fn fill_glyph(&mut self, glyph: GlyphId, brush_transform: Option<FontTransform>, brush: Brush<'_>) {
        let Some(path) = self.outline(glyph) else { return };
        self.push_transform(brush_transform.unwrap_or_default());
        self.paint(&path, &brush);
        self.pop_transform();
    }

    fn push_layer(&mut self, _: CompositeMode) {
        let size = &self.layers[0];
        self.layers.extend(Pixmap::new(size.width(), size.height()));
        self.clips.push(None);
    }

    fn pop_layer_with_mode(&mut self, mode: CompositeMode) {
        self.clips.pop();
        let Some(top) = self.layers.pop() else { return };
        if let Some(under) = self.layers.last_mut() {
            under.draw_pixmap(0, 0, top.as_ref(), &PixmapPaint { blend_mode: blend(mode), ..PixmapPaint::default() }, Transform::identity(), self.clips.last().and_then(Option::as_ref));
        }
    }
}

struct Pen(PathBuilder);

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to(cx, cy, x, y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.cubic_to(ax, ay, bx, by, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

fn spread(extend: Extend) -> SpreadMode {
    match extend {
        Extend::Repeat => SpreadMode::Repeat,
        Extend::Reflect => SpreadMode::Reflect,
        _ => SpreadMode::Pad,
    }
}

fn blend(mode: CompositeMode) -> BlendMode {
    match mode {
        CompositeMode::Clear => BlendMode::Clear,
        CompositeMode::Src => BlendMode::Source,
        CompositeMode::Dest => BlendMode::Destination,
        CompositeMode::DestOver => BlendMode::DestinationOver,
        CompositeMode::SrcIn => BlendMode::SourceIn,
        CompositeMode::DestIn => BlendMode::DestinationIn,
        CompositeMode::SrcOut => BlendMode::SourceOut,
        CompositeMode::DestOut => BlendMode::DestinationOut,
        CompositeMode::SrcAtop => BlendMode::SourceAtop,
        CompositeMode::DestAtop => BlendMode::DestinationAtop,
        CompositeMode::Xor => BlendMode::Xor,
        CompositeMode::Plus => BlendMode::Plus,
        CompositeMode::Screen => BlendMode::Screen,
        CompositeMode::Overlay => BlendMode::Overlay,
        CompositeMode::Darken => BlendMode::Darken,
        CompositeMode::Lighten => BlendMode::Lighten,
        CompositeMode::ColorDodge => BlendMode::ColorDodge,
        CompositeMode::ColorBurn => BlendMode::ColorBurn,
        CompositeMode::HardLight => BlendMode::HardLight,
        CompositeMode::SoftLight => BlendMode::SoftLight,
        CompositeMode::Difference => BlendMode::Difference,
        CompositeMode::Exclusion => BlendMode::Exclusion,
        CompositeMode::Multiply => BlendMode::Multiply,
        CompositeMode::HslHue => BlendMode::Hue,
        CompositeMode::HslSaturation => BlendMode::Saturation,
        CompositeMode::HslColor => BlendMode::Color,
        CompositeMode::HslLuminosity => BlendMode::Luminosity,
        _ => BlendMode::SourceOver,
    }
}
