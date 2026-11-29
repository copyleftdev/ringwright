//! Flux through trimmed faces of surfaces of revolution: cylinders, cones,
//! spheres and tori.
//!
//! Each surface is parametrised by an angle `u` about its axis and a second
//! parameter `v`. The flux of the position vector through a face is the
//! integral of F(u, v) = S . (S_u x S_v) over the face's region D of the
//! parameter plane. With H(u, v) an antiderivative of F in `v`, Green's
//! theorem turns that into a line integral over the boundary of D:
//!
//!   flux = - closed integral of H du
//!
//! H is periodic in `u` for all four surfaces, so a boundary that winds
//! around the axis needs no seam. F and H are closed forms, and the boundary
//! is the face's own loops, so any trimming is handled: nothing here assumes
//! a rectangle in (u, v).
//!
//! The loops must run counter-clockwise about the surface normal, which is
//! S_u x S_v for these parametrisations, so that D lies to the left of each.
//! STEP orients bounds about the face normal; the caller reverses them for a
//! face whose sense is opposite to its surface's.

use crate::geometry::{cross, dot, sub, V3};
use crate::{Res, StepError};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// Axis placement of a surface: origin, axis `z`, reference direction `x`.
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub o: V3,
    pub z: V3,
    pub x: V3,
}

#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Cylinder {
        r: f64,
    },
    /// Radius `r` at the origin, growing by `t` (the tangent of the half angle) per unit of height.
    Cone {
        r: f64,
        t: f64,
    },
    Sphere {
        r: f64,
    },
    Torus {
        major: f64,
        minor: f64,
    },
    /// Any curve swept about the axis: the patch carries its meridian.
    Swept,
}

/// The curve a surface of revolution is swept from, as its distance from the
/// axis and its height along it: the surface's meridian. It is held as a run
/// of short pieces, each a parabola through three samples of the curve, and
/// the parameter `v` counts pieces from the curve's start.
///
/// With rho the distance and h the height, the surface's normal times its
/// area element is rho (h' e_r - rho' z) du dv, and the antiderivative the
/// flux needs comes apart into three integrals along the meridian alone:
/// of rho dh, of rho^2 dh, and of rho h d(rho). They are summed here once,
/// piece by piece, and each piece is exact for its parabola.
#[derive(Debug, Clone)]
pub struct Meridian {
    /// Distance from the axis and height at each sample: two to a piece, and the end.
    at: Vec<(f64, f64)>,
    /// The three integrals from the start to the beginning of each piece.
    sums: Vec<[f64; 3]>,
}

/// Three-point Gauss-Legendre nodes and weights on [-1, 1]: exact to degree five.
const GAUSS_3: [(f64, f64); 3] =
    [(-0.774_596_669_241_483_4, 5.0 / 9.0), (0.0, 8.0 / 9.0), (0.774_596_669_241_483_4, 5.0 / 9.0)];

impl Meridian {
    /// From samples along the curve: an odd number, three at least.
    pub fn new(at: Vec<(f64, f64)>) -> Option<Meridian> {
        if at.len() < 3
            || at.len().is_multiple_of(2)
            || at.iter().any(|p| !(p.0.is_finite() && p.1.is_finite()))
        {
            return None;
        }
        let mut meridian = Meridian { at, sums: Vec::new() };
        let mut total = [0.0; 3];
        for piece in 0..meridian.pieces() {
            meridian.sums.push(total);
            let part = meridian.within(piece, 1.0);
            total = [total[0] + part[0], total[1] + part[1], total[2] + part[2]];
        }
        Some(meridian)
    }

    fn pieces(&self) -> usize {
        (self.at.len() - 1) / 2
    }

    /// The piece `v` falls in, and where in it, from -1 to 1.
    fn locate(&self, v: f64) -> (usize, f64) {
        let last = self.pieces() - 1;
        let held = v.clamp(0.0, self.pieces() as f64);
        // In range by the clamp; a NaN becomes piece 0.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let piece = (held.floor() as usize).min(last);
        (piece, 2.0 * (held - piece as f64) - 1.0)
    }

