#include "bridge.h"

#include <BRepAdaptor_Curve.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepAlgoAPI_BooleanOperation.hxx>
#include <BRepAlgoAPI_Cut.hxx>
#include <BRepAlgoAPI_Fuse.hxx>
#include <BRepBndLib.hxx>
#include <BRepBuilderAPI_MakeFace.hxx>
#include <BRepBuilderAPI_MakeEdge.hxx>
#include <BRepBuilderAPI_MakeWire.hxx>
#include <BRepBuilderAPI_MakeShape.hxx>
#include <BRepCheck_Analyzer.hxx>
#include <BRepFilletAPI_MakeChamfer.hxx>
#include <BRepFilletAPI_MakeFillet.hxx>
#include <BRepOffsetAPI_MakePipeShell.hxx>
#include <BRepOffsetAPI_MakeThickSolid.hxx>
#include <BRepOffsetAPI_ThruSections.hxx>
#include <BRepGProp.hxx>
#include <BRepMesh_IncrementalMesh.hxx>
#include <BRepPrimAPI_MakeBox.hxx>
#include <BRepPrimAPI_MakeCylinder.hxx>
#include <BRepPrimAPI_MakePrism.hxx>
#include <BRepPrimAPI_MakeRevol.hxx>
#include <BRepPrimAPI_MakeSweep.hxx>
#include <BRepSweep_Revol.hxx>
#include <BRep_Tool.hxx>
#include <Bnd_Box.hxx>
#include <GCPnts_TangentialDeflection.hxx>
#include <HLRAlgo_Projector.hxx>
#include <HLRBRep_Algo.hxx>
#include <HLRBRep_HLRToShape.hxx>
#include <BRepLib.hxx>
#include <BRepLProp_SLProps.hxx>
#include <Geom2d_Curve.hxx>
#include <GProp_GProps.hxx>
#include <Message.hxx>
#include <Message_Messenger.hxx>
#include <Message_PrinterOStream.hxx>
#include <NCollection_DataMap.hxx>
#include <Poly_Triangulation.hxx>
#include <STEPControl_Reader.hxx>
#include <STEPControl_Writer.hxx>
#include <Standard_Failure.hxx>
#include <Standard_Transient.hxx>
#include <Standard_Type.hxx>
#include <Standard_Version.hxx>
#include <TopExp.hxx>
#include <TopTools_IndexedDataMapOfShapeListOfShape.hxx>
#include <TopTools_MapOfShape.hxx>
#include <TopoDS_Vertex.hxx>
#include <TopExp_Explorer.hxx>
#include <TopTools_IndexedMapOfShape.hxx>
#include <TopTools_ListOfShape.hxx>
#include <TopTools_ShapeMapHasher.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Edge.hxx>
#include <TopoDS_Face.hxx>
#include <gp_Ax1.hxx>
#include <gp_Ax2.hxx>
#include <gp_Circ.hxx>
#include <gp_Cylinder.hxx>
#include <gp_Pln.hxx>
#include <gp_Pnt.hxx>
#include <gp_Vec.hxx>

#include <cmath>
#include <functional>
#include <sstream>
#include <string>
#include <vector>

// The Rust wrapper declares these structs field for field; it asserts the
// same sizes on its side.
static_assert(sizeof(rw_summary) == 112, "rw_summary layout changed");
static_assert(sizeof(rw_face) == 104, "rw_face layout changed");
static_assert(sizeof(rw_arc) == 24, "rw_arc layout changed");
static_assert(sizeof(rw_face_id) == 16, "rw_face_id layout changed");
static_assert(sizeof(rw_profile) == 104, "rw_profile layout changed");
static_assert(sizeof(double) == 8 && sizeof(uint32_t) == 4, "unexpected scalar sizes");

namespace {

// OCCT keeps its run-time type registry in a function-local static that is
// created on first use. Statics elsewhere in OCCT hold handles to registered
// types and unregister them in their destructors. If one of those statics was
// constructed before the registry, it is destroyed after it, and the process
// segfaults on exit (seen after any STEP translation). Touching the registry
// from the earliest static initializer makes it the first static constructed
// and therefore the last destroyed.
struct RegistryFirst {
  RegistryFirst() { (void)STANDARD_TYPE(Standard_Transient); }
};
__attribute__((init_priority(101))) RegistryFirst registry_first;

struct Label {
  uint32_t feature = 0, role = RW_ROLE_UNKNOWN, index = 0;
};

// Keyed by TShape and location, ignoring orientation: a face keeps its label
// whichever way round a boolean leaves it.
typedef NCollection_DataMap<TopoDS_Shape, Label, TopTools_ShapeMapHasher> Labels;

thread_local std::string last_error;

int fail(const std::string &m) {
  last_error = m;
  return 1;
}

void quiet() {
  static bool done = false;
  if (!done) {
    // OCCT reports progress on stdout, which belongs to the worker protocol.
    Message::DefaultMessenger()->RemovePrinters(STANDARD_TYPE(Message_PrinterOStream));
    done = true;
  }
}

// No C++ exception may cross the C boundary: every entry point runs its body
// between these two macros, which turn an exception into the failure return.
#define RW_GUARD_BEGIN \
  quiet();             \
  try {
#define RW_GUARD_END(onfail)                              \
  }                                                       \
  catch (const Standard_Failure &e) {                     \
    const char *m = e.GetMessageString();                 \
    const char *type = e.DynamicType()->Name();           \
    fail(std::string("OCCT raised ") + type + ": " + (m ? m : "")); \
    return onfail;                                        \
  }                                                       \
  catch (const std::exception &e) {                       \
    fail(std::string("C++ exception: ") + e.what());      \
    return onfail;                                        \
  }                                                       \
  catch (...) {                                           \
    fail("unknown C++ exception");                        \
    return onfail;                                        \
  }

// Argument checks. The Rust wrapper upholds all of these; they are repeated
// here so that a mistake on either side of the boundary is caught, not run.
#define RW_REQUIRE(cond, onfail)                          \
  if (!(cond)) {                                          \
    fail("bridge precondition violated: " #cond);         \
    return onfail;                                        \
  }

bool all_finite(const double *v, size_t n) {
  for (size_t i = 0; i < n; ++i)
    if (!std::isfinite(v[i]))
      return false;
  return true;
}

} // namespace

struct rw_body {
  TopoDS_Shape shape;
  Labels labels;
  TopTools_IndexedMapOfShape faces;
  std::vector<double> positions;
  std::vector<uint32_t> indices;
  // Triangles of the tessellation that belong to each face, in face order.
  std::vector<uint32_t> face_triangles;

