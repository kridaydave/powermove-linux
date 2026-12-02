use serde_json::Value;

/// The prepared contours of a morph key thumbnail. Control points contribute
/// to its fitting box so a wide cubic stays inside the tile at either end.
#[derive(Clone, Debug)]
pub(crate) struct Thumbnail {
    contours: Vec<(bool, Vec<[f32; 6]>)>,
    min: [f32; 2],
    max: [f32; 2],
}

impl Thumbnail {
    pub(crate) fn read(value: &Value) -> Option<Self> {
        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        let contours: Vec<_> = value
            .as_array()?
            .iter()
            .filter_map(|contour| {
                let points: Vec<_> = contour["points"]
                    .as_array()?
                    .iter()
                    .filter_map(|point| {
                        let mut fields = point
                            .as_array()?
                            .iter()
                            .map(|v| v.as_f64().map(|v| v as f32));
                        let p = [
                            fields.next()??,
                            fields.next()??,
                            fields.next()??,
                            fields.next()??,
                            fields.next()??,
                            fields.next()??,
                        ];
                        p.iter().all(|v| v.is_finite()).then_some(p)
                    })
                    .collect();
                for &[x, y, ix, iy, ox, oy] in &points {
                    for point in [[x, y], [x + ix, y + iy], [x + ox, y + oy]] {
                        for axis in 0..2 {
                            min[axis] = min[axis].min(point[axis]);
                            max[axis] = max[axis].max(point[axis]);
                        }
                    }
                }
                (!points.is_empty()).then_some((contour["closed"] == true, points))
            })
            .collect();
        (!contours.is_empty()).then_some(Self { contours, min, max })
    }

    pub(crate) fn element(
        self: std::sync::Arc<Self>,
        tokens: &pm_design::Tokens,
    ) -> gpui::AnyElement {
        use gpui::{prelude::*, *};
        let ink = rgb(tokens.colors.secondary);
        let stroke = px(tokens.metrics.border);
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let size = [f32::from(bounds.size.width), f32::from(bounds.size.height)];
                let extent = [
                    (self.max[0] - self.min[0]).max(1.),
                    (self.max[1] - self.min[1]).max(1.),
                ];
                let inset = 2. * f32::from(stroke);
                let scale = ((size[0] - inset) / extent[0])
                    .min((size[1] - inset) / extent[1])
                    .max(0.);
                let at = |x, y| {
                    bounds.origin
                        + point(
                            px((x - self.min[0]) * scale + (size[0] - extent[0] * scale) / 2.),
                            px((y - self.min[1]) * scale + (size[1] - extent[1] * scale) / 2.),
                        )
                };
                let mut path = PathBuilder::stroke(stroke);
                for (closed, points) in &self.contours {
                    let first = points[0];
                    path.move_to(at(first[0], first[1]));
                    for index in 0..points.len().saturating_sub(usize::from(!closed)) {
                        let a = points[index];
                        let b = points[(index + 1) % points.len()];
                        path.cubic_bezier_to(
                            at(b[0], b[1]),
                            at(a[0] + a[4], a[1] + a[5]),
                            at(b[0] + b[2], b[1] + b[3]),
                        );
                    }
                    if *closed {
                        path.close();
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, ink);
                }
            },
        )
        .size_full()
        .into_any_element()
    }
}