    /// Distance from the axis and height at `t` of a piece, and their rates of change in `t`.
    fn on(&self, piece: usize, t: f64) -> [f64; 4] {
        let (a, b, c) = (self.at[2 * piece], self.at[2 * piece + 1], self.at[2 * piece + 2]);
        let value =
            |p0: f64, p1: f64, p2: f64| p1 + t * (p2 - p0) / 2.0 + t * t * ((p0 + p2) / 2.0 - p1);
        let rate = |p0: f64, p1: f64, p2: f64| (p2 - p0) / 2.0 + 2.0 * t * ((p0 + p2) / 2.0 - p1);
        [value(a.0, b.0, c.0), value(a.1, b.1, c.1), rate(a.0, b.0, c.0), rate(a.1, b.1, c.1)]
    }

    /// The three integrals over one piece, from its start as far as `t`.
    fn within(&self, piece: usize, t: f64) -> [f64; 3] {
        let half = (t + 1.0) / 2.0;
        let mut sum = [0.0; 3];
        for (node, weight) in GAUSS_3 {
            let [rho, h, d_rho, d_h] = self.on(piece, -1.0 + half * (node + 1.0));
            let w = weight * half;
            sum = [
                sum[0] + w * rho * d_h,
                sum[1] + w * rho * rho * d_h,
                sum[2] + w * rho * h * d_rho,
            ];
        }
        sum
    }

    /// Distance from the axis at `v`, and the three integrals from the start to `v`.
    fn to(&self, v: f64) -> (f64, [f64; 3]) {
        let (piece, t) = self.locate(v);
        let (base, part) = (self.sums[piece], self.within(piece, t));
        (self.on(piece, t)[0], [base[0] + part[0], base[1] + part[1], base[2] + part[2]])
    }

    /// The `v` of the point of the meridian nearest to a distance and height, and how far off it is.
    fn nearest(&self, rho: f64, h: f64) -> (f64, f64) {
        let apart = |p: (f64, f64)| (p.0 - rho).hypot(p.1 - h);
        let closest = (0..self.at.len())
            .min_by(|a, b| apart(self.at[*a]).total_cmp(&apart(self.at[*b])))
            .unwrap_or(0);
        let mut best = (closest as f64 / 2.0, apart(self.at[closest]));
        // The nearest point is in a piece the nearest sample belongs to.
        for piece in [closest.saturating_sub(1) / 2, (closest / 2).min(self.pieces() - 1)] {
            let mut t = 0.0_f64;
            // Newton's method on the squared distance; a parabola's is a quartic, and this settles in a few steps.
            for _ in 0..12 {
                let [r, z, d_r, d_z] = self.on(piece, t);
                let (a, b, c) =
                    (self.at[2 * piece], self.at[2 * piece + 1], self.at[2 * piece + 2]);
                let (dd_r, dd_z) = (a.0 + c.0 - 2.0 * b.0, a.1 + c.1 - 2.0 * b.1);
                let slope = (r - rho) * d_r + (z - h) * d_z;
                let curve = d_r * d_r + d_z * d_z + (r - rho) * dd_r + (z - h) * dd_z;
                if curve.abs() < 1e-300 {
                    break;
                }
                t = (t - slope / curve).clamp(-1.0, 1.0);
            }
            let [r, z, ..] = self.on(piece, t);
            let off = (r - rho).hypot(z - h);
            if off < best.1 {
                best = (piece as f64 + (t + 1.0) / 2.0, off);
            }
        }
        best
    }

    /// The meridian a distance `d` off this one, on the side its surface's normal points to.
    /// `slopes` are the rates of change of distance and height along the curve at each sample.
    pub fn offset(&self, slopes: &[(f64, f64)], d: f64) -> Option<Meridian> {
        if slopes.len() != self.at.len() {
            return None;
        }
        let moved = self.at.iter().zip(slopes).map(|((rho, h), (d_rho, d_h))| {
            let s = d_rho.hypot(*d_h);
            (rho + d * d_h / s, h - d * d_rho / s)
        });
        Meridian::new(moved.collect())
    }
}

impl Kind {
    pub fn name(&self) -> &'static str {
        match self {
            Kind::Cylinder { .. } => "cylinder",
            Kind::Cone { .. } => "cone",
            Kind::Sphere { .. } => "sphere",
            Kind::Torus { .. } => "torus",
            Kind::Swept => "surface of revolution",
        }
    }
}

/// A piece of boundary longer than this in `u` is integrated in steps of it.
const STEP_U: f64 = 0.01;
/// A bound may be this far from its surface, relative to its own extent.
const ON_SURFACE_TOLERANCE: f64 = 1e-2;
/// Loops wind around the axis a whole number of times, to within this.
const WINDING_TOLERANCE: f64 = 1e-6;