  void refresh() {
    faces.Clear();
    TopExp::MapShapes(shape, TopAbs_FACE, faces);
    positions.clear();
    indices.clear();
  }
};

namespace {

uint32_t count(const TopoDS_Shape &s, TopAbs_ShapeEnum kind) {
  TopTools_IndexedMapOfShape m;
  TopExp::MapShapes(s, kind, m);
  return (uint32_t)m.Extent();
}

// Labels the faces of cutting tool `index`: faces normal to z are floors,
// everything else is a wall.
void label_tool(const TopoDS_Shape &tool, uint32_t feature, uint32_t index, Labels &out) {
  for (TopExp_Explorer ex(tool, TopAbs_FACE); ex.More(); ex.Next()) {
    BRepAdaptor_Surface s(TopoDS::Face(ex.Current()));
    Label l;
    l.feature = feature;
    l.index = index;
    l.role = RW_ROLE_WALL;
    if (s.GetType() == GeomAbs_Plane && std::fabs(s.Plane().Axis().Direction().Z()) > 1.0 - 1e-9)
      l.role = RW_ROLE_FLOOR;
    out.Bind(ex.Current(), l);
  }
}

// A sketch plane in space: origin, two unit axes, and their cross product.
struct Plane3 {
  gp_Pnt o;
  gp_Dir x, y, z;
  gp_Pnt at(double u, double v, double w) const {
    return gp_Pnt(o.XYZ() + u * x.XYZ() + v * y.XYZ() + w * z.XYZ());
  }
};

bool plane_of(const rw_profile *p, Plane3 &out) {
  if (!all_finite(p->origin, 3) || !all_finite(p->x, 3) || !all_finite(p->y, 3))
    return fail("a sketch plane needs finite numbers") == 0;
  gp_Vec x(p->x[0], p->x[1], p->x[2]), y(p->y[0], p->y[1], p->y[2]);
  bool unit = std::fabs(x.Magnitude() - 1.0) < 1e-9 && std::fabs(y.Magnitude() - 1.0) < 1e-9;
  if (!unit || std::fabs(x.Dot(y)) > 1e-9)
    return fail("a sketch plane needs two perpendicular unit axes") == 0;
  out.o = gp_Pnt(p->origin[0], p->origin[1], p->origin[2]);
  out.x = gp_Dir(x);
  out.y = gp_Dir(y);
  out.z = gp_Dir(x.Crossed(y));
  return true;
}

// The profile as a planar face at height `offset` above its sketch plane.
// `mids` receives the midpoint of each edge, in profile order: that is how a
// swept face is traced back to the edge it came from.
bool profile_face(const rw_profile *p, const Plane3 &f, double offset, std::vector<gp_Pnt> &mids,
                  TopoDS_Wire &wire, TopoDS_Face &face) {
  BRepBuilderAPI_MakeWire make_wire;
  for (size_t i = 0; i < p->n; ++i) {
    size_t j = (i + 1) % p->n;
    gp_Pnt from = f.at(p->xy[2 * i], p->xy[2 * i + 1], offset);
    gp_Pnt to = f.at(p->xy[2 * j], p->xy[2 * j + 1], offset);
    const rw_arc *arc = nullptr;
    for (size_t k = 0; k < p->n_arcs; ++k)
      if (p->arcs[k].edge == i)
        arc = &p->arcs[k];
    BRepBuilderAPI_MakeEdge make_edge;
    if (arc) {
      gp_Pnt centre = f.at(arc->center[0], arc->center[1], offset);
      double radius = centre.Distance(from);
      if (!(radius > 0.0) || std::fabs(centre.Distance(to) - radius) > 1e-6 * (1.0 + radius))
        return fail("arc " + std::to_string(i) + " is not centred between its ends") == 0;
      // The circle runs counter-clockwise about its axis: turn the axis over
      // for a clockwise arc.
      gp_Circ circle(gp_Ax2(centre, arc->clockwise ? f.z.Reversed() : f.z, f.x), radius);
      make_edge = BRepBuilderAPI_MakeEdge(circle, from, to);
    } else {
      make_edge = BRepBuilderAPI_MakeEdge(from, to);
    }
    if (!make_edge.IsDone())
      return fail("edge " + std::to_string(i) + " of the profile could not be built") == 0;
    BRepAdaptor_Curve c(make_edge.Edge());
    mids.push_back(c.Value(0.5 * (c.FirstParameter() + c.LastParameter())));
    make_wire.Add(make_edge.Edge());
    if (!make_wire.IsDone())
      return fail("the profile is not a closed chain of edges") == 0;
  }
  wire = make_wire.Wire();
  BRepBuilderAPI_MakeFace make_face(wire, Standard_True);
  if (!make_face.IsDone())
    return fail("the profile does not bound a planar face") == 0;
  face = make_face.Face();
  return true;
}

// What an edge swept, from a sweep's own record of it. OCCT's public history
// for a revolve leaves out the faces of edges perpendicular to the axis; the
// record underneath has them.
typedef std::function<TopoDS_Shape(const TopoDS_Shape &)> SweptBy;

// Labels the faces a sweep made: its two ends, and the face each profile
// edge swept, numbered by that edge. `roles` is {start, end, side}.
void label_sweep(BRepPrimAPI_MakeSweep &sweep, const SweptBy &record, const TopoDS_Wire &wire,
                 const std::vector<gp_Pnt> &mids, uint32_t feature, const uint32_t roles[3],
                 Labels &labels) {
  Label end;
  end.feature = feature;
  end.role = roles[0];
  labels.Bind(sweep.FirstShape(), end);
  end.role = roles[1];
  labels.Bind(sweep.LastShape(), end);
  for (TopExp_Explorer ex(wire, TopAbs_EDGE); ex.More(); ex.Next()) {
    BRepAdaptor_Curve c(TopoDS::Edge(ex.Current()));
    gp_Pnt mid = c.Value(0.5 * (c.FirstParameter() + c.LastParameter()));
    size_t best = 0;
    for (size_t i = 1; i < mids.size(); ++i)
      if (mid.SquareDistance(mids[i]) < mid.SquareDistance(mids[best]))
        best = i;
    Label side;
    side.feature = feature;
    side.role = roles[2];
    side.index = (uint32_t)best;
    TopTools_ListOfShape made = sweep.Generated(ex.Current());
    if (made.IsEmpty()) {
      TopoDS_Shape swept = record(ex.Current());
      if (!swept.IsNull())
        made.Append(swept);
    }
    for (TopTools_ListOfShape::Iterator g(made); g.More(); g.Next())
      if (g.Value().ShapeType() == TopAbs_FACE && !labels.IsBound(g.Value()))
        labels.Bind(g.Value(), side);
  }
}

bool profile_ok(const rw_profile *p) {
  if (p == nullptr || p->xy == nullptr || (p->n_arcs > 0 && p->arcs == nullptr))
    return fail("bridge precondition violated: profile pointers") == 0;
  if (p->n > RW_PROFILE_POINTS_MAX || p->n_arcs > p->n)
    return fail("bridge precondition violated: profile size") == 0;
  // Two points make a closed profile only when an arc joins them.
  bool enough = p->n >= 3 || (p->n == 2 && p->n_arcs >= 1);
  if (!enough || !all_finite(p->xy, 2 * p->n))
    return fail("a profile needs at least three finite points, or two joined by an arc") == 0;
  for (size_t k = 0; k < p->n_arcs; ++k)
    if (p->arcs[k].edge >= p->n || !all_finite(p->arcs[k].center, 2))
      return fail("a profile arc needs a finite centre and an edge of the profile") == 0;
  return true;
}

// Carries labels through a modelling operation using its history: a face
// that survives keeps its label, a face that is trimmed or split hands its
// label to each of its images, and a deleted face drops out.
void carry(BRepBuilderAPI_MakeShape &op, const Labels &src, const TopTools_IndexedMapOfShape &kept,
           Labels &next) {
  for (Labels::Iterator it(src); it.More(); it.Next()) {
    const TopoDS_Shape &f = it.Key();
    if (op.IsDeleted(f))
      continue;
    const TopTools_ListOfShape &images = op.Modified(f);
    if (images.IsEmpty()) {
      if (kept.Contains(f) && !next.IsBound(f))
        next.Bind(f, it.Value());
      continue;
    }
    for (TopTools_ListOfShape::Iterator im(images); im.More(); im.Next())
      if (kept.Contains(im.Value()) && !next.IsBound(im.Value()))
        next.Bind(im.Value(), it.Value());
  }
}

// The result of an operation as one solid where it is one, with its faces.
TopoDS_Shape single_solid(const TopoDS_Shape &result, TopTools_IndexedMapOfShape &faces) {
  TopTools_IndexedMapOfShape solids;
  TopExp::MapShapes(result, TopAbs_SOLID, solids);
  TopoDS_Shape shape = solids.Extent() == 1 ? solids(1) : result;
  TopExp::MapShapes(shape, TopAbs_FACE, faces);
  return shape;
}

// The one straight edge of the body that stands vertically on (x, y).
int vertical_edge_at(const TopTools_IndexedMapOfShape &edges, double x, double y,
                     TopoDS_Edge &out) {
  const double tol = 1e-7;
  int found = 0;
  for (int i = 1; i <= edges.Extent(); ++i) {
    const TopoDS_Edge &e = TopoDS::Edge(edges(i));
    if (BRep_Tool::Degenerated(e))
      continue;
    BRepAdaptor_Curve c(e);
    if (c.GetType() != GeomAbs_Line)
      continue;
    gp_Pnt p = c.Value(c.FirstParameter()), q = c.Value(c.LastParameter());
    bool on_axis = std::hypot(p.X() - x, p.Y() - y) < tol && std::hypot(q.X() - x, q.Y() - y) < tol;
    if (on_axis && std::fabs(p.Z() - q.Z()) > tol) {
      out = e;
      ++found;
    }
  }
  return found;
}

// Joins the tools to the body, or subtracts them, and carries every label
// through the boolean's history. The body is unchanged on failure.
int boolean(rw_body *b, const TopTools_ListOfShape &tools, const Labels &tool_labels, bool join) {
  if (b->shape.IsNull() || tools.IsEmpty())
    return fail("a boolean needs a body and at least one tool");
  BRepAlgoAPI_Cut cut;
  BRepAlgoAPI_Fuse fuse;
  BRepAlgoAPI_BooleanOperation &op = join ? static_cast<BRepAlgoAPI_BooleanOperation &>(fuse) : cut;
  TopTools_ListOfShape args;
  args.Append(b->shape);
  op.SetArguments(args);
  op.SetTools(tools);
  op.SetRunParallel(Standard_False);
  op.Build();
  if (!op.IsDone() || op.HasErrors()) {
    std::ostringstream s;
    op.DumpErrors(s);
    return fail(std::string(join ? "boolean join" : "boolean cut") + " failed: " + s.str());
  }
  TopTools_IndexedMapOfShape kept;
  TopoDS_Shape result = single_solid(op.Shape(), kept);
  if (kept.Extent() == 0)
    return fail("the cut removed the whole body");
  Labels next;
  carry(op, b->labels, kept, next);
  carry(op, tool_labels, kept, next);
  // A tool that leaves the volume as it was did nothing: it missed the body,
  // or added material where there already was some.
  GProp_GProps before, after;
  BRepGProp::VolumeProperties(b->shape, before);
  BRepGProp::VolumeProperties(result, after);
  double change = after.Mass() - before.Mass();
  double least = 1e-9 * std::fabs(before.Mass());
  if (join ? change <= least : change >= -least)
    return fail(join ? "the join adds nothing: the new material lies wholly inside the body"
                     : "the cut removes nothing: it does not reach into the body");
  b->shape = result;
  b->labels = next;
  b->refresh();
  return 0;
}

// A swept tool becomes a new body, or is joined to or cut from an existing one.
rw_body *finish_sweep(rw_body *onto, int mode, const TopoDS_Shape &swept, const Labels &labels) {
  if (mode == RW_NEW) {
    rw_body *b = new rw_body();
    b->shape = swept;
    b->labels = labels;
    b->refresh();
    return b;
  }
  TopTools_ListOfShape tools;
  tools.Append(swept);
  return boolean(onto, tools, labels, mode == RW_JOIN) == 0 ? onto : nullptr;
}

// The roles of a sweep's faces: a new or joined solid has caps and sides, a
// cut leaves floors and walls.
const uint32_t *sweep_roles(int mode) {
  static const uint32_t solid[3] = {RW_ROLE_START_CAP, RW_ROLE_END_CAP, RW_ROLE_SIDE};
  static const uint32_t hollow[3] = {RW_ROLE_FLOOR, RW_ROLE_FLOOR, RW_ROLE_WALL};
  return mode == RW_CUT ? hollow : solid;
}

} // namespace

extern "C" {

const char *rw_occt_version(void) { return OCC_VERSION_COMPLETE; }

const char *rw_last_error(void) { return last_error.c_str(); }

rw_body *rw_prism(rw_body *onto, int mode, const rw_profile *p, double from, double to,
                  uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(mode == RW_NEW || mode == RW_JOIN || mode == RW_CUT, nullptr)
  RW_REQUIRE((mode == RW_NEW) == (onto == nullptr), nullptr)
  RW_REQUIRE(feature != 0, nullptr)
  Plane3 plane;
  if (!profile_ok(p) || !plane_of(p, plane))
    return nullptr;
  const double heights[2] = {from, to};
  if (!all_finite(heights, 2) || !(to > from)) {
    fail("a prism needs a finite height range that runs upwards");
    return nullptr;
  }
  std::vector<gp_Pnt> mids;
  TopoDS_Wire wire;
  TopoDS_Face face;
  if (!profile_face(p, plane, from, mids, wire, face))
    return nullptr;
  BRepPrimAPI_MakePrism prism(face, gp_Vec(plane.z) * (to - from));
  prism.Build();
  if (!prism.IsDone()) {
    fail("the prism could not be built");
    return nullptr;
  }
  Labels labels;
  SweptBy none = [](const TopoDS_Shape &) { return TopoDS_Shape(); };
  label_sweep(prism, none, wire, mids, feature, sweep_roles(mode), labels);
  return finish_sweep(onto, mode, prism.Shape(), labels);
  RW_GUARD_END(nullptr)
}

rw_body *rw_revolve(rw_body *onto, int mode, const rw_profile *p, int axis, double angle,
                    uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(mode == RW_NEW || mode == RW_JOIN || mode == RW_CUT, nullptr)
  RW_REQUIRE((mode == RW_NEW) == (onto == nullptr), nullptr)
  RW_REQUIRE(axis == 0 || axis == 1, nullptr)
  RW_REQUIRE(feature != 0, nullptr)
  Plane3 plane;
  if (!profile_ok(p) || !plane_of(p, plane))
    return nullptr;
  const double full = 2.0 * M_PI;
  if (!std::isfinite(angle) || !(angle > 0.0) || angle > full + 1e-9) {
    fail("a revolve needs an angle above 0 and up to a full turn");
    return nullptr;
  }
  std::vector<gp_Pnt> mids;
  TopoDS_Wire wire;
  TopoDS_Face face;
  if (!profile_face(p, plane, 0.0, mids, wire, face))
    return nullptr;
  gp_Ax1 about(plane.o, axis == 0 ? plane.x : plane.y);
  BRepPrimAPI_MakeRevol revolve(face, about, std::min(angle, full));
  revolve.Build();
  if (!revolve.IsDone()) {
    fail("the revolve could not be built; a profile must not cross its axis");
    return nullptr;
  }
  Labels labels;
  BRepSweep_Revol sweeper = revolve.Revol();
  SweptBy record = [&sweeper](const TopoDS_Shape &edge) { return sweeper.Shape(edge); };
  label_sweep(revolve, record, wire, mids, feature, sweep_roles(mode), labels);
  return finish_sweep(onto, mode, revolve.Shape(), labels);
  RW_GUARD_END(nullptr)
}

namespace {

// Labels the faces of a solid made from sections: the faces at its two
// ends, and for each edge of the first profile the faces that grew from it.
// `made` gives those faces for an edge. `roles` is {start, end, side}.
typedef std::function<TopTools_ListOfShape(const TopoDS_Shape &)> FacesOf;
void label_sections(const TopoDS_Shape &first, const TopoDS_Shape &last, const TopoDS_Wire &wire,
                    const std::vector<gp_Pnt> &mids, const FacesOf &made, uint32_t feature,
                    const uint32_t roles[3], Labels &labels) {
  Label end;
  end.feature = feature;
  end.role = roles[0];
  if (!first.IsNull() && first.ShapeType() == TopAbs_FACE)
    labels.Bind(first, end);
  end.role = roles[1];
  if (!last.IsNull() && last.ShapeType() == TopAbs_FACE && !labels.IsBound(last))
    labels.Bind(last, end);
  for (TopExp_Explorer ex(wire, TopAbs_EDGE); ex.More(); ex.Next()) {
    BRepAdaptor_Curve c(TopoDS::Edge(ex.Current()));
    gp_Pnt mid = c.Value(0.5 * (c.FirstParameter() + c.LastParameter()));
    size_t best = 0;
    for (size_t i = 1; i < mids.size(); ++i)
      if (mid.SquareDistance(mids[i]) < mid.SquareDistance(mids[best]))
        best = i;
    Label side;
    side.feature = feature;
    side.role = roles[2];
    side.index = (uint32_t)best;
    TopTools_ListOfShape faces = made(ex.Current());
    for (TopTools_ListOfShape::Iterator g(faces); g.More(); g.Next())
      if (g.Value().ShapeType() == TopAbs_FACE && !labels.IsBound(g.Value()))
        labels.Bind(g.Value(), side);
  }
}

// Any face of `shape` still without a label is a side the history missed
// (a mitre at a corner of a path, say): it belongs to the feature all the same.
void label_rest(const TopoDS_Shape &shape, uint32_t feature, uint32_t role, Labels &labels) {
  Label l;
  l.feature = feature;
  l.role = role;
  l.index = RW_ANY_INDEX;
  for (TopExp_Explorer ex(shape, TopAbs_FACE); ex.More(); ex.Next())
    if (!labels.IsBound(ex.Current()))
      labels.Bind(ex.Current(), l);
}

bool mode_ok(const rw_body *onto, int mode) {
  bool known = mode == RW_NEW || mode == RW_JOIN || mode == RW_CUT;
  return known && (mode == RW_NEW) == (onto == nullptr);
}

} // namespace

rw_body *rw_loft(rw_body *onto, int mode, const rw_profile *sections, size_t n, int smooth,
                 uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(mode_ok(onto, mode), nullptr)
  RW_REQUIRE(sections != nullptr && n >= 2 && n <= RW_SECTIONS_MAX, nullptr)
  RW_REQUIRE(feature != 0, nullptr)
  // Joined corner to corner as given: the caller decides which corner meets
  // which, not the kernel. Ruled unless `smooth`, which fits one surface
  // through every section in place of a straight one between each two.
  BRepOffsetAPI_ThruSections loft(Standard_True, smooth ? Standard_False : Standard_True);
  loft.CheckCompatibility(Standard_False);
  TopoDS_Wire first_wire;
  std::vector<gp_Pnt> first_mids;
  for (size_t i = 0; i < n; ++i) {
    Plane3 plane;
    if (!profile_ok(&sections[i]) || !plane_of(&sections[i], plane))
      return nullptr;
    if (sections[i].n != sections[0].n) {
      fail("every section of a loft needs the same number of points");
      return nullptr;
    }
    std::vector<gp_Pnt> mids;
    TopoDS_Wire wire;
    TopoDS_Face face;
    if (!profile_face(&sections[i], plane, 0.0, mids, wire, face))
      return nullptr;
    loft.AddWire(wire);
    if (i == 0) {
      first_wire = wire;
      first_mids = mids;
    }
  }
  loft.Build();
  if (!loft.IsDone()) {
    fail("the loft could not be built");
    return nullptr;
  }
  Labels labels;
  auto made = [&loft](const TopoDS_Shape &edge) {
    TopTools_ListOfShape faces;
    TopoDS_Shape face = loft.GeneratedFace(edge);
    if (!face.IsNull())
      faces.Append(face);
    return faces;
  };
  const uint32_t *roles = sweep_roles(mode);
  label_sections(loft.FirstShape(), loft.LastShape(), first_wire, first_mids, made, feature, roles,
                 labels);
  label_rest(loft.Shape(), feature, roles[2], labels);
  return finish_sweep(onto, mode, loft.Shape(), labels);
  RW_GUARD_END(nullptr)
}

rw_body *rw_pipe(rw_body *onto, int mode, const rw_profile *p, const double *path, size_t n,
                 uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(mode_ok(onto, mode), nullptr)
  RW_REQUIRE(path != nullptr && n >= 2 && n <= RW_PROFILE_POINTS_MAX, nullptr)
  RW_REQUIRE(feature != 0, nullptr)
  Plane3 plane;
  if (!profile_ok(p) || !plane_of(p, plane))
    return nullptr;
  if (!all_finite(path, 3 * n)) {
    fail("a path needs finite points");
    return nullptr;
  }
  BRepBuilderAPI_MakeWire spine;
  for (size_t i = 0; i + 1 < n; ++i) {
    gp_Pnt from(path[3 * i], path[3 * i + 1], path[3 * i + 2]);
    gp_Pnt to(path[3 * i + 3], path[3 * i + 4], path[3 * i + 5]);
    if (from.Distance(to) < 1e-9) {
      fail("two points of the path coincide");
      return nullptr;
    }
    spine.Add(BRepBuilderAPI_MakeEdge(from, to).Edge());
  }
  std::vector<gp_Pnt> mids;
  TopoDS_Wire wire;
  TopoDS_Face face;
  if (!spine.IsDone() || !profile_face(p, plane, 0.0, mids, wire, face))
    return nullptr;
  BRepOffsetAPI_MakePipeShell pipe(spine.Wire());
  // Corners of the path are mitred square, not rounded.
  pipe.SetTransitionMode(BRepBuilderAPI_RightCorner);
  pipe.Add(wire);
  pipe.Build();
  if (!pipe.IsDone() || !pipe.MakeSolid()) {
    fail("the sweep along the path could not be built; the profile must sit at the start of "
         "the path, square to it, and be small enough to turn the path's corners");
    return nullptr;
  }
  Labels labels;
  auto made = [&pipe](const TopoDS_Shape &edge) { return pipe.Generated(edge); };
  const uint32_t *roles = sweep_roles(mode);
  label_sections(pipe.FirstShape(), pipe.LastShape(), wire, mids, made, feature, roles, labels);
  label_rest(pipe.Shape(), feature, roles[2], labels);
  return finish_sweep(onto, mode, pipe.Shape(), labels);
  RW_GUARD_END(nullptr)
}

rw_body *rw_import_step(const char *bytes, size_t len, uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(bytes != nullptr && len > 0, nullptr)
  RW_REQUIRE(feature != 0, nullptr)
  std::istringstream in(std::string(bytes, len));
  STEPControl_Reader reader;
  if (reader.ReadStream("import.stp", in) != IFSelect_RetDone) {
    fail("the STEP file could not be read");
    return nullptr;
  }
  reader.TransferRoots();
  if (reader.NbShapes() == 0) {
    fail("the STEP file holds no shape this kernel can translate");
    return nullptr;
  }
  TopTools_IndexedMapOfShape faces;
  TopoDS_Shape shape = single_solid(reader.OneShape(), faces);
  if (faces.Extent() == 0) {
    fail("the STEP file holds no exact B-rep faces; "
         "tessellated or wireframe geometry is not a body");
    return nullptr;
  }
  rw_body *b = new rw_body();
  b->shape = shape;
  b->faces = faces;
  for (int i = 1; i <= b->faces.Extent(); ++i) {
    Label l;
    l.feature = feature;
    l.role = RW_ROLE_IMPORTED;
    l.index = (uint32_t)(i - 1);
    b->labels.Bind(b->faces(i), l);
  }
  b->refresh();
  return b;
  RW_GUARD_END(nullptr)
}

void rw_free(rw_body *b) { delete b; }  // delete of a null pointer is a no-op

int rw_cut_cylinders(rw_body *b, const double *c, size_t n, double diameter, double z0, double z1,
                     uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && c != nullptr, 1)
  RW_REQUIRE(n >= 1 && n <= RW_TOOLS_MAX, 1)
  RW_REQUIRE(feature != 0, 1)
  const double scalars[3] = {diameter, z0, z1};
  bool finite = all_finite(scalars, 3) && all_finite(c, 2 * n);
  if (!finite || !(diameter > 0.0) || !(z1 > z0))
    return fail("a hole needs a positive diameter and height, and finite numbers");
  TopTools_ListOfShape tools;
  Labels labels;
  for (size_t i = 0; i < n; ++i) {
    gp_Ax2 ax(gp_Pnt(c[2 * i], c[2 * i + 1], z0), gp_Dir(0.0, 0.0, 1.0));
    TopoDS_Shape tool = BRepPrimAPI_MakeCylinder(ax, 0.5 * diameter, z1 - z0).Shape();
    label_tool(tool, feature, (uint32_t)i, labels);
    tools.Append(tool);
  }
  return boolean(b, tools, labels, false);
  RW_GUARD_END(1)
}

int rw_cut_boxes(rw_body *b, const double *q, size_t n, uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && q != nullptr, 1)
  RW_REQUIRE(n >= 1 && n <= RW_TOOLS_MAX, 1)
  RW_REQUIRE(feature != 0, 1)
  if (!all_finite(q, 6 * n))
    return fail("a box cut needs finite corners");
  TopTools_ListOfShape tools;
  Labels labels;
  for (size_t i = 0; i < n; ++i) {
    const double *p = q + 6 * i;
    if (!(p[3] > p[0]) || !(p[4] > p[1]) || !(p[5] > p[2]))
      return fail("a box cut needs positive extents");
    gp_Pnt lo(p[0], p[1], p[2]), hi(p[3], p[4], p[5]);
    TopoDS_Shape tool = BRepPrimAPI_MakeBox(lo, hi).Shape();
    label_tool(tool, feature, (uint32_t)i, labels);
    tools.Append(tool);
  }
  return boolean(b, tools, labels, false);
  RW_GUARD_END(1)
}

