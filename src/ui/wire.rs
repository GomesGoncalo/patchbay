//! The shape of a wire across the gap between the two columns.

/// A cubic curve from `(0, left_y)` to `(width, right_y)`.
#[derive(Debug, Clone, Copy)]
pub struct Curve {
    pub width: f64,
    pub left_y: f64,
    pub right_y: f64,
}

impl Curve {
    /// The point a fraction `t` of the way along, from 0 to 1.
    pub fn point(self, t: f64) -> (f64, f64) {
        // Control points at half width give horizontal ends.
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        (
            (b + c) * self.width / 2.0 + d * self.width,
            (a + b) * self.left_y + (c + d) * self.right_y,
        )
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

    const CURVE: Curve = Curve {
        width: 200.0,
        left_y: 20.0,
        right_y: 120.0,
    };

    #[test]
    fn starts_and_ends_at_the_ports() {
        assert_eq!(CURVE.point(0.0), (0.0, 20.0));
        assert_eq!(CURVE.point(1.0), (200.0, 120.0));
    }

    #[test]
    fn distance_is_small_on_the_wire_and_large_off_it() {
        assert!(CURVE.distance(100.0, 70.0) < 1.0);
        assert!(CURVE.distance(100.0, 0.0) > 30.0);
    }
}
