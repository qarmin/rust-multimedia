/// Random numbers that depend only on the frame, so that a seek gives the same sound as playing through.
#[derive(Debug, Clone, Copy)]
pub(super) struct Noise(u32);

impl Noise {
    pub(super) const fn new(seed: u32) -> Self {
        Self(seed)
    }

    /// Evenly from -1 to 1.
    fn next(&mut self) -> f32 {
        // The constants of "Numerical Recipes"; only the high bits are random enough.
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0.cast_signed() >> 8) as f32 / (1 << 23) as f32
    }

    /// In place of a value that was not sent.
    pub(super) fn value(&mut self) -> f32 {
        self.next() * core::f32::consts::FRAC_1_SQRT_2
    }

    pub(super) fn with_unit_power(&mut self) -> f32 {
        const SQRT_3: f32 = 1.732_050_8;
        self.next() * SQRT_3
    }
}
