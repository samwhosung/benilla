//! The few maths primitives the resolution layer calls, from benilla-re's `benilla-re-cmath`
//! (same source commit as the crate): the 3×3 determinant, adjugate and inverse
//! (`systems/collision/airborne.md#crease-helpers`), `TransformPoint` and `__ftol`.

/// `0x7bc040`'s Sarrus form as `0x7bd820`'s caller reads it: three positive products summed and
/// three negative ones subtracted, in the order below, rounded to `f32`.
#[must_use]
pub fn det3b(m: &[f32; 9]) -> f32 {
    let f = f64::from;
    (f(m[6]) * f(m[1]) * f(m[5]) + f(m[2]) * f(m[3]) * f(m[7]) + f(m[8]) * f(m[0]) * f(m[4])
        - f(m[6]) * f(m[2]) * f(m[4])
        - f(m[8]) * f(m[1]) * f(m[3])
        - f(m[0]) * f(m[7]) * f(m[5])) as f32
}

/// `Matrix3Adjugate` (`0x7be1e0`): the transposed cofactor matrix, each element one difference of
/// two products, rounded to `f32`.
#[must_use]
pub fn adj3t(m: &[f32; 9]) -> [f32; 9] {
    let f = f64::from;
    [
        (f(m[8]) * f(m[4]) - f(m[5]) * f(m[7])) as f32,
        (-(f(m[1]) * f(m[8]) - f(m[2]) * f(m[7]))) as f32,
        (f(m[5]) * f(m[1]) - f(m[2]) * f(m[4])) as f32,
        (-(f(m[3]) * f(m[8]) - f(m[5]) * f(m[6]))) as f32,
        (f(m[8]) * f(m[0]) - f(m[2]) * f(m[6])) as f32,
        (-(f(m[5]) * f(m[0]) - f(m[2]) * f(m[3]))) as f32,
        (f(m[7]) * f(m[3]) - f(m[6]) * f(m[4])) as f32,
        (-(f(m[7]) * f(m[0]) - f(m[1]) * f(m[6]))) as f32,
        (f(m[0]) * f(m[4]) - f(m[1]) * f(m[3])) as f32,
    ]
}

/// `InvertMatrix3` (`0x7be2a0`): `1/s` rounded to `f32`, times each element of the adjugate, each
/// product rounded to `f32`. There is no zero test.
#[must_use]
pub fn inv3(m: &[f32; 9], s: f32) -> [f32; 9] {
    let f = f64::from;
    let adj = adj3t(m);
    let inv_s = (1.0_f64 / f(s)) as f32;
    let mut out = [0f32; 9];
    for (o, a) in out.iter_mut().zip(adj) {
        *o = (f(inv_s) * f(a)) as f32;
    }
    out
}

/// `TransformPoint` (`0x7bca80`): `v` times the upper 3×3 of the 4×4 `m` plus its fourth row, each
/// component stored as `f32`.
#[must_use]
pub fn transform_point(v: &[f32; 3], m: &[f32; 16]) -> [f32; 3] {
    let f = f64::from;
    [
        (f(m[8]) * f(v[2]) + f(m[4]) * f(v[1]) + f(v[0]) * f(m[0]) + f(m[12])) as f32,
        (f(m[9]) * f(v[2]) + f(m[1]) * f(v[0]) + f(m[5]) * f(v[1]) + f(m[13])) as f32,
        (f(m[10]) * f(v[2]) + f(m[2]) * f(v[0]) + f(m[6]) * f(v[1]) + f(m[14])) as f32,
    ]
}

/// 2^63.
const TWO_63: f64 = 9_223_372_036_854_775_808.0;

/// `__ftol` (`0x40a2b0`) as a caller reads `eax`: truncation, the low dword of the 64-bit result,
/// `0x8000000000000000` for NaN, an infinity or a value outside `i64`.
#[inline]
#[must_use]
pub fn ftol(v: f64) -> i32 {
    let t = v.trunc();
    if (-TWO_63..TWO_63).contains(&t) {
        t as i64 as i32
    } else {
        i64::MIN as i32
    }
}
