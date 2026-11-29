//! Writes a laid-out page as SVG, PDF or DXF. Each writer is plain text built
//! here, with no clock and no randomness, so one page always gives the same
//! bytes (gate D7).

use super::{Anchor, Item, Page, Pen};

fn put(s: &mut String, args: std::fmt::Arguments) {
    s.push_str(&args.to_string());
}

fn put_line(s: &mut String, args: std::fmt::Arguments) {
    put(s, args);
    s.push('\n');
}

/// Line width in millimetres, and dash pattern (dash, gap) when dashed.
fn stroke(pen: Pen) -> (f64, Option<(f64, f64)>) {
    match pen {
        Pen::Thick => (0.5, None),
        Pen::Hidden => (0.35, Some((3.0, 1.5))),
        Pen::Thin => (0.25, None),
        Pen::Border => (0.7, None),
    }
}

fn n(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The page as SVG, in millimetres, y down.
pub fn svg(page: &Page) -> Vec<u8> {
    let (w, h) = (page.width, page.height);
    let mut s = String::new();
    put_line(&mut s, format_args!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}mm\" height=\"{}mm\" viewBox=\"0 0 {} {}\">",
        n(w), n(h), n(w), n(h)
    ));
    put_line(&mut s, format_args!("<rect width=\"{}\" height=\"{}\" fill=\"#fff\"/>", n(w), n(h)));
    for item in &page.items {
        match item {
            Item::Line { pen, points } => {
                let (width, dash) = stroke(*pen);
                let pts: Vec<String> =
                    points.iter().map(|p| format!("{},{}", n(p[0]), n(h - p[1]))).collect();
                let dash = dash.map_or(String::new(), |(a, b)| {
                    format!(" stroke-dasharray=\"{} {}\"", n(a), n(b))
                });
                put_line(
                    &mut s,
                    format_args!(
                    "<polyline points=\"{}\" fill=\"none\" stroke=\"#000\" stroke-width=\"{}\" \
                     stroke-linecap=\"round\" stroke-linejoin=\"round\"{dash}/>",
                    pts.join(" "),
                    n(width)
                ),
                );
            }
            Item::Arrow { points } => {
                let pts: Vec<String> =
                    points.iter().map(|p| format!("{},{}", n(p[0]), n(h - p[1]))).collect();
                put_line(
                    &mut s,
                    format_args!("<polygon points=\"{}\" fill=\"#000\"/>", pts.join(" ")),
                );
            }
            Item::Text { at, height, text, anchor, degrees } => {
                let a = if *anchor == Anchor::Middle { "middle" } else { "start" };
                let (x, y) = (n(at[0]), n(h - at[1]));
                let rot = if *degrees != 0.0 {
                    format!(" transform=\"rotate({} {x} {y})\"", n(-degrees))
                } else {
                    String::new()
                };
                put_line(
                    &mut s,
                    format_args!(
                        "<text x=\"{x}\" y=\"{y}\" font-family=\"Helvetica, Arial, sans-serif\" \
                     font-size=\"{}\" text-anchor=\"{a}\"{rot}>{}</text>",
                        n(*height),
                        xml(text)
                    ),
                );
            }
        }
    }
    s.push_str("</svg>\n");
    s.into_bytes()
}

/// Helvetica advance widths (per 1000 units) for the printable ASCII
/// characters, from the Adobe font metrics of the standard 14 fonts.
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// A character in WinAnsi encoding, with its Helvetica width; `?` for one
/// the encoding lacks.
fn win_ansi(c: char) -> (u8, u16) {
    match c {
        ' '..='~' => {
            let b = u8::try_from(u32::from(c)).unwrap_or(b'?');
            (b, HELVETICA[usize::from(b - b' ')])
        }
        '°' => (0xB0, 400),
        'Ø' => (0xD8, 778),
        '±' => (0xB1, 584),
        '×' => (0xD7, 584),
        _ => (b'?', 556),
    }
}

/// Text as a PDF string literal, and its width at `height` millimetres.
fn pdf_text(text: &str, height: f64) -> (String, f64) {
    let mut out = String::from("(");
    let mut units = 0u32;
    for c in text.chars() {
        let (b, w) = win_ansi(c);
        units += u32::from(w);
        match b {
            b'(' | b')' | b'\\' => {
                out.push('\\');
                out.push(char::from(b));
            }
            0x20..=0x7E => out.push(char::from(b)),
            _ => {
                put(&mut out, format_args!("\\{b:03o}"));
            }
        }
    }
    out.push(')');
    (out, f64::from(units) / 1000.0 * height)
}

