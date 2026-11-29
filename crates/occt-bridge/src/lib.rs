//! Ringwright's own bridge to Open CASCADE Technology.
//!
//! The C++ half (`cpp/bridge.cpp`) is shaped around what the geometry worker
//! needs: a body is built feature by feature, and the provenance of every face
//! (which feature first created it, in which output role) is carried through
//! each boolean using the kernel's own history. On top of that the bridge
//! exposes the kernel's validity verdict, exact mass properties, B-rep edges, a
//! tessellation and a STEP export to memory.
//!
//! This module is the only `unsafe` code in Ringwright's OCCT path.

use std::ffi::{c_char, c_void, CStr};
use std::ptr::NonNull;

#[allow(non_camel_case_types)]
mod ffi {
    use super::*;

    #[repr(C)]
    pub struct rw_body {
        _private: [u8; 0],
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct rw_summary {
        pub solids: u32,
        pub shells: u32,
        pub faces: u32,
        pub edges: u32,
        pub vertices: u32,
        pub valid: i32,
        pub volume: f64,
        pub area: f64,
        pub centroid: [f64; 3],
        pub bbox_min: [f64; 3],
        pub bbox_max: [f64; 3],
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct rw_face {
        pub feature: u32,
        pub role: u32,
        pub index: u32,
        pub surface: u32,
        pub area: f64,
        pub centroid: [f64; 3],
        pub direction: [f64; 3],
        pub origin: [f64; 3],
        pub radius: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct rw_face_id {
        pub feature: u32,
        pub role: u32,
        pub index: u32,
        pub face: u32,
    }

    #[repr(C)]
    pub struct rw_arc {
        pub edge: u32,
        pub clockwise: u32,
        pub center: [f64; 2],
    }

    #[repr(C)]
    pub struct rw_profile {
        pub xy: *const f64,
        pub n: usize,
        pub arcs: *const rw_arc,
        pub n_arcs: usize,
        pub origin: [f64; 3],
        pub x: [f64; 3],
        pub y: [f64; 3],
    }

    pub type rw_points_fn = unsafe extern "C" fn(ctx: *mut c_void, xyz: *const f64, points: usize);
    pub type rw_bytes_fn = unsafe extern "C" fn(ctx: *mut c_void, bytes: *const c_char, len: usize);
    pub type rw_line_fn = unsafe extern "C" fn(
        ctx: *mut c_void,
        kind: i32,
        hidden: i32,
        xy: *const f64,
        points: usize,
    );

    extern "C" {
        pub fn rw_occt_version() -> *const c_char;
        pub fn rw_last_error() -> *const c_char;
        pub fn rw_prism(
            onto: *mut rw_body,
            mode: i32,
            profile: *const rw_profile,
            from: f64,
            to: f64,
            feature: u32,
        ) -> *mut rw_body;
        pub fn rw_loft(
            onto: *mut rw_body,
            mode: i32,
            sections: *const rw_profile,
            n: usize,
            smooth: i32,
            feature: u32,
        ) -> *mut rw_body;
        pub fn rw_pipe(
            onto: *mut rw_body,
            mode: i32,
            profile: *const rw_profile,
            path: *const f64,
            n: usize,
            feature: u32,
        ) -> *mut rw_body;
        pub fn rw_revolve(
            onto: *mut rw_body,
            mode: i32,
            profile: *const rw_profile,
            axis: i32,
            angle: f64,
            feature: u32,
        ) -> *mut rw_body;
        pub fn rw_import_step(bytes: *const c_char, len: usize, feature: u32) -> *mut rw_body;
        pub fn rw_free(body: *mut rw_body);
        pub fn rw_cut_cylinders(
            body: *mut rw_body,
            centers: *const f64,
            n: usize,
            diameter: f64,
            z0: f64,
            z1: f64,
            feature: u32,
        ) -> i32;
        pub fn rw_cut_boxes(body: *mut rw_body, boxes: *const f64, n: usize, feature: u32) -> i32;
        pub fn rw_fillet_vertical(
            body: *mut rw_body,
            xy: *const f64,
            n: usize,
            radius: f64,
            feature: u32,
        ) -> i32;
        pub fn rw_blend_edges(
            body: *mut rw_body,
            pairs: *const rw_face_id,
            groups: *const u32,
            n: usize,
            kind: i32,
            size: f64,
            feature: u32,
        ) -> i32;
        pub fn rw_shell(
            body: *mut rw_body,
            open: *const rw_face_id,
            n: usize,
            thickness: f64,
            feature: u32,
        ) -> i32;
        pub fn rw_summarize(body: *mut rw_body, precise: i32, out: *mut rw_summary) -> i32;
        pub fn rw_face_at(body: *mut rw_body, i: u32, out: *mut rw_face) -> i32;
        pub fn rw_edges(
            body: *mut rw_body,
            deflection: f64,
            emit: rw_points_fn,
            ctx: *mut c_void,
        ) -> i32;
        pub fn rw_mesh(
            body: *mut rw_body,
            deflection: f64,
            vertices: *mut u32,
            triangles: *mut u32,
        ) -> i32;
        pub fn rw_mesh_copy(
            body: *mut rw_body,
            positions: *mut f64,
            vertices: u32,
            indices: *mut u32,
            triangles: u32,
        ) -> i32;
        pub fn rw_mesh_faces(body: *mut rw_body, counts: *mut u32, faces: u32) -> i32;
        pub fn rw_step(body: *mut rw_body, emit: rw_bytes_fn, ctx: *mut c_void) -> i32;
        pub fn rw_project(
            body: *mut rw_body,
            toward: *const f64,
            x: *const f64,
            deflection: f64,
            emit: rw_line_fn,
            ctx: *mut c_void,
        ) -> i32;
    }
}

// The C++ side asserts the same sizes (`static_assert` in bridge.cpp).
const _: () = assert!(std::mem::size_of::<ffi::rw_summary>() == 112);
const _: () = assert!(std::mem::size_of::<ffi::rw_face>() == 104);
const _: () = assert!(std::mem::size_of::<ffi::rw_arc>() == 24);
const _: () = assert!(std::mem::size_of::<ffi::rw_face_id>() == 16);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<ffi::rw_profile>() == 104);

/// What one call may be asked to build; mirrored in bridge.h.
pub const PROFILE_POINTS_MAX: usize = 1024;
pub const TOOLS_MAX: usize = 4096;

/// What a projected line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// An edge where faces meet at an angle.
    Sharp,
    /// An edge where faces meet tangentially.
    Smooth,
    /// The silhouette of a curved face: not an edge of the body.
    Outline,
}

/// One line of a projection, on the drawing plane.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub kind: LineKind,
    /// The body hides it from the viewer.
    pub hidden: bool,
    pub points: Vec<[f64; 2]>,
}

/// Most lines one projection returns.
pub const LINES_MAX: usize = 1 << 20;

/// A failure reported by the kernel or the bridge.
#[derive(Debug, Clone, PartialEq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn last_error() -> Error {
    // SAFETY: rw_last_error returns a NUL-terminated string owned by the bridge
    // that stays valid until the next bridge call on this thread.
    Error(unsafe { CStr::from_ptr(ffi::rw_last_error()) }.to_string_lossy().into_owned())
}

/// A count from the bridge. `u32` always fits `usize` on the 32- and 64-bit
/// targets OCCT supports.
fn count(n: u32) -> usize {
    const _: () = assert!(usize::BITS >= u32::BITS);
    n as usize
}

/// A precondition of the bridge, checked before the boundary is crossed.
fn require(holds: bool, what: &str) -> Result<(), Error> {
    if holds {
        Ok(())
    } else {
        Err(Error(format!("bridge precondition violated: {what}")))
    }
}

fn check(code: i32) -> Result<(), Error> {
    if code == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// The OCCT release the bridge was compiled against.
pub fn occt_version() -> String {
    // SAFETY: returns a static NUL-terminated string.
    unsafe { CStr::from_ptr(ffi::rw_occt_version()) }.to_string_lossy().into_owned()
}

/// Output role of a face, relative to the feature that first created it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// The kernel produced a face the bridge could not trace to a feature.
    Unknown,
    /// Extrusion: the face on the sketch plane.
    StartCap,
    /// Extrusion: the face at full depth.
    EndCap,
    /// Extrusion: the face swept from profile edge `index`.
    Side,
    /// Cut: a lateral face left by tool `index`.
    Wall,
    /// Cut: a face left by tool `index` that is normal to the tool axis.
    Floor,
    /// Fillet: the blend along corner `index`.
    Fillet,
    /// Import: face number `index` of the file's shape.
    Imported,
    /// Chamfer: the bevel along edge pair `index`.
    Chamfer,
    /// Shell: an inner wall.
    Shell,
}

impl Role {
    /// The bridge's number for the role.
    fn raw(self) -> u32 {
        match self {
            Role::Unknown => 0,
            Role::StartCap => 1,
            Role::EndCap => 2,
            Role::Side => 3,
            Role::Wall => 4,
            Role::Floor => 5,
            Role::Fillet => 6,
            Role::Imported => 7,
            Role::Chamfer => 8,
            Role::Shell => 9,
        }
    }
}

