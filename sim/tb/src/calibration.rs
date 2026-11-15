//! A multi-point, piecewise linear temperature correction, as the firmware
//! calibrates its thermocouple with: an offset at each of a list of temperatures,
//! interpolated between them, and fixed beyond the first and last.
//!
//! The firmware corrects a raw reading with it. Its inverse is the error a
//! sensor would have for that correction to read true, so a board model
//! applies the inverse to the temperature it encodes.

/// A point on a correction curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurvePoint {
    /// Raw temperature the offset applies at.
    pub temp_c: f32,
    /// Offset added to a raw reading of `temp_c`.
    pub offset_c: f32,
}

/// A correction curve. Empty, it corrects nothing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CorrectionCurve {
    points: Vec<CurvePoint>,
}

impl CorrectionCurve {
    /// The curve through `points`, which must be in increasing order of
    /// temperature, and correct higher readings to higher temperatures (so
    /// that the curve has an inverse).
    pub fn new(points: Vec<CurvePoint>) -> Self {
        for pair in points.windows(2) {
            let [low, high] = pair else { unreachable!() };
            assert!(
                low.temp_c < high.temp_c,
                "curve points out of order at {} C",
                high.temp_c
            );
            assert!(
                low.temp_c + low.offset_c < high.temp_c + high.offset_c,
                "curve corrects {} C and {} C to decreasing temperatures",
                low.temp_c,
                high.temp_c
            );
        }
        Self { points }
    }

    pub fn points(&self) -> &[CurvePoint] {
        &self.points
    }

    /// The corrected temperature of a raw reading of `raw_c`, as the firmware
    /// works it out.
    pub fn correct(&self, raw_c: f32) -> f32 {
        let offset_c = match self.points.iter().position(|p| raw_c < p.temp_c) {
            // Above the last point (or no points): the last offset (or none).
            None => self.points.last().map_or(0.0, |p| p.offset_c),
            // Below the first point: the first offset.
            Some(0) => self.points[0].offset_c,
            // Between two points: interpolated.
            Some(i) => {
                let (low, high) = (self.points[i - 1], self.points[i]);
                let slope = (high.offset_c - low.offset_c) / (high.temp_c - low.temp_c);
                low.offset_c + slope * (raw_c - low.temp_c)
            }
        };
        raw_c + offset_c
    }

    /// The raw reading that corrects to `temp_c`: the inverse of
    /// [`correct`](Self::correct).
    pub fn uncorrect(&self, temp_c: f32) -> f32 {
        let corrected = |p: &CurvePoint| p.temp_c + p.offset_c;
        match self.points.iter().position(|p| temp_c < corrected(p)) {
            None => temp_c - self.points.last().map_or(0.0, |p| p.offset_c),
            Some(0) => temp_c - self.points[0].offset_c,
            Some(i) => {
                let (low, high) = (self.points[i - 1], self.points[i]);
                let fraction = (temp_c - corrected(&low)) / (corrected(&high) - corrected(&low));
                low.temp_c + fraction * (high.temp_c - low.temp_c)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve() -> CorrectionCurve {
        // The Gravity 800's default.
        CorrectionCurve::new(vec![
            CurvePoint { temp_c: 10.0, offset_c: 0.0 },
            CurvePoint { temp_c: 107.0, offset_c: 16.667 },
            CurvePoint { temp_c: 204.0, offset_c: 16.667 },
            CurvePoint { temp_c: 316.0, offset_c: 22.778 },
        ])
    }

    #[test]
    fn corrects_as_the_firmware_does() {
        let curve = curve();
        assert_eq!(curve.correct(0.0), 0.0);
        assert_eq!(curve.correct(107.0), 123.667);
        assert!((curve.correct(58.5) - (58.5 + 16.667 / 2.0)).abs() < 1e-4);
        assert_eq!(curve.correct(400.0), 422.778);
        assert_eq!(CorrectionCurve::default().correct(123.0), 123.0);
    }

    #[test]
    fn uncorrect_inverts_correct() {
        let curve = curve();
        for tenth in -500..5000 {
            let temp_c = tenth as f32 / 10.0;
            let round_trip = curve.correct(curve.uncorrect(temp_c));
            assert!((round_trip - temp_c).abs() < 1e-3, "{temp_c} C came back {round_trip} C");
        }
    }
}