const PT: f64 = 72.0 / 25.4;

fn pdf_content(page: &Page) -> String {
    let mut c = String::from("1 J 1 j\n");
    let p = |v: f64| n(v * PT);
    for item in &page.items {
        match item {
            Item::Line { pen, points } => {
                let (width, dash) = stroke(*pen);
                let d =
                    dash.map_or("[] 0 d".to_string(), |(a, b)| format!("[{} {}] 0 d", p(a), p(b)));
                put(&mut c, format_args!("{} w {d}\n", p(width)));
                for (i, q) in points.iter().enumerate() {
                    put(
                        &mut c,
                        format_args!(
                            "{} {} {}\n",
                            p(q[0]),
                            p(q[1]),
                            if i == 0 { "m" } else { "l" }
                        ),
                    );
                }
                c.push_str("S\n");
            }
            Item::Arrow { points } => {
                for (i, q) in points.iter().enumerate() {
                    put(
                        &mut c,
                        format_args!(
                            "{} {} {}\n",
                            p(q[0]),
                            p(q[1]),
                            if i == 0 { "m" } else { "l" }
                        ),
                    );
                }
                c.push_str("h f\n");
            }
            Item::Text { at, height, text, anchor, degrees } => {
                let (lit, width) = pdf_text(text, *height);
                let shift = if *anchor == Anchor::Middle { -0.5 * width } else { 0.0 };
                let (sin, cos) = degrees.to_radians().sin_cos();
                let (x, y) = (at[0] + shift * cos, at[1] + shift * sin);
                put(
                    &mut c,
                    format_args!(
                        "BT /F1 {} Tf {} {} {} {} {} {} Tm {lit} Tj ET\n",
                        p(*height),
                        n(cos),
                        n(sin),
                        n(-sin),
                        n(cos),
                        p(x),
                        p(y)
                    ),
                );
            }
        }
    }
    c
}

/// The page as a one-page PDF 1.4 file, Helvetica text, no compression.
pub fn pdf(page: &Page) -> Vec<u8> {
    let content = pdf_content(page);
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
            n(page.width * PT),
            n(page.height * PT)
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
    ];
    let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    let mut tail = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for o in offsets {
        put(&mut tail, format_args!("{o:010} 00000 n \n"));
    }
    put(
        &mut tail,
        format_args!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        ),
    );
    out.extend_from_slice(tail.as_bytes());
    out
}

fn layer(pen: Pen) -> &'static str {
    match pen {
        Pen::Thick => "VISIBLE",
        Pen::Hidden => "HIDDEN",
        Pen::Thin => "THIN",
        Pen::Border => "BORDER",
    }
}

fn dxf_tables(s: &mut String) {
    s.push_str("0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLTYPE\n70\n2\n");
    s.push_str("0\nLTYPE\n2\nCONTINUOUS\n70\n0\n3\nSolid line\n72\n65\n73\n0\n40\n0.0\n");
    s.push_str(
        "0\nLTYPE\n2\nDASHED\n70\n0\n3\n__ __ __\n72\n65\n73\n2\n40\n4.5\n49\n3.0\n49\n-1.5\n",
    );
    s.push_str("0\nENDTAB\n0\nTABLE\n2\nLAYER\n70\n5\n");
    for (name, colour, ltype) in [
        ("VISIBLE", 7, "CONTINUOUS"),
        ("HIDDEN", 8, "DASHED"),
        ("THIN", 3, "CONTINUOUS"),
        ("BORDER", 7, "CONTINUOUS"),
        ("TEXT", 7, "CONTINUOUS"),
    ] {
        put(s, format_args!("0\nLAYER\n2\n{name}\n70\n0\n62\n{colour}\n6\n{ltype}\n"));
    }
    s.push_str("0\nENDTAB\n0\nENDSEC\n");
}

