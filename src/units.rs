//! What one unit in the scene is, for printing. The model's points are just numbers; the unit says what a 1 means (a millimetre,
//! a centimetre, a metre or an inch), so the size shown, the figures beside the model and the files made for a printer all agree on how
//! big the model really is. Nothing here touches the window or the card.
//!
//! The unit never changes the clay: switching from millimetres to centimetres leaves every point where it was and changes what the
//! readout calls it, so a model 40 across reads 40 mm, then 40 cm. To make it a different size, use **Set size**.

use glam::{Affine3A, Vec3};

/// What one scene unit is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Unit {
    #[default]
    Mm,
    Cm,
    M,
    In,
}

impl Unit {
    pub const ALL: [Unit; 4] = [Unit::Mm, Unit::Cm, Unit::M, Unit::In];

    pub fn name(self) -> &'static str {
        match self {
            Unit::Mm => "Millimetres",
            Unit::Cm => "Centimetres",
            Unit::M => "Metres",
            Unit::In => "Inches",
        }
    }

    /// The short form that follows a number.
    pub fn short(self) -> &'static str {
        match self {
            Unit::Mm => "mm",
            Unit::Cm => "cm",
            Unit::M => "m",
            Unit::In => "in",
        }
    }

    /// How many millimetres one of these is.
    pub fn mm(self) -> f32 {
        match self {
            Unit::Mm => 1.0,
            Unit::Cm => 10.0,
            Unit::M => 1000.0,
            Unit::In => 25.4,
        }
    }

    /// The word a 3MF file's model gives its unit (`unit="millimeter"`).
    pub fn threemf(self) -> &'static str {
        match self {
            Unit::Mm => "millimeter",
            Unit::Cm => "centimeter",
            Unit::M => "meter",
            Unit::In => "inch",
        }
    }

    /// The name the project keeps it under.
    pub fn slug(self) -> &'static str {
        self.short()
    }

    pub fn from_slug(s: &str) -> Option<Unit> {
        Unit::ALL.into_iter().find(|u| u.slug() == s)
    }

    /// `v` of this unit, in `other`.
    pub fn to(self, other: Unit, v: f32) -> f32 {
        v * self.mm() / other.mm()
    }
}

/// A length with its unit, to the figures that matter: "71.2 mm", "0.0712 m", "2.80 in".
pub fn length(unit: Unit, v: f32) -> String {
    format!("{} {}", number(v), unit.short())
}

/// A number with about three figures that matter, however big or small.
pub fn number(v: f32) -> String {
    let a = v.abs();
    let decimals = if a >= 10.0 {
        1
    } else if a >= 1.0 {
        2
    } else if a >= 0.1 {
        3
    } else {
        4
    };
    format!("{:.*}", decimals, v)
}

/// The box's sides as the readout says them: width (across the screen, x), depth (into it, z) and height (up, y).
pub fn readout(unit: Unit, size: Vec3) -> String {
    format!("{} \u{d7} {} \u{d7} {} {}", number(size.x), number(size.z), number(size.y), unit.short())
}

/// Which side of the box a typed size is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Side {
    #[default]
    Height,
    Width,
    Depth,
    /// Whichever of the three is longest.
    Longest,
}

impl Side {
    pub const ALL: [Side; 4] = [Side::Height, Side::Width, Side::Depth, Side::Longest];

    pub fn name(self) -> &'static str {
        match self {
            Side::Height => "Height",
            Side::Width => "Width",
            Side::Depth => "Depth",
            Side::Longest => "Longest side",
        }
    }

    /// How long that side is, for a box of this `size`.
    pub fn of(self, size: Vec3) -> f32 {
        match self {
            Side::Height => size.y,
            Side::Width => size.x,
            Side::Depth => size.z,
            Side::Longest => size.max_element(),
        }
    }
}

/// How much to scale the model by so `side` comes to `wanted`, or `None` when that can't be done (the side has no length, or the
/// answer isn't a sensible number).
pub fn scale_for(size: Vec3, side: Side, wanted: f32) -> Option<f32> {
    let now = side.of(size);
    if now < 1e-9 || !wanted.is_finite() || wanted <= 0.0 {
        return None;
    }
    let k = wanted / now;
    (1e-4..=1e5).contains(&k).then_some(k)
}

/// The placement after scaling by `k` about `pivot` (a point in the scene), which stays where it is.
pub fn scaled_about(m: Affine3A, pivot: Vec3, k: f32) -> Affine3A {
    Affine3A::from_translation(pivot) * Affine3A::from_scale(Vec3::splat(k)) * Affine3A::from_translation(-pivot) * m
}

