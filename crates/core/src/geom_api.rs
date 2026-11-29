//! Contract between the document engine and a geometry worker.

use crate::doc::Tolerance;
use crate::limits;
use crate::schema::{Failure, FailureCode, Res};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// An arc in place of the straight edge `edge` of a profile: part of the
/// circle about `center` through both ends of the edge, counter-clockwise
/// from the first to the second unless `clockwise`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProfileArc {
    pub edge: usize,
    pub center: [f64; 2],
    #[serde(default)]
    pub clockwise: bool,
}

/// A sketch plane in space: its origin and two perpendicular unit axes. The
/// plane's normal is `x` cross `y`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Frame3 {
    pub origin: [f64; 3],
    pub x: [f64; 3],
    pub y: [f64; 3],
}

impl Default for Frame3 {
    /// The XY plane.
    fn default() -> Self {
        Frame3 { origin: [0.0; 3], x: [1.0, 0.0, 0.0], y: [0.0, 1.0, 0.0] }
    }
}

impl Frame3 {
    /// The plane's normal.
    pub fn z(&self) -> [f64; 3] {
        let (x, y) = (self.x, self.y);
        // Adding 0.0 turns a negative zero into zero, so that axes compare equal.
        [
            x[1] * y[2] - x[2] * y[1] + 0.0,
            x[2] * y[0] - x[0] * y[2] + 0.0,
            x[0] * y[1] - x[1] * y[0] + 0.0,
        ]
    }

    /// The point at (u, v) on the plane and `w` above it.
    pub fn at(&self, u: f64, v: f64, w: f64) -> [f64; 3] {
        let z = self.z();
        [0, 1, 2].map(|k| self.origin[k] + u * self.x[k] + v * self.y[k] + w * z[k])
    }

    /// A direction in the plane's own coordinates.
    pub fn local_direction(&self, d: [f64; 3]) -> [f64; 3] {
        let dot = |a: [f64; 3]| a[0] * d[0] + a[1] * d[1] + a[2] * d[2];
        [dot(self.x), dot(self.y), dot(self.z())]
    }

    /// A point in the plane's own coordinates.
    pub fn local_point(&self, p: [f64; 3]) -> [f64; 3] {
        self.local_direction([p[0] - self.origin[0], p[1] - self.origin[1], p[2] - self.origin[2]])
    }

    pub fn is_xy(&self) -> bool {
        *self == Frame3::default()
    }
}

/// Faces named by the feature that made them and their role. Without an
/// index, every face of that feature and role.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FaceName {
    pub feature: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    /// Of the faces the rest of the name covers, only the one whose centre
    /// is nearest this point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nearest: Option<[f64; 3]>,
}

/// One profile of a loft, on its sketch plane.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Section {
    pub profile: Vec<[f64; 2]>,
    #[serde(default)]
    pub arcs: Vec<ProfileArc>,
    pub frame: Frame3,
}

/// How an edge is blended.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlendKind {
    Fillet,
    Chamfer,
}

/// What a sweep does with the solid it makes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SweepMode {
    New,
    Join,
    Cut,
}