/// The surface with the origin's coordinates in its own frame.
struct Patch<'a> {
    /// The meridian of a swept surface; the other kinds are closed forms.
    meridian: Option<&'a Meridian>,
    kind: Kind,
    frame: Frame,
    y: V3,
    /// Origin along x, y and z of the frame.
    a: f64,
    b: f64,
    c: f64,
}

impl Patch<'_> {
    /// The value of `v` where `u` is undefined, if the point is such a place.
    fn singular(&self, radial: f64, height: f64, scale: f64) -> Option<f64> {
        if radial > 1e-9 * scale {
            return None;
        }
        match self.kind {
            Kind::Cone { r, t } => Some(-r / t),
            Kind::Sphere { .. } => Some(if height >= 0.0 { FRAC_PI_2 } else { -FRAC_PI_2 }),
            Kind::Cylinder { .. } | Kind::Torus { .. } => None,
            Kind::Swept => self.meridian.map(|m| m.nearest(0.0, height).0),
        }
    }

    /// Parameters of a point on the surface. `u` is `None` on the axis.
    fn parameters(&self, p: V3) -> (Option<f64>, f64) {
        let d = sub(p, self.frame.o);
        let (px, py, height) = (dot(d, self.frame.x), dot(d, self.y), dot(d, self.frame.z));
        let radial = px.hypot(py);
        let scale = 1.0 + radial.abs() + height.abs();
        if let Some(v) = self.singular(radial, height, scale) {
            return (None, v);
        }
        let v = match self.kind {
            Kind::Cylinder { .. } | Kind::Cone { .. } => height,
            Kind::Sphere { r } => (height / r).clamp(-1.0, 1.0).asin(),
            Kind::Torus { major, .. } => height.atan2(radial - major),
            Kind::Swept => self.meridian.map_or(0.0, |m| m.nearest(radial, height).0),
        };
        (Some(py.atan2(px)), v)
    }

    /// How far a point is from the surface. A bound that is not on its
    /// surface means the surface was misread (a unit, an axis, a radius), and
    /// integrating over it would give a confident wrong answer.
    fn distance(&self, p: V3) -> f64 {
        let d = sub(p, self.frame.o);
        let (radial, height) = (dot(d, self.frame.x).hypot(dot(d, self.y)), dot(d, self.frame.z));
        match self.kind {
            Kind::Cylinder { r } => (radial - r).abs(),
            // Measured across the axis; within a factor of the true distance.
            Kind::Cone { r, t } => (radial - (r + t * height).abs()).abs(),
            Kind::Sphere { r } => (radial.hypot(height) - r).abs(),
            Kind::Torus { major, minor } => ((radial - major).hypot(height) - minor).abs(),
            Kind::Swept => self.meridian.map_or(f64::INFINITY, |m| m.nearest(radial, height).1),
        }
    }

    /// An antiderivative in `v` of S . (S_u x S_v), periodic in `u`.
    fn h(&self, u: f64, v: f64) -> f64 {
        let around = self.a * u.cos() + self.b * u.sin();
        match self.kind {
            Kind::Cylinder { r } => v * r * (around + r),
            // Zero at the apex, so the undefined angle there does not matter.
            Kind::Cone { r, t } => (around + r - t * self.c) * (r + t * v).powi(2) / (2.0 * t),
            Kind::Sphere { r } => {
                r * r
                    * (around * (v / 2.0 + (2.0 * v).sin() / 4.0)
                        + self.c * v.sin().powi(2) / 2.0
                        + r * v.sin())
            }
            Kind::Torus { major, minor } => {
                let (sin, cos) = v.sin_cos();
                let band = v / 2.0 + (2.0 * v).sin() / 4.0;
                minor
                    * ((around + major) * (major * sin + minor * band)
                        + self.c * (major * (1.0 - cos) + minor * sin * sin / 2.0)
                        + minor * (major * v + minor * sin))
            }
            Kind::Swept => {
                let Some((rho, [rho_dh, rho2_dh, rho_h_drho])) = self.meridian.map(|m| m.to(v))
                else {
                    return 0.0;
                };
                around * rho_dh + rho2_dh - self.c * rho * rho / 2.0 - rho_h_drho
            }
        }
    }

    /// The integral of H over a full turn of `u` at fixed `v`.
    fn h_full_turn(&self, v: f64) -> f64 {
        const STEPS: usize = 256;
        // H is a trigonometric polynomial of degree one in u: the rectangle rule is exact.
        (0..STEPS).map(|k| self.h(TAU * k as f64 / STEPS as f64, v)).sum::<f64>() * TAU
            / STEPS as f64
    }
}

