// Ringwright's bridge to Open CASCADE Technology.
//
// The bridge is shaped around what the geometry worker needs, not around the
// OCCT class hierarchy: build a body feature by feature while carrying the
// provenance of every face through each boolean, then ask for the kernel's own
// validity verdict, mass properties, edges, a tessellation and a STEP file.
//
// Every function returns 0 on success. On failure it returns non-zero and
// rw_last_error() describes why; no C++ exception crosses this boundary.
#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct rw_body rw_body;

// Upper bounds on what one call may be asked to build.
enum { RW_PROFILE_POINTS_MAX = 1024, RW_TOOLS_MAX = 4096, RW_SECTIONS_MAX = 64 };

// Output role of a face, relative to the feature that first created it.
enum {
  RW_ROLE_UNKNOWN = 0,
  RW_ROLE_START_CAP = 1, // extrusion: the face on the sketch plane
  RW_ROLE_END_CAP = 2,   // extrusion: the face at full depth
  RW_ROLE_SIDE = 3,      // extrusion: swept from profile edge `index`
  RW_ROLE_WALL = 4,      // cut: lateral face of tool `index`
  RW_ROLE_FLOOR = 5,     // cut: face of tool `index` normal to the tool axis
  RW_ROLE_FILLET = 6,    // fillet: the blend along corner `index`
  RW_ROLE_IMPORTED = 7,  // import: face number `index` of the file's shape
  RW_ROLE_CHAMFER = 8,   // chamfer: the bevel along edge pair `index`
  RW_ROLE_SHELL = 9      // shell: an inner wall
};

enum {
  RW_SURFACE_OTHER = 0,
  RW_SURFACE_PLANE = 1,
  RW_SURFACE_CYLINDER = 2,
  RW_SURFACE_CONE = 3,
  RW_SURFACE_SPHERE = 4,
  RW_SURFACE_TORUS = 5,
  RW_SURFACE_SPLINE = 6, // Bezier or B-spline
  RW_SURFACE_SWEPT = 7   // extrusion or revolution of a curve
};

typedef struct {
  uint32_t solids, shells, faces, edges, vertices;
  int32_t valid;       // BRepCheck_Analyzer verdict
  double volume, area; // GProp, on the exact B-rep
  double centroid[3];
  double bbox_min[3], bbox_max[3];
} rw_summary;

typedef struct {
  uint32_t feature, role, index; // provenance
  uint32_t surface;
  double area;
  double centroid[3];
  double direction[3]; // plane: outward normal; cylinder: axis
  double origin[3];    // plane: a point on it; cylinder: a point on the axis
  double radius;       // cylinder only
} rw_face;

typedef void (*rw_points_fn)(void *ctx, const double *xyz, size_t points);
typedef void (*rw_bytes_fn)(void *ctx, const char *bytes, size_t len);

const char *rw_occt_version(void);
const char *rw_last_error(void);

// An arc in place of the straight edge `edge` of a profile: part of the
// circle about `center` through both ends of the edge, counter-clockwise from
// the first to the second unless `clockwise`.
typedef struct {
  uint32_t edge;
  uint32_t clockwise;
  double center[2];
} rw_arc;

// A closed profile on a sketch plane. Edge i runs from point i to point i + 1.
// The plane is given by its origin and two perpendicular unit axes; its
// normal is x cross y.
typedef struct {
  const double *xy;
  size_t n;
  const rw_arc *arcs;
  size_t n_arcs;
  double origin[3], x[3], y[3];
} rw_profile;

// Names faces by their label. `index` RW_ANY_INDEX matches every index.
// `face` narrows the name to one face, by its number in rw_face_at, or is
// RW_ANY_INDEX.
typedef struct {
  uint32_t feature, role, index, face;
} rw_face_id;
#define RW_ANY_INDEX 0xFFFFFFFFu

// What a sweep does with the solid it makes.
enum { RW_NEW = 0, RW_JOIN = 1, RW_CUT = 2 };

// Sweeps the profile along its plane's normal, from height `from` to `to`
// above the plane. RW_NEW makes a body (`onto` must be NULL); RW_JOIN and
// RW_CUT change `onto`. Returns the body, or NULL on failure, in which case
// `onto` is unchanged. Faces of a new or joined solid are START_CAP, END_CAP
// and SIDE (index = profile edge); a cut leaves FLOOR and WALL.
rw_body *rw_prism(rw_body *onto, int mode, const rw_profile *, double from, double to,
                  uint32_t feature);
// Turns the profile about an axis of its plane through the plane's origin:
// axis 0 is the plane's x, 1 its y. `angle` is in radians, up to a full turn.
rw_body *rw_revolve(rw_body *onto, int mode, const rw_profile *, int axis, double angle,
                    uint32_t feature);