/// An axis of a sketch plane, through its origin.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SweepAxis {
    X,
    Y,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SweepKind {
    /// Along the plane's normal, between two heights above the plane.
    Prism { from: f64, to: f64 },
    /// About an axis of the plane, through `degrees` up to a full turn.
    Revolve { axis: SweepAxis, degrees: f64 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GeomOp {
    /// Extrude a closed polygon on the XY plane along +Z.
    Extrude {
        feature: String,
        profile: Vec<[f64; 2]>,
        depth: f64,
        /// Edges of the profile that are arcs, not lines.
        #[serde(default)]
        arcs: Vec<ProfileArc>,
    },
    /// Cut round holes through the body produced by `target`.
    ThroughHoles { feature: String, target: String, centers: Vec<[f64; 2]>, diameter: f64 },
    /// Subtract axis-aligned boxes, each `[x0, y0, z0, x1, y1, z1]`, from the
    /// body produced by `target`.
    BoxCut { feature: String, target: String, boxes: Vec<[f64; 6]> },
    /// Subtract the prism of a closed polygon between `z0` and `z1`.
    ProfileCut {
        feature: String,
        target: String,
        profile: Vec<[f64; 2]>,
        z0: f64,
        z1: f64,
        #[serde(default)]
        arcs: Vec<ProfileArc>,
    },
    /// Round the vertical edges standing on `corners` with one radius.
    FilletCorners { feature: String, target: String, corners: Vec<[f64; 2]>, radius: f64 },
    /// Sweep a profile on any sketch plane into a new body, or join it to or
    /// cut it from the body `target` belongs to.
    Sweep {
        feature: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        mode: SweepMode,
        sweep: SweepKind,
        profile: Vec<[f64; 2]>,
        #[serde(default)]
        arcs: Vec<ProfileArc>,
        frame: Frame3,
    },
    /// Join sections, in order, with straight surfaces: point i of each to
    /// point i of the next.
    Loft {
        feature: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        mode: SweepMode,
        sections: Vec<Section>,
        /// One smooth surface through every section, not a straight one
        /// between each two.
        #[serde(default)]
        smooth: bool,
    },
    /// Sweep a profile along the straight segments through `path`, mitred
    /// square at its corners.
    Pipe {
        feature: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        mode: SweepMode,
        profile: Vec<[f64; 2]>,
        #[serde(default)]
        arcs: Vec<ProfileArc>,
        frame: Frame3,
        path: Vec<[f64; 3]>,
    },
    /// Round or bevel the edges between each pair of named faces.
    BlendEdges {
        feature: String,
        target: String,
        kind: BlendKind,
        pairs: Vec<[FaceName; 2]>,
        size: f64,
    },
    /// Hollow the body to walls of one thickness, open at the named faces.
    Shell { feature: String, target: String, open: Vec<FaceName>, thickness: f64 },
    /// Start from the shape in a STEP file, given as text. Lengths arrive in millimetres.
    ImportStep { feature: String, step: String },
}

impl GeomOp {
    /// The document feature this operation builds.
    pub fn feature(&self) -> &str {
        match self {
            GeomOp::Extrude { feature, .. }
            | GeomOp::ThroughHoles { feature, .. }
            | GeomOp::BoxCut { feature, .. }
            | GeomOp::ProfileCut { feature, .. }
            | GeomOp::FilletCorners { feature, .. }
            | GeomOp::Sweep { feature, .. }
            | GeomOp::Loft { feature, .. }
            | GeomOp::Pipe { feature, .. }
            | GeomOp::BlendEdges { feature, .. }
            | GeomOp::Shell { feature, .. }
            | GeomOp::ImportStep { feature, .. } => feature,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            GeomOp::Extrude { .. } => "extrude",
            GeomOp::ThroughHoles { .. } => "through_holes",
            GeomOp::BoxCut { .. } => "box_cut",
            GeomOp::ProfileCut { .. } => "profile_cut",
            GeomOp::FilletCorners { .. } => "fillet_corners",
            GeomOp::Sweep { .. } => "sweep",
            GeomOp::Loft { .. } => "loft",
            GeomOp::Pipe { .. } => "pipe",
            GeomOp::BlendEdges { .. } => "blend_edges",
            GeomOp::Shell { .. } => "shell",
            GeomOp::ImportStep { .. } => "import_step",
        }
    }
}

pub const GEOM_OPS: &[&str] = &[
    "extrude",
    "through_holes",
    "box_cut",
    "profile_cut",
    "fillet_corners",
    "sweep",
    "loft",
    "pipe",
    "blend_edges",
    "shell",
    "import_step",
];

/// The worker traces every face to the feature and output role that created it.
pub const CAP_FACE_HISTORY: &str = "face_history";
/// `kernel_valid` is the verdict of a kernel-side B-rep checker.
pub const CAP_VALIDITY_CHECK: &str = "validity_check";
/// The worker reports the exact volume of the B-rep.
pub const CAP_MASS_PROPERTIES: &str = "mass_properties";
/// The backend projects the body into views with hidden lines removed.
pub const CAP_HIDDEN_LINES: &str = "hidden_lines";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BuildPlan {
    pub ops: Vec<GeomOp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeomRequest {
    pub plan: BuildPlan,
    pub tolerance: Tolerance,
    /// Maximum chord deviation of the returned tessellation.
    pub chord_tolerance: f64,
    pub want_step: bool,
    /// Time stamp to write into exchange file headers, so exports are reproducible.
    pub timestamp: String,
    /// Views to project the body into, for a drawing. A backend without the
    /// `hidden_lines` capability refuses a request that has any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<ViewRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BackendInfo {
    pub name: String,
    pub version: String,
    pub supported_ops: Vec<String>,
    /// The feature types of the document vocabulary this backend can build.
    #[serde(default)]
    pub supported_features: Vec<String>,
    /// What the worker can report beyond geometry; see the `CAP_*` constants.
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// One face of the result, traced through the kernel's operation history to
/// the feature that first created its surface.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FaceInfo {
    /// Producing feature id; empty when the kernel lost track of the face.
    pub feature: String,
    /// Output role under that feature: `start_cap`, `end_cap`, `side`, `wall`,
    /// `floor`, or `unknown`.
    pub role: String,
    /// Profile edge for `side`, tool number for `wall` and `floor`.
    pub index: u32,
    /// `plane`, `cylinder` or `other`.
    pub surface: String,
    pub area: f64,
    pub centroid: [f64; 3],
    /// Outward normal of a planar face.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f64; 3]>,
    /// A point on the axis, the axis direction and the radius of a cylindrical face.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis_point: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis_dir: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
}

/// The kernel's own measurements of the exact B-rep.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KernelMeasures {
    pub volume: f64,
    pub area: f64,
    pub centroid: [f64; 3],
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub shells: usize,
    pub edges: usize,
    pub vertices: usize,
}

/// What a worker process used to do its job, as reported by the worker.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct WorkerResources {
    /// Peak resident set size of the worker process, in kibibytes.
    pub peak_rss_kib: u64,
    /// Threads in the worker process when it finished.
    pub threads: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Mesh {
    pub positions: Vec<[f64; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

/// A view to project the body into: the eye looks along -`toward`, `x` is
/// the drawing's x axis (square to `toward`), and the drawing's y is
/// `toward` cross `x`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ViewRequest {
    pub name: String,
    pub toward: [f64; 3],
    pub x: [f64; 3],
}

/// What a projected line is.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    /// An edge where faces meet at an angle.
    Sharp,
    /// An edge where faces meet tangentially.
    Smooth,
    /// The silhouette of a curved face.
    Outline,
}

/// One line of a projected view, on the drawing plane.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ViewLine {
    pub kind: LineKind,
    pub hidden: bool,
    pub points: Vec<[f64; 2]>,
}

/// The body projected into one requested view, with hidden lines found.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectedView {
    pub name: String,
    pub lines: Vec<ViewLine>,
}