/// Names faces by their label; `index` `None` matches every index. `face`
/// narrows the name to one face, by its position in `Body::faces`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaceId {
    pub feature: u32,
    pub role: Role,
    pub index: Option<u32>,
    pub face: Option<u32>,
}

impl FaceId {
    fn raw(self) -> ffi::rw_face_id {
        // u32::MAX is the bridge's RW_ANY_INDEX.
        ffi::rw_face_id {
            feature: self.feature,
            role: self.role.raw(),
            index: self.index.unwrap_or(u32::MAX),
            face: self.face.unwrap_or(u32::MAX),
        }
    }
}

/// How an edge is blended: rounded to a radius, or bevelled by a setback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blend {
    Fillet = 0,
    Chamfer = 1,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Surface {
    Plane {
        outward_normal: [f64; 3],
    },
    Cylinder {
        axis: [f64; 3],
        axis_point: [f64; 3],
        radius: f64,
    },
    Cone,
    Sphere,
    Torus,
    /// Bezier or B-spline.
    Spline,
    /// Extrusion or revolution of a curve.
    Swept,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    /// The caller's number for the feature that first created this face.
    pub feature: u32,
    pub role: Role,
    pub index: u32,
    pub surface: Surface,
    pub area: f64,
    pub centroid: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    pub solids: usize,
    pub shells: usize,
    pub faces: usize,
    pub edges: usize,
    pub vertices: usize,
    /// `BRepCheck_Analyzer` verdict on the whole body.
    pub valid: bool,
    /// Exact volume and surface area of the B-rep.
    pub volume: f64,
    pub area: f64,
    pub centroid: [f64; 3],
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
}

/// An arc in place of the straight edge `edge` of a profile: part of the
/// circle about `center` through both ends of the edge, counter-clockwise
/// from the first to the second unless `clockwise`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Arc {
    pub edge: u32,
    pub center: [f64; 2],
    pub clockwise: bool,
}

/// A sketch plane: its origin and two perpendicular unit axes. Its normal is
/// `x` cross `y`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub origin: [f64; 3],
    pub x: [f64; 3],
    pub y: [f64; 3],
}

impl Default for Frame {
    /// The XY plane.
    fn default() -> Self {
        Frame { origin: [0.0; 3], x: [1.0, 0.0, 0.0], y: [0.0, 1.0, 0.0] }
    }
}

/// A closed profile on a sketch plane. Edge `i` runs from point `i` to point
/// `i + 1`, straight unless an arc is given for it.
#[derive(Debug, Clone, Copy)]
pub struct Profile<'a> {
    pub points: &'a [[f64; 2]],
    pub arcs: &'a [Arc],
    pub frame: Frame,
}

impl<'a> Profile<'a> {
    /// A polygon on the XY plane.
    pub fn flat(points: &'a [[f64; 2]]) -> Profile<'a> {
        Profile { points, arcs: &[], frame: Frame::default() }
    }
}

/// An axis of a sketch plane, through its origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    X = 0,
    Y = 1,
}

/// What a sweep does with the solid it makes; the values are the bridge's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    New = 0,
    Join = 1,
    Cut = 2,
}

enum Sweep<'a> {
    Prism { from: f64, to: f64 },
    Revolve { axis: Axis, angle: f64 },
    Pipe { path: &'a [[f64; 3]] },
}

/// Sections in one loft.
pub const SECTIONS_MAX: usize = 64;

/// A body under construction, with the provenance of each of its faces.
pub struct Body {
    raw: NonNull<ffi::rw_body>,
    /// Imported bodies may have spline faces and are measured adaptively.
    precise: bool,
}

impl Drop for Body {
    fn drop(&mut self) {
        // SAFETY: the pointer came from rw_extrude and is freed exactly once.
        unsafe { ffi::rw_free(self.raw.as_ptr()) }
    }
}

impl Body {
    /// Reads a STEP file held in memory, converting lengths to millimetres.
    /// Every face is labelled `Imported` with its ordinal in the file's shape.
    pub fn import_step(step: &str, feature: u32) -> Result<Body, Error> {
        require(feature != 0, "feature numbers start at 1")?;
        require(!step.is_empty(), "the STEP text must not be empty")?;
        // SAFETY: the bridge reads exactly `len` bytes and copies them before returning.
        let ptr = unsafe { ffi::rw_import_step(step.as_ptr().cast(), step.len(), feature) };
        NonNull::new(ptr).map(|raw| Body { raw, precise: true }).ok_or_else(last_error)
    }

    /// The profile in the bridge's own layout. The returned value points into
    /// `profile` and `arcs`, which must outlive the call it is passed to.
    fn raw_profile(
        profile: &Profile,
        arcs: &mut Vec<ffi::rw_arc>,
    ) -> Result<ffi::rw_profile, Error> {
        require(profile.points.len() <= PROFILE_POINTS_MAX, "too many profile points")?;
        require(profile.arcs.len() <= profile.points.len(), "more arcs than profile edges")?;
        arcs.extend(profile.arcs.iter().map(|a| ffi::rw_arc {
            edge: a.edge,
            clockwise: u32::from(a.clockwise),
            center: a.center,
        }));
        Ok(ffi::rw_profile {
            xy: profile.points.as_ptr().cast(),
            n: profile.points.len(),
            arcs: arcs.as_ptr(),
            n_arcs: arcs.len(),
            origin: profile.frame.origin,
            x: profile.frame.x,
            y: profile.frame.y,
        })
    }

    /// Runs one sweep. `onto` is the body to join to or cut from, or `None`
    /// for a new one; the result is the new body, or `None` when `onto` was
    /// changed in place.
    fn sweep(
        onto: Option<&mut Body>,
        mode: Mode,
        profile: &Profile,
        how: Sweep,
        feature: u32,
    ) -> Result<Option<Body>, Error> {
        require(feature != 0, "feature numbers start at 1")?;
        require(
            onto.is_some() != (mode == Mode::New),
            "a new body has no target; a join or cut needs one",
        )?;
        let mut arcs = Vec::with_capacity(profile.arcs.len());
        let raw = Self::raw_profile(profile, &mut arcs)?;
        let target = onto.as_ref().map_or(std::ptr::null_mut(), |b| b.raw.as_ptr());
        // SAFETY: `raw` points at `profile` and `arcs`, both alive for this
        // call; the bridge copies what it needs and keeps neither. `target`
        // is null or a body this wrapper owns.
        let made = unsafe {
            match how {
                Sweep::Prism { from, to } => {
                    ffi::rw_prism(target, mode as i32, &raw, from, to, feature)
                }
                Sweep::Revolve { axis, angle } => {
                    ffi::rw_revolve(target, mode as i32, &raw, axis as i32, angle, feature)
                }
                Sweep::Pipe { path } => {
                    let xyz = path.as_ptr().cast();
                    ffi::rw_pipe(target, mode as i32, &raw, xyz, path.len(), feature)
                }
            }
        };
        let made = NonNull::new(made).ok_or_else(last_error)?;
        Ok(match onto {
            // The bridge returns the body it was given.
            Some(_) => None,
            None => Some(Body { raw: made, precise: false }),
        })
    }

    /// A new body: the profile swept along its plane's normal from height
    /// `from` to `to`. Faces are `StartCap`, `EndCap` and `Side` (index =
    /// profile edge).
    pub fn prism(profile: &Profile, from: f64, to: f64, feature: u32) -> Result<Body, Error> {
        let made = Self::sweep(None, Mode::New, profile, Sweep::Prism { from, to }, feature)?;
        made.ok_or_else(|| Error("the bridge returned no body".into()))
    }

    /// A loft: a new body when `onto` is `None`, else joined to or cut from it.
    fn loft_onto(
        onto: Option<&mut Body>,
        mode: Mode,
        sections: &[Profile],
        smooth: bool,
        feature: u32,
    ) -> Result<Option<Body>, Error> {
        require(feature != 0, "feature numbers start at 1")?;
        require(
            (2..=SECTIONS_MAX).contains(&sections.len()),
            "between 2 and SECTIONS_MAX sections",
        )?;
        let mut arcs: Vec<Vec<ffi::rw_arc>> = Vec::with_capacity(sections.len());
        let mut raw = Vec::with_capacity(sections.len());
        for section in sections {
            let mut own = Vec::with_capacity(section.arcs.len());
            let mut profile = Self::raw_profile(section, &mut own)?;
            // Moving the vector does not move its heap storage, which `profile` points into.
            profile.arcs = own.as_ptr();
            arcs.push(own);
            raw.push(profile);
        }
        let target = onto.as_ref().map_or(std::ptr::null_mut(), |b| b.raw.as_ptr());
        let (smooth, n) = (i32::from(smooth), raw.len());
        // SAFETY: `raw` holds `n` profiles that point at `sections` and
        // `arcs`, all alive for this call. `target` is null or a body this
        // wrapper owns.
        let made = unsafe { ffi::rw_loft(target, mode as i32, raw.as_ptr(), n, smooth, feature) };
        let made = NonNull::new(made).ok_or_else(last_error)?;
        Ok(match onto {
            Some(_) => None,
            None => Some(Body { raw: made, precise: false }),
        })
    }

