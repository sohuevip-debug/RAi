//! Mesh aggregate measurements matching NwcIO's surface-area, volume and centroid APIs.
use crate::{ModelGeometry,Vec3};

#[derive(Clone,Copy,Debug,PartialEq)]
pub struct MeshMeasurements { pub surface_area:f64,pub volume:f64,pub centroid:Vec3,pub valid_triangle_count:usize,pub skipped_triangle_count:usize }
fn vertex(m:&ModelGeometry<'_>,i:usize)->Option<Vec3>{let p=m.vertices.get(i)?;let v=Vec3::new(p.x,p.y,p.z);v.finite().then_some(v)}
pub fn mesh_surface_area(m:&ModelGeometry<'_>)->f64{
 let mut sum=0.;for tri in m.indices.chunks_exact(3){if let(Some(a),Some(b),Some(c))=(vertex(m,tri[0]),vertex(m,tri[1]),vertex(m,tri[2])){sum+=(b-a).cross(c-a).length()*0.5;}}sum
}
/// Absolute signed tetrahedral volume. As in NwcIO, this assumes a closed,
/// consistently oriented triangle shell for a physically meaningful result.
pub fn mesh_volume(m:&ModelGeometry<'_>)->f64{
 let mut volume=0.;for tri in m.indices.chunks_exact(3){if let(Some(a),Some(b),Some(c))=(vertex(m,tri[0]),vertex(m,tri[1]),vertex(m,tri[2])){volume+=a.dot(b.cross(c))/6.;}}volume.abs()
}
/// Arithmetic mean of valid mesh vertices, matching NwcIO's vertex centroid.
pub fn mesh_centroid(m:&ModelGeometry<'_>)->Option<Vec3>{
 let mut sum=Vec3::ZERO;let mut n=0usize;for p in m.vertices{let v=Vec3::new(p.x,p.y,p.z);if v.finite(){sum=sum+v;n+=1;}}(n>0).then_some(sum/(n as f64))
}
pub fn measure_mesh(m:&ModelGeometry<'_>)->MeshMeasurements{
 let mut area=0.;let mut signed_volume=0.;let(mut valid,mut skipped)=(0,0);
 for tri in m.indices.chunks_exact(3){
  if let(Some(a),Some(b),Some(c))=(vertex(m,tri[0]),vertex(m,tri[1]),vertex(m,tri[2])){
   area+=(b-a).cross(c-a).length()*0.5;signed_volume+=a.dot(b.cross(c))/6.;valid+=1;
  }else{skipped+=1;}
 }
 MeshMeasurements{surface_area:area,volume:signed_volume.abs(),centroid:mesh_centroid(m).unwrap_or(Vec3::ZERO),valid_triangle_count:valid,skipped_triangle_count:skipped}
}
// ---------------------------------------------------------------------------
// Advanced measurement APIs ported from NwcIO Compatibility.NwcMeasureEngine.
// All functions are pure geometry over Vec3 / borrowed mesh views.
// ---------------------------------------------------------------------------

/// Point-to-point distance with directional projections (NwcDistanceMeasurement).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DistanceMeasurement {
    pub point_a: Vec3,
    pub point_b: Vec3,
    pub distance: f64,
    pub delta_x: f64,
    pub delta_y: f64,
    pub delta_z: f64,
    pub horizontal_distance: f64,
    pub vertical_distance: f64,
    pub pitch_degrees: f64,
    pub azimuth_degrees: f64,
}

/// Distance + bearing between two points. Azimuth is 0..360 measured CCW from +X in the XY plane.
pub fn measure_distance(a: Vec3, b: Vec3) -> DistanceMeasurement {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let dz = b.z - a.z;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    let horiz = (dx * dx + dy * dy).sqrt();
    let pitch = if dist > 1e-12 { (dz / dist).clamp(-1.0, 1.0).asin().to_degrees() } else { 0.0 };
    let mut azimuth = if horiz > 1e-12 { dy.atan2(dx).to_degrees() } else { 0.0 };
    if azimuth < 0.0 { azimuth += 360.0; }
    DistanceMeasurement {
        point_a: a, point_b: b, distance: dist,
        delta_x: dx, delta_y: dy, delta_z: dz,
        horizontal_distance: horiz, vertical_distance: dz.abs(),
        pitch_degrees: pitch, azimuth_degrees: azimuth,
    }
}