/// Points sampled along one B-rep edge, in order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeSample {
    pub points: Vec<[f64; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeomResponse {
    pub backend: BackendInfo,
    pub solids: usize,
    /// The kernel's own verdict that every shell is closed and well formed.
    pub kernel_valid: bool,
    pub faces: usize,
    /// Present when the backend advertises `face_history`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_provenance: Option<Vec<FaceInfo>>,
    /// How many of the mesh's triangles belong to each face, in the order of
    /// `face_provenance`; a face's triangles follow those of the faces before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_triangles: Option<Vec<u32>>,
    /// Exact B-rep volume, when the backend advertises `mass_properties`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_volume: Option<f64>,
    /// The rest of the kernel's measurements, under the same capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<KernelMeasures>,
    pub edges: Vec<EdgeSample>,
    pub mesh: Mesh,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<String>,
    /// Filled in by the worker process itself, where the platform allows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<WorkerResources>,
    /// The requested views, in the order asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<ProjectedView>,
}

impl GeomOp {
    /// Checks the operation against the limits. `Ok(false)`: a number in it
    /// is not finite.
    fn within_limits(&self) -> Res<bool> {
        Ok(match self {
            GeomOp::Extrude { profile, depth, .. } => {
                limits::check("profile points", profile.len(), limits::PROFILE_POINTS_MAX)?;
                depth.is_finite() && profile.iter().flatten().all(|v| v.is_finite())
            }
            GeomOp::ThroughHoles { centers, diameter, .. } => {
                limits::check("holes in one pattern", centers.len(), limits::HOLES_MAX)?;
                diameter.is_finite() && centers.iter().flatten().all(|v| v.is_finite())
            }
            GeomOp::BoxCut { boxes, .. } => {
                limits::check("boxes in one cut", boxes.len(), limits::BOX_CUTS_MAX)?;
                boxes.iter().flatten().all(|v| v.is_finite())
            }
            GeomOp::ProfileCut { profile, z0, z1, .. } => {
                limits::check("profile points", profile.len(), limits::PROFILE_POINTS_MAX)?;
                z0.is_finite() && z1.is_finite() && profile.iter().flatten().all(|v| v.is_finite())
            }
            GeomOp::FilletCorners { corners, radius, .. } => {
                limits::check("corners in one fillet", corners.len(), limits::PROFILE_POINTS_MAX)?;
                radius.is_finite() && corners.iter().flatten().all(|v| v.is_finite())
            }
            GeomOp::Sweep { .. }
            | GeomOp::Loft { .. }
            | GeomOp::Pipe { .. }
            | GeomOp::BlendEdges { .. }
            | GeomOp::Shell { .. }
            | GeomOp::ImportStep { .. } => return self.sweep_within_limits(),
        })
    }

    /// `within_limits` for the operations that sweep, join sections or
    /// work on the finished body.
    fn sweep_within_limits(&self) -> Res<bool> {
        Ok(match self {
            GeomOp::Sweep { profile, arcs, frame, sweep, .. } => {
                limits::check("profile points", profile.len(), limits::PROFILE_POINTS_MAX)?;
                let amounts = match sweep {
                    SweepKind::Prism { from, to } => [*from, *to],
                    SweepKind::Revolve { degrees, .. } => [*degrees, 0.0],
                };
                let plane = frame.origin.iter().chain(&frame.x).chain(&frame.y);
                amounts.iter().chain(plane).all(|v| v.is_finite())
                    && profile.iter().flatten().all(|v| v.is_finite())
                    && arcs.iter().all(|a| a.center.iter().all(|v| v.is_finite()))
            }
            GeomOp::Loft { sections, .. } => {
                limits::check("loft sections", sections.len(), limits::LOFT_SECTIONS_MAX)?;
                sections.iter().all(|s| s.profile.iter().flatten().all(|v| v.is_finite()))
            }
            GeomOp::Pipe { profile, path, .. } => {
                limits::check("path points", path.len(), limits::PROFILE_POINTS_MAX)?;
                profile.iter().flatten().chain(path.iter().flatten()).all(|v| v.is_finite())
            }
            GeomOp::BlendEdges { pairs, size, .. } => {
                limits::check("edge pairs", pairs.len(), limits::BOX_CUTS_MAX)?;
                size.is_finite()
            }
            GeomOp::Shell { open, thickness, .. } => {
                limits::check("shell openings", open.len(), limits::BOX_CUTS_MAX)?;
                thickness.is_finite()
            }
            GeomOp::ImportStep { step, .. } => {
                limits::check("STEP bytes", step.len(), limits::STEP_BYTES_MAX)?;
                true
            }
            // Checked by `within_limits`.
            GeomOp::Extrude { .. }
            | GeomOp::ThroughHoles { .. }
            | GeomOp::BoxCut { .. }
            | GeomOp::ProfileCut { .. }
            | GeomOp::FilletCorners { .. } => true,
        })
    }
}

impl GeomRequest {
    /// What a worker checks before it hands a plan to a kernel.
    pub fn validate(&self) -> Res<()> {
        let bad = |why: &str| {
            Failure::new(FailureCode::MalformedRequest, format!("geometry request: {why}"))
        };
        limits::check("plan operations", self.plan.ops.len(), limits::FEATURES_MAX)?;
        if !(self.chord_tolerance.is_finite() && self.chord_tolerance > 0.0) {
            return Err(bad("chord tolerance must be positive"));
        }
        for op in &self.plan.ops {
            let finite = op.within_limits()?;
            if !finite {
                return Err(bad("every coordinate and dimension must be finite"));
            }
        }
        limits::check("views", self.views.len(), limits::VIEWS_MAX)?;
        for v in &self.views {
            let len = |a: &[f64; 3]| a.iter().map(|c| c * c).sum::<f64>().sqrt();
            let dot: f64 = (0..3).map(|k| v.toward[k] * v.x[k]).sum();
            let finite = v.toward.iter().chain(&v.x).all(|c| c.is_finite());
            if !finite || len(&v.toward) < 1e-9 || len(&v.x) < 1e-9 {
                return Err(bad("a view needs finite, non-zero directions"));
            }
            if dot.abs() > 1e-9 * len(&v.toward) * len(&v.x) {
                return Err(bad("a view's x axis must be square to its direction"));
            }
        }
        Ok(())
    }
}

impl GeomResponse {
    /// The triangles each face claims must be the triangles of the mesh.
    fn face_triangles_add_up(&self) -> Result<(), String> {
        let Some(counts) = &self.face_triangles else {
            return Ok(());
        };
        if counts.len() != self.faces {
            return Err(format!("{} faces counted, {} tessellated", self.faces, counts.len()));
        }
        let claimed =
            counts.iter().try_fold(0usize, |sum, n| sum.checked_add(usize::try_from(*n).ok()?));
        if claimed != Some(self.mesh.triangles.len()) {
            let sent = self.mesh.triangles.len();
            return Err(format!("the faces claim {claimed:?} triangles of the {sent} sent"));
        }
        Ok(())
    }

    /// A worker's reply crosses a process boundary and is not trusted: every
    /// size is bounded, every coordinate is finite and every index is in
    /// range before the engine reads it.
    pub fn validate(&self) -> Res<()> {
        let bad = |why: String| {
            Failure::new(
                FailureCode::InvalidGeometry,
                format!("geometry worker reply is malformed: {why}"),
            )
            .with(json!({ "backend": self.backend.name }))
        };
        limits::check("mesh vertices", self.mesh.positions.len(), limits::MESH_VERTICES_MAX)?;
        limits::check("mesh triangles", self.mesh.triangles.len(), limits::MESH_TRIANGLES_MAX)?;
        limits::check("body faces", self.faces, limits::BODY_FACES_MAX)?;
        limits::check("body edges", self.edges.len(), limits::BODY_EDGES_MAX)?;
        limits::check(
            "STEP bytes",
            self.step.as_ref().map_or(0, String::len),
            limits::STEP_BYTES_MAX,
        )?;
        let finite = |p: &[f64; 3]| p.iter().all(|v| v.abs() <= limits::COORDINATE_ABS_MAX);
        if !self.mesh.positions.iter().all(finite) {
            return Err(bad("a mesh vertex is not finite or is out of range".into()));
        }
        let vertices = self.mesh.positions.len();
        if self.mesh.triangles.iter().flatten().any(|i| *i as usize >= vertices) {
            return Err(bad(format!("a triangle refers to a vertex beyond the {vertices} sent")));
        }
        for e in &self.edges {
            limits::check("points on one edge", e.points.len(), limits::EDGE_POINTS_MAX)?;
            if !e.points.iter().all(finite) {
                return Err(bad("an edge point is not finite or is out of range".into()));
            }
        }
        if let Some(faces) = &self.face_provenance {
            if faces.len() != self.faces {
                return Err(bad(format!(
                    "{} faces counted, {} described",
                    self.faces,
                    faces.len()
                )));
            }
            if !faces.iter().all(|f| f.area.is_finite() && finite(&f.centroid)) {
                return Err(bad("a face measure is not finite".into()));
            }
        }
        self.face_triangles_add_up().map_err(bad)?;
        limits::check("views", self.views.len(), limits::VIEWS_MAX)?;
        for v in &self.views {
            limits::check("lines in one view", v.lines.len(), limits::VIEW_LINES_MAX)?;
            for l in &v.lines {
                limits::check("points on one line", l.points.len(), limits::EDGE_POINTS_MAX)?;
                let inside = |p: &[f64; 2]| p.iter().all(|c| c.abs() <= limits::COORDINATE_ABS_MAX);
                if l.points.len() < 2 || !l.points.iter().all(inside) {
                    return Err(bad("a view line is too short, not finite or out of range".into()));
                }
            }
        }
        if self.kernel_volume.is_some_and(|v| !v.is_finite()) {
            return Err(bad("the kernel volume is not finite".into()));
        }
        if let Some(k) = &self.kernel {
            let numbers = [k.volume, k.area]
                .into_iter()
                .chain(k.centroid)
                .chain(k.bbox_min)
                .chain(k.bbox_max);
            if !numbers.into_iter().all(f64::is_finite) {
                return Err(bad("a kernel measure is not finite".into()));
            }
        }
        Ok(())
    }
}

/// A geometry worker. Implementations isolate kernel crashes and enforce budgets.
pub trait GeometryWorker {
    fn info(&self) -> Res<BackendInfo>;
    fn run(&self, request: &GeomRequest) -> Res<GeomResponse>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply() -> GeomResponse {
        GeomResponse {
            backend: BackendInfo {
                name: "t".into(),
                version: "0".into(),
                supported_ops: vec![],
                supported_features: vec![],
                capabilities: vec![],
            },
            solids: 1,
            kernel_valid: true,
            faces: 0,
            face_provenance: None,
            face_triangles: None,
            kernel_volume: None,
            kernel: None,
            edges: vec![],
            mesh: Mesh {
                positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                triangles: vec![[0, 1, 2]],
            },
            step: None,
            diagnostics: vec![],
            resources: None,
            views: Vec::new(),
        }
    }

    #[test]
    fn a_worker_reply_is_checked_before_it_is_used() {
        assert!(reply().validate().is_ok());
        let mut r = reply();
        r.mesh.triangles.push([0, 1, 3]);
        assert_eq!(r.validate().unwrap_err().code, FailureCode::InvalidGeometry);
        let mut r = reply();
        r.mesh.positions[1][0] = f64::NAN;
        assert_eq!(r.validate().unwrap_err().code, FailureCode::InvalidGeometry);
        let mut r = reply();
        r.mesh.positions[1][0] = 1e12;
        assert_eq!(r.validate().unwrap_err().code, FailureCode::InvalidGeometry);
        let mut r = reply();
        r.kernel_volume = Some(f64::INFINITY);
        assert_eq!(r.validate().unwrap_err().code, FailureCode::InvalidGeometry);
        let mut r = reply();
        r.faces = 2;
        r.face_provenance = Some(vec![]);
        assert_eq!(r.validate().unwrap_err().code, FailureCode::InvalidGeometry);
    }

    #[test]
    fn a_request_is_checked_before_a_kernel_sees_it() {
        let request = |ops| GeomRequest {
            plan: BuildPlan { ops },
            tolerance: Tolerance { linear: 1e-6, angular: 1e-9 },
            chord_tolerance: 0.01,
            want_step: false,
            timestamp: String::new(),
            views: Vec::new(),
        };
        let extrude = |x: f64| GeomOp::Extrude {
            feature: "e".into(),
            profile: vec![[0.0, 0.0], [x, 0.0], [0.0, 1.0]],
            depth: 1.0,
            arcs: vec![],
        };
        assert!(request(vec![extrude(1.0)]).validate().is_ok());
        assert_eq!(
            request(vec![extrude(f64::NAN)]).validate().unwrap_err().code,
            FailureCode::MalformedRequest
        );
        let long = GeomOp::Extrude {
            feature: "e".into(),
            profile: vec![[0.0; 2]; limits::PROFILE_POINTS_MAX + 1],
            depth: 1.0,
            arcs: vec![],
        };
        assert_eq!(request(vec![long]).validate().unwrap_err().code, FailureCode::LimitExceeded);
    }
}
