//! Forward transforms that the inverse ones of RFC 6386, section 14, undo.

type Block = [f32; 16];

/// Twice the orthonormal cosine transform of four numbers would be this in both directions.
fn cosine_pass([a, b, c, d]: [f32; 4]) -> [f32; 4] {
    /// cos(pi / 8) and sin(pi / 8), for a transform that is sqrt(2) times the orthonormal one
    const COSINE: f32 = 0.923_879_5;
    const SINE: f32 = 0.382_683_43;
    let (outer, inner) = (a - d, b - c);
    let (sum, middle) = (a + d, b + c);
    [
        (sum + middle) * std::f32::consts::FRAC_1_SQRT_2,
        outer * COSINE + inner * SINE,
        (sum - middle) * std::f32::consts::FRAC_1_SQRT_2,
        outer * SINE - inner * COSINE,
    ]
}

/// Sums and differences of four numbers in the order of the format; the matrix is its own transpose.
fn hadamard_pass([a, b, c, d]: [f32; 4]) -> [f32; 4] {
    [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d]
}

fn both_ways(block: &Block, pass: impl Fn([f32; 4]) -> [f32; 4]) -> Block {
    let rows: [[f32; 4]; 4] = std::array::from_fn(|row| pass(std::array::from_fn(|column| block[row * 4 + column])));
    let columns: [[f32; 4]; 4] = std::array::from_fn(|column| pass(std::array::from_fn(|row| rows[row][column])));
    std::array::from_fn(|index| columns[index % 4][index / 4])
}

/// The squared error of samples is a quarter of that of these coefficients.
pub fn cosine(residual: &Block) -> Block {
    both_ways(residual, cosine_pass)
}

/// The transform of the 16 DC coefficients of luma; their squared error is a quarter of that of the result.
pub fn walsh_hadamard(coefficients: &Block) -> Block {
    both_ways(coefficients, hadamard_pass).map(|value| value / 2.0)
}
