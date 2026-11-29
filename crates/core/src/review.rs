//! Review geometry a human can open without the agent conversation.

use crate::geom_api::Mesh;
use crate::measure::MeasuredHole;

pub fn obj(mesh: &Mesh) -> String {
    let mut s = String::from("# Ringwright review mesh\n");
    for p in &mesh.positions {
        s.push_str(&format!("v {} {} {}\n", p[0], p[1], p[2]));
    }
    for t in &mesh.triangles {
        s.push_str(&format!("f {} {} {}\n", t[0] + 1, t[1] + 1, t[2] + 1));
    }
    s
}

/// Reads back what `obj` writes: `v x y z` and `f a b c` with 1-based indices.
pub fn parse_obj(text: &str) -> Result<Mesh, String> {
    let mut mesh = Mesh::default();
    for (n, line) in text.lines().enumerate() {
        let mut words = line.split_whitespace();
        let bad = || format!("OBJ line {}: {line:?}", n + 1);
        match words.next() {
            Some("v") => {
                let mut p = [0.0; 3];
                for c in &mut p {
                    *c = words.next().and_then(|w| w.parse().ok()).ok_or_else(bad)?;
                }
                mesh.positions.push(p);
            }
            Some("f") => {
                let mut t = [0u32; 3];
                for i in &mut t {
                    let one_based: u32 =
                        words.next().and_then(|w| w.parse().ok()).ok_or_else(bad)?;
                    *i = one_based.checked_sub(1).ok_or_else(bad)?;
                }
                mesh.triangles.push(t);
            }
            Some(w) if w.starts_with('#') => {}
            None => {}
            Some(_) => return Err(bad()),
        }
    }
    let vertices = mesh.positions.len();
    if mesh.triangles.iter().flatten().any(|i| *i as usize >= vertices) {
        return Err("OBJ face refers to a vertex that is not in the file".into());
    }
    Ok(mesh)
}

pub struct TopView<'a> {
    pub title: &'a str,
    pub base_profile: &'a [[f64; 2]],
    pub base_holes: &'a [([f64; 2], f64)],
    pub profile: &'a [[[f64; 2]; 2]],
    pub holes: &'a [MeasuredHole],
    pub notes: &'a [String],
}

const MARGIN: f64 = 12.0;
const LINE_HEIGHT: f64 = 6.0;
const BASE_STYLE: &str =
    "fill=\"none\" stroke=\"#888888\" stroke-width=\"0.4\" stroke-dasharray=\"2 1.5\"";
const CANDIDATE_STYLE: &str = "fill=\"none\" stroke=\"#111111\" stroke-width=\"0.6\"";

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Bounding box of everything drawn; a unit square when there is nothing.
fn extents(v: &TopView) -> ([f64; 2], [f64; 2]) {
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in v.profile.iter().flatten().chain(v.base_profile.iter()) {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if lo.iter().chain(&hi).all(|c| c.is_finite()) {
        (lo, hi)
    } else {
        ([0.0; 2], [1.0; 2])
    }
}

/// Top view: base revision dashed, candidate solid, measured holes, check notes.
pub fn svg(v: &TopView) -> String {
    let (lo, hi) = extents(v);
    let text_height = LINE_HEIGHT * (v.notes.len() as f64 + 2.0);
    let drawing_height = hi[1] - lo[1] + 2.0 * MARGIN;
    let (w, h) = (hi[0] - lo[0] + 2.0 * MARGIN, drawing_height + text_height);
    // SVG y grows downward; flip so +Y is up.
    let x = |p: f64| p - lo[0] + MARGIN;
    let y = |p: f64| hi[1] - p + MARGIN;

    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w} {h}\" \
         font-family=\"monospace\" font-size=\"4\">\n\
         <rect width=\"{w}\" height=\"{h}\" fill=\"#ffffff\"/>\n\
         <text x=\"{MARGIN}\" y=\"7\">{}</text>\n",
        escape(v.title)
    );
    if !v.base_profile.is_empty() {
        let pts: Vec<String> =
            v.base_profile.iter().map(|p| format!("{},{}", x(p[0]), y(p[1]))).collect();
        s.push_str(&format!("<polygon points=\"{}\" {BASE_STYLE}/>\n", pts.join(" ")));
    }
    for (c, d) in v.base_holes {
        s.push_str(&format!(
            "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" {BASE_STYLE}/>\n",
            x(c[0]),
            y(c[1]),
            d / 2.0
        ));
    }
    for [a, b] in v.profile {
        let (x1, y1, x2, y2) = (x(a[0]), y(a[1]), x(b[0]), y(b[1]));
        s.push_str(&format!(
            "<line x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\" {CANDIDATE_STYLE}/>\n"
        ));
    }
    for hole in v.holes {
        let (cx, cy, r) = (x(hole.center[0]), y(hole.center[1]), hole.diameter / 2.0);
        s.push_str(&format!("<circle cx=\"{cx}\" cy=\"{cy}\" r=\"{r}\" {CANDIDATE_STYLE}/>\n"));
    }
    for (i, note) in v.notes.iter().enumerate() {
        let line_y = drawing_height + LINE_HEIGHT * (i as f64 + 1.0);
        s.push_str(&format!("<text x=\"{MARGIN}\" y=\"{line_y}\">{}</text>\n", escape(note)));
    }
    s.push_str("</svg>\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obj_reads_back_what_it_writes() {
        let mesh = Mesh {
            positions: vec![[0.0, 0.5, -1.25], [1.0, 0.0, 0.0], [0.0, 1e-7, 3.0]],
            triangles: vec![[0, 2, 1]],
        };
        let back = parse_obj(&obj(&mesh)).unwrap();
        assert_eq!((back.positions, back.triangles), (mesh.positions, mesh.triangles));
        for bad in ["v 1 2", "f 1 2 0", "f 1 2 9", "x 1 2 3", "v a b c"] {
            assert!(parse_obj(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn svg_escapes_text_and_survives_an_empty_view() {
        let notes = vec!["a < b & c".to_string()];
        let v = TopView {
            title: "<t>",
            base_profile: &[],
            base_holes: &[],
            profile: &[],
            holes: &[],
            notes: &notes,
        };
        let s = svg(&v);
        assert!(s.contains("&lt;t&gt;") && s.contains("a &lt; b &amp; c"));
        assert!(!s.contains("inf") && !s.contains("NaN"), "{s}");
    }
}