int rw_fillet_vertical(rw_body *b, const double *xy, size_t n, double radius, uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && xy != nullptr, 1)
  RW_REQUIRE(n >= 1 && n <= RW_TOOLS_MAX, 1)
  RW_REQUIRE(feature != 0, 1)
  if (!std::isfinite(radius) || !(radius > 0.0) || !all_finite(xy, 2 * n))
    return fail("a fillet needs a positive radius and finite corner positions");
  TopTools_IndexedMapOfShape edges;
  TopExp::MapShapes(b->shape, TopAbs_EDGE, edges);
  BRepFilletAPI_MakeFillet op(b->shape);
  std::vector<TopoDS_Edge> chosen(n);
  for (size_t i = 0; i < n; ++i) {
    int found = vertical_edge_at(edges, xy[2 * i], xy[2 * i + 1], chosen[i]);
    if (found != 1)
      return fail("corner " + std::to_string(i) + " has " + std::to_string(found) +
                  " vertical edges; a fillet needs exactly one");
    op.Add(radius, chosen[i]);
  }
  op.Build();
  if (!op.IsDone())
    return fail("the fillet could not be built");
  TopTools_IndexedMapOfShape kept;
  TopoDS_Shape result = single_solid(op.Shape(), kept);
  Labels next;
  carry(op, b->labels, kept, next);
  for (size_t i = 0; i < n; ++i) {
    Label l;
    l.feature = feature;
    l.role = RW_ROLE_FILLET;
    l.index = (uint32_t)i;
    const TopTools_ListOfShape &gen = op.Generated(chosen[i]);
    for (TopTools_ListOfShape::Iterator g(gen); g.More(); g.Next())
      if (kept.Contains(g.Value()) && !next.IsBound(g.Value()))
        next.Bind(g.Value(), l);
  }
  b->shape = result;
  b->labels = next;
  b->refresh();
  return 0;
  RW_GUARD_END(1)
}

