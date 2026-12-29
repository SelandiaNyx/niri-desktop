//! BMP construction, exact parsing and fixed command grammar. Synthetic
//! colors only; no display, user photos, codecs or login configuration.

use super::*;

#[test]
fn opaque_bottom_up_pixels_strip_invisible_color_and_input_padding() {
    let size = Size::new(2, 2).unwrap();
    let image = Bitmap::from_pixels(
        size,
        &[
            255, 64, 3, 0, 255, 32, 22, 128, 1, 2, 7, 8, 9, 255, 1, 2, 3, 255,
        ],
        4,
        10,
    )
    .unwrap();
    assert_eq!(image.rgb(), [0, 0, 0, 128, 16, 11, 7, 8, 9, 1, 2, 3]);
    assert_eq!(image.size(), size);
    assert_eq!(&image.bytes()[54..62], &[9, 8, 7, 3, 2, 1, 0, 0]);
    assert!(Bitmap::from_pixels(size, &[0; 11], 3, 6).is_err());
    assert!(Bitmap::from_pixels(size, &[0; 20], 5, 10).is_err());
    assert!(Bitmap::from_pixels(size, &[0; 20], 3, usize::MAX).is_err());
}

#[test]
fn only_exact_headers_and_zero_row_padding_are_accepted() {
    let size = Size::new(1, 1).unwrap();
    let image = Bitmap::from_pixels(size, &[1, 2, 3], 3, 3).unwrap();
    for i in (0..54).chain([57]) {
        let mut forged = image.bytes().to_vec();
        forged[i] ^= 0xff;
        assert!(Bitmap::parse(forged).is_err(), "byte {i}");
    }
    for i in 0..image.bytes().len() {
        assert!(inspect(&image.bytes()[..i]).is_err());
    }
    assert!(inspect(&[image.bytes(), b"hidden"].concat()).is_err());
    for (w, h) in [
        (0, 0),
        (0, 100),
        (MAX_EDGE + 1, 1),
        (2049, 2049),
        (usize::MAX, usize::MAX),
    ] {
        assert!(Size::new(w, h).is_err());
    }
}

#[test]
fn proof_is_fixed_scope_pathless_and_rejects_any_trailing_argument() {
    assert_eq!(Path::new(PATH), Path::new("/etc").join(DIR).join(NAME));
    let req = Request {
        operation: Operation::Undo,
        base: version(None),
        desired: content(None),
        nonce: proof::new_nonce().unwrap(),
    };
    assert_eq!(Request::parse(&req.arguments()), Some(req.clone()));
    for i in 0..5 {
        let mut bad = req.arguments();
        bad[i] = "/etc/hosts".into();
        assert!(Request::parse(&bad).is_none());
        assert!(Request::parse(&req.arguments()[..i]).is_none());
    }
    let mut extra = req.arguments().to_vec();
    extra.push("unexpected".into());
    assert!(Request::parse(&extra).is_none());
}