    /// A new body: the sections joined in order by straight surfaces, point
    /// `i` of each to point `i` of the next.
    pub fn loft(sections: &[Profile], smooth: bool, feature: u32) -> Result<Body, Error> {
        let made = Self::loft_onto(None, Mode::New, sections, smooth, feature)?;
        made.ok_or_else(|| Error("the bridge returned no body".into()))
    }

    /// Joins a loft to this body, or cuts it out.
    pub fn loft_into(
        &mut self,
        sections: &[Profile],
        cut: bool,
        smooth: bool,
        feature: u32,
    ) -> Result<(), Error> {
        let mode = if cut { Mode::Cut } else { Mode::Join };
        Self::loft_onto(Some(self), mode, sections, smooth, feature).map(|_| ())
    }

    /// A new body: the profile swept along the straight segments through
    /// `path`, mitred square at its corners.
    pub fn pipe(profile: &Profile, path: &[[f64; 3]], feature: u32) -> Result<Body, Error> {
        let made = Self::sweep(None, Mode::New, profile, Sweep::Pipe { path }, feature)?;
        made.ok_or_else(|| Error("the bridge returned no body".into()))
    }

    /// Joins the profile swept along `path` to this body, or cuts it out.
    pub fn pipe_into(
        &mut self,
        profile: &Profile,
        path: &[[f64; 3]],
        cut: bool,
        feature: u32,
    ) -> Result<(), Error> {
        let mode = if cut { Mode::Cut } else { Mode::Join };
        Self::sweep(Some(self), mode, profile, Sweep::Pipe { path }, feature).map(|_| ())
    }

    /// A new body: the profile turned about an axis of its plane.
    pub fn revolve(profile: &Profile, axis: Axis, angle: f64, feature: u32) -> Result<Body, Error> {
        let made = Self::sweep(None, Mode::New, profile, Sweep::Revolve { axis, angle }, feature)?;
        made.ok_or_else(|| Error("the bridge returned no body".into()))
    }

    /// Joins a prism of the profile to this body.
    pub fn join_prism(
        &mut self,
        profile: &Profile,
        from: f64,
        to: f64,
        feature: u32,
    ) -> Result<(), Error> {
        Self::sweep(Some(self), Mode::Join, profile, Sweep::Prism { from, to }, feature).map(|_| ())
    }

    /// Cuts a prism of the profile out of this body. Faces it leaves are
    /// `Wall` (index = profile edge) and `Floor`.
    pub fn cut_profile(
        &mut self,
        profile: &Profile,
        from: f64,
        to: f64,
        feature: u32,
    ) -> Result<(), Error> {
        Self::sweep(Some(self), Mode::Cut, profile, Sweep::Prism { from, to }, feature).map(|_| ())
    }

    /// Joins the profile, turned about an axis of its plane, to this body.
    pub fn join_revolve(
        &mut self,
        profile: &Profile,
        axis: Axis,
        angle: f64,
        feature: u32,
    ) -> Result<(), Error> {
        Self::sweep(Some(self), Mode::Join, profile, Sweep::Revolve { axis, angle }, feature)
            .map(|_| ())
    }

    /// Cuts the profile, turned about an axis of its plane, out of this body.
    pub fn cut_revolve(
        &mut self,
        profile: &Profile,
        axis: Axis,
        angle: f64,
        feature: u32,
    ) -> Result<(), Error> {
        Self::sweep(Some(self), Mode::Cut, profile, Sweep::Revolve { axis, angle }, feature)
            .map(|_| ())
    }

    /// Extrudes a closed counter-clockwise polygon on z = 0 along +z.
    pub fn extrude(profile: &[[f64; 2]], depth: f64, feature: u32) -> Result<Body, Error> {
        Body::prism(&Profile::flat(profile), 0.0, depth, feature)
    }

    /// Cuts the prism of a closed polygon on the XY plane between `z0` and `z1`.
    pub fn cut_prism(
        &mut self,
        profile: &[[f64; 2]],
        z0: f64,
        z1: f64,
        feature: u32,
    ) -> Result<(), Error> {
        self.cut_profile(&Profile::flat(profile), z0, z1, feature)
    }

    /// Cuts round holes along z between `z0` and `z1`. Faces the tools leave
    /// behind are labelled `Wall` or `Floor` with index = hole number.
    pub fn cut_cylinders(
        &mut self,
        centers: &[[f64; 2]],
        diameter: f64,
        z0: f64,
        z1: f64,
        feature: u32,
    ) -> Result<(), Error> {
        require(feature != 0, "feature numbers start at 1")?;
        require((1..=TOOLS_MAX).contains(&centers.len()), "between 1 and TOOLS_MAX holes per cut")?;
        // SAFETY: as in `extrude`; the body pointer is valid while `self` lives.
        check(unsafe {
            ffi::rw_cut_cylinders(
                self.raw.as_ptr(),
                centers.as_ptr().cast(),
                centers.len(),
                diameter,
                z0,
                z1,
                feature,
            )
        })
    }

    /// Cuts axis-aligned boxes given as `[x0, y0, z0, x1, y1, z1]`.
    pub fn cut_boxes(&mut self, boxes: &[[f64; 6]], feature: u32) -> Result<(), Error> {
        require(feature != 0, "feature numbers start at 1")?;
        require((1..=TOOLS_MAX).contains(&boxes.len()), "between 1 and TOOLS_MAX boxes per cut")?;
        // SAFETY: [[f64; 6]] is laid out as consecutive doubles.
        check(unsafe {
            ffi::rw_cut_boxes(self.raw.as_ptr(), boxes.as_ptr().cast(), boxes.len(), feature)
        })
    }

    /// Rounds the vertical edges standing on `corners` with one radius. The
    /// blend along corner `i` is labelled `Fillet` with index `i`.
    pub fn fillet_vertical(
        &mut self,
        corners: &[[f64; 2]],
        radius: f64,
        feature: u32,
    ) -> Result<(), Error> {
        require(feature != 0, "feature numbers start at 1")?;
        require(
            (1..=TOOLS_MAX).contains(&corners.len()),
            "between 1 and TOOLS_MAX corners per fillet",
        )?;
        let (xy, n) = (corners.as_ptr().cast(), corners.len());
        // SAFETY: as in `cut_prism`.
        check(unsafe { ffi::rw_fillet_vertical(self.raw.as_ptr(), xy, n, radius, feature) })
    }

    /// Rounds or bevels every edge that a face matching the first of a pair
    /// shares with a face matching the second. The new faces are labelled
    /// `Fillet` or `Chamfer` with the pair's index.
    pub fn blend_edges(
        &mut self,
        pairs: &[(FaceId, FaceId)],
        kind: Blend,
        size: f64,
        feature: u32,
    ) -> Result<(), Error> {
        require(pairs.len() <= TOOLS_MAX, "at most TOOLS_MAX edge pairs")?;
        let each: Vec<u32> = (0u32..).take(pairs.len()).collect();
        self.blend_edge_groups(pairs, &each, kind, size, feature)
    }

    /// As `blend_edges`, with pair `i` in group `groups[i]`: every group must
    /// find an edge, though not every pair, and faces are labelled by group.
    pub fn blend_edge_groups(
        &mut self,
        pairs: &[(FaceId, FaceId)],
        groups: &[u32],
        kind: Blend,
        size: f64,
        feature: u32,
    ) -> Result<(), Error> {
        require(feature != 0, "feature numbers start at 1")?;
        require((1..=TOOLS_MAX).contains(&pairs.len()), "between 1 and TOOLS_MAX edge pairs")?;
        require(groups.len() == pairs.len(), "one group per edge pair")?;
        require(groups.iter().all(|g| (*g as usize) < pairs.len()), "groups number from 0")?;
        let raw: Vec<ffi::rw_face_id> =
            pairs.iter().flat_map(|(a, b)| [a.raw(), b.raw()]).collect();
        let (body, n) = (self.raw.as_ptr(), pairs.len());
        // SAFETY: `raw` holds 2n ids and `groups` n numbers; both outlive the call.
        check(unsafe {
            ffi::rw_blend_edges(body, raw.as_ptr(), groups.as_ptr(), n, kind as i32, size, feature)
        })
    }

    /// Hollows the body to walls `thickness` thick, open at the faces named.
    /// The inner walls are labelled `Shell`; the rim of an opening keeps the
    /// label of the face that was opened.
    pub fn shell(&mut self, open: &[FaceId], thickness: f64, feature: u32) -> Result<(), Error> {
        require(feature != 0, "feature numbers start at 1")?;
        require((1..=TOOLS_MAX).contains(&open.len()), "between 1 and TOOLS_MAX openings")?;
        let raw: Vec<ffi::rw_face_id> = open.iter().map(|f| f.raw()).collect();
        // SAFETY: `raw` holds open.len() ids and outlives the call.
        check(unsafe {
            ffi::rw_shell(self.raw.as_ptr(), raw.as_ptr(), raw.len(), thickness, feature)
        })
    }