/// A typed length: a number, or a number and a unit ("28", "28 mm", "1.8m", "2 in"). A bare number is in `default`; the answer is in `into`.
pub fn parse(text: &str, default: Unit, into: Unit) -> Option<f32> {
    let t = text.trim().replace(',', ".");
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+')).unwrap_or(t.len());
    let (num, word) = t.split_at(split);
    let v: f32 = num.trim().parse().ok().filter(|v: &f32| v.is_finite())?;
    let word = word.trim().to_ascii_lowercase();
    let unit = match word.as_str() {
        "" => default,
        "mm" | "millimetre" | "millimetres" | "millimeter" | "millimeters" => Unit::Mm,
        "cm" | "centimetre" | "centimetres" | "centimeter" | "centimeters" => Unit::Cm,
        "m" | "metre" | "metres" | "meter" | "meters" => Unit::M,
        "in" | "inch" | "inches" | "\"" => Unit::In,
        _ => return None,
    };
    Some(unit.to(into, v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unit_converts_to_the_others_exactly_enough() {
        assert_eq!(Unit::Cm.to(Unit::Mm, 4.0), 40.0);
        assert!((Unit::In.to(Unit::Mm, 1.0) - 25.4).abs() < 1e-5);
        assert!((Unit::M.to(Unit::Cm, 1.8) - 180.0).abs() < 1e-3);
        for u in Unit::ALL {
            assert_eq!(Unit::from_slug(u.slug()), Some(u));
            assert!((u.to(Unit::Mm, 1.0) - u.mm()).abs() < 1e-6);
        }
    }

    #[test]
    fn the_readout_goes_width_depth_height_and_trims_to_the_figures_that_matter() {
        assert_eq!(readout(Unit::Mm, Vec3::new(42.0, 71.23, 30.49)), "42.0 \u{d7} 30.5 \u{d7} 71.2 mm");
        assert_eq!(length(Unit::M, 0.0712), "0.0712 m");
        assert_eq!(length(Unit::In, 2.8), "2.80 in");
        assert_eq!(length(Unit::Mm, 1234.56), "1234.6 mm");
    }

    #[test]
    fn a_typed_size_finds_the_scale_that_gives_it() {
        let size = Vec3::new(20.0, 40.0, 10.0);
        assert_eq!(scale_for(size, Side::Height, 80.0), Some(2.0));
        assert_eq!(scale_for(size, Side::Width, 10.0), Some(0.5));
        assert_eq!(scale_for(size, Side::Longest, 20.0), Some(0.5));
        assert_eq!(scale_for(size, Side::Depth, 0.0), None);
        assert_eq!(scale_for(size, Side::Depth, f32::NAN), None);
        assert_eq!(scale_for(Vec3::ZERO, Side::Height, 5.0), None);
        // Not a size that would throw the model out of any range the scene can hold.
        assert_eq!(scale_for(size, Side::Height, 40.0e9), None);
    }

    #[test]
    fn scaling_about_a_pivot_keeps_the_pivot_still() {
        let m = Affine3A::from_translation(Vec3::new(3.0, 0.0, 1.0));
        let pivot = Vec3::new(5.0, 2.0, 1.0);
        let scaled = scaled_about(m, pivot, 2.0);
        let before = m.transform_point3(Vec3::ZERO);
        // A point that stood on the pivot is still on it, and a point 1 away is now 2 away.
        let origin = Vec3::from(m.translation);
        let on = scaled.transform_point3(pivot - origin);
        assert!((on - pivot).length() < 1e-5, "{on}");
        let away = scaled.transform_point3(Vec3::X + (pivot - origin));
        assert!(((away - pivot).length() - 2.0).abs() < 1e-5);
        assert!(before != scaled.transform_point3(Vec3::ZERO));
    }

    #[test]
    fn a_typed_length_takes_a_unit_or_the_one_in_use() {
        assert_eq!(parse("28", Unit::Mm, Unit::Mm), Some(28.0));
        assert_eq!(parse(" 2.8 cm ", Unit::Mm, Unit::Mm), Some(28.0));
        assert_eq!(parse("1,8m", Unit::Mm, Unit::Mm), Some(1800.0));
        assert!((parse("1 in", Unit::Mm, Unit::Cm).unwrap() - 2.54).abs() < 1e-5);
        assert_eq!(parse("12", Unit::Cm, Unit::Mm), Some(120.0));
        assert_eq!(parse("tall", Unit::Mm, Unit::Mm), None);
        assert_eq!(parse("5 furlongs", Unit::Mm, Unit::Mm), None);
        assert_eq!(parse("", Unit::Mm, Unit::Mm), None);
    }
}