/// Angle in degrees between two direction vectors. Zero when either is degenerate.
pub fn measure_angle(dir_a: Vec3, dir_b: Vec3) -> f64 {
    let la = dir_a.length();
    let lb = dir_b.length();
    if la < 1e-12 || lb < 1e-12 { return 0.0; }
    let cos_t = (dir_a.dot(dir_b) / (la * lb)).clamp(-1.0, 1.0);
    cos_t.acos().to_degrees()
}

/// Angle A-Vertex-B in degrees.
pub fn measure_angle_at(a: Vec3, vertex: Vec3, b: Vec3) -> f64 {
    measure_angle(a - vertex, b - vertex)
}

/// Cumulative polyline length and per-segment lengths (NwcPolylineMeasurement).
#[derive(Clone, Debug, PartialEq)]
pub struct PolylineMeasurement {
    pub points: Vec<Vec3>,
    pub segment_lengths: Vec<f64>,
    pub total_length: f64,
}
pub fn measure_path(points: &[Vec3]) -> PolylineMeasurement {
    let mut segments = Vec::with_capacity(points.len().saturating_sub(1));
    let mut total = 0.0;
    for pair in points.windows(2) {
        let len = (pair[1] - pair[0]).length();
        segments.push(len);
        total += len;
    }
    PolylineMeasurement { points: points.to_vec(), segment_lengths: segments, total_length: total }
}

pub fn triangle_area(a: Vec3, b: Vec3, c: Vec3) -> f64 { (b - a).cross(c - a).length() * 0.5 }
pub fn triangle_normal(a: Vec3, b: Vec3, c: Vec3) -> Vec3 { (b - a).cross(c - a).normalized() }

/// Closest point on a triangle — Ericson's Voronoi-region algorithm.
pub fn closest_point_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 { return a; }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 { return b; }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return a + ab * v;
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 { return c; }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return a + ac * w;
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return b + (c - b) * w;
    }
    let denom = 1.0 / (va + vb + vc);
    a + ab * (vb * denom) + ac * (vc * denom)
}

/// Shortest distance from a point to a triangle mesh (NwcPointToMeshMeasurement).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointToMeshMeasurement {
    pub query_point: Vec3,
    pub closest_point: Vec3,
    pub distance: f64,
    pub closest_triangle_index: i32,
    pub normal: Vec3,
}
pub fn measure_point_to_mesh(point: Vec3, mesh: &ModelGeometry<'_>) -> PointToMeshMeasurement {
    let mut best = PointToMeshMeasurement {
        query_point: point, closest_point: point, distance: f64::INFINITY,
        closest_triangle_index: -1, normal: Vec3::ZERO,
    };
    for (i, tri) in mesh.indices.chunks_exact(3).enumerate() {
        if let (Some(a), Some(b), Some(c)) = (vertex(mesh, tri[0]), vertex(mesh, tri[1]), vertex(mesh, tri[2])) {
            let on_tri = closest_point_on_triangle(point, a, b, c);
            let dist = (point - on_tri).length();
            if dist < best.distance {
                best = PointToMeshMeasurement {
                    query_point: point, closest_point: on_tri, distance: dist,
                    closest_triangle_index: i as i32, normal: triangle_normal(a, b, c),
                };
            }
        }
    }
    if !best.distance.is_finite() {
        best.distance = 0.0;
    }
    best
}