/// The multiple of a full turn that brings `x` nearest to `to`.
fn near(x: f64, to: f64) -> f64 {
    x + TAU * ((to - x) / TAU).round()
}

/// A closed loop in the parameter plane: `u` (and a torus's `v`) unwrapped so
/// that consecutive samples are close, ending where it began.
///
/// On the axis (a cone's apex, a sphere's pole) the angle is undefined, and
/// the loop turns there by whatever angle closes it: that turn is the
/// degenerate edge at the apex or pole. A loop through one such point is
/// closed exactly. Through several, each turn is taken the short way, and
/// the loop is refused if that does not close it.
fn unwrap(patch: &Patch<'_>, points: &[V3]) -> Res<Vec<(f64, f64)>> {
    let raw: Vec<(Option<f64>, f64)> = points.iter().map(|p| patch.parameters(*p)).collect();
    // Start on a sample with a defined angle, so that every run of axis
    // samples has a defined angle before and after it.
    let Some(start) = raw.iter().position(|(u, _)| u.is_some()) else {
        return Ok(Vec::new());
    };
    let cycle: Vec<(Option<f64>, f64)> =
        raw.iter().cycle().skip(start).take(raw.len() + 1).copied().collect();
    let periodic_v = matches!(patch.kind, Kind::Torus { .. });

    // First pass: how far the loop travels in u between defined angles, and
    // how many times it crosses the axis.
    let (mut travel, mut crossings, mut on_axis) = (0.0, 0usize, false);
    let mut last = cycle.first().and_then(|c| c.0).unwrap_or(0.0);
    for (u, _) in cycle.iter().skip(1) {
        match u {
            Some(u) if on_axis => {
                (last, on_axis) = (*u, false);
            }
            Some(u) => {
                let next = near(*u, last);
                travel += next - last;
                last = next;
            }
            None => {
                crossings += usize::from(!on_axis);
                on_axis = true;
            }
        }
    }

    // Second pass: lay the samples out, turning on the axis as decided.
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(cycle.len() + 2 * crossings);
    let (mut u_last, mut v_last) = (last_defined(&cycle), cycle.first().map_or(0.0, |c| c.1));
    let mut on_axis = false;
    for (u, v) in &cycle {
        let v = if periodic_v { near(*v, v_last) } else { *v };
        match u {
            Some(u) if on_axis => {
                // Leave the axis: the short way round, or, for the only
                // crossing of the loop, exactly the turn that closes it.
                let short = near(*u, u_last);
                u_last = if crossings == 1 { near(short, u_last - travel) } else { short };
                out.push((u_last, v_last));
                out.push((u_last, v));
                on_axis = false;
            }
            Some(u) => {
                u_last = if out.is_empty() { *u } else { near(*u, u_last) };
                out.push((u_last, v));
            }
            None => {
                out.push((u_last, v));
                on_axis = true;
            }
        }
        v_last = v;
    }
    Ok(out)
}

/// The first defined angle of a loop that starts on one.
fn last_defined(cycle: &[(Option<f64>, f64)]) -> f64 {
    cycle.first().and_then(|c| c.0).unwrap_or(0.0)
}

/// What one loop contributes: the integral of H du, the integral of v du,
/// and how far it travels in `u` and `v`.
struct LoopIntegral {
    h_du: f64,
    v_du: f64,
    travel_u: f64,
    travel_v: f64,
}

fn integrate(patch: &Patch<'_>, uv: &[(f64, f64)]) -> LoopIntegral {
    let mut total = LoopIntegral { h_du: 0.0, v_du: 0.0, travel_u: 0.0, travel_v: 0.0 };
    for (p, q) in uv.iter().zip(uv.iter().skip(1)) {
        let (du, dv) = (q.0 - p.0, q.1 - p.1);
        total.travel_u += du;
        total.travel_v += dv;
        total.v_du += (p.1 + q.1) / 2.0 * du;
        // Simpson's rule on pieces no longer than STEP_U in u.
        let pieces = (du.abs() / STEP_U).ceil().clamp(1.0, 1e6);
        let (su, sv) = (du / pieces, dv / pieces);
        let mut k = 0.0;
        while k < pieces {
            let (u0, v0) = (p.0 + su * k, p.1 + sv * k);
            let ends = patch.h(u0, v0) + patch.h(u0 + su, v0 + sv);
            total.h_du += su * (ends + 4.0 * patch.h(u0 + su / 2.0, v0 + sv / 2.0)) / 6.0;
            k += 1.0;
        }
    }
    total
}

