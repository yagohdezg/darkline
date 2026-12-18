//! Page-coordinate image hit-testing and extraction (rotated, cropped, clipped, overlapping,
//! repeated XObjects, and OCG layer visibility).

use reader_core::Document;
use reader_ops::inspect::{ExtractMode, Inspector, PixelData};

struct PdfBuilder {
    objs: Vec<Vec<u8>>,
}

impl PdfBuilder {
    fn new() -> Self {
        Self { objs: Vec::new() }
    }
    fn add(&mut self, body: impl Into<Vec<u8>>) -> usize {
        self.objs.push(body.into());
        self.objs.len()
    }
    fn finish(self, root_id: usize) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::with_capacity(self.objs.len());
        for (i, body) in self.objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", self.objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root {root_id} 0 R >>\nstartxref\n{xref}\n%%EOF\n", self.objs.len() + 1).as_bytes());
        out
    }
}

fn stream_obj(dict_extra: &str, data: &[u8]) -> Vec<u8> {
    let mut v = format!("<< {dict_extra} /Length {} >>\nstream\n", data.len()).into_bytes();
    v.extend_from_slice(data);
    v.extend_from_slice(b"\nendstream");
    v
}

fn rgb_image_obj(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for _ in 0..(w * h) {
        data.extend_from_slice(&rgb);
    }
    stream_obj(&format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8"), &data)
}

fn jpeg_image_obj(w: u16, h: u16, rgb: [u8; 3]) -> (Vec<u8>, Vec<u8>) {
    let mut raw = Vec::with_capacity(usize::from(w) * usize::from(h) * 3);
    for _ in 0..(usize::from(w) * usize::from(h)) {
        raw.extend_from_slice(&rgb);
    }
    let mut jpg = Vec::new();
    let enc = jpeg_encoder::Encoder::new(&mut jpg, 90);
    enc.encode(&raw, w, h, jpeg_encoder::ColorType::Rgb).unwrap();
    let obj = stream_obj(
        &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode"),
        &jpg,
    );
    (obj, jpg)
}

#[test]
fn page_image_hit_testing_covers_rotations_crops_clips_stacking_and_extraction() {
    let mut b = PdfBuilder::new();
    let (jpg_obj, jpg_bytes) = jpeg_image_obj(16, 12, [210, 40, 50]);
    let im_jpg = b.add(jpg_obj);
    let im_rgb = b.add(rgb_image_obj(8, 8, [30, 120, 220]));

    // Page 0: 400x500 upright.
    // - Bottom image (im_jpg) at PDF [40, 300, 240, 420] -> page space [40, 80, 240, 200]
    // - Overlapping top image (im_rgb) at PDF [180, 340, 300, 440] -> page space [180, 60, 300, 160]
    // - Repeated im_jpg at PDF [40, 40, 140, 100] -> page space [40, 400, 140, 460]
    // - Clipped im_rgb at PDF [240, 40, 360, 160] clipped to left half PDF [240, 40, 300, 160]
    //   -> visible page space [240, 340, 300, 460]
    let c0 = b.add(stream_obj(
        "",
        b"q 200 0 0 120 40 300 cm /Im1 Do Q\n\
          q 120 0 0 100 180 340 cm /Im2 Do Q\n\
          q 100 0 0 60 40 40 cm /Im1 Do Q\n\
          q 240 40 60 120 re W n 120 0 0 120 240 40 cm /Im2 Do Q\n",
    ));

    // Page 1: MediaBox [0 0 400 500], /Rotate 90 -> rendered dimensions 500x400.
    // PDF user-space [40, 300, 140, 420] (w=100, h=120):
    // After 90 deg CW rotation, y_pdf=300..420 becomes x_page=300..420, x_pdf=40..140 becomes y_page=40..140.
    let c1 = b.add(stream_obj("", b"q 100 0 0 120 40 300 cm /Im1 Do Q\n"));

    // Page 2: MediaBox [0 0 500 600], CropBox [100 100 400 500] -> displayed 300x400.
    // Image at PDF [150, 300, 250, 400] -> page space [50, 100, 150, 200].
    let c2 = b.add(stream_obj("", b"q 100 0 0 100 150 300 cm /Im2 Do Q\n"));

    // Page 3: 45-degree rotated image centred around (200, 200) on 400x400 page.
    // Unit square transformed by scale 100, rotate 45 deg: c = s = 70.7107.
    let c3 = b.add(stream_obj("", b"q 70.7107 70.7107 -70.7107 70.7107 200 129.2893 cm /Im1 Do Q\n"));

    let res = format!("<< /XObject << /Im1 {im_jpg} 0 R /Im2 {im_rgb} 0 R >> >>");
    let pages_id = b.objs.len() + 5;
    let p0 = b.add(format!("<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 400 500] /Resources {res} /Contents {c0} 0 R >>"));
    let p1 = b.add(format!("<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 400 500] /Rotate 90 /Resources {res} /Contents {c1} 0 R >>"));
    let p2 = b.add(format!("<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 500 600] /CropBox [100 100 400 500] /Resources {res} /Contents {c2} 0 R >>"));
    let p3 = b.add(format!("<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 400 400] /Resources {res} /Contents {c3} 0 R >>"));
    let actual_pages = b.add(format!("<< /Type /Pages /Kids [{p0} 0 R {p1} 0 R {p2} 0 R {p3} 0 R] /Count 4 >>"));
    assert_eq!(actual_pages, pages_id);
    let catalog = b.add(format!("<< /Type /Catalog /Pages {pages_id} 0 R >>"));
    let pdf = b.finish(catalog);

    let doc = Document::from_bytes(pdf, None).expect("open pdf");
    let insp = Inspector::from_document(&doc).expect("inspector from document");

    // Page 0: non-overlapping region hits Im1, overlapping region hits topmost Im2, margin misses.
    let hit_jpg = insp.image_at(0, [80.0, 140.0]).unwrap().expect("hit bottom jpeg");
    assert_eq!(hit_jpg.ordinal, 1);
    assert!(hit_jpg.upright);
    assert!(!hit_jpg.clipped);

    let hit_top = insp.image_at(0, [210.0, 120.0]).unwrap().expect("hit overlapping top rgb");
    assert_eq!(hit_top.ordinal, 2);
    assert_ne!(hit_top.info.id, hit_jpg.info.id);

    assert!(insp.image_at(0, [10.0, 10.0]).unwrap().is_none(), "margin must miss");

    // Repeated XObject on same page is hit-testable with distinct ordinal.
    let hit_rep = insp.image_at(0, [90.0, 430.0]).unwrap().expect("hit repeated jpeg");
    assert_eq!(hit_rep.ordinal, 3);
    assert_eq!(hit_rep.info.id, hit_jpg.info.id);

    // Clipped image: inside visible half hits with clipped=true; outside clip misses.
    let hit_clip = insp.image_at(0, [270.0, 400.0]).unwrap().expect("hit visible half of clipped image");
    assert!(hit_clip.clipped);
    assert!(insp.image_at(0, [330.0, 400.0]).unwrap().is_none(), "clipped-away half must miss");

    // Original extraction returns exact stored JPEG bytes; decoded returns raw pixels.
    let (_, orig) = insp.extract_image(0, &hit_jpg.info.id, ExtractMode::Original, None).unwrap().expect("extract jpeg");
    match orig {
        PixelData::Encoded { bytes, ext } => {
            assert_eq!(ext, "jpg");
            assert_eq!(bytes, jpg_bytes);
        }
        PixelData::Raw { .. } => panic!("expected original JPEG bytes"),
    }
    let (_, dec) = insp.extract_image(0, &hit_jpg.info.id, ExtractMode::Decoded, None).unwrap().expect("decode jpeg");
    match dec {
        PixelData::Raw { width, height, channels, .. } => {
            assert_eq!((width, height), (16, 12));
            assert_eq!(channels, 3);
        }
        PixelData::Encoded { .. } => panic!("expected decoded raw pixels"),
    }

    // Page 1 (/Rotate 90): hits rotated position, marks upright=false, misses unrotated spot.
    let sz1 = doc.page_size(1).unwrap();
    assert!((sz1.w - 500.0).abs() < 1.0 && (sz1.h - 400.0).abs() < 1.0);
    let hit_rot = insp.image_at(1, [360.0, 90.0]).unwrap().expect("hit on rotated page");
    assert!(!hit_rot.upright);
    assert!(!hit_rot.clipped);
    assert!(insp.image_at(1, [80.0, 140.0]).unwrap().is_none(), "unrotated coords must miss on rotated page");

    // Page 2 (CropBox [100 100 400 500]): hits shifted page-space coords [50..150, 100..200].
    let hit_crop = insp.image_at(2, [100.0, 150.0]).unwrap().expect("hit on cropped page");
    assert!(hit_crop.upright);
    assert!(insp.image_at(2, [200.0, 350.0]).unwrap().is_none(), "raw media coords must miss on cropped page");

    // Page 3 (45-degree rotated diamond): center hits, empty bbox corner misses!
    let hit_diag = insp.image_at(3, [200.0, 200.0]).unwrap().expect("hit center of 45-deg image");
    assert!(!hit_diag.upright);
    let [bx0, by0, _, _] = hit_diag.placement.bbox;
    assert!(
        insp.image_at(3, [bx0 + 3.0, by0 + 3.0]).unwrap().is_none(),
        "empty corner of rotated image bbox must miss"
    );
}

#[test]
fn page_image_hit_testing_respects_ocg_layer_visibility() {
    let mut b = PdfBuilder::new();
    let im = b.add(rgb_image_obj(8, 8, [200, 60, 60]));
    let ocg = b.add("<< /Type /OCG /Name (PhotoLayer) >>");
    let content = b.add(stream_obj("", b"/OC /L1 BDC q 120 0 0 120 50 200 cm /Im1 Do Q EMC\n"));
    let pages_id = b.objs.len() + 2;
    let page = b.add(format!(
        "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 300 400] /Resources << /XObject << /Im1 {im} 0 R >> /Properties << /L1 {ocg} 0 R >> >> /Contents {content} 0 R >>"
    ));
    let actual_pages = b.add(format!("<< /Type /Pages /Kids [{page} 0 R] /Count 1 >>"));
    assert_eq!(actual_pages, pages_id);
    let catalog = b.add(format!(
        "<< /Type /Catalog /Pages {pages_id} 0 R /OCProperties << /OCGs [{ocg} 0 R] /D << /ON [{ocg} 0 R] /Order [{ocg} 0 R] >> >> >>"
    ));
    let pdf = b.finish(catalog);

    let doc = Document::from_bytes(pdf, None).expect("open layered pdf");
    let layer_id = doc.layers().expect("layers").groups[0].id;

    // Layer ON: hits image at page space [110, 140].
    let insp_on = Inspector::from_document(&doc).unwrap();
    assert!(insp_on.image_at(0, [110.0, 140.0]).unwrap().is_some());

    // Turn layer OFF: hit-testing must not find the hidden image.
    doc.set_layer_visible(layer_id, false);
    let insp_off = Inspector::from_document(&doc).unwrap();
    assert!(insp_off.image_at(0, [110.0, 140.0]).unwrap().is_none());
}