namespace {

bool matches(const rw_body *b, const TopoDS_Shape &face, const Label &l, const rw_face_id &id) {
  // `face` counts from 0 as rw_face_at does; the map counts from 1.
  if (id.face != RW_ANY_INDEX && b->faces.FindIndex(face) != (int)id.face + 1)
    return false;
  return l.feature == id.feature && l.role == id.role &&
         (id.index == RW_ANY_INDEX || l.index == id.index);
}

// The edges that a face matching `a` shares with a face matching `b`.
void edges_between(const rw_body *b, const rw_face_id &a, const rw_face_id &c,
                   TopTools_MapOfShape &taken, std::vector<TopoDS_Edge> &out) {
  TopTools_IndexedDataMapOfShapeListOfShape faces_of;
  TopExp::MapShapesAndAncestors(b->shape, TopAbs_EDGE, TopAbs_FACE, faces_of);
  for (int e = 1; e <= faces_of.Extent(); ++e) {
    const TopTools_ListOfShape &around = faces_of(e);
    TopoDS_Edge edge = TopoDS::Edge(faces_of.FindKey(e));
    if (around.Extent() != 2 || around.First().IsSame(around.Last()) || taken.Contains(edge))
      continue;
    const Label *first = b->labels.Seek(around.First());
    const Label *last = b->labels.Seek(around.Last());
    if (first == nullptr || last == nullptr || BRep_Tool::Degenerated(edge))
      continue;
    const TopoDS_Shape &f1 = around.First(), &f2 = around.Last();
    bool hit = (matches(b, f1, *first, a) && matches(b, f2, *last, c)) ||
               (matches(b, f2, *last, a) && matches(b, f1, *first, c));
    if (!hit)
      continue;
    taken.Add(edge);
    out.push_back(edge);
  }
}

// Replaces the body by the result of a local operation, carrying labels.
// Faces the operation made from `sources[i]` are labelled with `made[i]`.
void adopt(rw_body *b, BRepBuilderAPI_MakeShape &op, const std::vector<TopoDS_Shape> &sources,
           const std::vector<Label> &made) {
  TopTools_IndexedMapOfShape kept;
  TopoDS_Shape result = single_solid(op.Shape(), kept);
  Labels next;
  carry(op, b->labels, kept, next);
  for (size_t i = 0; i < sources.size(); ++i) {
    const TopTools_ListOfShape &gen = op.Generated(sources[i]);
    for (TopTools_ListOfShape::Iterator g(gen); g.More(); g.Next())
      if (g.Value().ShapeType() == TopAbs_FACE && kept.Contains(g.Value()) &&
          !next.IsBound(g.Value()))
        next.Bind(g.Value(), made[i]);
  }
  b->shape = result;
  b->labels = next;
  b->refresh();
}

} // namespace