    pub fn summary(&self) -> Result<Summary, Error> {
        let mut s = ffi::rw_summary::default();
        // SAFETY: `s` is a valid, writable rw_summary.
        check(unsafe { ffi::rw_summarize(self.raw.as_ptr(), i32::from(self.precise), &mut s) })?;
        Ok(Summary {
            solids: count(s.solids),
            shells: count(s.shells),
            faces: count(s.faces),
            edges: count(s.edges),
            vertices: count(s.vertices),
            valid: s.valid != 0,
            volume: s.volume,
            area: s.area,
            centroid: s.centroid,
            bbox_min: s.bbox_min,
            bbox_max: s.bbox_max,
        })
    }

    /// Every face of the body with its provenance.
    pub fn faces(&self) -> Result<Vec<Face>, Error> {
        let mut s = ffi::rw_summary::default();
        // SAFETY: `s` is a valid, writable rw_summary.
        check(unsafe { ffi::rw_summarize(self.raw.as_ptr(), i32::from(self.precise), &mut s) })?;
        let mut out = Vec::with_capacity(count(s.faces));
        for i in 0..s.faces {
            let mut f = ffi::rw_face::default();
            // SAFETY: `f` is a valid, writable rw_face; the bridge checks the index.
            check(unsafe { ffi::rw_face_at(self.raw.as_ptr(), i, &mut f) })?;
            out.push(Face {
                feature: f.feature,
                role: match f.role {
                    1 => Role::StartCap,
                    2 => Role::EndCap,
                    3 => Role::Side,
                    4 => Role::Wall,
                    5 => Role::Floor,
                    6 => Role::Fillet,
                    7 => Role::Imported,
                    8 => Role::Chamfer,
                    9 => Role::Shell,
                    _ => Role::Unknown,
                },
                index: f.index,
                surface: match f.surface {
                    1 => Surface::Plane { outward_normal: f.direction },
                    2 => Surface::Cylinder {
                        axis: f.direction,
                        axis_point: f.origin,
                        radius: f.radius,
                    },
                    3 => Surface::Cone,
                    4 => Surface::Sphere,
                    5 => Surface::Torus,
                    6 => Surface::Spline,
                    7 => Surface::Swept,
                    _ => Surface::Other,
                },
                area: f.area,
                centroid: f.centroid,
            });
        }
        Ok(out)
    }

    /// Each distinct edge as points sampled within `deflection` of the curve.
    pub fn edges(&self, deflection: f64) -> Result<Vec<Vec<[f64; 3]>>, Error> {
        unsafe extern "C" fn emit(ctx: *mut c_void, xyz: *const f64, points: usize) {
            // SAFETY: ctx is the Vec passed to rw_edges below, alive and not
            // otherwise borrowed for the duration of that call.
            let out = unsafe { &mut *(ctx as *mut Vec<Vec<[f64; 3]>>) };
            // SAFETY: the bridge passes a buffer of 3 * points doubles.
            let flat = unsafe { std::slice::from_raw_parts(xyz, 3 * points) };
            out.push(flat.as_chunks::<3>().0.to_vec());
        }
        let mut out: Vec<Vec<[f64; 3]>> = Vec::new();
        // SAFETY: the callback only runs during this call, while `out` is alive.
        check(unsafe {
            ffi::rw_edges(self.raw.as_ptr(), deflection, emit, (&mut out as *mut Vec<_>).cast())
        })?;
        Ok(out)
    }

    /// The body projected orthographically, with exact hidden-line removal.
    /// The eye looks along -`toward`; `x` is the drawing's x axis (square to
    /// `toward`) and the drawing's y is `toward` cross `x`.
    pub fn project(
        &self,
        toward: [f64; 3],
        x: [f64; 3],
        deflection: f64,
    ) -> Result<Vec<Line>, Error> {
        unsafe extern "C" fn emit(
            ctx: *mut c_void,
            kind: i32,
            hidden: i32,
            xy: *const f64,
            points: usize,
        ) {
            // SAFETY: ctx is the Vec passed to rw_project below, alive and not
            // otherwise borrowed for the duration of that call.
            let out = unsafe { &mut *(ctx as *mut Vec<Line>) };
            if out.len() >= LINES_MAX {
                return;
            }
            // SAFETY: the bridge passes a buffer of 2 * points doubles.
            let flat = unsafe { std::slice::from_raw_parts(xy, 2 * points) };
            let kind = match kind {
                0 => LineKind::Sharp,
                1 => LineKind::Smooth,
                _ => LineKind::Outline,
            };
            out.push(Line { kind, hidden: hidden != 0, points: flat.as_chunks::<2>().0.to_vec() });
        }
        let mut out: Vec<Line> = Vec::new();
        // SAFETY: the callback only runs during this call, while `out` is
        // alive; `toward` and `x` are three doubles each.
        check(unsafe {
            ffi::rw_project(
                self.raw.as_ptr(),
                toward.as_ptr(),
                x.as_ptr(),
                deflection,
                emit,
                (&mut out as *mut Vec<_>).cast(),
            )
        })?;
        if out.len() >= LINES_MAX {
            return Err(Error(format!("the projection has more than {LINES_MAX} lines")));
        }
        Ok(out)
    }

    /// A tessellation within `deflection`, as positions and outward-wound
    /// triangles. Vertices are not shared between faces.
    #[allow(clippy::type_complexity)]
    pub fn mesh(&mut self, deflection: f64) -> Result<(Vec<[f64; 3]>, Vec<[u32; 3]>), Error> {
        let (mut nv, mut nt) = (0u32, 0u32);
        // SAFETY: both counters are valid and writable.
        check(unsafe { ffi::rw_mesh(self.raw.as_ptr(), deflection, &mut nv, &mut nt) })?;
        let mut positions = vec![[0.0f64; 3]; count(nv)];
        let mut triangles = vec![[0u32; 3]; count(nt)];
        // SAFETY: the buffers hold exactly 3 * nv doubles and 3 * nt indices;
        // the bridge refuses the copy unless those match its tessellation.
        check(unsafe {
            ffi::rw_mesh_copy(
                self.raw.as_ptr(),
                positions.as_mut_ptr().cast(),
                nv,
                triangles.as_mut_ptr().cast(),
                nt,
            )
        })?;
        assert!(
            triangles.iter().flatten().all(|i| *i < nv),
            "bridge returned an out-of-range index"
        );
        Ok((positions, triangles))
    }

    /// How many triangles of the last `mesh` belong to each face, in the
    /// order of `faces`. A face's triangles follow those of the faces before.
    pub fn mesh_faces(&self) -> Result<Vec<u32>, Error> {
        let mut s = ffi::rw_summary::default();
        // SAFETY: `s` is a valid, writable rw_summary.
        check(unsafe { ffi::rw_summarize(self.raw.as_ptr(), i32::from(self.precise), &mut s) })?;
        let mut counts = vec![0u32; count(s.faces)];
        // SAFETY: the buffer holds exactly s.faces counts; the bridge refuses
        // the copy unless that is how many faces it tessellated.
        check(unsafe { ffi::rw_mesh_faces(self.raw.as_ptr(), counts.as_mut_ptr(), s.faces) })?;
        Ok(counts)
    }