/// Shortest clearance between two triangle meshes (NwcMeshToMeshMeasurement).
/// Triangle-bbox rejection keeps it practical; vertex/edge/face tests mirror NwcIO.
/// `distance == INFINITY` means no valid triangle pair was measured (empty or
/// degenerate input) and must not be reported as a zero clearance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshToMeshMeasurement {
    pub distance: f64,
    pub point_a: Vec3,
    pub point_b: Vec3,
}
fn read_triangle(mesh: &ModelGeometry<'_>, offset: usize) -> Option<[Vec3; 3]> {
    let t = mesh.indices.get(offset..offset + 3)?;
    Some([vertex(mesh, t[0])?, vertex(mesh, t[1])?, vertex(mesh, t[2])?])
}
fn triangle_bounds_gap(a: &[Vec3; 3], b: &[Vec3; 3]) -> f64 {
    let gap = |axis: fn(Vec3) -> f64| {
        let mn_a = a.iter().map(|p| axis(*p)).fold(f64::INFINITY, f64::min);
        let mx_a = a.iter().map(|p| axis(*p)).fold(f64::NEG_INFINITY, f64::max);
        let mn_b = b.iter().map(|p| axis(*p)).fold(f64::INFINITY, f64::min);
        let mx_b = b.iter().map(|p| axis(*p)).fold(f64::NEG_INFINITY, f64::max);
        (mn_a - mx_b).max(mn_b - mx_a).max(0.0)
    };
    let dx = gap(|v| v.x);
    let dy = gap(|v| v.y);
    let dz = gap(|v| v.z);
    (dx * dx + dy * dy + dz * dz).sqrt()
}
fn segment_intersects_triangle(start: Vec3, end: Vec3, tri: &[Vec3; 3]) -> Option<Vec3> {
    let direction = end - start;
    let ab = tri[1] - tri[0];
    let ac = tri[2] - tri[0];
    let cross = direction.cross(ac);
    let det = ab.dot(cross);
    if det == 0.0 { return None; }
    let inv_det = 1.0 / det;
    let offset = start - tri[0];
    let u = offset.dot(cross) * inv_det;
    let q = offset.cross(ab);
    let v = direction.dot(q) * inv_det;
    let t = ac.dot(q) * inv_det;
    if u < 0.0 || v < 0.0 || u + v > 1.0 || t < 0.0 || t > 1.0 { return None; }
    Some(start + direction * t)
}
pub(crate) fn closest_points_on_segments(a0: Vec3, a1: Vec3, b0: Vec3, b1: Vec3) -> (Vec3, Vec3) {
    let a = a1 - a0;
    let b = b1 - b0;
    let offset = a0 - b0;
    let aa = a.dot(a);
    let bb = b.dot(b);
    let ab = a.dot(b);
    let ar = a.dot(offset);
    let br = b.dot(offset);
    let denom = aa * bb - ab * ab;
    let mut s = if aa == 0.0 || denom <= 0.0 { 0.0 } else { ((ab * br - ar * bb) / denom).clamp(0.0, 1.0) };
    let t = if bb == 0.0 { 0.0 } else { ((ab * s + br) / bb).clamp(0.0, 1.0) };
    s = if aa == 0.0 { 0.0 } else { ((ab * t - ar) / aa).clamp(0.0, 1.0) };
    (a0 + a * s, b0 + b * t)
}
fn consider_pair(best: &mut MeshToMeshMeasurement, pa: Vec3, pb: Vec3) {
    let d = (pa - pb).length();
    if d < best.distance { best.distance = d; best.point_a = pa; best.point_b = pb; }
}
pub fn measure_mesh_to_mesh(mesh_a: &ModelGeometry<'_>, mesh_b: &ModelGeometry<'_>) -> MeshToMeshMeasurement {
    let mut best = MeshToMeshMeasurement { distance: f64::INFINITY, point_a: Vec3::ZERO, point_b: Vec3::ZERO };
    // Full nested loop over triangle indices.
    for i in 0..(mesh_a.indices.len() / 3) {
        let a = match read_triangle(mesh_a, i * 3) { Some(t) => t, None => continue };
        for j in 0..(mesh_b.indices.len() / 3) {
            let b = match read_triangle(mesh_b, j * 3) { Some(t) => t, None => continue };
            if triangle_bounds_gap(&a, &b) >= best.distance { continue; }
            for edge in 0..3 {
                let a0 = a[edge];
                let a1 = a[(edge + 1) % 3];
                if let Some(p) = segment_intersects_triangle(a0, a1, &b)
                    .or_else(|| segment_intersects_triangle(b[edge], b[(edge + 1) % 3], &a)) {
                    return MeshToMeshMeasurement { distance: 0.0, point_a: p, point_b: p };
                }
                consider_pair(&mut best, a0, closest_point_on_triangle(a0, b[0], b[1], b[2]));
                consider_pair(&mut best, closest_point_on_triangle(b[edge], a[0], a[1], a[2]), b[edge]);
                for other in 0..3 {
                    let (pa, pb) = closest_points_on_segments(a0, a1, b[other], b[(other + 1) % 3]);
                    consider_pair(&mut best, pa, pb);
                }
            }
        }
    }
    // No valid triangle pair measured: report INFINITY rather than 0 so callers
    // can distinguish "nothing measured" from a genuine zero clearance.
    best
}

