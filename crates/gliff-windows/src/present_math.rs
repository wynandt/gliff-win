//! A CPU emulation of `present.hlsl`'s `ps_yuv`, in the same f32 order, so
//! the shader's arithmetic is tested on the build machine against the upstream CPU
//! conversion (`gliff_sw::convert::i420_to_bgra`). The GPU itself is proved
//! on a real machine by the pattern check of `gwin-verify present`.

/// The HLSL source, embedded by the presenter and checked here.
pub const PRESENT_HLSL: &str = include_str!("present.hlsl");

/// gliff-sw's fixed-point scale (`gliff_sw::convert`'s `FRAC = 13`).
pub const FIXED_ONE: f32 = 8192.0;

/// gliff-sw's inverse constants, by HLSL name.
pub const INVERSE: [(&str, i16); 5] = [
    ("KY", 9539),
    ("KRV", 14686),
    ("KGU", -1747),
    ("KGV", -4366),
    ("KBU", 17305),
];

fn k(name: &str) -> f32 {
    let (_, value) = INVERSE
        .iter()
        .find(|(n, _)| *n == name)
        .expect("a constant named in INVERSE");
    f32::from(*value) / FIXED_ONE
}

/// D3D's UNORM8 read: code / 255.
fn unorm_in(code: u8) -> f32 {
    f32::from(code) / 255.0
}

/// D3D's float-to-UNORM8 write: saturate, scale, round to nearest.
fn unorm_out(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// `ps_yuv` for one pixel, as `[r, g, b]` codes.
pub fn ps_yuv(y: u8, u: u8, v: u8) -> [u8; 3] {
    let y = unorm_in(y) * 255.0 - 16.0;
    let cb = unorm_in(u) * 255.0 - 128.0;
    let cr = unorm_in(v) * 255.0 - 128.0;
    let r = k("KY") * y + k("KRV") * cr;
    let g = k("KY") * y + k("KGU") * cb + k("KGV") * cr;
    let b = k("KY") * y + k("KBU") * cb;
    [
        unorm_out(r / 255.0),
        unorm_out(g / 255.0),
        unorm_out(b / 255.0),
    ]
}

/// `ps_dual_nv12` sample lookup at pixel `(x, y)` for display height `height`
/// from main and aux NV12 buffers of stride `pitch`, returning `(y, u, v)` codes.
#[allow(
    clippy::too_many_arguments,
    reason = "four NV12 planes, stride, display height and pixel coordinates"
)]
pub fn dual_nv12_sample(
    main_y: &[u8],
    main_uv: &[u8],
    aux_y: &[u8],
    aux_uv: &[u8],
    pitch: usize,
    height: usize,
    x: usize,
    y: usize,
) -> (u8, u8, u8) {
    let luma = main_y[y * pitch + x];
    let by = y / 2;
    let (u, v) = if y.is_multiple_of(2) {
        let off = by * pitch + (x / 2) * 2;
        if x.is_multiple_of(2) {
            (main_uv[off], main_uv[off + 1])
        } else {
            (aux_uv[off], aux_uv[off + 1])
        }
    } else {
        (aux_y[by * pitch + x], aux_y[(height / 2 + by) * pitch + x])
    };
    (luma, u, v)
}

/// The `static const` line `present.hlsl` must carry for `name`.
pub fn hlsl_line(name: &str, value: i16) -> String {
    format!("static const float {name} = {value}.0 / 8192.0;")
}

#[cfg(test)]
mod tests;
