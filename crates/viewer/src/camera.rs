//! A camera that turns about a point, with Z up.

use crate::model::{add, cross, dot, scale, sub, Plane, V3};

/// Column-major, as the graphics card reads it.
pub type M4 = [f32; 16];

/// Vertical field of view, in radians.
const FIELD: f32 = 0.52;
/// Radians turned for each pixel dragged.
const TURN_PER_PIXEL: f32 = 0.008;
/// How much one notch of the wheel changes the distance.
const ZOOM_PER_NOTCH: f32 = 0.15;

pub fn mul(a: &M4, b: &M4) -> M4 {
    let mut out = [0.0; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum();
        }
    }
    out
}

/// A named direction to look from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Iso,
    Front,
    Top,
    Right,
}

impl Look {
    /// What the view is called.
    pub fn name(self) -> &'static str {
        match self {
            Look::Iso => "User",
            Look::Front => "Front",
            Look::Top => "Top",
            Look::Right => "Right",
        }
    }

    /// The plane the view looks squarely at, where a grid belongs.
    pub fn plane(self) -> Plane {
        match self {
            Look::Iso | Look::Top => Plane::Xy,
            Look::Front => Plane::Xz,
            Look::Right => Plane::Yz,
        }
    }

    pub fn by_name(name: &str) -> Option<Look> {
        match name {
            "iso" => Some(Look::Iso),
            "front" => Some(Look::Front),
            "top" => Some(Look::Top),
            "right" => Some(Look::Right),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Camera {
    /// Angle of the eye around Z, from the X axis.
    pub yaw: f32,
    /// Angle of the eye above the XY plane.
    pub pitch: f32,
    pub distance: f32,
    pub target: V3,
    /// Parallel projection in place of perspective.
    pub parallel: bool,
}

/// What a frame is drawn with.
pub struct Views {
    pub view_proj: M4,
    /// The eye, or with `w` zero the direction toward the viewer.
    pub eye: [f32; 4],
    pub light: V3,
}

impl Camera {
    pub fn new() -> Camera {
        let mut c =
            Camera { yaw: 0.0, pitch: 0.0, distance: 1.0, target: [0.0; 3], parallel: false };
        c.look(Look::Iso);
        c
    }

    pub fn look(&mut self, look: Look) {
        let quarter = std::f32::consts::FRAC_PI_2;
        (self.yaw, self.pitch) = match look {
            Look::Iso => (-quarter / 2.0, 0.615_48),
            Look::Front => (-quarter, 0.0),
            Look::Top => (-quarter, quarter),
            Look::Right => (0.0, 0.0),
        };
    }

    /// Unit vectors: toward what is looked at, to the right, and up.
    fn frame(&self) -> (V3, V3, V3) {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let forward = [-cp * cy, -cp * sy, -sp];
        let right = [-sy, cy, 0.0];
        (forward, right, cross(right, forward))
    }

    /// Tangent of half the field of view in the narrower direction.
    fn half_field(aspect: f32) -> f32 {
        let t = (FIELD / 2.0).tan();
        t * aspect.min(1.0)
    }

    /// Puts the whole sphere in view, looking at its centre.
    pub fn fit(&mut self, center: V3, radius: f32, aspect: f32) {
        let half = Self::half_field(aspect).atan();
        self.target = center;
        self.distance = radius / half.sin() * 1.08;
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        let quarter = std::f32::consts::FRAC_PI_2;
        self.yaw = (self.yaw - dx * TURN_PER_PIXEL) % std::f32::consts::TAU;
        self.pitch = (self.pitch + dy * TURN_PER_PIXEL).clamp(-quarter, quarter);
    }

    /// Slides the view so what is under the cursor stays under it.
    pub fn pan(&mut self, dx: f32, dy: f32, height_px: f32) {
        let (_, right, up) = self.frame();
        let per_pixel = 2.0 * self.distance * (FIELD / 2.0).tan() / height_px.max(1.0);
        let slide = add(scale(right, -dx * per_pixel), scale(up, dy * per_pixel));
        self.target = add(self.target, slide);
    }

    pub fn zoom(&mut self, notches: f32, radius: f32) {
        let next = self.distance * (-notches * ZOOM_PER_NOTCH).exp();
        self.distance = next.clamp(radius * 1e-3, radius * 1e3);
    }

    /// The matrices for a drawing `aspect` wide for its height, of a body
    /// inside the sphere at `center` with `radius`.
    pub fn views(&self, aspect: f32, center: V3, radius: f32) -> Views {
        let (forward, right, up) = self.frame();
        let eye = sub(self.target, scale(forward, self.distance));
        let back = scale(forward, -1.0);
        let view: M4 = [
            right[0],
            up[0],
            back[0],
            0.0, //
            right[1],
            up[1],
            back[1],
            0.0, //
            right[2],
            up[2],
            back[2],
            0.0, //
            -dot(right, eye),
            -dot(up, eye),
            -dot(back, eye),
            1.0,
        ];
        // Depth runs from just in front of the body to just behind it.
        let off = sub(self.target, center);
        let reach = dot(off, off).sqrt() + radius * 1.5;
        let far = self.distance + reach;
        let tan = (FIELD / 2.0).tan();
        let mut proj = [0.0; 16];
        let eye4 = if self.parallel {
            let near = self.distance - reach;
            let half = self.distance * tan;
            proj[0] = 1.0 / (half * aspect);
            proj[5] = 1.0 / half;
            proj[10] = 1.0 / (near - far);
            proj[14] = near / (near - far);
            proj[15] = 1.0;
            [back[0], back[1], back[2], 0.0]
        } else {
            let near = (self.distance - reach).max(self.distance * 0.02);
            proj[0] = 1.0 / (tan * aspect);
            proj[5] = 1.0 / tan;
            proj[10] = far / (near - far);
            proj[11] = -1.0;
            proj[14] = near * far / (near - far);
            [eye[0], eye[1], eye[2], 1.0]
        };
        // The light sits over the viewer's left shoulder.
        let light = add(back, add(scale(up, 0.55), scale(right, -0.40)));
        Views { view_proj: mul(&proj, &view), eye: eye4, light }
    }

    /// The line of sight through a place in the drawing: where it starts
    /// and the unit vector it runs along. `x` and `y` run from -1 at the left
    /// and bottom to 1 at the right and top.
    pub fn ray(&self, x: f32, y: f32, aspect: f32) -> (V3, V3) {
        let (forward, right, up) = self.frame();
        let eye = sub(self.target, scale(forward, self.distance));
        let tan = (FIELD / 2.0).tan();
        let across = add(scale(right, x * tan * aspect), scale(up, y * tan));
        if self.parallel {
            return (add(eye, scale(across, self.distance)), forward);
        }
        let along = add(forward, across);
        let length = dot(along, along).sqrt();
        (eye, scale(along, 1.0 / length))
    }

    /// The views for the axes drawn in the corner: the same turn, no slide.
    pub fn compass(&self) -> Views {
        let turned = Camera { target: [0.0; 3], distance: 4.0, parallel: true, ..*self };
        turned.views(1.0, [0.0; 3], 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where a point lands: clip coordinates `[x, y, z, w]`.
    fn apply(m: &M4, p: V3) -> [f32; 4] {
        let mut out = [0.0; 4];
        for (row, o) in out.iter_mut().enumerate() {
            *o = m[row] * p[0] + m[4 + row] * p[1] + m[8 + row] * p[2] + m[12 + row];
        }
        out
    }

    fn on_screen(m: &M4, p: V3) -> [f32; 3] {
        let c = apply(m, p);
        [c[0] / c[3], c[1] / c[3], c[2] / c[3]]
    }

    #[test]
    fn each_named_view_looks_the_way_its_name_says() {
        let mut c = Camera::new();
        c.fit([0.0; 3], 1.0, 1.0);
        for parallel in [false, true] {
            c.parallel = parallel;
            // Front: X to the right, Z up. Top: X right, Y up. Right: Y right, Z up.
            let cases = [
                (Look::Front, [0.5, 0.0, 0.0], [0.0, 0.0, 0.5]),
                (Look::Top, [0.5, 0.0, 0.0], [0.0, 0.5, 0.0]),
                (Look::Right, [0.0, 0.5, 0.0], [0.0, 0.0, 0.5]),
            ];
            for (look, rightward, upward) in cases {
                c.look(look);
                let m = c.views(1.0, [0.0; 3], 1.0).view_proj;
                let r = on_screen(&m, rightward);
                let u = on_screen(&m, upward);
                assert!(r[0] > 0.1 && r[1].abs() < 1e-4, "{look:?}: right is at {r:?}");
                assert!(u[1] > 0.1 && u[0].abs() < 1e-4, "{look:?}: up is at {u:?}");
            }
        }
    }

    #[test]
    fn a_fitted_body_is_wholly_in_view_from_every_side() {
        let (center, radius) = ([10.0, -4.0, 2.5], 7.0);
        for aspect in [0.4, 1.0, 2.5] {
            for step in 0..60u8 {
                let mut c = Camera::new();
                c.orbit(f32::from(step) * 37.0, f32::from(step) * 11.0 - 200.0);
                c.parallel = step % 2 == 0;
                c.fit(center, radius, aspect);
                let m = c.views(aspect, center, radius).view_proj;
                for k in 0..6 {
                    let mut p = center;
                    p[k / 2] += if k % 2 == 0 { radius } else { -radius };
                    let s = on_screen(&m, p);
                    let inside =
                        s[0].abs() <= 1.0 && s[1].abs() <= 1.0 && (0.0..=1.0).contains(&s[2]);
                    assert!(inside, "aspect {aspect}, step {step}: {p:?} lands at {s:?}");
                }
            }
        }
    }

    #[test]
    fn the_line_of_sight_through_a_place_passes_through_what_is_drawn_there() {
        let (center, radius) = ([3.0, -1.0, 2.0], 5.0);
        for step in 0..40u8 {
            let mut c = Camera::new();
            c.orbit(f32::from(step) * 23.0, f32::from(step) * 7.0 - 100.0);
            c.parallel = step % 2 == 1;
            let aspect = 0.6 + f32::from(step) * 0.05;
            c.fit(center, radius, aspect);
            let m = c.views(aspect, center, radius).view_proj;
            let p = add(center, [f32::from(step) * 0.1 - 2.0, 1.5, -1.0]);
            let s = on_screen(&m, p);
            let (origin, along) = c.ray(s[0], s[1], aspect);
            assert!((dot(along, along) - 1.0).abs() < 1e-5);
            // The point lies on the line: its offset from the start has no
            // part across the line.
            let off = sub(p, origin);
            let across = sub(off, scale(along, dot(off, along)));
            assert!(dot(across, across).sqrt() < 1e-3, "step {step}: off by {across:?}");
            assert!(dot(off, along) > 0.0, "step {step}: the point is behind the start");
        }
    }

    #[test]
    fn nearer_things_have_less_depth() {
        let mut c = Camera::new();
        c.look(Look::Right);
        c.fit([0.0; 3], 1.0, 1.0);
        for parallel in [false, true] {
            c.parallel = parallel;
            let m = c.views(1.0, [0.0; 3], 1.0).view_proj;
            assert!(on_screen(&m, [0.9, 0.0, 0.0])[2] < on_screen(&m, [-0.9, 0.0, 0.0])[2]);
        }
    }

    #[test]
    fn dragging_and_zooming_stay_within_bounds() {
        let mut c = Camera::new();
        c.fit([0.0; 3], 2.0, 1.5);
        c.orbit(0.0, 1e6);
        assert!(c.pitch <= std::f32::consts::FRAC_PI_2);
        c.zoom(1e6, 2.0);
        assert!(c.distance >= 2.0e-3);
        c.zoom(-1e6, 2.0);
        assert!(c.distance <= 2.0e3 && c.distance.is_finite());
        let before = c.target;
        c.pan(10.0, 0.0, 600.0);
        assert!(sub(c.target, before) != [0.0; 3]);
    }
}
