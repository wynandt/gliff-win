//! `gwin-verify rescue-shot`: draws the Win+L rescue box in a normal and a
//! narrow picture at every display scale. No window, no keyboard or mouse,
//! no clipboard. On Windows the pictures use the client's own surface code
//! and so show the words; elsewhere only the shapes.

#[cfg(test)]
mod tests;

use std::path::Path;
use std::path::PathBuf;

use gliff_sw::BgraFrame;
use gliff_windows::lock_rescue;
use gliff_windows::lock_rescue::Layout;
use gliff_windows::lock_rescue::Metrics;
use gliff_windows::palette::Palette;
use gliff_windows::palette::Rgb;
use gliff_windows::strip::Measure;
use gliff_windows::strip::Rect;
use gliff_windows::strip::draw::Op;
use gliff_windows::strip::raster::Canvas;

use crate::line::Line;

/// The scales in percent.
pub const SCALES: [u32; 4] = [100, 125, 150, 200];

pub struct Options {
    pub out: PathBuf,
    pub scales: Vec<u32>,
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "only the Windows build uses this")
    )]
    pub shapes_only: bool,
}

/// One picture size to draw, with the name its file gets.
pub struct Case {
    pub name: &'static str,
    pub width: i32,
    pub height: i32,
}

/// The picture sizes the box is drawn in.
pub fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "normal",
            width: 800,
            height: 500,
        },
        Case {
            name: "narrow",
            width: 240,
            height: 400,
        },
    ]
}

/// Names as wide as the GDI font makes them, near enough for a machine with
/// no font.
pub struct Approx;

impl Measure for Approx {
    fn text_width(&self, text: &str, size: i32) -> i32 {
        (text.chars().count() as i32 * size * 11 + 10) / 20
    }
}

/// One box, laid out and ready to draw.
pub struct Built {
    pub layout: Layout,
    pub ops: Vec<Op>,
    pub width: i32,
    pub height: i32,
}

pub fn build(case: &Case, scale: u32, measure: &dyn Measure, pal: &Palette) -> Built {
    let dpi = scale * 96 / 100;
    let (width, height) = (
        case.width * scale as i32 / 100,
        case.height * scale as i32 / 100,
    );
    let layout = lock_rescue::layout(&Metrics::at(dpi), width, height, measure);
    let ops = shift(
        lock_rescue::ops(&layout, pal, None),
        layout.left,
        layout.top,
    );
    Built {
        layout,
        ops,
        width,
        height,
    }
}

fn shift(ops: Vec<Op>, dx: i32, dy: i32) -> Vec<Op> {
    ops.into_iter()
        .map(|op| match op {
            Op::Rect { rect, radius, fill } => Op::Rect {
                rect: offset(rect, dx, dy),
                radius,
                fill,
            },
            Op::Text {
                rect,
                text,
                size,
                color,
                bold,
            } => Op::Text {
                rect: offset(rect, dx, dy),
                text,
                size,
                color,
                bold,
            },
            other => other,
        })
        .collect()
}

fn offset(rect: Rect, dx: i32, dy: i32) -> Rect {
    Rect {
        left: rect.left + dx,
        top: rect.top + dy,
        right: rect.right + dx,
        bottom: rect.bottom + dy,
    }
}

fn colour(px: &[u32], width: i32, x: i32, y: i32) -> Rgb {
    Rgb::from_xrgb(px[(y * width + x) as usize])
}

/// Every way the picture falls short; empty when it is right.
pub fn problems(built: &Built, px: &[u32], pal: &Palette) -> Vec<String> {
    let mut out = Vec::new();
    if px.len() != (built.width * built.height) as usize {
        out.push("the picture is not the size of the area".to_owned());
        return out;
    }
    let l = &built.layout;
    if l.left < 0 || l.top < 0 || l.left + l.width > built.width || l.top + l.height > built.height
    {
        out.push("the box leaves the picture".to_owned());
    }
    if (l.left * 2 + l.width - built.width).abs() > 1 {
        out.push("the box is not centred across the picture".to_owned());
    }
    if (l.top * 2 + l.height - built.height).abs() > 1 {
        out.push("the box is not centred down the picture".to_owned());
    }
    let enable = offset(l.enable, l.left, l.top);
    let dismiss = offset(l.dismiss, l.left, l.top);
    if colour(
        px,
        built.width,
        enable.left + 2,
        (enable.top + enable.bottom) / 2,
    ) != pal.primary
    {
        out.push("the Enable button is not drawn in its colour".to_owned());
    }
    if colour(
        px,
        built.width,
        dismiss.left + 2,
        (dismiss.top + dismiss.bottom) / 2,
    ) != pal.go
    {
        out.push("the Keep Ctrl+Alt+L button is not drawn in its colour".to_owned());
    }
    if colour(px, built.width, l.left + l.width / 2, l.top) != pal.accent
        && colour(px, built.width, l.left, l.top + l.height / 2) != pal.accent
    {
        out.push("the box has no border against the picture".to_owned());
    }
    if colour(px, built.width, 0, 0) != pal.backdrop {
        out.push("the picture outside the box was painted over".to_owned());
    }
    out
}

