//! Brush size on the screen or in the world. On the screen (the default) the ring stays the same
//! number of points across as you zoom, so zooming in gives finer detail. In the world the ring
//! stays the same size on the clay, so zooming in makes it bigger on the screen and a flat plate
//! or a row of rivets keeps one width however close you look.
//!
//! One number holds the size whichever way it's kept: points in the first, model units in the
//! second (millimetres when the model has units). Everything that needs a size in the world or on
//! the screen asks here, with how many world units one point is worth at the clay in question.

/// The range on the screen, in points: what the slider, the brackets and the Q drag all keep to.
pub const SCREEN: (f32, f32) = (4.0, 400.0);

/// The range in the world, in model units, scaled to the model's reach (half its diagonal): from a
/// sliver, about a hundredth of a ball's width, to bigger than the model.
pub fn world_range(reach: f32) -> (f32, f32) {
    let reach = reach.max(1e-6);
    (reach / 250.0, reach * 1.2)
}

/// The range for the way the size is kept.
pub fn range(world: bool, reach: f32) -> (f32, f32) {
    if world { world_range(reach) } else { SCREEN }
}

/// How many points across the ring is on the screen, where one point is worth `per_point` world units.
pub fn ring_points(world: bool, size: f32, per_point: f32) -> f32 {
    if world { size / per_point.max(1e-9) } else { size }
}

/// How big the brush is on the clay, in world units, where one point is worth `per_point` of them.
pub fn world_radius(world: bool, size: f32, per_point: f32) -> f32 {
    if world { size } else { size * per_point }
}

/// The size to hold after switching to `to_world` (or back), so the ring stays the same on the
/// screen at the clay where one point is worth `per_point` units. Kept inside the new range, which
/// is the one place the ring can change.
pub fn convert(to_world: bool, size: f32, per_point: f32, reach: f32) -> f32 {
    let now = if to_world { size * per_point } else { size / per_point.max(1e-9) };
    let (lo, hi) = range(to_world, reach);
    now.clamp(lo, hi)
}

/// The size as it's shown beside the ring and in tips: points, or units in the world.
pub fn label(world: bool, size: f32) -> String {
    if world { format!("{} units", short(size)) } else { format!("{:.0} px", size) }
}

/// A number with three figures that matter, however big or small.
fn short(v: f32) -> String {
    let decimals = if v >= 100.0 { 0 } else if v >= 10.0 { 1 } else if v >= 1.0 { 2 } else if v >= 0.1 { 3 } else { 4 };
    format!("{:.*}", decimals, v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_the_screen_the_ring_is_the_size_and_in_the_world_it_follows_the_zoom() {
        // Screen: 60 points whatever one point is worth, and it grows on the clay as you pull back.
        assert_eq!(ring_points(false, 60.0, 0.002), 60.0);
        assert_eq!(ring_points(false, 60.0, 0.02), 60.0);
        assert!((world_radius(false, 60.0, 0.002) - 0.12).abs() < 1e-6);
        assert!((world_radius(false, 60.0, 0.02) - 1.2).abs() < 1e-6);
        // World: 0.3 units whatever the zoom, and it grows on the screen as you come close.
        assert_eq!(world_radius(true, 0.3, 0.002), 0.3);
        assert_eq!(world_radius(true, 0.3, 0.02), 0.3);
        assert!((ring_points(true, 0.3, 0.02) - 15.0).abs() < 1e-4);
        assert!((ring_points(true, 0.3, 0.002) - 150.0).abs() < 1e-3);
    }

    #[test]
    fn switching_keeps_the_ring_the_same_on_the_screen_and_on_the_clay() {
        let (per_point, reach) = (0.004, 1.0);
        let units = convert(true, 60.0, per_point, reach);
        assert!((units - 0.24).abs() < 1e-6);
        // The ring on the screen and the bite on the clay are what they were.
        assert!((ring_points(true, units, per_point) - 60.0).abs() < 1e-3);
        assert!((world_radius(true, units, per_point) - world_radius(false, 60.0, per_point)).abs() < 1e-6);
        // And back again.
        let back = convert(false, units, per_point, reach);
        assert!((back - 60.0).abs() < 1e-3);
    }

    #[test]
    fn a_round_trip_loses_nothing_inside_the_range() {
        for &size in &[4.0f32, 12.5, 60.0, 250.0, 400.0] {
            for &per_point in &[0.0008f32, 0.004, 0.03] {
                let reach = 1.0;
                let units = convert(true, size, per_point, reach);
                let (lo, hi) = world_range(reach);
                if units > lo && units < hi {
                    assert!((convert(false, units, per_point, reach) - size).abs() < size * 1e-4);
                }
            }
        }
    }

    #[test]
    fn a_switch_that_would_leave_the_range_comes_to_its_edge() {
        let reach = 1.0;
        let (lo, hi) = world_range(reach);
        // Zoomed far out a point is worth a lot, so 400 points is bigger than the model allows.
        assert_eq!(convert(true, 400.0, 0.5, reach), hi);
        // Zoomed right in, 4 points is a sliver finer than the world range goes.
        assert_eq!(convert(true, 4.0, 1e-5, reach), lo);
        // From the world to the screen, the same: never outside 4 to 400.
        assert_eq!(convert(false, 1.0, 0.0001, reach), SCREEN.1);
        assert_eq!(convert(false, 0.0001, 0.5, reach), SCREEN.0);
    }

    #[test]
    fn the_world_range_follows_the_model() {
        let (a, b) = world_range(1.0);
        let (c, d) = world_range(20.0);
        assert!((c / a - 20.0).abs() < 1e-3 && (d / b - 20.0).abs() < 1e-3);
        assert!(a < b);
        assert_eq!(range(false, 20.0), SCREEN);
        assert_eq!(range(true, 20.0), (c, d));
        // An empty model doesn't make an empty range.
        let (lo, hi) = world_range(0.0);
        assert!(lo > 0.0 && hi > lo);
    }

    #[test]
    fn the_label_says_points_or_units() {
        assert_eq!(label(false, 60.4), "60 px");
        assert_eq!(label(true, 0.2345), "0.235 units");
        assert_eq!(label(true, 12.34), "12.3 units");
        assert_eq!(label(true, 0.0123), "0.0123 units");
    }
}