int rw_blend_edges(rw_body *b, const rw_face_id *pairs, const uint32_t *groups, size_t n, int kind,
                   double size, uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && pairs != nullptr && groups != nullptr, 1)
  RW_REQUIRE(n >= 1 && n <= RW_TOOLS_MAX, 1)
  RW_REQUIRE(kind == RW_BLEND_FILLET || kind == RW_BLEND_CHAMFER, 1)
  RW_REQUIRE(feature != 0, 1)
  if (!std::isfinite(size) || !(size > 0.0))
    return fail("a fillet or chamfer needs a positive size");
  BRepFilletAPI_MakeFillet fillet(b->shape);
  BRepFilletAPI_MakeChamfer chamfer(b->shape);
  std::vector<TopoDS_Shape> sources;
  std::vector<Label> made;
  TopTools_MapOfShape taken;
  std::vector<bool> found(n, false);
  for (size_t i = 0; i < n; ++i) {
    RW_REQUIRE(groups[i] < n, 1)
    std::vector<TopoDS_Edge> edges;
    edges_between(b, pairs[2 * i], pairs[2 * i + 1], taken, edges);
    found[groups[i]] = found[groups[i]] || !edges.empty();
    Label l;
    l.feature = feature;
    l.role = kind == RW_BLEND_FILLET ? RW_ROLE_FILLET : RW_ROLE_CHAMFER;
    l.index = groups[i];
    for (const TopoDS_Edge &edge : edges) {
      if (kind == RW_BLEND_FILLET)
        fillet.Add(size, edge);
      else
        chamfer.Add(size, edge);
      sources.push_back(edge);
      made.push_back(l);
      // Where blends meet at a corner the kernel adds a patch on the vertex.
      TopoDS_Vertex ends[2];
      TopExp::Vertices(edge, ends[0], ends[1]);
      for (const TopoDS_Vertex &v : ends) {
        sources.push_back(v);
        made.push_back(l);
      }
    }
  }
  for (size_t i = 0; i < n; ++i)
    if (!found[groups[i]])
      return fail("edge pair " + std::to_string(groups[i]) + " names two faces that share no edge");
  BRepBuilderAPI_MakeShape &op =
      kind == RW_BLEND_FILLET ? static_cast<BRepBuilderAPI_MakeShape &>(fillet) : chamfer;
  op.Build();
  if (!op.IsDone())
    return fail("the blend could not be built; it may be too large for the faces it joins");
  adopt(b, op, sources, made);
  return 0;
  RW_GUARD_END(1)
}

