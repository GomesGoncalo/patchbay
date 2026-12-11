//! The shape of a wire in the gap between the two columns.

type Point = (f64, f64);

/// A cubic curve: start, two control points, end.
#[derive(Debug, Clone, Copy)]
pub struct Curve {
    pub points: [Point; 4],
}

impl Curve {
    /// From one column to the other, leaving and arriving horizontally.
    pub fn across(start: Point, end: Point) -> Self {
        let middle = (start.0 + end.0) / 2.0;
        Self {
            points: [start, (middle, start.1), (middle, end.1), end],
        }
    }

    /// Between two cards of the same column, reaching out to `bulge`.
    pub fn looped(start: Point, end: Point, bulge: f64) -> Self {
        Self {
            points: [start, (bulge, start.1), (bulge, end.1), end],
        }
    }

    /// The point a fraction `t` of the way along, from 0 to 1.
    pub fn point(self, t: f64) -> Point {
        let u = 1.0 - t;
        let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        weights
            .iter()
            .zip(self.points)
            .fold((0.0, 0.0), |(x, y), (w, p)| (x + w * p.0, y + w * p.1))
    }

    /// Approximate distance from a click to the wire.
    pub fn distance(self, x: f64, y: f64) -> f64 {
        (0..=100)
            .map(|i| {
                let (px, py) = self.point(f64::from(i) / 100.0);
                (px - x).hypot(py - y)
            })
            .fold(f64::INFINITY, f64::min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn across() -> Curve {
        Curve::across((0.0, 20.0), (200.0, 120.0))
    }

    #[test]
    fn starts_and_ends_at_the_ports() {
        assert_eq!(across().point(0.0), (0.0, 20.0));
        assert_eq!(across().point(1.0), (200.0, 120.0));
    }

    #[test]
    fn distance_is_small_on_the_wire_and_large_off_it() {
        assert!(across().distance(100.0, 70.0) < 1.0);
        assert!(across().distance(100.0, 0.0) > 30.0);
    }

    #[test]
    fn a_loop_bulges_into_the_gap_and_returns() {
        let looped = Curve::looped((0.0, 20.0), (0.0, 120.0), 80.0);
        assert_eq!(looped.point(1.0), (0.0, 120.0));
        let (x, y) = looped.point(0.5);
        assert!(x > 40.0 && x < 80.0, "{x}");
        assert_eq!(y, 70.0);
    }
}