/// The flux of the position vector through a face of a surface of revolution,
/// in the direction of the surface normal. `loops` are the face's bounds as
/// closed polylines, counter-clockwise about the surface normal.
pub fn flux(frame: Frame, kind: Kind, loops: &[Vec<V3>]) -> Res<f64> {
    flux_of(frame, kind, None, loops)
}

/// The same for a surface swept from any curve, given its meridian.
pub fn flux_swept(frame: Frame, meridian: &Meridian, loops: &[Vec<V3>]) -> Res<f64> {
    flux_of(frame, Kind::Swept, Some(meridian), loops)
}

fn flux_of(frame: Frame, kind: Kind, meridian: Option<&Meridian>, loops: &[Vec<V3>]) -> Res<f64> {
    let patch = Patch {
        meridian,
        kind,
        frame,
        y: cross(frame.z, frame.x),
        a: dot(frame.o, frame.x),
        b: dot(frame.o, cross(frame.z, frame.x)),
        c: dot(frame.o, frame.z),
    };
    let (mut h_du, mut v_du, mut winding) = (0.0, 0.0, 0.0);
    for points in loops.iter().filter(|l| !l.is_empty()) {
        // Judged against the bound's own extent: a misread surface is off by
        // a large part of it, a modelling tolerance by very little.
        let extent = (0..3)
            .map(|k| {
                let (lo, hi) =
                    points.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
                        (lo.min(p[k]), hi.max(p[k]))
                    });
                hi - lo
            })
            .fold(0.0, f64::max);
        // A misread surface puts most of the bound off it; a tolerant
        // vertex puts a sample or two off it.
        let off =
            points.iter().filter(|p| patch.distance(**p) > ON_SURFACE_TOLERANCE * extent).count();
        if 5 * off > points.len() {
            return Err(StepError::Parse(format!(
                "{} face with {off} of {} bound samples off its surface",
                kind.name(),
                points.len()
            )));
        }
        // The loop comes back to its first sample; `unwrap` repeats it at
        // the end, displaced by however far the loop went round.
        let uv = unwrap(&patch, points)?;
        let part = integrate(&patch, &uv);
        if (part.travel_v / TAU).abs() > WINDING_TOLERANCE {
            return Err(StepError::Unsupported(format!(
                "{} face whose bound winds around the tube",
                kind.name()
            )));
        }
        let turns = part.travel_u / TAU;
        if (turns - turns.round()).abs() > WINDING_TOLERANCE {
            return Err(StepError::Parse(format!(
                "{} face with a bound that does not close",
                kind.name()
            )));
        }
        h_du += part.h_du;
        v_du += part.v_du;
        winding += turns.round();
    }
    // With no edge bounds at all the face is the whole surface.
    let area = if loops.iter().all(Vec::is_empty) { -1.0 } else { -v_du };
    Ok(-h_du + natural_boundary(&patch, winding, area)?)
}

