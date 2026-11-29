// One set of values for a whole frame.
struct Frame {
    view_proj: mat4x4<f32>,
    // The eye. `w` is 1 for a perspective view and 0 for a parallel one,
    // where `xyz` is the direction toward the viewer instead.
    eye: vec4<f32>,
    // Direction toward the light.
    light: vec4<f32>,
    // Size of the drawing in pixels, then the width of an edge in pixels.
    viewport: vec2<f32>,
    edge_width: f32,
    // The number of the face that is picked, or a negative number for none.
    picked: f32,
    // The colour behind the body. Faces are drawn in it when `light.w` is
    // set, which leaves only the edges in front of them to see.
    ground: vec4<f32>,
}

@group(0) @binding(0) var<uniform> frame: Frame;

struct FaceOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) @interpolate(flat) face: f32,
}

@vertex
fn face_vertex(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) face: f32,
) -> FaceOut {
    var out: FaceOut;
    out.face = face;
    out.clip = frame.view_proj * vec4<f32>(position, 1.0);
    out.world = position;
    out.normal = normal;
    return out;
}

const BODY: vec3<f32> = vec3<f32>(0.52, 0.55, 0.60);
// The face that is picked: a warm yellow against the cool body.
const PICKED: vec3<f32> = vec3<f32>(0.95, 0.66, 0.16);

@fragment
fn face_fragment(in: FaceOut) -> @location(0) vec4<f32> {
    let picked = frame.picked >= 0.0 && abs(in.face - frame.picked) < 0.5;
    if frame.light.w > 0.5 && !picked {
        return frame.ground;
    }
    let to_eye = normalize(frame.eye.xyz - in.world * frame.eye.w);
    var n = normalize(in.normal);
    // Light whichever side faces the viewer, so the inside of a cut reads too.
    if dot(n, to_eye) < 0.0 {
        n = -n;
    }
    let l = normalize(frame.light.xyz);
    let diffuse = max(dot(n, l), 0.0);
    let sky = n.z * 0.5 + 0.5;
    let shine = pow(max(dot(n, normalize(l + to_eye)), 0.0), 48.0);
    let base = select(BODY, PICKED, picked);
    let colour = base * (0.22 + 0.68 * diffuse + 0.10 * sky) + vec3<f32>(0.10 * shine);
    return vec4<f32>(colour, 1.0);
}

struct EdgeOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) colour: vec4<f32>,
}

// A segment drawn as a quad a fixed number of pixels wide. Each instance is
// one segment; the six vertices are the quad's two triangles.
@vertex
fn edge_vertex(
    @builtin(vertex_index) corner: u32,
    @location(0) start: vec3<f32>,
    @location(1) end: vec3<f32>,
    @location(2) colour: vec4<f32>,
) -> EdgeOut {
    var out: EdgeOut;
    out.colour = colour;
    var a = frame.view_proj * vec4<f32>(start, 1.0);
    var b = frame.view_proj * vec4<f32>(end, 1.0);
    // Cut the segment where it passes behind the viewer.
    let front = 1e-6;
    if a.w < front && b.w < front {
        out.clip = vec4<f32>(0.0, 0.0, 2.0, 1.0);
        return out;
    }
    if a.w < front {
        a = mix(b, a, (b.w - front) / (b.w - a.w));
    } else if b.w < front {
        b = mix(a, b, (a.w - front) / (a.w - b.w));
    }
    let across = (b.xy / b.w - a.xy / a.w) * frame.viewport;
    let span = max(length(across), 1e-6);
    let along = across / span;
    let side = vec2<f32>(-along.y, along.x) * frame.edge_width / frame.viewport;
    // Corners 0..5: which end, and which side of the line.
    let at_end = corner == 1u || corner == 4u || corner == 5u;
    let left = corner == 2u || corner == 3u || corner == 5u;
    var p = a;
    if at_end {
        p = b;
    }
    let sign = select(-1.0, 1.0, left);
    out.clip = vec4<f32>(p.xy + side * sign * p.w, p.z, p.w);
    return out;
}

@fragment
fn edge_fragment(in: EdgeOut) -> @location(0) vec4<f32> {
    return in.colour;
}