int rw_shell(rw_body *b, const rw_face_id *open, size_t n, double thickness, uint32_t feature) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && open != nullptr, 1)
  RW_REQUIRE(n >= 1 && n <= RW_TOOLS_MAX, 1)
  RW_REQUIRE(feature != 0, 1)
  if (!std::isfinite(thickness) || !(thickness > 0.0))
    return fail("a shell needs a positive wall thickness");
  TopTools_ListOfShape remove;
  std::vector<TopoDS_Shape> sources;
  std::vector<Label> made;
  Label wall;
  wall.feature = feature;
  wall.role = RW_ROLE_SHELL;
  for (size_t i = 0; i < n; ++i) {
    int found = 0;
    for (Labels::Iterator it(b->labels); it.More(); it.Next())
      if (matches(b, it.Key(), it.Value(), open[i])) {
        remove.Append(it.Key());
        ++found;
      }
    if (found == 0)
      return fail("opening " + std::to_string(i) + " names no face of the body");
  }
  // Each face that stays grows an inner face; each edge of an opening, a rim.
  for (TopExp_Explorer ex(b->shape, TopAbs_FACE); ex.More(); ex.Next()) {
    sources.push_back(ex.Current());
    made.push_back(wall);
  }
  for (TopExp_Explorer ex(b->shape, TopAbs_EDGE); ex.More(); ex.Next()) {
    sources.push_back(ex.Current());
    made.push_back(wall);
  }
  BRepOffsetAPI_MakeThickSolid op;
  op.MakeThickSolidByJoin(b->shape, remove, -thickness, 1e-6);
  const char *refused = "the shell could not be built; the wall may be too thick for the body";
  if (!op.IsDone())
    return fail(refused);
  // The kernel will offset past the far side of a body without complaint.
  // What comes back must be a sound solid with less material than before.
  GProp_GProps before, after;
  BRepGProp::VolumeProperties(b->shape, before);
  BRepGProp::VolumeProperties(op.Shape(), after);
  bool hollowed = after.Mass() > 0.0 && after.Mass() < before.Mass();
  if (!hollowed || !BRepCheck_Analyzer(op.Shape()).IsValid())
    return fail(refused);
  adopt(b, op, sources, made);
  return 0;
  RW_GUARD_END(1)
}

int rw_summarize(rw_body *b, int precise, rw_summary *out) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && out != nullptr, 1)
  out->solids = count(b->shape, TopAbs_SOLID);
  out->shells = count(b->shape, TopAbs_SHELL);
  out->faces = (uint32_t)b->faces.Extent();
  out->edges = count(b->shape, TopAbs_EDGE);
  out->vertices = count(b->shape, TopAbs_VERTEX);
  out->valid = BRepCheck_Analyzer(b->shape).IsValid() ? 1 : 0;
  GProp_GProps vol, surf;
  if (precise) {
    BRepGProp::VolumeProperties(b->shape, vol, 1e-10);
    BRepGProp::SurfaceProperties(b->shape, surf, 1e-10);
  } else {
    BRepGProp::VolumeProperties(b->shape, vol);
    BRepGProp::SurfaceProperties(b->shape, surf);
  }
  out->volume = vol.Mass();
  out->area = surf.Mass();
  gp_Pnt c = vol.CentreOfMass();
  out->centroid[0] = c.X();
  out->centroid[1] = c.Y();
  out->centroid[2] = c.Z();
  Bnd_Box box;
  BRepBndLib::AddOptimal(b->shape, box, Standard_False, Standard_False);
  if (box.IsVoid())
    return fail("the body is empty");
  double *lo = out->bbox_min, *hi = out->bbox_max;
  box.Get(lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]);
  return 0;
  RW_GUARD_END(1)
}