/// What the edges of the parameter domain contribute when the loops alone do
/// not close the region: a sphere's poles, a cone's apex, or the whole of a
/// closed surface.
/// `area` is the signed area the loops enclose in the parameter plane.
fn natural_boundary(patch: &Patch<'_>, winding: f64, area: f64) -> Res<f64> {
    let open = || {
        StepError::Unsupported(format!(
            "{} face that is not closed by its bounds",
            patch.kind.name()
        ))
    };
    match patch.kind {
        Kind::Sphere { .. } => {
            // A region left open towards a pole is closed by the pole itself,
            // a degenerate edge run against u at the top and with u at the bottom.
            let top = patch.h_full_turn(FRAC_PI_2);
            let bottom = patch.h_full_turn(-FRAC_PI_2);
            if winding == 1.0 {
                Ok(top)
            } else if winding == -1.0 {
                Ok(-bottom)
            } else if winding == 0.0 {
                // Loops that enclose a negative area are holes in the whole sphere.
                Ok(if area < 0.0 { top - bottom } else { 0.0 })
            } else {
                Err(open())
            }
        }
        // A cone's apex closes a region that runs down (or up) to it, and H
        // is zero there, so it adds nothing.
        Kind::Cone { t, .. } if winding == -t.signum() => Ok(0.0),
        Kind::Torus { major, minor } if winding == 0.0 && area < 0.0 => {
            // Holes in a whole torus: three times its volume, minus the holes.
            Ok(6.0 * PI * PI * major * minor * minor)
        }
        _ if winding == 0.0 => Ok(0.0),
        _ => Err(open()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Frame = Frame { o: [3.0, -2.0, 5.0], z: [0.0, 0.0, 1.0], x: [1.0, 0.0, 0.0] };

    fn point(kind: Kind, u: f64, v: f64) -> V3 {
        let (rho, h) = match kind {
            Kind::Cylinder { r } => (r, v),
            Kind::Cone { r, t } => (r + t * v, v),
            Kind::Sphere { r } => (r * v.cos(), r * v.sin()),
            Kind::Torus { major, minor } => (major + minor * v.cos(), minor * v.sin()),
            Kind::Swept => (0.0, 0.0),
        };
        [FRAME.o[0] + rho * u.cos(), FRAME.o[1] + rho * u.sin(), FRAME.o[2] + h]
    }

    /// A loop along `v = at` once around the axis, counter-clockwise or not.
    fn ring(kind: Kind, at: f64, forward: bool) -> Vec<V3> {
        let n = 2000;
        (0..n)
            .map(|k| point(kind, TAU * (if forward { k } else { n - k }) as f64 / n as f64, at))
            .collect()
    }

    /// A rectangle in the parameter plane, counter-clockwise.
    fn rectangle(kind: Kind, u: (f64, f64), v: (f64, f64)) -> Vec<V3> {
        let n = 400;
        let t = |k: usize| k as f64 / n as f64;
        let mut out = Vec::new();
        out.extend((0..n).map(|k| point(kind, u.0 + (u.1 - u.0) * t(k), v.0)));
        out.extend((0..n).map(|k| point(kind, u.1, v.0 + (v.1 - v.0) * t(k))));
        out.extend((0..n).map(|k| point(kind, u.1 + (u.0 - u.1) * t(k), v.1)));
        out.extend((0..n).map(|k| point(kind, u.0, v.1 + (v.0 - v.1) * t(k))));
        out
    }

    /// The flux by brute force: a midpoint rule over the parameter rectangle.
    fn brute(kind: Kind, u: (f64, f64), v: (f64, f64)) -> f64 {
        let n = 600;
        let (du, dv) = ((u.1 - u.0) / n as f64, (v.1 - v.0) / n as f64);
        let e = 1e-5;
        let mut total = 0.0;
        for i in 0..n {
            for j in 0..n {
                let (uu, vv) = (u.0 + du * (i as f64 + 0.5), v.0 + dv * (j as f64 + 0.5));
                let p = point(kind, uu, vv);
                let su = sub(point(kind, uu + e, vv), point(kind, uu - e, vv));
                let sv = sub(point(kind, uu, vv + e), point(kind, uu, vv - e));
                total += dot(p, cross(su, sv)) / (4.0 * e * e) * du * dv;
            }
        }
        total
    }

    #[test]
    fn a_patch_of_each_surface_matches_brute_force_integration() {
        let cases = [
            (Kind::Cylinder { r: 3.0 }, (0.3, 2.1), (-1.0, 4.0)),
            (Kind::Cone { r: 4.0, t: 0.5 }, (-1.0, 1.7), (-2.0, 3.0)),
            (Kind::Sphere { r: 5.0 }, (0.2, 2.9), (-0.7, 1.1)),
            (Kind::Torus { major: 6.0, minor: 2.0 }, (1.0, 4.0), (-0.9, 2.0)),
        ];
        for (kind, u, v) in cases {
            let got = flux(FRAME, kind, &[rectangle(kind, u, v)]).unwrap();
            let want = brute(kind, u, v);
            assert!((got - want).abs() < 1e-5 * want.abs(), "{}: {got} vs {want}", kind.name());
        }
    }

    #[test]
    fn closed_bodies_have_three_times_their_volume() {
        // A whole sphere, as STEP writes it: no edge bounds at all.
        let sphere = Kind::Sphere { r: 5.0 };
        let whole = flux(FRAME, sphere, &[]).unwrap();
        assert!((whole - 4.0 * PI * 125.0).abs() < 1e-9 * whole);
        // The same sphere as two caps that meet on a circle of latitude.
        let upper = flux(FRAME, sphere, &[ring(sphere, 0.4, true)]).unwrap();
        let lower = flux(FRAME, sphere, &[ring(sphere, 0.4, false)]).unwrap();
        assert!((upper + lower - whole).abs() < 1e-6 * whole, "{upper} + {lower} vs {whole}");
        // A band between two latitudes needs neither pole.
        let band =
            flux(FRAME, sphere, &[ring(sphere, -0.3, true), ring(sphere, 0.4, false)]).unwrap();
        let south = flux(FRAME, sphere, &[ring(sphere, -0.3, false)]).unwrap();
        assert!((band + upper + south - whole).abs() < 1e-6 * whole);

        // A cylinder wall between two rims, wherever the cylinder stands.
        let cylinder = Kind::Cylinder { r: 3.0 };
        let wall = flux(FRAME, cylinder, &[ring(cylinder, 0.0, true), ring(cylinder, 8.0, false)])
            .unwrap();
        assert!((wall - 2.0 * PI * 9.0 * 8.0).abs() < 1e-6 * wall, "{wall}");

        // A torus as two half tubes, outer and inner, that meet top and bottom.
        let torus = Kind::Torus { major: 6.0, minor: 2.0 };
        let outer = [ring(torus, -FRAC_PI_2, true), ring(torus, FRAC_PI_2, false)];
        let inner = [ring(torus, FRAC_PI_2, true), ring(torus, 3.0 * FRAC_PI_2, false)];
        let both = flux(FRAME, torus, &outer).unwrap() + flux(FRAME, torus, &inner).unwrap();
        let want = 6.0 * PI * PI * 6.0 * 4.0;
        assert!((both - want).abs() < 1e-6 * want, "{both} vs {want}");
    }

    #[test]
    fn a_cone_frustum_and_a_cone_to_its_apex() {
        // Radius 4 at the origin, 0.5 per unit height: apex at v = -8.
        let cone = Kind::Cone { r: 4.0, t: 0.5 };
        let frustum = flux(FRAME, cone, &[ring(cone, 0.0, true), ring(cone, 6.0, false)]).unwrap();
        assert!((frustum - brute(cone, (0.0, TAU), (0.0, 6.0))).abs() < 1e-5 * frustum.abs());
        // Down to the apex: one rim, and a seam that runs to the apex and back.
        let mut to_apex = ring(cone, 0.0, false);
        to_apex.push(point(cone, 0.0, 0.0));
        to_apex.push(point(cone, 0.0, -8.0));
        let pointed = flux(FRAME, cone, &[to_apex]).unwrap();
        assert!(
            (pointed - brute(cone, (0.0, TAU), (-8.0, 0.0))).abs() < 1e-5 * pointed.abs(),
            "{pointed}"
        );
    }

    #[test]
    fn half_a_cone_from_its_apex() {
        // As a drill point is written: the loop starts at the apex, runs up a
        // generator, half way round, and back down another generator.
        let cone = Kind::Cone { r: 0.0625, t: 1.664 };
        let apex = -0.0625 / 1.664;
        for (from, to, top) in [(0.0, PI, 0.0), (PI, TAU, 0.0), (0.0, PI, 0.05), (-PI, 0.0, 0.02)] {
            let n = 2048;
            // Up the generator at `from`, round to `to`, back down: clockwise
            // in the parameter plane.
            let mut clockwise = vec![point(cone, from, apex), point(cone, from, top)];
            clockwise
                .extend((1..n).map(|k| point(cone, from + (to - from) * k as f64 / n as f64, top)));
            clockwise.push(point(cone, to, top));
            let want = brute(cone, (from, to), (apex, top));
            let got = flux(FRAME, cone, &[clockwise.clone()]).unwrap();
            assert!(
                (got + want).abs() < 1e-4 * want.abs(),
                "{from}..{to} to {top}: {got} vs {}",
                -want
            );
            clockwise.reverse();
            let back = flux(FRAME, cone, &[clockwise]).unwrap();
            assert!(
                (back - want).abs() < 1e-4 * want.abs(),
                "reversed {from}..{to}: {back} vs {want}"
            );
        }
    }

    #[test]
    fn a_bound_around_the_tube_is_refused() {
        let torus = Kind::Torus { major: 6.0, minor: 2.0 };
        let around_tube: Vec<V3> =
            (0..500).map(|k| point(torus, 0.5, TAU * k as f64 / 500.0)).collect();
        assert!(matches!(flux(FRAME, torus, &[around_tube]), Err(StepError::Unsupported(_))));
    }

    /// The meridian of one of the closed-form surfaces between two values of
    /// its own `v`, sampled as a swept surface's is.
    fn meridian_of(kind: Kind, v: (f64, f64)) -> Meridian {
        let n = 4096;
        let at = (0..=n)
            .map(|k| {
                let p = point(kind, 0.0, v.0 + (v.1 - v.0) * k as f64 / n as f64);
                (p[0] - FRAME.o[0], p[2] - FRAME.o[2])
            })
            .collect();
        Meridian::new(at).unwrap()
    }

    #[test]
    fn a_swept_surface_gives_the_flux_of_the_closed_form_it_matches() {
        // A patch of each surface, read once by its closed form and once as a curve swept about the axis.
        let cases = [
            (Kind::Torus { major: 3.0, minor: 5.0 }, (-0.2, 1.3), (0.1, 1.4)),
            (Kind::Torus { major: 9.0, minor: 2.0 }, (0.4, 2.9), (-1.0, 2.0)),
            (Kind::Cone { r: 4.0, t: 0.5 }, (0.3, 2.0), (-1.0, 6.0)),
            (Kind::Sphere { r: 7.0 }, (-1.0, 1.0), (-0.9, 1.1)),
            (Kind::Cylinder { r: 2.5 }, (0.0, 3.0), (1.0, 8.0)),
        ];
        for (kind, u, v) in cases {
            let bound = rectangle(kind, u, v);
            let exact = flux(FRAME, kind, std::slice::from_ref(&bound)).unwrap();
            // The meridian runs a little past the patch each way, as a file's curve may.
            let wide = (v.0 - 0.05, v.1 + 0.05);
            let swept =
                flux_swept(FRAME, &meridian_of(kind, wide), std::slice::from_ref(&bound)).unwrap();
            assert!(
                (swept - exact).abs() < 1e-7 * exact.abs(),
                "{kind:?}: {swept} against {exact}"
            );
            // Run the other way, the curve's normal is the other way. The same bound then runs
            // clockwise about it, which gives the same number: the flux through the face along
            // the first normal. Turned to run counter-clockwise about the new one, it is the
            // flux along the new normal, the opposite.
            let other = meridian_of(kind, (wide.1, wide.0));
            let same = flux_swept(FRAME, &other, std::slice::from_ref(&bound)).unwrap();
            assert!((same - exact).abs() < 1e-7 * exact.abs(), "{kind:?}: {same} against {exact}");
            let turned: Vec<V3> = bound.iter().rev().copied().collect();
            let back = flux_swept(FRAME, &other, &[turned]).unwrap();
            assert!((back + exact).abs() < 1e-7 * exact.abs(), "{kind:?}: {back} against {exact}");
        }
    }

    #[test]
    fn a_meridian_set_off_is_the_meridian_of_the_offset_surface() {
        // A torus of minor radius 5 set off by -2 along its normal is one of minor radius 3.
        let (outer, inner) =
            (Kind::Torus { major: 9.0, minor: 5.0 }, Kind::Torus { major: 9.0, minor: 3.0 });
        let v = (0.2, 1.4);
        let meridian = meridian_of(outer, v);
        let n = 4096;
        let slopes: Vec<(f64, f64)> = (0..=n)
            .map(|k| {
                let at = v.0 + (v.1 - v.0) * k as f64 / n as f64;
                (-5.0 * at.sin(), 5.0 * at.cos())
            })
            .collect();
        let moved = meridian.offset(&slopes, -2.0).unwrap();
        let bound = rectangle(inner, (0.3, 1.9), (0.3, 1.3));
        let exact = flux(FRAME, inner, std::slice::from_ref(&bound)).unwrap();
        let swept = flux_swept(FRAME, &moved, &[bound]).unwrap();
        assert!((swept - exact).abs() < 1e-7 * exact.abs(), "{swept} against {exact}");
        assert!(
            meridian.offset(&slopes[1..], -2.0).is_none()
                && Meridian::new(vec![(1.0, 0.0); 4]).is_none()
        );
    }
}