#[cfg(test)]
mod tests{
 use super::*;use cadrum::{DVec3,Mesh};
 #[test]fn tetrahedron_area_volume_and_centroid(){
  let mesh=Mesh{vertices:vec![DVec3::new(0.,0.,0.),DVec3::new(1.,0.,0.),DVec3::new(0.,1.,0.),DVec3::new(0.,0.,1.)],normals:Vec::new(),indices:vec![0,2,1,0,1,3,0,3,2,1,2,3],face_ids:Vec::new(),colormap:std::collections::HashMap::new(),edges:Vec::new()};
  let bounds=crate::Aabb::from_points(mesh.vertices.iter().map(|p|Vec3::new(p.x,p.y,p.z))).unwrap();
  let m=ModelGeometry{name:"tetra",hierarchy_keys:&[],bounds,vertices:&mesh.vertices,indices:&mesh.indices};
  let result=measure_mesh(&m);assert!((result.volume-1./6.).abs()<1e-10);assert!(result.surface_area>2.3&&result.surface_area<2.5);assert_eq!(result.centroid,Vec3::new(0.25,0.25,0.25));assert_eq!(result.valid_triangle_count,4);
 }
 #[test]fn distance_bearing_and_pitch(){
  let d=measure_distance(Vec3::new(0.,0.,0.),Vec3::new(3.,4.,12.));
  assert!((d.distance-13.).abs()<1e-9);
  assert!((d.horizontal_distance-5.).abs()<1e-9);
  assert!((d.azimuth_degrees-53.130102).abs()<1e-4);
  assert!((d.pitch_degrees-67.380135).abs()<1e-4);
 }
 #[test]fn angle_and_path(){
  assert!((measure_angle(Vec3::new(1.,0.,0.),Vec3::new(0.,1.,0.))-90.).abs()<1e-9);
  assert!((measure_angle_at(Vec3::new(1.,0.,0.),Vec3::ZERO,Vec3::new(-1.,0.,0.))-180.).abs()<1e-9);
  let p=measure_path(&[Vec3::new(0.,0.,0.),Vec3::new(3.,0.,0.),Vec3::new(3.,4.,0.)]);
  assert!((p.total_length-7.).abs()<1e-9);assert_eq!(p.segment_lengths.len(),2);
 }
 #[test]fn closest_point_on_triangle_regions(){
  let a=Vec3::ZERO;let b=Vec3::new(2.,0.,0.);let c=Vec3::new(0.,2.,0.);
  assert_eq!(closest_point_on_triangle(Vec3::new(-1.,1.,0.),a,b,c),a); // near A
  let mid=closest_point_on_triangle(Vec3::new(1.,1.,5.),a,b,c);
  assert!((mid.x-1.).abs()<1e-9&&(mid.y-1.).abs()<1e-9); // interior projects
 }
 #[test]fn point_and_mesh_clearances(){
  let mesh=Mesh{vertices:vec![DVec3::new(0.,0.,0.),DVec3::new(2.,0.,0.),DVec3::new(0.,2.,0.)],normals:Vec::new(),indices:vec![0,1,2],face_ids:Vec::new(),colormap:std::collections::HashMap::new(),edges:Vec::new()};
  let bounds=crate::Aabb::from_points(mesh.vertices.iter().map(|p|Vec3::new(p.x,p.y,p.z))).unwrap();
  let m=ModelGeometry{name:"tri",hierarchy_keys:&[],bounds,vertices:&mesh.vertices,indices:&mesh.indices};
  let pt=measure_point_to_mesh(Vec3::new(1.,1.,3.),&m);
  assert!((pt.distance-3.).abs()<1e-9);
  assert_eq!(pt.closest_triangle_index,0);
  let self_clear=measure_mesh_to_mesh(&m,&m);
  assert!(self_clear.distance<1e-9); // identical meshes touch
 }
}