// Joins n sections, in order: point i of each to point i of the next, by
// straight surfaces, or when `smooth` by one surface through them all. Every
// section needs the same number of points.
// Faces are labelled as for rw_prism, sides by the first section's edges.
rw_body *rw_loft(rw_body *onto, int mode, const rw_profile *sections, size_t n, int smooth,
                 uint32_t feature);
// Sweeps the profile along the straight segments through the n points of
// `path` (x, y, z each), mitred square at corners. The profile's plane must
// hold the path's first point and be square to its first segment. A face the
// kernel's history does not attribute to an edge has index RW_ANY_INDEX.
rw_body *rw_pipe(rw_body *onto, int mode, const rw_profile *, const double *path, size_t n,
                 uint32_t feature);

// Reads a STEP file held in memory. Lengths are converted to millimetres.
// Every face is labelled RW_ROLE_IMPORTED with its ordinal. Returns NULL on
// failure, including a file that holds no shape.
rw_body *rw_import_step(const char *bytes, size_t len, uint32_t feature);
void rw_free(rw_body *);

// Cuts n cylinders of one diameter, axes parallel to z through `centers_xy`,
// spanning z0..z1. Tool i is hole i.
int rw_cut_cylinders(rw_body *, const double *centers_xy, size_t n, double diameter, double z0,
                     double z1, uint32_t feature);
// Cuts n axis-aligned boxes; each is (x0, y0, z0, x1, y1, z1).
int rw_cut_boxes(rw_body *, const double *boxes, size_t n, uint32_t feature);

// Rounds the n vertical edges standing on `corners_xy` with one radius.
// The blend along corner i is labelled RW_ROLE_FILLET with index i.
int rw_fillet_vertical(rw_body *, const double *corners_xy, size_t n, double radius,
                       uint32_t feature);

enum { RW_BLEND_FILLET = 0, RW_BLEND_CHAMFER = 1 };

// Rounds (fillet, `size` is the radius) or bevels (chamfer, `size` is the
// setback on both faces) every edge that a face matching pairs[2i] shares
// with a face matching pairs[2i + 1]. Pair i belongs to group groups[i], a
// number below n: each group must find at least one edge, and the new faces
// are labelled RW_ROLE_FILLET or RW_ROLE_CHAMFER with the group as index.
// The body is unchanged on failure.
int rw_blend_edges(rw_body *, const rw_face_id *pairs, const uint32_t *groups, size_t n, int kind,
                   double size, uint32_t feature);
// Hollows the body, leaving walls `thickness` thick, open at every face
// matching one of `open`. The inner walls are labelled RW_ROLE_SHELL; the rim
// of an opening keeps the label of the face that was opened.
int rw_shell(rw_body *, const rw_face_id *open, size_t n, double thickness, uint32_t feature);

// `precise` selects adaptive integration for volume and area. Plain Gauss
// integration is exact on planes and cylinders and much faster; on spline
// faces it is off by about 1e-6 relative.
int rw_summarize(rw_body *, int precise, rw_summary *out);
int rw_face_at(rw_body *, uint32_t i, rw_face *out);
// One call per distinct edge, with points sampled within `deflection`.
int rw_edges(rw_body *, double deflection, rw_points_fn, void *ctx);
// Tessellates within `deflection`; the mesh is then copied out by rw_mesh_copy.
int rw_mesh(rw_body *, double deflection, uint32_t *vertices, uint32_t *triangles);
// `vertices` and `triangles` are the caller's buffer sizes and must equal
// what rw_mesh reported.
int rw_mesh_copy(rw_body *, double *positions, uint32_t vertices, uint32_t *indices,
                 uint32_t triangles);
// How many triangles of the last rw_mesh belong to each face, in the order of
// rw_face_at; a face's triangles follow those of the faces before it. `faces`
// is the caller's buffer size and must equal the body's face count.
int rw_mesh_faces(rw_body *, uint32_t *counts, uint32_t faces);
// Writes the body as STEP to memory.
int rw_step(rw_body *, rw_bytes_fn, void *ctx);

// What a projected line is, for a drawing.
enum {
  RW_LINE_SHARP = 0,   // an edge where faces meet at an angle
  RW_LINE_SMOOTH = 1,  // an edge where faces meet tangentially
  RW_LINE_OUTLINE = 2  // a silhouette of a curved face, not an edge of the body
};
// One projected line: `kind` (RW_LINE_*), `hidden` non-zero when the body hides
// it, and `points` (x, y) pairs on the drawing plane.
typedef void (*rw_line_fn)(void *ctx, int kind, int hidden, const double *xy, size_t points);
// Projects the body orthographically with exact hidden-line removal and calls
// `emit` once per line, sampled within `deflection`. The viewer looks along
// -`toward` (so `toward` points from the body to the eye); `x` is the drawing's
// x axis and must be square to `toward`; the drawing's y is toward cross x.
int rw_project(rw_body *, const double toward[3], const double x[3], double deflection,
               rw_line_fn emit, void *ctx);

#ifdef __cplusplus
}
#endif