int rw_face_at(rw_body *b, uint32_t i, rw_face *out) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && out != nullptr, 1)
  if (i >= (uint32_t)b->faces.Extent())
    return fail("face index out of range");
  const TopoDS_Face &f = TopoDS::Face(b->faces((int)i + 1));
  Label l;
  if (b->labels.IsBound(f))
    l = b->labels.Find(f);
  out->feature = l.feature;
  out->role = l.role;
  out->index = l.index;
  GProp_GProps g;
  BRepGProp::SurfaceProperties(f, g);
  out->area = g.Mass();
  gp_Pnt c = g.CentreOfMass();
  out->centroid[0] = c.X();
  out->centroid[1] = c.Y();
  out->centroid[2] = c.Z();
  out->surface = RW_SURFACE_OTHER;
  out->direction[0] = out->direction[1] = out->direction[2] = 0.0;
  out->origin[0] = out->origin[1] = out->origin[2] = 0.0;
  out->radius = 0.0;
  BRepAdaptor_Surface s(f);
  if (s.GetType() == GeomAbs_Plane) {
    gp_Pln p = s.Plane();
    gp_Pnt on = p.Location();
    out->origin[0] = on.X();
    out->origin[1] = on.Y();
    out->origin[2] = on.Z();
    gp_Dir n = p.Axis().Direction();
    if (!p.Direct())
      n.Reverse();
    if (f.Orientation() == TopAbs_REVERSED)
      n.Reverse();
    out->surface = RW_SURFACE_PLANE;
    out->direction[0] = n.X();
    out->direction[1] = n.Y();
    out->direction[2] = n.Z();
  } else if (s.GetType() == GeomAbs_Cone) {
    out->surface = RW_SURFACE_CONE;
  } else if (s.GetType() == GeomAbs_Sphere) {
    out->surface = RW_SURFACE_SPHERE;
  } else if (s.GetType() == GeomAbs_Torus) {
    out->surface = RW_SURFACE_TORUS;
  } else if (s.GetType() == GeomAbs_BezierSurface || s.GetType() == GeomAbs_BSplineSurface) {
    out->surface = RW_SURFACE_SPLINE;
  } else if (s.GetType() == GeomAbs_SurfaceOfExtrusion ||
             s.GetType() == GeomAbs_SurfaceOfRevolution) {
    out->surface = RW_SURFACE_SWEPT;
  } else if (s.GetType() == GeomAbs_Cylinder) {
    gp_Cylinder cy = s.Cylinder();
    gp_Dir a = cy.Axis().Direction();
    gp_Pnt on = cy.Location();
    out->origin[0] = on.X();
    out->origin[1] = on.Y();
    out->origin[2] = on.Z();
    out->surface = RW_SURFACE_CYLINDER;
    out->direction[0] = a.X();
    out->direction[1] = a.Y();
    out->direction[2] = a.Z();
    out->radius = cy.Radius();
  }
  return 0;
  RW_GUARD_END(1)
}

int rw_edges(rw_body *b, double deflection, rw_points_fn emit, void *ctx) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && emit != nullptr, 1)
  RW_REQUIRE(std::isfinite(deflection) && deflection > 0.0, 1)
  TopTools_IndexedMapOfShape edges;
  TopExp::MapShapes(b->shape, TopAbs_EDGE, edges);
  std::vector<double> pts;
  for (int i = 1; i <= edges.Extent(); ++i) {
    const TopoDS_Edge &e = TopoDS::Edge(edges(i));
    if (BRep_Tool::Degenerated(e))
      continue;
    BRepAdaptor_Curve c(e);
    pts.clear();
    auto push = [&pts](const gp_Pnt &p) {
      pts.push_back(p.X());
      pts.push_back(p.Y());
      pts.push_back(p.Z());
    };
    if (c.GetType() == GeomAbs_Line) {
      push(c.Value(c.FirstParameter()));
      push(c.Value(c.LastParameter()));
    } else {
      GCPnts_TangentialDeflection d(c, 0.05, deflection);
      for (int k = 1; k <= d.NbPoints(); ++k)
        push(d.Value(k));
    }
    emit(ctx, pts.data(), pts.size() / 3);
  }
  return 0;
  RW_GUARD_END(1)
}

int rw_mesh(rw_body *b, double deflection, uint32_t *vertices, uint32_t *triangles) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && vertices != nullptr && triangles != nullptr, 1)
  RW_REQUIRE(std::isfinite(deflection) && deflection > 0.0, 1)
  b->positions.clear();
  b->indices.clear();
  b->face_triangles.clear();
  BRepMesh_IncrementalMesh mesher(b->shape, deflection, Standard_False, 0.5, Standard_False);
  for (int i = 1; i <= b->faces.Extent(); ++i) {
    const TopoDS_Face &f = TopoDS::Face(b->faces(i));
    TopLoc_Location loc;
    Handle(Poly_Triangulation) t = BRep_Tool::Triangulation(f, loc);
    if (t.IsNull())
      return fail("a face could not be tessellated");
    gp_Trsf tr = loc.Transformation();
    uint32_t base = (uint32_t)(b->positions.size() / 3);
    for (int k = 1; k <= t->NbNodes(); ++k) {
      gp_Pnt p = t->Node(k).Transformed(tr);
      b->positions.push_back(p.X());
      b->positions.push_back(p.Y());
      b->positions.push_back(p.Z());
    }
    bool reversed = f.Orientation() == TopAbs_REVERSED;
    for (int k = 1; k <= t->NbTriangles(); ++k) {
      int a, bb, c;
      t->Triangle(k).Get(a, bb, c);
      if (reversed)
        std::swap(bb, c);
      b->indices.push_back(base + (uint32_t)a - 1);
      b->indices.push_back(base + (uint32_t)bb - 1);
      b->indices.push_back(base + (uint32_t)c - 1);
    }
    b->face_triangles.push_back((uint32_t)t->NbTriangles());
  }
  if (b->positions.size() / 3 > UINT32_MAX || b->indices.size() / 3 > UINT32_MAX)
    return fail("the tessellation is too large to index with 32 bits");
  *vertices = (uint32_t)(b->positions.size() / 3);
  *triangles = (uint32_t)(b->indices.size() / 3);
  return 0;
  RW_GUARD_END(1)
}

int rw_mesh_copy(rw_body *b, double *positions, uint32_t vertices, uint32_t *indices,
                 uint32_t triangles) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && positions != nullptr && indices != nullptr, 1)
  // The caller's buffers must be exactly the size rw_mesh reported.
  RW_REQUIRE(b->positions.size() == 3 * (size_t)vertices, 1)
  RW_REQUIRE(b->indices.size() == 3 * (size_t)triangles, 1)
  std::copy(b->positions.begin(), b->positions.end(), positions);
  std::copy(b->indices.begin(), b->indices.end(), indices);
  return 0;
  RW_GUARD_END(1)
}

int rw_mesh_faces(rw_body *b, uint32_t *counts, uint32_t faces) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && counts != nullptr, 1)
  // The caller's buffer must hold one count for each face rw_mesh walked.
  RW_REQUIRE(b->face_triangles.size() == (size_t)faces, 1)
  std::copy(b->face_triangles.begin(), b->face_triangles.end(), counts);
  return 0;
  RW_GUARD_END(1)
}

