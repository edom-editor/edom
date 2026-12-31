//! Drawings the stylesheet cannot make from boxes: vector shapes painted in an element's
//! text colour, scaled into its content box. An element named for one (`agda-logo`) gets a
//! box whose content is the drawing.

use vello::kurbo::{Affine, BezPath, Cap, Circle, Join, Rect, Stroke};
use vello::peniko::{Color, Fill};
use vello::Scene;

/// A drawing an element can stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Drawing {
    /// Agda's logo, the hen: its strokes and eyes from `doc/user-manual/agda.svg` of the
    /// Agda repository (its `logo` group, 1200 by 1000 units, strokes 36 wide).
    AgdaLogo,
}

/// The strokes of Agda's hen: wing, tail, head and body, in the logo's units.
const AGDA_STROKES: &str = "M1000,0 L600,400 M1200,100 L1000,300 M1200,0 L1000,200 \
    M500,0 L300,200 M600,0 L400,200 \
    M400,0 L0,400 L200,400 L200,600 C200,820 380,1000 600,1000 \
    C820,1000 1000,820 1000,600 L1000,400 L1200,200";

/// The eyes of Agda's hen: centres in the logo's units.
const AGDA_EYES: [(f64, f64); 2] = [(240.0, 270.0), (340.0, 270.0)];

impl Drawing {
    /// The drawing an element named `name` stands for.
    pub(crate) fn of_element(name: &str) -> Option<Drawing> {
        match name {
            "agda-logo" => Some(Drawing::AgdaLogo),
            _ => None,
        }
    }

    /// Paint the drawing in `color`, as large as fits in `area` and centred in it.
    pub(crate) fn paint(self, area: Rect, color: Color, scene: &mut Scene) {
        match self {
            Drawing::AgdaLogo => paint_agda_logo(area, color, scene),
        }
    }
}

fn paint_agda_logo(area: Rect, color: Color, scene: &mut Scene) {
    let (w, h) = (area.width(), area.height());
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    // The logo is 1200 by 1000 with its strokes inside a margin of half their width; at the
    // size of an icon its 36-unit strokes would be thinner than a pixel, so they are drawn
    // at least a sixteenth of the height, the margin grown to match.
    let margin_units = 40.0;
    let scale = (w / (1200.0 + 2.0 * margin_units)).min(h / (1000.0 + 2.0 * margin_units));
    let drawn = (1200.0 * scale, 1000.0 * scale);
    let origin = (area.x0 + (w - drawn.0) / 2.0, area.y0 + (h - drawn.1) / 2.0);
    let transform = Affine::translate(origin) * Affine::scale(scale);
    let width = (36.0 * scale).max(drawn.1 / 16.0);
    let stroke = Stroke::new(width)
        .with_caps(Cap::Round)
        .with_join(Join::Round);
    let path = BezPath::from_svg(AGDA_STROKES).expect("the logo's path");
    scene.stroke(&stroke, Affine::IDENTITY, color, None, &(transform * path));
    let radius = (27.0 * scale).max(width * 0.9);
    for (x, y) in AGDA_EYES {
        let centre = transform * vello::kurbo::Point::new(x, y);
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            color,
            None,
            &Circle::new(centre, radius),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The logo's strokes parse, and it paints at an icon's size and at none.
    #[test]
    fn agda_logo_paints_at_any_size() {
        assert_eq!(Drawing::of_element("agda-logo"), Some(Drawing::AgdaLogo));
        assert_eq!(Drawing::of_element("icon"), None);
        assert!(BezPath::from_svg(AGDA_STROKES).is_ok());
        let mut scene = Scene::new();
        for area in [
            Rect::new(0.0, 0.0, 38.0, 40.0),
            Rect::new(5.0, 5.0, 5.0, 5.0),
        ] {
            Drawing::AgdaLogo.paint(area, Color::WHITE, &mut scene);
        }
    }
}