    /// The body as a STEP (ISO 10303-21) file, written to memory.
    pub fn step(&self) -> Result<String, Error> {
        unsafe extern "C" fn emit(ctx: *mut c_void, bytes: *const c_char, len: usize) {
            // SAFETY: ctx is the Vec passed to rw_step below, alive and not
            // otherwise borrowed for the duration of that call.
            let out = unsafe { &mut *(ctx as *mut Vec<u8>) };
            // SAFETY: the bridge passes a buffer of len bytes.
            out.extend_from_slice(unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), len) });
        }
        let mut out: Vec<u8> = Vec::new();
        // SAFETY: the callback only runs during this call, while `out` is alive.
        check(unsafe { ffi::rw_step(self.raw.as_ptr(), emit, (&mut out as *mut Vec<u8>).cast()) })?;
        String::from_utf8(out).map_err(|e| Error(format!("STEP output is not UTF-8: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    const PLATE: [[f64; 2]; 4] = [[-60.0, -30.0], [60.0, -30.0], [60.0, 30.0], [-60.0, 30.0]];
    const HOLES: [[f64; 2]; 4] = [[-40.0, -20.0], [40.0, -20.0], [40.0, 20.0], [-40.0, 20.0]];

    fn plate() -> Body {
        let mut b = Body::extrude(&PLATE, 8.0, 1).unwrap();
        b.cut_cylinders(&HOLES, 6.0, -8.0, 16.0, 2).unwrap();
        b
    }

    fn with(faces: &[Face], feature: u32, role: Role) -> Vec<Face> {
        faces.iter().filter(|f| f.feature == feature && f.role == role).copied().collect()
    }

    #[test]
    fn plate_is_one_valid_solid_with_the_analytic_volume() {
        let s = plate().summary().unwrap();
        assert_eq!((s.solids, s.shells, s.faces), (1, 1, 10));
        assert!(s.valid);
        let exact = 120.0 * 60.0 * 8.0 - 4.0 * PI * 9.0 * 8.0;
        assert!((s.volume - exact).abs() < 1e-9 * exact, "{} vs {exact}", s.volume);
        assert_eq!((s.bbox_min, s.bbox_max), ([-60.0, -30.0, 0.0], [60.0, 30.0, 8.0]));
    }

    #[test]
    fn every_face_is_traced_to_the_feature_that_made_it() {
        let faces = plate().faces().unwrap();
        assert!(faces.iter().all(|f| f.role != Role::Unknown), "{faces:#?}");
        assert_eq!(with(&faces, 1, Role::StartCap).len(), 1);
        assert_eq!(with(&faces, 1, Role::EndCap).len(), 1);
        let mut sides: Vec<u32> = with(&faces, 1, Role::Side).iter().map(|f| f.index).collect();
        sides.sort_unstable();
        assert_eq!(sides, [0, 1, 2, 3]);
        // Side 0 is swept from the edge at y = -30 and faces outward.
        let s0 = with(&faces, 1, Role::Side).into_iter().find(|f| f.index == 0).unwrap();
        assert_eq!(s0.surface, Surface::Plane { outward_normal: [0.0, -1.0, 0.0] });
        // The tools' end caps lie outside the plate and must not survive.
        assert!(with(&faces, 2, Role::Floor).is_empty());
        let walls = with(&faces, 2, Role::Wall);
        assert_eq!(walls.len(), 4);
        for w in &walls {
            let c = HOLES[w.index as usize];
            assert!((w.centroid[0] - c[0]).abs() < 1e-9 && (w.centroid[1] - c[1]).abs() < 1e-9);
            assert!(
                matches!(w.surface, Surface::Cylinder { radius: r, .. } if (r - 3.0).abs() < 1e-12)
            );
        }
        let top = with(&faces, 1, Role::EndCap)[0];
        assert_eq!(top.surface, Surface::Plane { outward_normal: [0.0, 0.0, 1.0] });
        assert!((top.area - (7200.0 - 4.0 * PI * 9.0)).abs() < 1e-9);
    }

    #[test]
    fn a_slot_across_the_top_splits_it_into_two_faces_with_one_origin() {
        let mut b = plate();
        // A relief slot 10 wide and 3 deep, running the full height.
        b.cut_boxes(&[[-5.0, -40.0, 5.0, 5.0, 40.0, 20.0]], 3).unwrap();
        let s = b.summary().unwrap();
        assert!(s.valid);
        assert_eq!(s.solids, 1);
        let faces = b.faces().unwrap();
        assert!(faces.iter().all(|f| f.role != Role::Unknown));
        let tops = with(&faces, 1, Role::EndCap);
        assert_eq!(tops.len(), 2, "{tops:#?}");
        assert!(tops[0].centroid[0] * tops[1].centroid[0] < 0.0);
        assert_eq!(with(&faces, 3, Role::Floor).len(), 1);
        assert_eq!(with(&faces, 3, Role::Wall).len(), 2);
        // The two sides the slot runs out through are trimmed, not split.
        assert_eq!(with(&faces, 1, Role::Side).len(), 4);
    }

    #[test]
    fn a_profile_cut_and_fillets_keep_every_face_traced() {
        let mut b = plate();
        // A triangular window through the plate, clear of the holes.
        b.cut_prism(&[[-10.0, -8.0], [10.0, -8.0], [-10.0, 8.0]], -1.0, 9.0, 3).unwrap();
        b.fillet_vertical(&PLATE, 5.0, 4).unwrap();
        let s = b.summary().unwrap();
        assert!(s.valid && s.solids == 1);
        let window = 0.5 * 20.0 * 16.0;
        let corners = 4.0 * 25.0 * (1.0 - PI / 4.0);
        let exact = (7200.0 - 4.0 * PI * 9.0 - window - corners) * 8.0;
        assert!((s.volume - exact).abs() < 1e-9 * exact, "{} vs {exact}", s.volume);

        let faces = b.faces().unwrap();
        assert!(faces.iter().all(|f| f.role != Role::Unknown), "{faces:#?}");
        let mut walls: Vec<u32> = with(&faces, 3, Role::Wall).iter().map(|f| f.index).collect();
        walls.sort_unstable();
        assert_eq!(walls, [0, 1, 2]);
        assert!(with(&faces, 3, Role::Floor).is_empty(), "a through cut leaves no floor");
        let blends = with(&faces, 4, Role::Fillet);
        assert_eq!(blends.len(), 4);
        for f in &blends {
            let corner = PLATE[f.index as usize];
            let Surface::Cylinder { axis_point, radius, .. } = f.surface else { panic!("{f:?}") };
            assert!((radius - 5.0).abs() < 1e-12);
            // The blend's axis sits 5 inside both sides of its corner.
            let inset = [(axis_point[0] - corner[0]).abs(), (axis_point[1] - corner[1]).abs()];
            assert!((inset[0] - 5.0).abs() < 1e-9 && (inset[1] - 5.0).abs() < 1e-9, "{inset:?}");
        }
        assert_eq!(with(&faces, 1, Role::Side).len(), 4);

        // A radius that does not fit is refused, and a corner that is not one.
        let mut b = plate();
        assert!(b.fillet_vertical(&PLATE, 40.0, 4).is_err());
        assert!(b.fillet_vertical(&[[0.0, 0.0]], 5.0, 4).is_err());
        assert_eq!(b.summary().unwrap().faces, 10);
    }

    #[test]
    fn a_step_file_round_trips_through_import() {
        let original = plate();
        let before = original.summary().unwrap();
        let imported = Body::import_step(&original.step().unwrap(), 9).unwrap();
        let after = imported.summary().unwrap();
        assert!(after.valid);
        assert_eq!((after.solids, after.faces), (before.solids, before.faces));
        assert!((after.volume - before.volume).abs() < 1e-9 * before.volume);
        assert!((after.area - before.area).abs() < 1e-9 * before.area);
        let faces = imported.faces().unwrap();
        assert!(faces.iter().all(|f| f.feature == 9 && f.role == Role::Imported));
        let mut ordinals: Vec<u32> = faces.iter().map(|f| f.index).collect();
        ordinals.sort_unstable();
        assert_eq!(ordinals, (0..10).collect::<Vec<u32>>());
        let empty = "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n";
        for bad in ["not a step file", empty] {
            assert!(Body::import_step(bad, 9).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_profile_with_arcs_sweeps_cylindrical_sides() {
        // A stadium: 10 x 4 with a half disc of radius 2 on each end, 3 thick.
        let points = [[-5.0, -2.0], [5.0, -2.0], [5.0, 2.0], [-5.0, 2.0]];
        let arcs = [
            Arc { edge: 1, center: [5.0, 0.0], clockwise: false },
            Arc { edge: 3, center: [-5.0, 0.0], clockwise: false },
        ];
        let stadium = Profile { points: &points, arcs: &arcs, frame: Frame::default() };
        let b = Body::prism(&stadium, 0.0, 3.0, 1).unwrap();
        let s = b.summary().unwrap();
        let exact = (40.0 + PI * 4.0) * 3.0;
        assert!(s.valid && (s.volume - exact).abs() < 1e-9 * exact, "{} vs {exact}", s.volume);
        assert_eq!((s.bbox_min[0], s.bbox_max[0]), (-7.0, 7.0));
        let faces = b.faces().unwrap();
        for side in with(&faces, 1, Role::Side) {
            let radius = match side.surface {
                Surface::Cylinder { radius, .. } => Some(radius),
                _ => None,
            };
            let round = radius.is_some_and(|r| (r - 2.0).abs() < 1e-12);
            assert_eq!(round, side.index % 2 == 1, "edge {} is {:?}", side.index, side.surface);
        }
        // An arc whose centre is not equally far from both ends is refused.
        let off = [Arc { edge: 1, center: [5.5, 0.3], clockwise: false }];
        assert!(Body::prism(
            &Profile { points: &points, arcs: &off, frame: Frame::default() },
            0.0,
            3.0,
            1
        )
        .is_err());
    }

    #[test]
    fn a_boss_on_top_and_a_pocket_into_it_keep_their_history() {
        let mut b = plate();
        // A sketch plane on the top face: z = 8, same axes.
        let top = Frame { origin: [0.0, 0.0, 8.0], ..Frame::default() };
        let square = [[-10.0, -10.0], [10.0, -10.0], [10.0, 10.0], [-10.0, 10.0]];
        b.join_prism(&Profile { points: &square, arcs: &[], frame: top }, 0.0, 5.0, 3).unwrap();
        let s = b.summary().unwrap();
        let plate_volume = 120.0 * 60.0 * 8.0 - 4.0 * PI * 9.0 * 8.0;
        assert!(s.valid && s.solids == 1);
        assert!((s.volume - (plate_volume + 400.0 * 5.0)).abs() < 1e-6, "{}", s.volume);
        assert_eq!(s.bbox_max[2], 13.0);
        let faces = b.faces().unwrap();
        assert!(faces.iter().all(|f| f.role != Role::Unknown), "{faces:#?}");
        assert_eq!(with(&faces, 3, Role::Side).len(), 4);
        assert_eq!(with(&faces, 3, Role::EndCap).len(), 1);
        // The plate's top is still one face, now with a square hole in it.
        assert_eq!(with(&faces, 1, Role::EndCap).len(), 1);

        // A pocket from the top of the boss, 3 deep, on a plane at z = 13.
        let boss_top = Frame { origin: [0.0, 0.0, 13.0], ..Frame::default() };
        let small = [[-4.0, -4.0], [4.0, -4.0], [4.0, 4.0], [-4.0, 4.0]];
        b.cut_profile(&Profile { points: &small, arcs: &[], frame: boss_top }, -3.0, 1.0, 4)
            .unwrap();
        let s = b.summary().unwrap();
        assert!(s.valid && (s.volume - (plate_volume + 2000.0 - 64.0 * 3.0)).abs() < 1e-6);
        let faces = b.faces().unwrap();
        assert_eq!((with(&faces, 4, Role::Wall).len(), with(&faces, 4, Role::Floor).len()), (4, 1));
    }

    #[test]
    fn a_profile_on_a_side_plane_and_a_revolve() {
        // A plane standing on the plate's front side (y = -30), x along +X, y up.
        let front = Frame { origin: [0.0, -30.0, 0.0], x: [1.0, 0.0, 0.0], y: [0.0, 0.0, 1.0] };
        let notch = [[-5.0, 2.0], [5.0, 2.0], [5.0, 6.0], [-5.0, 6.0]];
        let mut b = plate();
        // That plane's normal is x cross y = -Y: outward. Cut 4 into the plate.
        b.cut_profile(&Profile { points: &notch, arcs: &[], frame: front }, -4.0, 1.0, 3).unwrap();
        let s = b.summary().unwrap();
        let plate_volume = 120.0 * 60.0 * 8.0 - 4.0 * PI * 9.0 * 8.0;
        assert!(
            s.valid && (s.volume - (plate_volume - 10.0 * 4.0 * 4.0)).abs() < 1e-6,
            "{}",
            s.volume
        );

        // A 3 x 10 rectangle 5 from the Y axis, turned all the way round it:
        // a ring with inner radius 5 and outer radius 8.
        let section = [[5.0, 0.0], [8.0, 0.0], [8.0, 10.0], [5.0, 10.0]];
        let ring = Body::revolve(&Profile::flat(&section), Axis::Y, 2.0 * PI, 1).unwrap();
        let s = ring.summary().unwrap();
        let exact = PI * (64.0 - 25.0) * 10.0;
        assert!(s.valid && (s.volume - exact).abs() < 1e-9 * exact, "{} vs {exact}", s.volume);
        let faces = ring.faces().unwrap();
        let brief: Vec<String> = faces
            .iter()
            .map(|f| format!("{:?}/{} area {:.2} at {:.1?}", f.role, f.index, f.area, f.centroid))
            .collect();
        assert!(
            faces.iter().all(|f| f.role == Role::Side),
            "a full turn has no end caps: {brief:#?}"
        );
        let kinds: Vec<bool> = (0..4)
            .map(|i| {
                matches!(
                    with(&faces, 1, Role::Side).iter().find(|f| f.index == i).unwrap().surface,
                    Surface::Cylinder { .. }
                )
            })
            .collect();
        assert_eq!(kinds, [false, true, false, true], "edges along the axis sweep cylinders");

        // A quarter turn has both ends, and a quarter of the volume.
        let quarter = Body::revolve(&Profile::flat(&section), Axis::Y, PI / 2.0, 1).unwrap();
        assert!((quarter.summary().unwrap().volume - exact / 4.0).abs() < 1e-9 * exact);
        let faces = quarter.faces().unwrap();
        assert_eq!(
            (with(&faces, 1, Role::StartCap).len(), with(&faces, 1, Role::EndCap).len()),
            (1, 1)
        );
        // A profile that crosses its axis cannot be turned about it.
        let across = [[-1.0, 0.0], [8.0, 0.0], [8.0, 10.0], [-1.0, 10.0]];
        assert!(Body::revolve(&Profile::flat(&across), Axis::Y, 2.0 * PI, 1).is_err());
    }

    #[test]
    fn a_sweep_is_a_proper_solid_whichever_way_its_profile_runs() {
        let ccw = [[5.0, 2.0], [8.0, 2.0], [8.0, 10.0], [5.0, 10.0]];
        let cw: Vec<[f64; 2]> = ccw.iter().rev().copied().collect();
        let ring = PI * (100.0 - 4.0) * 3.0;
        for points in [&ccw[..], &cw[..]] {
            let flat = Profile::flat(points);
            let s = Body::prism(&flat, 0.0, 2.0, 1).unwrap().summary().unwrap();
            assert!(s.valid && (s.volume - 48.0).abs() < 1e-9, "prism {}", s.volume);
            for (axis, exact) in [(Axis::Y, PI * (64.0 - 25.0) * 8.0), (Axis::X, ring)] {
                let s = Body::revolve(&flat, axis, 2.0 * PI, 1).unwrap().summary().unwrap();
                assert!(
                    s.valid && (s.volume - exact).abs() < 1e-9 * exact,
                    "{axis:?} {}",
                    s.volume
                );
                let q = Body::revolve(&flat, axis, PI / 2.0, 1).unwrap().summary().unwrap();
                assert!(
                    q.valid && (q.volume - exact / 4.0).abs() < 1e-9 * exact,
                    "{axis:?} {}",
                    q.volume
                );
            }
            // Joined to a block and cut from it, on the block's top.
            let top = Frame { origin: [0.0, 0.0, 4.0], ..Frame::default() };
            let block = [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]];
            let mut b = Body::extrude(&block, 4.0, 1).unwrap();
            b.join_prism(&Profile { points, arcs: &[], frame: top }, 0.0, 2.0, 2).unwrap();
            assert!((b.summary().unwrap().volume - (1600.0 + 48.0)).abs() < 1e-9);
            // A pocket that stops exactly at the face it is cut from.
            let mut b = Body::extrude(&block, 4.0, 1).unwrap();
            b.cut_profile(&Profile { points, arcs: &[], frame: top }, -1.5, 0.0, 2).unwrap();
            let s = b.summary().unwrap();
            assert!(s.valid && (s.volume - (1600.0 - 36.0)).abs() < 1e-9, "pocket {}", s.volume);
            let faces = b.faces().unwrap();
            assert!(faces.iter().all(|f| f.role != Role::Unknown));
            assert_eq!(
                (with(&faces, 2, Role::Wall).len(), with(&faces, 2, Role::Floor).len()),
                (4, 1)
            );
        }
    }

    #[test]
    fn edges_are_blended_by_the_faces_that_meet_there() {
        let block = [[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0]];
        let any = |role| FaceId { feature: 1, role, index: None, face: None };
        let side = |i| FaceId { feature: 1, role: Role::Side, index: Some(i), face: None };
        // A chamfer round the whole top: every edge between the end cap and a side.
        let mut b = Body::extrude(&block, 20.0, 1).unwrap();
        b.blend_edges(&[(any(Role::EndCap), any(Role::Side))], Blend::Chamfer, 2.0, 2).unwrap();
        let s = b.summary().unwrap();
        let exact = 24000.0 - (4.0 * 70.0 - 4.0 * 8.0 / 3.0);
        assert!(s.valid && (s.volume - exact).abs() < 1e-9 * exact, "{} vs {exact}", s.volume);
        let faces = b.faces().unwrap();
        assert!(faces.iter().all(|f| f.role != Role::Unknown), "{faces:#?}");
        assert_eq!(with(&faces, 2, Role::Chamfer).len(), 4);
        assert_eq!(with(&faces, 1, Role::Side).len(), 4);

        // A fillet on one bottom edge and one upright edge, each named by its two faces.
        let mut b = Body::extrude(&block, 20.0, 1).unwrap();
        let pairs = [(any(Role::StartCap), side(0)), (side(1), side(2))];
        b.blend_edges(&pairs, Blend::Fillet, 3.0, 2).unwrap();
        let s = b.summary().unwrap();
        let exact = 24000.0 - (1.0 - PI / 4.0) * 9.0 * (40.0 + 20.0);
        assert!(s.valid && (s.volume - exact).abs() < 1e-9 * exact, "{} vs {exact}", s.volume);
        let faces = b.faces().unwrap();
        let blends = with(&faces, 2, Role::Fillet);
        assert_eq!(blends.iter().map(|f| f.index).collect::<Vec<_>>().len(), 2, "{blends:#?}");
        for f in &blends {
            assert!(
                matches!(f.surface, Surface::Cylinder { radius, .. } if (radius - 3.0).abs() < 1e-9)
            );
        }
        // One face picked out of several with the same label: of the four
        // upright edges, only the one on the side at y = 30.
        let mut b = Body::extrude(&block, 20.0, 1).unwrap();
        let faces = b.faces().unwrap();
        let back = faces.iter().position(|f| f.role == Role::Side && f.centroid[1] > 29.0).unwrap();
        let back = FaceId { face: Some(u32::try_from(back).unwrap()), ..any(Role::Side) };
        b.blend_edges(&[(back, any(Role::EndCap))], Blend::Chamfer, 2.0, 2).unwrap();
        let exact = 24000.0 - 2.0 * 40.0;
        assert!((b.summary().unwrap().volume - exact).abs() < 1e-9 * exact);
        // Faces that share no edge, and a blend too large for the part, are refused.
        let mut b = Body::extrude(&block, 20.0, 1).unwrap();
        assert!(b
            .blend_edges(&[(any(Role::StartCap), any(Role::EndCap))], Blend::Fillet, 1.0, 2)
            .is_err());
        assert!(b.blend_edges(&[(side(1), side(2))], Blend::Fillet, 500.0, 2).is_err());
        assert!((b.summary().unwrap().volume - 24000.0).abs() < 1e-9, "a failure changes nothing");
    }

    #[test]
    fn a_shell_hollows_the_body_and_keeps_the_outside_named() {
        let block = [[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0]];
        let mut b = Body::extrude(&block, 20.0, 1).unwrap();
        b.shell(&[FaceId { feature: 1, role: Role::EndCap, index: None, face: None }], 2.0, 2)
            .unwrap();
        let s = b.summary().unwrap();
        let exact = 24000.0 - 36.0 * 26.0 * 18.0;
        assert!(s.valid && s.solids == 1, "{s:?}");
        assert!((s.volume - exact).abs() < 1e-9 * exact, "{} vs {exact}", s.volume);
        let faces = b.faces().unwrap();
        let brief: Vec<String> = faces
            .iter()
            .map(|f| format!("{}/{:?}/{} {:.0}", f.feature, f.role, f.index, f.area))
            .collect();
        assert!(faces.iter().all(|f| f.role != Role::Unknown), "{brief:#?}");
        // Outside: four sides and the bottom. The rim is what is left of the top.
        let sides = with(&faces, 1, Role::Side).len();
        assert_eq!((sides, with(&faces, 1, Role::StartCap).len()), (4, 1), "{brief:#?}");
        let rim = with(&faces, 1, Role::EndCap);
        assert_eq!(rim.len(), 1, "{brief:#?}");
        assert!((rim[0].area - (1200.0 - 36.0 * 26.0)).abs() < 1e-9, "{brief:#?}");
        // Inside: four walls and a floor.
        assert_eq!(with(&faces, 2, Role::Shell).len(), 5, "{brief:#?}");
        // A cut that only touches the body, and a join wholly inside it, change nothing.
        let mut b = Body::extrude(&block, 20.0, 1).unwrap();
        let small = [[5.0, 5.0], [10.0, 5.0], [10.0, 10.0], [5.0, 10.0]];
        let e = b.cut_prism(&small, -6.0, 0.0, 2).unwrap_err();
        assert!(e.0.contains("removes nothing"), "{e}");
        let inside = Profile { points: &small, arcs: &[], frame: Frame::default() };
        let e = b.join_prism(&inside, 2.0, 8.0, 2).unwrap_err();
        assert!(e.0.contains("adds nothing"), "{e}");
        assert!((b.summary().unwrap().volume - 24000.0).abs() < 1e-9);
        // A wall thicker than the body is refused.
        let mut b = Body::extrude(&block, 20.0, 1).unwrap();
        assert!(b
            .shell(&[FaceId { feature: 1, role: Role::EndCap, index: None, face: None }], 25.0, 2)
            .is_err());
    }

    #[test]
    fn a_loft_joins_sections_corner_to_corner() {
        // A frustum: a 20 x 20 square at z = 0 to a 10 x 10 square at z = 12.
        let big = [[-10.0, -10.0], [10.0, -10.0], [10.0, 10.0], [-10.0, 10.0]];
        let small = [[-5.0, -5.0], [5.0, -5.0], [5.0, 5.0], [-5.0, 5.0]];
        let up = Frame { origin: [0.0, 0.0, 12.0], ..Frame::default() };
        let sections = [Profile::flat(&big), Profile { points: &small, arcs: &[], frame: up }];
        let b = Body::loft(&sections, false, 1).unwrap();
        let s = b.summary().unwrap();
        let exact = 12.0 / 3.0 * (400.0 + 100.0 + 200.0);
        assert!(s.valid && s.solids == 1, "{s:?}");
        assert!((s.volume - exact).abs() < 1e-9 * exact, "{} vs {exact}", s.volume);
        let faces = b.faces().unwrap();
        assert!(faces.iter().all(|f| f.role != Role::Unknown), "{faces:#?}");
        let caps = (with(&faces, 1, Role::StartCap).len(), with(&faces, 1, Role::EndCap).len());
        assert_eq!((caps, with(&faces, 1, Role::Side).len()), ((1, 1), 4));
        let mut indices: Vec<u32> = with(&faces, 1, Role::Side).iter().map(|f| f.index).collect();
        indices.sort_unstable();
        assert_eq!(indices, [0, 1, 2, 3]);
        // Three sections, smooth: one curved surface through all of them, a waist
        // that holds more than the two straight frustums between the same sections.
        let top = Frame { origin: [0.0, 0.0, 24.0], ..Frame::default() };
        let waist = [sections[0], sections[1], Profile { points: &big, arcs: &[], frame: top }];
        let ruled = Body::loft(&waist, false, 1).unwrap().summary().unwrap();
        assert!((ruled.volume - 2.0 * exact).abs() < 1e-9 * exact, "{}", ruled.volume);
        let smooth = Body::loft(&waist, true, 1).unwrap();
        let s = smooth.summary().unwrap();
        assert!(s.valid && s.solids == 1, "{s:?}");
        assert!(s.volume > 0.5 * ruled.volume && s.volume < 1.5 * ruled.volume, "{}", s.volume);
        assert!((s.volume - ruled.volume).abs() > 1.0, "smooth is not ruled: {}", s.volume);
        assert!(smooth.faces().unwrap().iter().all(|f| f.role != Role::Unknown));
        // Sections with different numbers of corners are refused.
        let triangle = [[-5.0, -5.0], [5.0, -5.0], [0.0, 5.0]];
        let odd = [Profile::flat(&big), Profile { points: &triangle, arcs: &[], frame: up }];
        assert!(Body::loft(&odd, false, 1).is_err());
    }

    #[test]
    fn a_profile_follows_a_path_with_square_corners() {
        // A 4 x 4 square on the YZ plane at the origin, swept along +X then +Y.
        let frame = Frame { origin: [0.0; 3], x: [0.0, 1.0, 0.0], y: [0.0, 0.0, 1.0] };
        let square = [[-2.0, -2.0], [2.0, -2.0], [2.0, 2.0], [-2.0, 2.0]];
        let profile = Profile { points: &square, arcs: &[], frame };
        let straight = Body::pipe(&profile, &[[0.0, 0.0, 0.0], [30.0, 0.0, 0.0]], 1).unwrap();
        let s = straight.summary().unwrap();
        assert!(s.valid && (s.volume - 480.0).abs() < 1e-9, "{}", s.volume);
        let bent = Body::pipe(&profile, &[[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [30.0, 20.0, 0.0]], 1)
            .unwrap();
        let s = bent.summary().unwrap();
        // With the profile centred on the path a mitred bend holds area times path length.
        assert!(s.valid && s.solids == 1, "{s:?}");
        assert!((s.volume - 16.0 * 50.0).abs() < 1e-9 * 800.0, "{}", s.volume);
        let faces = bent.faces().unwrap();
        assert!(faces.iter().all(|f| f.role != Role::Unknown), "{faces:#?}");
        let caps = (with(&faces, 1, Role::StartCap).len(), with(&faces, 1, Role::EndCap).len());
        assert_eq!(caps, (1, 1), "{faces:#?}");
    }

    #[test]
    fn mesh_edges_and_step_come_back() {
        let mut b = plate();
        let (positions, triangles) = b.mesh(0.01).unwrap();
        // Every triangle belongs to one face, and each flat face of a box
        // or cylinder cap has at least one.
        let per_face = b.mesh_faces().unwrap();
        assert_eq!(per_face.len(), b.faces().unwrap().len());
        assert_eq!(per_face.iter().map(|n| *n as usize).sum::<usize>(), triangles.len());
        assert!(per_face.iter().all(|n| *n > 0));
        assert!(!positions.is_empty() && !triangles.is_empty());
        let vol: f64 = triangles
            .iter()
            .map(|t| {
                let [p, q, r] = t.map(|i| positions[i as usize]);
                (p[0] * (q[1] * r[2] - q[2] * r[1]) - p[1] * (q[0] * r[2] - q[2] * r[0])
                    + p[2] * (q[0] * r[1] - q[1] * r[0]))
                    / 6.0
            })
            .sum();
        // Inscribed polygons make the holes slightly smaller than the exact ones.
        let exact = b.summary().unwrap().volume;
        assert!(vol > exact && vol - exact < 5.0, "mesh volume {vol} vs {exact}");
        let edges = b.edges(0.01).unwrap();
        assert_eq!(edges.iter().filter(|e| e.len() == 2).count(), 12 + 4);
        assert_eq!(edges.iter().filter(|e| e.len() > 2).count(), 8);
        let step = b.step().unwrap();
        assert!(step.starts_with("ISO-10303-21;") && step.contains("CYLINDRICAL_SURFACE"));
    }

    #[test]
    fn kernel_failures_are_reported_not_thrown() {
        let e = Body::extrude(&PLATE[..2], 8.0, 1).err().unwrap();
        assert!(e.0.contains("at least three finite points"), "{e}");
        assert!(Body::extrude(&PLATE, f64::NAN, 1).is_err());
        assert!(Body::extrude(&PLATE, 8.0, 0).is_err(), "feature 0 means no provenance");
        assert!(Body::extrude(&vec![[0.0, 0.0]; PROFILE_POINTS_MAX + 1], 8.0, 1).is_err());
        let mut b = plate();
        assert!(b.cut_cylinders(&HOLES, -1.0, 0.0, 8.0, 2).is_err());
        assert!(b.cut_cylinders(&[], 6.0, 0.0, 8.0, 2).is_err());
        assert!(b.cut_boxes(&[[0.0, 0.0, 0.0, f64::INFINITY, 1.0, 1.0]], 3).is_err());
        // A cut that swallows the body is refused and leaves the body intact.
        assert!(b.cut_boxes(&[[-100.0, -100.0, -100.0, 100.0, 100.0, 100.0]], 3).is_err());
        assert_eq!(b.summary().unwrap().faces, 10);
    }
}

#[cfg(test)]
mod projection_tests {
    //! Gates D1 to D4 of docs/testing.md, against hand-derived oracles.
    use super::*;
    use std::f64::consts::PI;

    const FRONT: ([f64; 3], [f64; 3]) = ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0]);
    const TOP: ([f64; 3], [f64; 3]) = ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
    const RIGHT: ([f64; 3], [f64; 3]) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);

    fn length(l: &Line) -> f64 {
        l.points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
    }

    fn total(lines: &[Line], hidden: bool) -> f64 {
        lines.iter().filter(|l| l.hidden == hidden).map(length).sum()
    }

    fn extent(lines: &[Line]) -> ([f64; 2], [f64; 2]) {
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        for p in lines.iter().flat_map(|l| &l.points) {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        (lo, hi)
    }

    fn box_body(a: f64, b: f64, c: f64) -> Body {
        Body::extrude(&[[0.0, 0.0], [a, 0.0], [a, b], [0.0, b]], c, 1).unwrap()
    }

    #[test]
    fn d2_a_box_shows_its_outline_and_nothing_hidden() {
        let (a, b, c) = (30.0, 20.0, 10.0);
        let body = box_body(a, b, c);
        for ((toward, x), want) in
            [(FRONT, 2.0 * (a + c)), (TOP, 2.0 * (a + b)), (RIGHT, 2.0 * (b + c))]
        {
            let lines = body.project(toward, x, 0.01).unwrap();
            assert!(
                (total(&lines, false) - want).abs() < 1e-6,
                "{toward:?}: {}",
                total(&lines, false)
            );
            // The kernel reports the far edges as hidden even where they lie
            // under visible ones; the drawing layer removes those (core::drawing).
        }
    }

    #[test]
    fn d1_views_span_the_kernel_box_on_their_own_axes() {
        let body = box_body(30.0, 20.0, 10.0);
        let mut moved =
            Body::extrude(&[[5.0, 7.0], [35.0, 7.0], [35.0, 27.0], [5.0, 27.0]], 10.0, 1).unwrap();
        moved.cut_boxes(&[[0.0, 0.0, 6.0, 20.0, 40.0, 20.0]], 2).unwrap();
        for b in [&body, &moved] {
            let s = b.summary().unwrap();
            let (lo, hi) = (s.bbox_min, s.bbox_max);
            // front: x = world x, y = world z; top: x = x, y = y; right: x = y, y = z
            let want = [
                (FRONT, ([lo[0], lo[2]], [hi[0], hi[2]])),
                (TOP, ([lo[0], lo[1]], [hi[0], hi[1]])),
                (RIGHT, ([lo[1], lo[2]], [hi[1], hi[2]])),
            ];
            for ((toward, x), (wlo, whi)) in want {
                let (glo, ghi) = extent(&b.project(toward, x, 0.01).unwrap());
                for k in 0..2 {
                    assert!((glo[k] - wlo[k]).abs() < 1e-6, "{toward:?} lo {glo:?} vs {wlo:?}");
                    assert!((ghi[k] - whi[k]).abs() < 1e-6, "{toward:?} hi {ghi:?} vs {whi:?}");
                }
            }
        }
    }

    #[test]
    fn d3_a_through_hole_is_a_circle_from_above_and_two_hidden_lines_from_the_front() {
        let (r, t) = (3.0, 8.0);
        let mut body = box_body(40.0, 20.0, t);
        body.cut_cylinders(&[[20.0, 10.0]], 2.0 * r, -1.0, t + 1.0, 2).unwrap();
        let top = body.project(TOP.0, TOP.1, 0.001).unwrap();
        let circle = total(&top, false) - 2.0 * (40.0 + 20.0);
        assert!((circle - 2.0 * PI * r).abs() < 0.01, "hole drawn {circle}");
        let front = body.project(FRONT.0, FRONT.1, 0.001).unwrap();
        // the hole's two generators, inside the outline; far edges lie on the outline
        let vertical = |l: &&Line| (l.points[0][0] - l.points[l.points.len() - 1][0]).abs() < 1e-9;
        let inside =
            |l: &&Line| vertical(l) && l.points.iter().all(|p| p[0] > 1e-6 && p[0] < 40.0 - 1e-6);
        let hidden: Vec<&Line> = front.iter().filter(|l| l.hidden).filter(inside).collect();
        assert_eq!(hidden.len(), 2, "{hidden:?}");
        for l in hidden {
            assert!((length(l) - t).abs() < 1e-6, "hidden line {}", length(l));
            assert!((l.points[0][0] - 20.0).abs() - r < 1e-6, "at the hole's edge");
        }
    }

    #[test]
    fn d4_a_seam_facing_the_viewer_is_not_drawn() {
        let (r, h) = (5.0, 12.0);
        let rect = [[0.0, 0.0], [r, 0.0], [r, h], [0.0, h]];
        let body = Body::revolve(&Profile::flat(&rect), Axis::Y, 2.0 * PI, 1).unwrap();
        // the seam lies at x = r, z = 0: straight at a viewer on the +x side
        let lines = body.project(RIGHT.0, RIGHT.1, 0.001).unwrap();
        let shown: Vec<&Line> = lines.iter().filter(|l| !l.hidden).collect();
        let middle = shown.iter().filter(|l| {
            l.points.iter().all(|p| p[1].abs() < 1e-6 && p[0] > 1e-6 && p[0] < h - 1e-6)
        });
        assert_eq!(middle.count(), 0, "a seam line crosses the face: {shown:?}");
        let want = 2.0 * h + 2.0 * (2.0 * r);
        assert!((total(&lines, false) - want).abs() < 1e-6, "{}", total(&lines, false));
    }

    #[test]
    fn d4_a_cylinder_has_two_silhouettes_side_on_and_a_circle_end_on() {
        let (r, h) = (5.0, 12.0);
        // a rectangle beside the y axis, turned a full turn about it
        let rect = [[0.0, 0.0], [r, 0.0], [r, h], [0.0, h]];
        let body = Body::revolve(&Profile::flat(&rect), Axis::Y, 2.0 * PI, 1).unwrap();
        let end = body.project([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], 0.001).unwrap();
        assert!((total(&end, false) - 2.0 * PI * r).abs() < 0.01, "{}", total(&end, false));
        let side = body.project(TOP.0, TOP.1, 0.001).unwrap();
        let outlines: Vec<&Line> =
            side.iter().filter(|l| l.kind == LineKind::Outline && !l.hidden).collect();
        assert_eq!(outlines.len(), 2, "{side:?}");
        for l in outlines {
            assert!((length(l) - h).abs() < 1e-6, "silhouette {}", length(l));
        }
    }
}
