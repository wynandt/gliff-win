use super::INVERSE;
use super::PRESENT_HLSL;
use super::hlsl_line;
use super::ps_yuv;

#[test]
fn the_hlsl_carries_gliff_sws_constants() {
    for (name, value) in INVERSE {
        let line = hlsl_line(name, value);
        assert!(
            PRESENT_HLSL.lines().any(|l| l.trim() == line),
            "present.hlsl lacks `{line}`"
        );
    }
}

#[test]
fn every_triple_is_within_one_code_of_gliff_sw() {
    let (width, height) = (128usize, 512usize);
    let mut y = vec![0u8; width * height];
    for row in 0..height {
        for col in 0..width {
            y[row * width + col] = ((col / 2) * 4 + (row % 2) * 2 + col % 2) as u8;
        }
    }
    let v: Vec<u8> = (0..height / 2)
        .flat_map(|row| std::iter::repeat_n(row as u8, width / 2))
        .collect();
    let (mut same, mut one, mut worst) = (0u64, 0u64, 0u8);
    for u in 0..=255u8 {
        let us = vec![u; width / 2 * height / 2];
        let bgra = gliff_sw::convert::i420_to_bgra(
            &y,
            &us,
            &v,
            (width, width / 2, width / 2),
            width,
            height,
        );
        for (i, px) in bgra.as_chunks::<4>().0.iter().enumerate() {
            let (row, col) = (i / width, i % width);
            let got = ps_yuv(y[i], u, v[row / 2 * width / 2 + col / 2]);
            for (gpu, cpu) in got.iter().zip([px[2], px[1], px[0]]) {
                let d = gpu.abs_diff(cpu);
                worst = worst.max(d);
                match d {
                    0 => same += 1,
                    1 => one += 1,
                    _ => {}
                }
            }
        }
    }
    let total = 3 * (1u64 << 24);
    assert!(
        worst <= 1,
        "max difference {worst}; {one} channels off by one"
    );
    assert_eq!(same + one, total, "every channel within one code");
    println!("{same} channels equal, {one} off by one, of {total}");
}

#[test]
fn dual_nv12_shader_indexing_matches_cpu_recombine_with_padded_height() {
    let (w, h) = (12usize, 10usize);
    let pitch = 16usize;
    let coded_h = 16usize;
    let mut main_y = vec![0u8; pitch * coded_h];
    let mut main_uv = vec![0u8; pitch * (coded_h / 2)];
    let mut aux_y = vec![0u8; pitch * coded_h];
    let mut aux_uv = vec![0u8; pitch * (coded_h / 2)];
    for row in 0..coded_h {
        for col in 0..pitch {
            main_y[row * pitch + col] = ((row * 17 + col * 3 + 16) % 219 + 16) as u8;
            aux_y[row * pitch + col] = ((row * 13 + col * 5 + 32) % 219 + 16) as u8;
        }
    }
    for row in 0..coded_h / 2 {
        for col in 0..pitch / 2 {
            let off = row * pitch + col * 2;
            main_uv[off] = ((row * 11 + col * 7 + 40) % 224 + 16) as u8;
            main_uv[off + 1] = ((row * 19 + col * 9 + 60) % 224 + 16) as u8;
            aux_uv[off] = ((row * 23 + col * 11 + 80) % 224 + 16) as u8;
            aux_uv[off + 1] = ((row * 29 + col * 13 + 100) % 224 + 16) as u8;
        }
    }
    let split = |uv: &[u8]| -> (Vec<u8>, Vec<u8>) {
        let mut u = Vec::with_capacity((w / 2) * (h / 2));
        let mut v = Vec::with_capacity((w / 2) * (h / 2));
        for row in 0..h / 2 {
            for col in 0..w / 2 {
                u.push(uv[row * pitch + col * 2]);
                v.push(uv[row * pitch + col * 2 + 1]);
            }
        }
        (u, v)
    };
    let (mu, mv) = split(&main_uv);
    let (au, av) = split(&aux_uv);
    let pool = crate::yuv::YuvPool::new(4);
    let main_planes =
        crate::decode::Planes::from_slices((w, h), &main_y, &mu, &mv, (pitch, w / 2, w / 2));
    let aux_planes =
        crate::decode::Planes::from_slices((w, h), &aux_y, &au, &av, (pitch, w / 2, w / 2));
    let cpu = crate::decode::recombine(&pool, &main_planes, &aux_planes).expect("recombine");
    let dual = super::DualNv12 {
        main_y: &main_y,
        main_uv: &main_uv,
        aux_y: &aux_y,
        aux_uv: &aux_uv,
        pitch,
        height: h,
    };
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            let got = super::dual_nv12_sample(&dual, x, y);
            let want = (cpu.y()[idx], cpu.u()[idx], cpu.v()[idx]);
            assert_eq!(got, want, "mismatch at ({x}, {y})");
            assert_eq!(
                ps_yuv(got.0, got.1, got.2),
                ps_yuv(want.0, want.1, want.2),
                "RGB output mismatch at ({x}, {y})"
            );
        }
    }
}