int rw_step(rw_body *b, rw_bytes_fn emit, void *ctx) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && emit != nullptr, 1)
  STEPControl_Writer writer;
  if (writer.Transfer(b->shape, STEPControl_AsIs) != IFSelect_RetDone)
    return fail("the body could not be translated to STEP");
  std::ostringstream os;
  if (writer.WriteStream(os) != IFSelect_RetDone)
    return fail("the STEP file could not be written");
  std::string s = os.str();
  emit(ctx, s.data(), s.size());
  return 0;
  RW_GUARD_END(1)
}

} // extern "C"

namespace {
// A seam of a closed face (where a cylinder or a revolve meets itself),
// projected onto the drawing plane. A seam is not an edge a drawing shows:
// where it lies on the face's silhouette it is drawn as the silhouette, and
// elsewhere it is left out.
struct Seam {
  std::vector<double> xy;
  bool silhouette;
};
constexpr size_t SEAMS_MAX = 4096;

std::vector<Seam> project_seams(const TopoDS_Shape &shape, const gp_Ax2 &frame,
                                double deflection) {
  std::vector<Seam> out;
  const gp_Dir t = frame.Direction(), xd = frame.XDirection(), yd = frame.YDirection();
  for (TopExp_Explorer fx(shape, TopAbs_FACE); fx.More() && out.size() < SEAMS_MAX; fx.Next()) {
    const TopoDS_Face &f = TopoDS::Face(fx.Current());
    for (TopExp_Explorer ex(f, TopAbs_EDGE); ex.More() && out.size() < SEAMS_MAX; ex.Next()) {
      const TopoDS_Edge &e = TopoDS::Edge(ex.Current());
      if (!BRep_Tool::IsClosed(e, f) || BRep_Tool::Degenerated(e))
        continue;
      Seam s{{}, false};
      BRepAdaptor_Curve c(e);
      GCPnts_TangentialDeflection d(c, 0.05, deflection);
      for (int k = 1; k <= d.NbPoints(); ++k) {
        const gp_Vec p(d.Value(k).XYZ());
        s.xy.push_back(p.Dot(gp_Vec(xd)));
        s.xy.push_back(p.Dot(gp_Vec(yd)));
      }
      double first = 0.0, last = 0.0;
      Handle(Geom2d_Curve) pc = BRep_Tool::CurveOnSurface(e, f, first, last);
      if (!pc.IsNull()) {
        const gp_Pnt2d uv = pc->Value(0.5 * (first + last));
        BRepAdaptor_Surface surf(f);
        BRepLProp_SLProps props(surf, uv.X(), uv.Y(), 1, 1e-9);
        s.silhouette = props.IsNormalDefined() && std::fabs(props.Normal().Dot(t)) < 1e-6;
      }
      out.push_back(std::move(s));
    }
  }
  return out;
}

double to_polyline(double x, double y, const std::vector<double> &xy) {
  double best = INFINITY;
  for (size_t i = 0; i + 3 < xy.size(); i += 2) {
    const double ax = xy[i], ay = xy[i + 1], bx = xy[i + 2], by = xy[i + 3];
    const double dx = bx - ax, dy = by - ay, len2 = dx * dx + dy * dy;
    double u = len2 > 0.0 ? ((x - ax) * dx + (y - ay) * dy) / len2 : 0.0;
    u = u < 0.0 ? 0.0 : (u > 1.0 ? 1.0 : u);
    best = std::fmin(best, std::hypot(x - ax - u * dx, y - ay - u * dy));
  }
  return best;
}

// The seam a projected line lies on, if any.
const Seam *on_seam(const std::vector<double> &pts, const std::vector<Seam> &seams,
                    double tol) {
  for (const Seam &s : seams) {
    bool all = true;
    for (size_t i = 0; i + 1 < pts.size() && all; i += 2)
      all = to_polyline(pts[i], pts[i + 1], s.xy) <= tol;
    if (all)
      return &s;
  }
  return nullptr;
}

// Emits every edge of one HLR result compound as a projected line.
void emit_lines(const TopoDS_Shape &lines, int kind, int hidden, double deflection,
                const std::vector<Seam> &seams, rw_line_fn emit, void *ctx) {
  if (lines.IsNull())
    return;
  std::vector<double> pts;
  for (TopExp_Explorer ex(lines, TopAbs_EDGE); ex.More(); ex.Next()) {
    const TopoDS_Edge &e = TopoDS::Edge(ex.Current());
    if (BRep_Tool::Degenerated(e))
      continue;
    BRepLib::BuildCurve3d(e);
    BRepAdaptor_Curve c(e);
    pts.clear();
    auto push = [&pts](const gp_Pnt &p) {
      pts.push_back(p.X());
      pts.push_back(p.Y());
    };
    if (c.GetType() == GeomAbs_Line) {
      push(c.Value(c.FirstParameter()));
      push(c.Value(c.LastParameter()));
    } else {
      GCPnts_TangentialDeflection d(c, 0.05, deflection);
      for (int k = 1; k <= d.NbPoints(); ++k)
        push(d.Value(k));
    }
    if (pts.size() < 4)
      continue;
    int k = kind;
    if (kind == RW_LINE_SHARP) {
      if (const Seam *s = on_seam(pts, seams, 2.0 * deflection + 1e-9)) {
        if (!s->silhouette)
          continue;
        k = RW_LINE_OUTLINE;
      }
    }
    emit(ctx, k, hidden, pts.data(), pts.size() / 2);
  }
}
} // namespace

int rw_project(rw_body *b, const double toward[3], const double x[3], double deflection,
               rw_line_fn emit, void *ctx) {
  RW_GUARD_BEGIN
  RW_REQUIRE(b != nullptr && toward != nullptr && x != nullptr && emit != nullptr, 1)
  RW_REQUIRE(std::isfinite(deflection) && deflection > 0.0, 1)
  const gp_Vec t(toward[0], toward[1], toward[2]), u(x[0], x[1], x[2]);
  RW_REQUIRE(t.Magnitude() > 1e-9 && u.Magnitude() > 1e-9, 1)
  RW_REQUIRE(std::fabs(t.Normalized().Dot(u.Normalized())) < 1e-9, 1)
  const gp_Ax2 frame(gp_Pnt(0.0, 0.0, 0.0), gp_Dir(t), gp_Dir(u));
  const std::vector<Seam> seams = project_seams(b->shape, frame, deflection);
  Handle(HLRBRep_Algo) algo = new HLRBRep_Algo();
  algo->Add(b->shape);
  algo->Projector(HLRAlgo_Projector(frame));
  algo->Update();
  algo->Hide();
  HLRBRep_HLRToShape out(algo);
  emit_lines(out.VCompound(), RW_LINE_SHARP, 0, deflection, seams, emit, ctx);
  emit_lines(out.Rg1LineVCompound(), RW_LINE_SMOOTH, 0, deflection, seams, emit, ctx);
  emit_lines(out.OutLineVCompound(), RW_LINE_OUTLINE, 0, deflection, seams, emit, ctx);
  emit_lines(out.HCompound(), RW_LINE_SHARP, 1, deflection, seams, emit, ctx);
  emit_lines(out.Rg1LineHCompound(), RW_LINE_SMOOTH, 1, deflection, seams, emit, ctx);
  emit_lines(out.OutLineHCompound(), RW_LINE_OUTLINE, 1, deflection, seams, emit, ctx);
  return 0;
  RW_GUARD_END(1)
}
