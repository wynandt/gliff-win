use super::Approx;
use super::SCALES;
use super::build;
use super::cases;
use super::problems;
use super::shapes;
use gliff_windows::palette::Palette;

#[test]
fn every_picture_size_passes_at_every_scale() {
    let pal = Palette::DARK;
    for case in cases() {
        for scale in SCALES {
            let built = build(&case, scale, &Approx, &pal);
            let px = shapes(&built, &pal);
            let found = problems(&built, &px, &pal);
            assert!(found.is_empty(), "{} at {scale}%: {found:?}", case.name);
        }
    }
}