/// The page as an ASCII DXF (R12) drawing in sheet millimetres: one LINE per
/// segment on a layer per pen, arrowheads as SOLIDs, text as TEXT.
pub fn dxf(page: &Page) -> Vec<u8> {
    let mut s = String::from("0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1009\n");
    put(
        &mut s,
        format_args!(
            "9\n$EXTMIN\n10\n0.0\n20\n0.0\n9\n$EXTMAX\n10\n{}\n20\n{}\n",
            n(page.width),
            n(page.height)
        ),
    );
    s.push_str("0\nENDSEC\n");
    dxf_tables(&mut s);
    s.push_str("0\nSECTION\n2\nENTITIES\n");
    for item in &page.items {
        match item {
            Item::Line { pen, points } => {
                for w in points.windows(2) {
                    put(
                        &mut s,
                        format_args!(
                            "0\nLINE\n8\n{}\n10\n{}\n20\n{}\n30\n0.0\n11\n{}\n21\n{}\n31\n0.0\n",
                            layer(*pen),
                            n(w[0][0]),
                            n(w[0][1]),
                            n(w[1][0]),
                            n(w[1][1])
                        ),
                    );
                }
            }
            Item::Arrow { points: [a, b, c] } => {
                put(&mut s, format_args!(
                    "0\nSOLID\n8\nTHIN\n10\n{}\n20\n{}\n11\n{}\n21\n{}\n12\n{}\n22\n{}\n13\n{}\n23\n{}\n",
                    n(a[0]), n(a[1]), n(b[0]), n(b[1]), n(c[0]), n(c[1]), n(c[0]), n(c[1])
                ));
            }
            Item::Text { at, height, text, anchor, degrees } => {
                let ascii: String =
                    text.chars().map(|c| if c.is_ascii() { c } else { '?' }).collect();
                let align = if *anchor == Anchor::Middle { 1 } else { 0 };
                let (x, y) = (n(at[0]), n(at[1]));
                put(&mut s, format_args!(
                    "0\nTEXT\n8\nTEXT\n10\n{x}\n20\n{y}\n40\n{}\n1\n{ascii}\n50\n{}\n72\n{align}\n11\n{x}\n21\n{y}\n",
                    n(*height), n(*degrees)
                ));
            }
        }
    }
    s.push_str("0\nENDSEC\n0\nEOF\n");
    s.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Page {
        Page {
            width: 297.0,
            height: 210.0,
            items: vec![
                Item::Line { pen: Pen::Thick, points: vec![[10.0, 10.0], [100.0, 10.0]] },
                Item::Line { pen: Pen::Hidden, points: vec![[10.0, 20.0], [100.0, 20.0]] },
                Item::Arrow { points: [[0.0, 0.0], [3.0, 0.6], [3.0, -0.6]] },
                Item::Text {
                    at: [50.0, 50.0],
                    height: 3.5,
                    text: "Ø16 (A)".into(),
                    anchor: Anchor::Middle,
                    degrees: 90.0,
                },
            ],
        }
    }

    #[test]
    fn the_pdf_cross_reference_points_at_each_object() {
        let bytes = pdf(&page());
        let find = |pat: &[u8]| bytes.windows(pat.len()).rposition(|w| w == pat).unwrap();
        let after = find(b"startxref\n") + b"startxref\n".len();
        let tail = std::str::from_utf8(&bytes[after..]).unwrap();
        let start: usize = tail.lines().next().unwrap().parse().unwrap();
        assert!(bytes[start..].starts_with(b"xref"));
        let table = std::str::from_utf8(&bytes[start..]).unwrap();
        for (i, row) in table.lines().skip(3).take(5).enumerate() {
            let at: usize = row[..10].parse().unwrap();
            assert!(
                bytes[at..].starts_with(format!("{} 0 obj", i + 1).as_bytes()),
                "object {}",
                i + 1
            );
        }
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains("(\\330") && text.contains("\\(A\\))"),
            "WinAnsi Ø and escaped parens"
        );
    }

    #[test]
    fn writers_are_deterministic_and_well_formed() {
        assert_eq!(svg(&page()), svg(&page()));
        assert_eq!(pdf(&page()), pdf(&page()));
        assert_eq!(dxf(&page()), dxf(&page()));
        let d = String::from_utf8(dxf(&page())).unwrap();
        assert_eq!(d.matches("\nLINE\n").count(), 2);
        assert!(d.ends_with("0\nEOF\n"));
        let s = String::from_utf8(svg(&page())).unwrap();
        assert!(s.contains("stroke-dasharray=\"3 1.5\"") && !s.contains("&lt;"));
    }
}