pub fn file_name(case: &Case, scale: u32, shapes_only: bool) -> String {
    let kind = if shapes_only { "-shapes" } else { "" };
    format!("rescue-{}{kind}-{scale}pct.png", case.name)
}

pub fn write(path: &Path, px: &[u32], width: i32, height: i32) -> anyhow::Result<()> {
    let frame = BgraFrame {
        width: width as u32,
        height: height as u32,
        pixels: px.iter().flat_map(|p| p.to_le_bytes()).collect(),
    };
    crate::png_out::write_png(path, &frame)
}

/// The shapes of `built`, no words.
pub fn shapes(built: &Built, pal: &Palette) -> Vec<u32> {
    let mut px = vec![pal.backdrop.xrgb(); (built.width * built.height) as usize];
    let mut canvas = Canvas::new(&mut px, built.width, built.height);
    for op in &built.ops {
        canvas.shape(op);
    }
    px
}

pub fn run(options: &Options) -> Line {
    let scales = if options.scales.is_empty() {
        SCALES.to_vec()
    } else {
        options.scales.clone()
    };
    if let Some(bad) = scales.iter().find(|s| !SCALES.contains(s)) {
        return Line::new("rescue-shot", false).with(
            "error",
            format!("no scale {bad}; scales are 100, 125, 150, 200"),
        );
    }
    let pal = Palette::DARK;
    let mut failures = Vec::new();
    let mut files = Vec::new();
    #[cfg(windows)]
    let real = !options.shapes_only;
    #[cfg(not(windows))]
    let real = false;
    for case in cases() {
        for &scale in &scales {
            let drawn: anyhow::Result<(Built, Vec<u32>)> = if real {
                #[cfg(windows)]
                {
                    win32::draw(&case, scale, &pal)
                }
                #[cfg(not(windows))]
                {
                    unreachable!("no GDI off Windows")
                }
            } else {
                let built = build(&case, scale, &Approx, &pal);
                let px = shapes(&built, &pal);
                Ok((built, px))
            };
            match drawn {
                Ok((built, px)) => {
                    for p in problems(&built, &px, &pal) {
                        failures.push(format!("{} at {scale}%: {p}", case.name));
                    }
                    let path = options.out.join(file_name(&case, scale, !real));
                    match write(&path, &px, built.width, built.height) {
                        Ok(()) => files.push(path.display().to_string()),
                        Err(e) => failures.push(format!("{}: {e:#}", path.display())),
                    }
                }
                Err(e) => failures.push(format!("{} at {scale}%: {e:#}", case.name)),
            }
        }
    }
    Line::new("rescue-shot", failures.is_empty())
        .with("mode", if real { "gdi" } else { "shapes-only" })
        .with("pictures", files.len())
        .with("problems", failures)
        .with("files", files)
}

#[cfg(windows)]
mod win32 {
    use gliff_windows::strip_gdi::DcMeasure;
    use gliff_windows::strip_gdi::Fonts;
    use gliff_windows::strip_gdi::Surface;

    use super::Built;
    use super::Case;
    use super::Palette;
    use super::build;

    /// The box drawn on the client's own surface, words and all.
    pub fn draw(case: &Case, scale: u32, pal: &Palette) -> anyhow::Result<(Built, Vec<u32>)> {
        let fonts = Fonts::new();
        let probe =
            Surface::new(None, 1, 1, pal.backdrop).ok_or_else(|| anyhow::anyhow!("no bitmap"))?;
        let built = build(
            case,
            scale,
            &DcMeasure {
                hdc: probe.dc(),
                fonts: &fonts,
            },
            pal,
        );
        let mut surface = Surface::new(None, built.width, built.height, pal.backdrop)
            .ok_or_else(|| anyhow::anyhow!("no bitmap"))?;
        surface.draw(&fonts, &built.ops);
        let px = surface.pixels().to_vec();
        Ok((built, px))
    }
}
