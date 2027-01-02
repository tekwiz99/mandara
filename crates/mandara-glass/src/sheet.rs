//! Glass the size of its parent.

use gpui::{App, Bounds, ContentMask, Corners, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, Pixels, Point, Position, Style, Window, px, relative};

use crate::material::{self, Optics};

/// See [`sheet`].
#[derive(Copy, Clone)]
pub struct Sheet {
    corners: Option<Corners<Pixels>>,
    tint: Option<Hsla>,
    optics: Optics,
    hovered: bool,
    clipped: bool,
}

/// Lights the rim of something already painted at `bounds`, for controls that
/// lay themselves out.
pub fn light_at(window: &mut Window, bounds: Bounds<Pixels>, radius: Pixels) {
    material::paint(window, bounds, Corners::all(radius), gpui::transparent_black(), Optics::Light(1.0));
}

/// Glass filling its parent, which is `relative` and adds it before its
/// label. Rounded as a capsule; lights its rim over the parent's own colour.
pub const fn sheet() -> Sheet {
    Sheet { corners: None, tint: None, optics: Optics::Light(1.0), hovered: false, clipped: false }
}

impl Sheet {
    /// With these corners.
    pub fn corners(mut self, corners: impl Into<Corners<Pixels>>) -> Self {
        self.corners = Some(corners.into());
        self
    }

    /// In the corners its parent, which clips to them, has by the time it is
    /// painted; [`Self::corners`] where it does not.
    pub fn clipped(mut self) -> Self {
        self.clipped = true;
        self
    }

    /// Lit `share` as strongly, for large pieces.
    pub fn faint(mut self, share: f32) -> Self {
        self.optics = Optics::Light(share);
        self
    }

    /// In this colour over what is under it, instead of the material's milk.
    pub fn tint(mut self, tint: Hsla) -> Self {
        self.tint = Some(tint);
        self
    }

    /// Bending what is under it: for glass over pictures, text or edges. On
    /// a plain surface nothing would show of it.
    pub fn bends(mut self, bends: bool) -> Self {
        self.optics = if bends { Optics::Bends } else { Optics::Light(1.0) };
        self
    }

    /// Lying over writing: it bends and frosts what is under it.
    pub fn floats(mut self) -> Self {
        self.optics = Optics::Floats;
        self
    }

    /// Only there while the pointer is on it. Its parent has a hover style of
    /// its own, which draws both again as the pointer comes and goes.
    pub fn hovered(mut self) -> Self {
        self.hovered = true;
        self
    }
}

/// Corners of a mask and of what fills its owner are the same within this.
const SAME_CORNER_PX: f32 = 0.75;

/// The corners of the container filled by `bounds` that clips to `mask`. One
/// that lies outside of a list's view has none there: it has the largest of
/// the others'. A mask with square ones is a list's, which starts or ends with
/// this.
fn corners_of(mask: &ContentMask<Pixels>, bounds: Bounds<Pixels>, own: Corners<Pixels>) -> Corners<Pixels> {
    let radius = |corner: fn(&Bounds<Pixels>) -> Point<Pixels>, radius: Pixels| {
        let by = corner(&mask.bounds) - corner(&bounds);
        (by.x.abs() <= px(SAME_CORNER_PX) && by.y.abs() <= px(SAME_CORNER_PX)).then_some(radius)
    };
    let known = [
        radius(|b| b.origin, mask.corner_radii.top_left),
        radius(|b| b.top_right(), mask.corner_radii.top_right),
        radius(|b| b.bottom_right(), mask.corner_radii.bottom_right),
        radius(|b| b.bottom_left(), mask.corner_radii.bottom_left),
    ];
    let Some(largest) = known.iter().flatten().copied().reduce(Pixels::max).filter(|largest| *largest > px(0.0)) else { return own };
    let [top_left, top_right, bottom_right, bottom_left] = known.map(|r| r.unwrap_or(largest));
    Corners { top_left, top_right, bottom_right, bottom_left }
}

impl IntoElement for Sheet {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

/// The style of an element as large as its parent, out of its layout.
pub(crate) fn filling() -> Style {
    let mut style = Style { position: Position::Absolute, ..Style::default() };
    style.inset.top = px(0.0).into();
    style.inset.left = px(0.0).into();
    style.size.width = relative(1.0).into();
    style.size.height = relative(1.0).into();
    style
}

impl Element for Sheet {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (window.request_layout(filling(), [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, _: &mut App) -> Option<Hitbox> {
        self.hovered.then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal))
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), hitbox: &mut Option<Hitbox>, window: &mut Window, _: &mut App) {
        if hitbox.as_ref().is_some_and(|hitbox| !hitbox.is_hovered(window)) {
            return;
        }
        let corners = self.corners.unwrap_or_else(|| Corners::all(bounds.size.width.min(bounds.size.height) / 2.0));
        let corners = if self.clipped { corners_of(&window.content_mask(), bounds, corners) } else { corners };
        let tint = self.tint.unwrap_or_else(|| material::milk(1.0));
        material::paint(window, bounds, corners, tint, self.optics);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn a_clipped_sheet_takes_the_corners_of_its_container() {
        let card = Bounds::new(point(px(10.0), px(20.0)), size(px(200.0), px(80.0)));
        let own = Corners::all(px(4.0));
        let round = ContentMask { bounds: card, corner_radii: Corners::all(px(14.0)) };
        assert_eq!(corners_of(&round, card, own), Corners::all(px(14.0)));
        // Scrolled half out of its list: the corners still seen tell.
        let list = ContentMask::rect(Bounds::new(point(px(0.0), px(40.0)), size(px(300.0), px(300.0))));
        assert_eq!(corners_of(&round.intersect(&list), card, own), Corners::all(px(14.0)));
        // At the start of a list just as tall, it meets the list's square corners.
        let row = ContentMask::rect(Bounds::new(card.origin, size(px(600.0), px(80.0))));
        assert_eq!(corners_of(&row, card, own), own);
        // The mask of something around it says nothing.
        let around = ContentMask { bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(300.0), px(300.0))), corner_radii: Corners::all(px(30.0)) };
        assert_eq!(corners_of(&around, card, own), own);
    }
}
