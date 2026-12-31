use super::*;
use std::vec::Vec;

const BG: u32 = 0x102030;

/// Decodes `file` and gives the largest and the mean difference to what Pillow makes of it.
fn against(file: &[u8], want: &[u8]) -> (u32, u32) {
    let i = decode(file, BG).unwrap();
    let want = inflate::zlib(want, 1 << 20).unwrap();
    assert_eq!((i.w, i.h, want.len()), (61, 43, 61 * 43 * 3));
    let d: Vec<u32> = i.px.iter().zip(want.chunks_exact(3)).flat_map(|(p, w)| (0..3).map(move |k| (p >> (16 - 8 * k) & 255).abs_diff(w[k] as u32))).collect();
    (*d.iter().max().unwrap(), d.iter().sum::<u32>() * 100 / d.len() as u32)
}

macro_rules! compare {
    ($name:literal) => {
        against(include_bytes!(concat!("../testdata/", $name)), include_bytes!(concat!("../testdata/", $name, ".rgb")))
    };
}

#[test]
fn exact_formats_are_exact() {
    for (n, d) in [("rgb", compare!("rgb.png")), ("palette", compare!("palette.png")), ("grey", compare!("grey.png")), ("bits", compare!("bits.png")), ("bmp", compare!("rgb.bmp")), ("pal", compare!("pal.bmp"))] {
        assert_eq!(d.0, 0, "{n}");
    }
    assert!(compare!("rgba.png").0 <= 1);
}

#[test]
fn jpegs_look_like_what_others_make_of_them() {
    // (Decoders may round differently; blended colour differs a little at hard edges.)
    for (n, d, max, mean) in [("base", compare!("base.jpg"), 3, 50), ("grey", compare!("grey.jpg"), 2, 50), ("half", compare!("half.jpg"), 12, 120), ("prog", compare!("prog.jpg"), 12, 120), ("rst", compare!("rst.jpg"), 12, 120)] {
        assert!(d.0 <= max && d.1 <= mean, "{n}: largest {} mean {}/100", d.0, d.1);
    }
}

#[test]
fn damaged_files_never_crash() {
    let files: [&[u8]; 8] = [include_bytes!("../testdata/rgba.png"), include_bytes!("../testdata/palette.png"), include_bytes!("../testdata/base.jpg"), include_bytes!("../testdata/half.jpg"), include_bytes!("../testdata/prog.jpg"), include_bytes!("../testdata/rst.jpg"), include_bytes!("../testdata/pal.bmp"), include_bytes!("../testdata/bits.png")];
    let mut seed = 0x9E37_79B9u32;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    for f in files {
        for cut in (0..f.len()).step_by(7) {
            let _ = decode(&f[..cut], 0);
        }
        for _ in 0..600 {
            let mut d = f.to_vec();
            for _ in 0..1 + rnd() % 4 {
                let at = rnd() % d.len();
                d[at] = rnd() as u8;
            }
            let _ = decode(&d, 0);
        }
    }
    assert!(decode(b"", 0).is_err() && decode(b"hello", 0).is_err());
    assert!(decode(b"RIFF\0\0\0\0WEBPVP8 ", 0).unwrap_err().contains("WebP"));
}

#[test]
fn huge_sizes_are_refused_before_taking_memory() {
    let mut p = include_bytes!("../testdata/rgb.png").to_vec();
    p[16..24].copy_from_slice(&[0x7F, 0xFF, 0xFF, 0xFF, 0x7F, 0xFF, 0xFF, 0xFF]);
    assert!(decode(&p, 0).unwrap_err().contains("too many"));
}

#[test]
fn gzip_unpacks_and_is_limited() {
    let d = include_bytes!("../testdata/hello.gz");
    assert_eq!(inflate::gzip(d, 100_000).unwrap(), "hello hello hello\n".repeat(500).as_bytes());
    assert!(inflate::gzip(d, 100).is_err());
}

#[test]
fn scaling() {
    let i = Image { w: 4, h: 2, px: alloc::vec![0xFF0000, 0xFF0000, 0x0000FF, 0x0000FF, 0xFF0000, 0xFF0000, 0x0000FF, 0x0000FF] };
    assert_eq!(i.scaled(4, 2), i);
    assert_eq!(i.scaled(2, 1).px, [0xFF0000, 0x0000FF]);
    assert_eq!(i.scaled(1, 1).px, [0x800080]);
    let big = i.scaled(8, 4);
    assert_eq!((big.px[0], big.px[7], big.px.len()), (0xFF0000, 0x0000FF, 32));
    // A square cut from the middle.
    let c = i.cover(2, 2);
    assert_eq!((c.w, c.h, c.px.as_slice()), (2, 2, &[0xFF0000, 0x0000FF, 0xFF0000, 0x0000FF][..]));
    assert_eq!((fit(100, 50, 10, 10), fit(5, 5, 10, 10), fit(50, 100, 10, 10)), ((10, 5), (5, 5), (5, 10)));
    let one = Image { w: 1, h: 1, px: alloc::vec![7] };
    assert!(one.cover(30, 7).px.iter().all(|&p| p == 7));
    assert!(is_picture("a.JPG") && is_picture("x.y.png") && !is_picture("png") && !is_picture("a.txt"));
}
