//! Geometry analysis primitives ported from the NwcIO Compatibility design.
//! Analysis operates on borrowed mesh views; cad-IR metadata projections preserve
//! source identity, occurrence properties and placement for compatibility workflows.

pub mod timeliner;
pub mod timeliner_exchange;
pub mod export;
pub mod ifc;
pub mod bcf;
pub mod clash;
pub mod clash_workflow;
pub mod clash_xml;
pub mod revision_diff;
pub mod measure;
pub mod grids;
pub mod sets;
pub mod appearance;
pub mod viewpoints;
pub mod ir_adapter;

pub use cad_ir;

use cadrum::{DVec3, Mesh};
use std::cmp::Ordering;

/// Borrowed view over a displayed model. It avoids duplicating large mesh buffers
/// when the desktop application builds analysis indexes.
#[derive(Clone, Copy)]
pub struct ModelGeometry<'a> {
    pub name: &'a str,
    pub hierarchy_keys: &'a [String],
    pub bounds: Aabb,
    pub vertices: &'a [DVec3],
    pub indices: &'a [usize],
}
impl<'a> ModelGeometry<'a> {
    pub fn from_parts(name:&'a str,hierarchy_keys:&'a [String],bounds:[DVec3;2],mesh:&'a Mesh)->Self{
        Self{name,hierarchy_keys,bounds:Aabb{min:Vec3::new(bounds[0].x,bounds[0].y,bounds[0].z),max:Vec3::new(bounds[1].x,bounds[1].y,bounds[1].z)},vertices:&mesh.vertices,indices:&mesh.indices}
    }

}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 { pub x: f64, pub y: f64, pub z: f64 }
impl Vec3 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0, z: 0.0 };
    pub fn new(x:f64,y:f64,z:f64)->Self { Self{x,y,z} }
    pub fn dot(self,b:Self)->f64 { self.x*b.x+self.y*b.y+self.z*b.z }
    pub fn cross(self,b:Self)->Self { Self::new(self.y*b.z-self.z*b.y,self.z*b.x-self.x*b.z,self.x*b.y-self.y*b.x) }
    pub fn length_squared(self)->f64 { self.dot(self) }
    pub fn length(self)->f64 { self.length_squared().sqrt() }
    pub fn normalized(self)->Self { let n=self.length(); if n>1e-15 && n.is_finite(){self/n}else{Self::ZERO} }
    pub fn finite(self)->bool { self.x.is_finite()&&self.y.is_finite()&&self.z.is_finite() }
    fn min(self,b:Self)->Self { Self::new(self.x.min(b.x),self.y.min(b.y),self.z.min(b.z)) }
    fn max(self,b:Self)->Self { Self::new(self.x.max(b.x),self.y.max(b.y),self.z.max(b.z)) }
    fn component(self,axis:usize)->f64 { match axis {0=>self.x,1=>self.y,_=>self.z} }
}
impl std::ops::Add for Vec3 { type Output=Self; fn add(self,b:Self)->Self{Self::new(self.x+b.x,self.y+b.y,self.z+b.z)} }
impl std::ops::Sub for Vec3 { type Output=Self; fn sub(self,b:Self)->Self{Self::new(self.x-b.x,self.y-b.y,self.z-b.z)} }
impl std::ops::Mul<f64> for Vec3 { type Output=Self; fn mul(self,s:f64)->Self{Self::new(self.x*s,self.y*s,self.z*s)} }
impl std::ops::Div<f64> for Vec3 { type Output=Self; fn div(self,s:f64)->Self{Self::new(self.x/s,self.y/s,self.z/s)} }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb { pub min:Vec3, pub max:Vec3 }
impl Aabb {
    pub fn empty()->Self { Self{min:Vec3::new(f64::INFINITY,f64::INFINITY,f64::INFINITY),max:Vec3::new(f64::NEG_INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY)} }
    pub fn from_points(points:impl IntoIterator<Item=Vec3>)->Option<Self>{
        let mut b=Self::empty(); let mut any=false;
        for p in points { if !p.finite(){return None;} b.min=b.min.min(p); b.max=b.max.max(p); any=true; }
        any.then_some(b)
    }
    pub fn from_model(m:&ModelGeometry<'_>)->Option<Self>{
        let b=m.bounds;
        b.valid().then_some(b)
    }
    pub fn valid(self)->bool { self.min.finite()&&self.max.finite()&&self.min.x<=self.max.x&&self.min.y<=self.max.y&&self.min.z<=self.max.z }
    pub fn center(self)->Vec3 { (self.min+self.max)*0.5 }
    fn surface_area(self)->f64 { let d=self.max-self.min; 2.0*(d.x*d.y+d.y*d.z+d.z*d.x).max(0.0) }
    pub fn union(self,b:Self)->Self { Self{min:self.min.min(b.min),max:self.max.max(b.max)} }
    pub fn intersects(self,b:Self)->bool { self.min.x<=b.max.x&&self.max.x>=b.min.x&&self.min.y<=b.max.y&&self.max.y>=b.min.y&&self.min.z<=b.max.z&&self.max.z>=b.min.z }
    pub fn contains(self,p:Vec3)->bool { p.x>=self.min.x&&p.x<=self.max.x&&p.y>=self.min.y&&p.y<=self.max.y&&p.z>=self.min.z&&p.z<=self.max.z }
    fn ray_entry(self,o:Vec3,d:Vec3,max:f64)->Option<f64>{
        let mut lo=0.0_f64; let mut hi=max;
        for axis in 0..3 {
            let origin=o.component(axis); let dir=d.component(axis);
            let mn=self.min.component(axis); let mx=self.max.component(axis);
            if dir.abs()<1e-15 { if origin<mn||origin>mx{return None;} }
            else { let inv=1.0/dir; let mut a=(mn-origin)*inv; let mut b=(mx-origin)*inv; if a>b{std::mem::swap(&mut a,&mut b);} lo=lo.max(a); hi=hi.min(b); if hi<lo{return None;} }
        }
        Some(lo)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Ray { pub origin:Vec3, pub direction:Vec3 }
impl Ray { pub fn new(origin:Vec3,direction:Vec3)->Option<Self>{let d=direction.normalized(); (origin.finite()&&d.length_squared()>0.0).then_some(Self{origin,direction:d})} }

#[derive(Clone, Debug, PartialEq)]
pub struct RaycastHit { pub model_index:usize, pub triangle_index:usize, pub distance:f64, pub point:Vec3, pub normal:Vec3 }

#[derive(Clone, Debug)]
struct Entry { model_index:usize, bounds:Aabb, centroid:Vec3 }
#[derive(Clone, Debug)]
struct BvhNode { bounds:Aabb, left:Option<usize>, right:Option<usize>, start:usize, end:usize }
impl BvhNode { fn leaf(&self)->bool { self.left.is_none()&&self.right.is_none() } }

#[derive(Clone, Debug)]
struct TriangleEntry { triangle_index: usize, bounds: Aabb, centroid: Vec3 }

#[derive(Clone, Debug)]
struct TriangleNode { bounds: Aabb, left: Option<usize>, right: Option<usize>, start: usize, end: usize }
impl TriangleNode { fn leaf(&self) -> bool { self.left.is_none() && self.right.is_none() } }

/// Per-mesh BVH over triangle bounds. Leaves contain at most eight triangles.
#[derive(Clone, Debug, Default)]
pub struct TriangleBvh {
    entries: Vec<TriangleEntry>,
    order: Vec<usize>,
    nodes: Vec<TriangleNode>,
    root: Option<usize>,
}
impl TriangleBvh {
    pub fn build(model: &ModelGeometry<'_>) -> Self {
        let entries: Vec<TriangleEntry> = model.indices.chunks_exact(3).enumerate().filter_map(|(ti, tri)| {
            let (a,b,c) = (vertex(model,tri[0])?, vertex(model,tri[1])?, vertex(model,tri[2])?);
            let bounds = triangle_bounds(a,b,c);
            Some(TriangleEntry { triangle_index: ti, bounds, centroid: bounds.center() })
        }).collect();
        let mut result = Self { order: (0..entries.len()).collect(), entries, nodes: Vec::new(), root: None };
        if !result.order.is_empty() {
            let root = result.build_node(0,result.order.len());
            result.root = Some(root);
        }
        result
    }
    fn build_node(&mut self,start:usize,end:usize)->usize {
        let mut bounds=self.entries[self.order[start]].bounds;
        let mut cmin=self.entries[self.order[start]].centroid;
        let mut cmax=cmin;
        for i in start+1..end {
            let e=&self.entries[self.order[i]];
            bounds=bounds.union(e.bounds);
            cmin=cmin.min(e.centroid);
            cmax=cmax.max(e.centroid);
        }
        let id=self.nodes.len();
        self.nodes.push(TriangleNode{bounds,left:None,right:None,start,end});
        if end-start>8 {
            let count=end-start;
            let extent=cmax-cmin;
            let mut best:Option<(usize,usize,f64)>=None;
            const BIN_COUNT:usize=12;
            for axis in 0..3 {
                let span=extent.component(axis);
                if !span.is_finite()||span<=1e-12 { continue; }
                let mut bin_bounds=[Aabb::empty();BIN_COUNT];
                let mut bin_counts=[0usize;BIN_COUNT];
                for k in start..end {
                    let entry=&self.entries[self.order[k]];
                    let bin=((((entry.centroid.component(axis)-cmin.component(axis))/span)*BIN_COUNT as f64) as usize).min(BIN_COUNT-1);
                    bin_bounds[bin]=if bin_counts[bin]==0 { entry.bounds } else { bin_bounds[bin].union(entry.bounds) };
                    bin_counts[bin]+=1;
                }
                let mut left_bounds=[Aabb::empty();BIN_COUNT-1];
                let mut right_bounds=[Aabb::empty();BIN_COUNT-1];
                let mut left_counts=[0usize;BIN_COUNT-1];
                let mut right_counts=[0usize;BIN_COUNT-1];
                let mut b=Aabb::empty(); let mut n=0usize;
                for i in 0..BIN_COUNT-1 { if bin_counts[i]>0 { b=if n==0 {bin_bounds[i]} else {b.union(bin_bounds[i])}; n+=bin_counts[i]; } left_bounds[i]=b; left_counts[i]=n; }
                b=Aabb::empty(); n=0;
                for i in (1..BIN_COUNT).rev() { if bin_counts[i]>0 { b=if n==0 {bin_bounds[i]} else {b.union(bin_bounds[i])}; n+=bin_counts[i]; } right_bounds[i-1]=b; right_counts[i-1]=n; }
                for split in 0..BIN_COUNT-1 {
                    let nl=left_counts[split]; let nr=right_counts[split];
                    if nl==0||nr==0 {continue;}
                    let cost=left_bounds[split].surface_area()*nl as f64+right_bounds[split].surface_area()*nr as f64;
                    if best.map_or(true,|(_,_,c)|cost<c){best=Some((axis,split,cost));}
                }
            }
            let mid=if let Some((axis,split,_))=best {
                let span=extent.component(axis);
                let pivot=cmin.component(axis)+span*(split+1) as f64/BIN_COUNT as f64;
                let mut left=start; let mut right=end;
                while left<right {
                    if self.entries[self.order[left]].centroid.component(axis)<pivot {left+=1;}
                    else {right-=1;self.order.swap(left,right);}
                }
                if left>start&&left<end {left} else {
                    self.order[start..end].sort_by(|a,b|self.entries[*a].centroid.component(axis).partial_cmp(&self.entries[*b].centroid.component(axis)).unwrap_or(Ordering::Equal));
                    start+count/2
                }
            } else {
                let axis=if extent.x>=extent.y&&extent.x>=extent.z {0} else if extent.y>=extent.z {1} else {2};
                self.order[start..end].sort_by(|a,b|self.entries[*a].centroid.component(axis).partial_cmp(&self.entries[*b].centroid.component(axis)).unwrap_or(Ordering::Equal));
                start+count/2
            };
            let left=self.build_node(start,mid);
            let right=self.build_node(mid,end);
            self.nodes[id].left=Some(left);
            self.nodes[id].right=Some(right);
        }
        id
    }
    pub fn triangle_count(&self)->usize { self.entries.len() }
    pub fn query_aabb(&self,query:Aabb)->Vec<usize> {
        let mut out=Vec::new();
        let Some(root)=self.root else { return out; };
        let mut stack=vec![root];
        while let Some(id)=stack.pop() {
            let node=&self.nodes[id];
            if !node.bounds.intersects(query) { continue; }
            if node.leaf() {
                for k in node.start..node.end {
                    let entry=&self.entries[self.order[k]];
                    if entry.bounds.intersects(query) { out.push(entry.triangle_index); }
                }
            } else {
                if let Some(left)=node.left { stack.push(left); }
                if let Some(right)=node.right { stack.push(right); }
            }
        }
        out.sort_unstable();
        out
    }
    fn ray_candidates(&self,ray:Ray,max_distance:f64)->Vec<usize> {
        let mut out:Vec<(f64,usize)>=Vec::new();
        let Some(root)=self.root else { return Vec::new(); };
        let mut stack=vec![root];
        while let Some(id)=stack.pop() {
            let node=&self.nodes[id];
            let Some(entry_distance)=node.bounds.ray_entry(ray.origin,ray.direction,max_distance) else { continue; };
            if node.leaf() {
                for k in node.start..node.end {
                    let entry=&self.entries[self.order[k]];
                    if let Some(distance)=entry.bounds.ray_entry(ray.origin,ray.direction,max_distance) {
                        out.push((distance,entry.triangle_index));
                    }
                }
            } else {
                let left=node.left.and_then(|i|self.nodes[i].bounds.ray_entry(ray.origin,ray.direction,max_distance).map(|d|(i,d)));
                let right=node.right.and_then(|i|self.nodes[i].bounds.ray_entry(ray.origin,ray.direction,max_distance).map(|d|(i,d)));
                match (left,right) {
                    (Some((l,dl)),Some((r,dr))) => if dl<=dr {stack.push(r);stack.push(l);} else {stack.push(l);stack.push(r);},
                    (Some((l,_)),None)=>stack.push(l),
                    (None,Some((r,_)))=>stack.push(r),
                    _=>{}
                }
            }
            let _=entry_distance;
        }
        out.sort_by(|a,b|a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
        out.into_iter().map(|(_,ti)|ti).collect()
    }
}

/// SAH-inspired median BVH; leaves contain at most four model meshes.
pub struct SpatialIndex<'a> { models:&'a [ModelGeometry<'a>], entries:Vec<Entry>, order:Vec<usize>, nodes:Vec<BvhNode>, root:Option<usize>, triangle_bvhs:Vec<TriangleBvh> }
impl<'a> SpatialIndex<'a> {
    pub fn build(models:&'a [ModelGeometry<'a>])->Self {
        let entries:Vec<Entry>=models.iter().enumerate().filter_map(|(i,m)|{
            let bounds=Aabb::from_model(m).or_else(||Aabb::from_points(m.vertices.iter().map(|p|Vec3::new(p.x,p.y,p.z))))?;
            Some(Entry{model_index:i,centroid:bounds.center(),bounds})
        }).collect();
        let triangle_bvhs=models.iter().map(TriangleBvh::build).collect();
        let mut index=Self{models,order:(0..entries.len()).collect(),entries,nodes:Vec::new(),root:None,triangle_bvhs};
        if !index.order.is_empty(){let root=index.build_node(0,index.order.len());index.root=Some(root);}
        index
    }
    fn build_node(&mut self,start:usize,end:usize)->usize {
        let mut bounds=self.entries[self.order[start]].bounds;
        let mut cmin=self.entries[self.order[start]].centroid; let mut cmax=cmin;
        for i in start+1..end {let e=&self.entries[self.order[i]];bounds=bounds.union(e.bounds);cmin=cmin.min(e.centroid);cmax=cmax.max(e.centroid);}
        let id=self.nodes.len(); self.nodes.push(BvhNode{bounds,left:None,right:None,start,end});
        if end-start>4 {
            let count=end-start;
            let extent=cmax-cmin;
            const BIN_COUNT:usize=12;
            let mut best:Option<(usize,usize,f64)>=None;
            for axis in 0..3 {
                let span=extent.component(axis);
                if !span.is_finite()||span<=1e-12 {continue;}
                let mut bin_bounds=[Aabb::empty();BIN_COUNT];
                let mut bin_counts=[0usize;BIN_COUNT];
                for k in start..end {
                    let entry=&self.entries[self.order[k]];
                    let bin=((((entry.centroid.component(axis)-cmin.component(axis))/span)*BIN_COUNT as f64) as usize).min(BIN_COUNT-1);
                    bin_bounds[bin]=if bin_counts[bin]==0 {entry.bounds}else{bin_bounds[bin].union(entry.bounds)};
                    bin_counts[bin]+=1;
                }
                let mut left_bounds=[Aabb::empty();BIN_COUNT-1];
                let mut right_bounds=[Aabb::empty();BIN_COUNT-1];
                let mut left_counts=[0usize;BIN_COUNT-1];
                let mut right_counts=[0usize;BIN_COUNT-1];
                let(mut b,mut n)=(Aabb::empty(),0usize);
                for i in 0..BIN_COUNT-1 {if bin_counts[i]>0{b=if n==0{bin_bounds[i]}else{b.union(bin_bounds[i])};n+=bin_counts[i];}left_bounds[i]=b;left_counts[i]=n;}
                b=Aabb::empty();n=0;
                for i in (1..BIN_COUNT).rev(){if bin_counts[i]>0{b=if n==0{bin_bounds[i]}else{b.union(bin_bounds[i])};n+=bin_counts[i];}right_bounds[i-1]=b;right_counts[i-1]=n;}
                for split in 0..BIN_COUNT-1 {
                    let nl=left_counts[split];let nr=right_counts[split];if nl==0||nr==0{continue;}
                    let cost=left_bounds[split].surface_area()*nl as f64+right_bounds[split].surface_area()*nr as f64;
                    if best.map_or(true,|(_,_,c)|cost<c){best=Some((axis,split,cost));}
                }
            }
            let mid=if let Some((axis,split,_))=best {
                let pivot=cmin.component(axis)+extent.component(axis)*(split+1) as f64/BIN_COUNT as f64;
                let(mut left,mut right)=(start,end);
                while left<right {if self.entries[self.order[left]].centroid.component(axis)<pivot{left+=1;}else{right-=1;self.order.swap(left,right);}}
                if left>start&&left<end{left}else{
                    self.order[start..end].sort_by(|a,b|self.entries[*a].centroid.component(axis).partial_cmp(&self.entries[*b].centroid.component(axis)).unwrap_or(Ordering::Equal));
                    start+count/2
                }
            }else{
                let axis=if extent.x>=extent.y&&extent.x>=extent.z{0}else if extent.y>=extent.z{1}else{2};
                self.order[start..end].sort_by(|a,b|self.entries[*a].centroid.component(axis).partial_cmp(&self.entries[*b].centroid.component(axis)).unwrap_or(Ordering::Equal));
                start+count/2
            };
            let left=self.build_node(start,mid);let right=self.build_node(mid,end);
            self.nodes[id].left=Some(left);self.nodes[id].right=Some(right);
        }
        id
    }
    pub fn mesh_count(&self)->usize { self.entries.len() }
    /// Returns the reusable per-mesh triangle index for a source model.
    pub fn triangle_index(&self,model_index:usize)->Option<&TriangleBvh>{self.triangle_bvhs.get(model_index)}
    pub fn query_aabb(&self,query:Aabb)->Vec<usize>{
        let mut out=Vec::new();let Some(root)=self.root else{return out};let mut stack=vec![root];
        while let Some(id)=stack.pop(){let n=&self.nodes[id];if !n.bounds.intersects(query){continue;}
            if n.leaf(){for k in n.start..n.end{let e=&self.entries[self.order[k]];if e.bounds.intersects(query){out.push(e.model_index);}}}
            else{if let Some(l)=n.left{stack.push(l);}if let Some(r)=n.right{stack.push(r);}}
        }
        out.sort_unstable();out.dedup();out
    }
    pub fn raycast(&self,ray:Ray,max_distance:f64)->Option<RaycastHit>{
        let root=self.root?;let mut best=max_distance;let mut hit=None;let mut stack=vec![root];
        while let Some(id)=stack.pop(){let n=&self.nodes[id];if n.bounds.ray_entry(ray.origin,ray.direction,best).is_none(){continue;}
            if n.leaf(){for k in n.start..n.end{let e=&self.entries[self.order[k]];if let (Some(m),Some(bvh))=(self.models.get(e.model_index),self.triangle_bvhs.get(e.model_index)){raycast_model_bvh(m,bvh,e.model_index,ray,&mut best,&mut hit);}}}
            else{if let Some(l)=n.left{stack.push(l);}if let Some(r)=n.right{stack.push(r);}}
        } hit
    }
    pub fn raycast_all(&self,ray:Ray,max_distance:f64)->Vec<RaycastHit>{
        let mut hits=Vec::new();let Some(root)=self.root else{return hits};let mut stack=vec![root];
        while let Some(id)=stack.pop(){let n=&self.nodes[id];if n.bounds.ray_entry(ray.origin,ray.direction,max_distance).is_none(){continue;}
            if n.leaf(){for k in n.start..n.end{let e=&self.entries[self.order[k]];if let (Some(m),Some(bvh))=(self.models.get(e.model_index),self.triangle_bvhs.get(e.model_index)){collect_model_hits_bvh(m,bvh,e.model_index,ray,max_distance,&mut hits);}}}
            else{if let Some(l)=n.left{stack.push(l);}if let Some(r)=n.right{stack.push(r);}}
        }
        hits.sort_by(|a,b|a.distance.partial_cmp(&b.distance).unwrap_or(Ordering::Equal));hits
    }
}

fn vertex(m:&ModelGeometry<'_>,i:usize)->Option<Vec3>{let p=*m.vertices.get(i)?;Some(Vec3::new(p.x,p.y,p.z))}
fn triangle_hit(ray:Ray,a:Vec3,b:Vec3,c:Vec3)->Option<(f64,Vec3)>{
    let e1=b-a;let e2=c-a;let h=ray.direction.cross(e2);let det=e1.dot(h);
    if det.abs()<1e-12{return None;}let inv=1.0/det;let s=ray.origin-a;let u=inv*s.dot(h);if !(0.0..=1.0).contains(&u){return None;}
    let q=s.cross(e1);let v=inv*ray.direction.dot(q);if v<0.0||u+v>1.0{return None;}
    let t=inv*e2.dot(q);if t<=1e-8||!t.is_finite(){return None;}
    Some((t,e1.cross(e2).normalized()))
}
fn raycast_model_bvh(m:&ModelGeometry<'_>,bvh:&TriangleBvh,mi:usize,ray:Ray,best:&mut f64,hit:&mut Option<RaycastHit>){
    for ti in bvh.ray_candidates(ray,*best) {
        let base=ti*3;
        let (Some(a),Some(b),Some(c))=(m.indices.get(base).and_then(|i|vertex(m,*i)),m.indices.get(base+1).and_then(|i|vertex(m,*i)),m.indices.get(base+2).and_then(|i|vertex(m,*i))) else { continue; };
        if let Some((distance,normal))=triangle_hit(ray,a,b,c) {
            if distance<*best {
                *best=distance;
                *hit=Some(RaycastHit{model_index:mi,triangle_index:ti,distance,point:ray.origin+ray.direction*distance,normal});
            }
        }
    }
}
fn collect_model_hits_bvh(m:&ModelGeometry<'_>,bvh:&TriangleBvh,mi:usize,ray:Ray,max:f64,out:&mut Vec<RaycastHit>){
    for ti in bvh.ray_candidates(ray,max) {
        let base=ti*3;
        let (Some(a),Some(b),Some(c))=(m.indices.get(base).and_then(|i|vertex(m,*i)),m.indices.get(base+1).and_then(|i|vertex(m,*i)),m.indices.get(base+2).and_then(|i|vertex(m,*i))) else { continue; };
        if let Some((distance,normal))=triangle_hit(ray,a,b,c) {
            if distance<=max { out.push(RaycastHit{model_index:mi,triangle_index:ti,distance,point:ray.origin+ray.direction*distance,normal}); }
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DistanceMeasurement { pub distance:f64,pub delta:Vec3,pub horizontal:f64,pub vertical:f64,pub pitch_degrees:f64,pub azimuth_degrees:f64 }
pub fn measure_distance(a:Vec3,b:Vec3)->DistanceMeasurement{
    let d=b-a;let distance=d.length();let horizontal=(d.x*d.x+d.y*d.y).sqrt();
    let pitch=if distance>1e-12{(d.z/distance).clamp(-1.0,1.0).asin().to_degrees()}else{0.0};
    let mut azimuth=if horizontal>1e-12{d.y.atan2(d.x).to_degrees()}else{0.0};if azimuth<0.0{azimuth+=360.0;}
    DistanceMeasurement{distance,delta:d,horizontal,vertical:d.z.abs(),pitch_degrees:pitch,azimuth_degrees:azimuth}
}
pub fn measure_path(points:&[Vec3])->(Vec<f64>,f64){let mut segments=Vec::with_capacity(points.len().saturating_sub(1));let mut total=0.0;for w in points.windows(2){let d=(w[1]-w[0]).length();segments.push(d);total+=d;}(segments,total)}
pub fn triangle_area(a:Vec3,b:Vec3,c:Vec3)->f64{(b-a).cross(c-a).length()*0.5}
pub fn closest_point_on_triangle(p:Vec3,a:Vec3,b:Vec3,c:Vec3)->Vec3{
    let ab=b-a;let ac=c-a;let ap=p-a;let d1=ab.dot(ap);let d2=ac.dot(ap);if d1<=0.0&&d2<=0.0{return a;}
    let bp=p-b;let d3=ab.dot(bp);let d4=ac.dot(bp);if d3>=0.0&&d4<=d3{return b;}
    let vc=d1*d4-d3*d2;if vc<=0.0&&d1>=0.0&&d3<=0.0{return a+ab*(d1/(d1-d3));}
    let cp=p-c;let d5=ab.dot(cp);let d6=ac.dot(cp);if d6>=0.0&&d5<=d6{return c;}
    let vb=d5*d2-d1*d6;if vb<=0.0&&d2>=0.0&&d6<=0.0{return a+ac*(d2/(d2-d6));}
    let va=d3*d6-d5*d4;if va<=0.0&&(d4-d3)>=0.0&&(d5-d6)>=0.0{return b+(c-b)*((d4-d3)/((d4-d3)+(d5-d6)));}
    let denom=1.0/(va+vb+vc);a+ab*(vb*denom)+ac*(vc*denom)
}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct PointMeshMeasurement { pub closest_point:Vec3,pub distance:f64,pub triangle_index:usize,pub normal:Vec3 }
pub fn measure_point_to_mesh(point:Vec3,model:&ModelGeometry<'_>)->Option<PointMeshMeasurement>{
    let bvh=TriangleBvh::build(model);
    measure_point_to_mesh_with_index(point,model,&bvh)
}
pub fn measure_point_to_mesh_with_index(point:Vec3,model:&ModelGeometry<'_>,bvh:&TriangleBvh)->Option<PointMeshMeasurement>{
    if !point.finite()||bvh.triangle_count()==0{return None;}
    let mut best=f64::INFINITY;let mut result=None;
    let query=|radius:f64| {
        if radius.is_finite(){
            let r=Vec3::new(radius,radius,radius);
            Aabb{min:point-r,max:point+r}
        }else{
            Aabb{min:Vec3::new(f64::NEG_INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY),max:Vec3::new(f64::INFINITY,f64::INFINITY,f64::INFINITY)}
        }
    };
    for ti in bvh.query_aabb(query(best)){
        let base=ti*3;
        let (Some(a),Some(b),Some(c))=(model.indices.get(base).and_then(|i|vertex(model,*i)),model.indices.get(base+1).and_then(|i|vertex(model,*i)),model.indices.get(base+2).and_then(|i|vertex(model,*i)))else{continue;};
        let q=closest_point_on_triangle(point,a,b,c);
        let d=(q-point).length();
        if d<best{
            best=d;
            result=Some(PointMeshMeasurement{closest_point:q,distance:d,triangle_index:ti,normal:(b-a).cross(c-a).normalized()});
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn distance_has_horizontal_vertical_and_angles(){let r=measure_distance(Vec3::ZERO,Vec3::new(3.0,4.0,12.0));assert!((r.distance-13.0).abs()<1e-10);assert!((r.horizontal-5.0).abs()<1e-10);assert!((r.vertical-12.0).abs()<1e-10);}
    #[test] fn closest_point_clamps_to_triangle_vertex(){let q=closest_point_on_triangle(Vec3::new(-1.0,-1.0,0.0),Vec3::ZERO,Vec3::new(1.0,0.0,0.0),Vec3::new(0.0,1.0,0.0));assert_eq!(q,Vec3::ZERO);}
    #[test] fn aabb_ray_handles_parallel_axes(){let b=Aabb{min:Vec3::ZERO,max:Vec3::new(1.0,1.0,1.0)};assert!(b.ray_entry(Vec3::new(-1.0,0.5,0.5),Vec3::new(1.0,0.0,0.0),100.0).is_some());assert!(b.ray_entry(Vec3::new(-1.0,2.0,0.5),Vec3::new(1.0,0.0,0.0),100.0).is_none());}
}


#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SectionPlane { pub normal:Vec3, pub distance:f64, pub enabled:bool }
impl SectionPlane {
    /// Retains points satisfying normal·point >= distance.
    pub fn new(normal:Vec3,distance:f64)->Option<Self>{let len=normal.length();if !normal.finite()||!distance.is_finite()||len<1e-12{return None;}Some(Self{normal:normal/len,distance:distance/len,enabled:true})}
    pub fn signed_distance(self,p:Vec3)->f64{self.normal.dot(p)-self.distance}
}
#[derive(Clone,Debug,PartialEq)]
pub struct ClippedGeometry { pub vertices:Vec<Vec3>,pub indices:Vec<usize>,pub source_triangles:Vec<usize> }
fn clip_polygon_against_plane(poly:&[Vec3],plane:SectionPlane,tol:f64)->Vec<Vec3>{
    if poly.is_empty(){return Vec::new();}let mut out=Vec::new();
    let mut prev=*poly.last().unwrap();let mut dp=plane.signed_distance(prev);let mut prev_in=dp>=-tol;
    for &cur in poly {let dc=plane.signed_distance(cur);let cur_in=dc>=-tol;
        if cur_in!=prev_in {let denom=dp-dc;let t=if denom.abs()>1e-15{(dp/denom).clamp(0.0,1.0)}else{0.5};out.push(prev+(cur-prev)*t);}
        if cur_in{out.push(cur);}prev=cur;dp=dc;prev_in=cur_in;
    }out
}
/// Clips triangle meshes by one or more half-space planes. Each output triangle
/// records the source triangle index so face selection and material metadata can be retained.
pub fn clip_model(model:&ModelGeometry<'_>,planes:&[SectionPlane])->ClippedGeometry{
    let active:Vec<_>=planes.iter().copied().filter(|p|p.enabled).collect();
    let mut out=ClippedGeometry{vertices:Vec::new(),indices:Vec::new(),source_triangles:Vec::new()};
    for (ti,t) in model.indices.chunks_exact(3).enumerate(){
        let (Some(a),Some(b),Some(c))=(vertex(model,t[0]),vertex(model,t[1]),vertex(model,t[2]))else{continue;};
        let mut poly=vec![a,b,c];for plane in &active{poly=clip_polygon_against_plane(&poly,*plane,1e-7);if poly.len()<3{break;}}
        if poly.len()<3{continue;}
        for i in 1..poly.len()-1{let base=out.vertices.len();out.vertices.extend([poly[0],poly[i],poly[i+1]]);out.indices.extend([base,base+1,base+2]);out.source_triangles.push(ti);}
    }out
}

/// Combined clipped surface and section caps, ready for viewport display or
/// downstream mesh export. Each triangle keeps either its source face ID or
/// the section contour ID that generated the cap.
#[derive(Clone,Debug,Default,PartialEq)]
pub struct ClosedSectionGeometry {
    pub vertices:Vec<Vec3>,
    pub indices:Vec<usize>,
    pub source_triangles:Vec<Option<usize>>,
    pub cap_source_loops:Vec<Option<usize>>,
}

/// Result of explicit tolerance-based vertex welding and degenerate-face cleanup.
#[derive(Clone,Debug,PartialEq)]
pub struct SectionGeometryWeldResult {
    pub geometry:ClosedSectionGeometry,
    pub merged_vertex_count:usize,
    pub removed_triangle_count:usize,
    pub invalid_triangle_count:usize,
}
/// Produces a new geometry with coincident seam vertices merged. Vertices are
/// searched in the 27 neighboring spatial-hash cells and merged only when
/// their Euclidean distance is within tolerance. Degenerate triangles created
/// by welding are removed; source geometry remains untouched.
pub fn weld_closed_section_geometry(
    geometry:&ClosedSectionGeometry,
    tolerance:f64,
)->SectionGeometryWeldResult {
    use std::collections::{BTreeSet,HashMap};
    let tol=if tolerance.is_finite()&&tolerance>1e-10{tolerance}else{1e-7};
    let cell=|p:Vec3|->(i64,i64,i64){
        ((p.x/tol).floor() as i64,(p.y/tol).floor() as i64,(p.z/tol).floor() as i64)
    };
    let mut buckets:HashMap<(i64,i64,i64),Vec<usize>>=HashMap::new();
    let mut welded_vertices:Vec<Vec3>=Vec::new();
    let mut remap=Vec::with_capacity(geometry.vertices.len());
    let mut merged=0usize;
    for &point in &geometry.vertices {
        if !point.finite(){
            let index=welded_vertices.len();
            welded_vertices.push(point);
            remap.push(index);
            continue;
        }
        let base=cell(point);
        let mut best:Option<(usize,f64)>=None;
        for dx in -1i64..=1 {for dy in -1i64..=1 {for dz in -1i64..=1 {
            let key=(base.0+dx,base.1+dy,base.2+dz);
            if let Some(candidates)=buckets.get(&key){
                for &candidate in candidates {
                    let distance=(welded_vertices[candidate]-point).length_squared();
                    if distance<=tol*tol&&best.map_or(true,|(_,best_distance)|distance<best_distance){
                        best=Some((candidate,distance));
                    }
                }
            }
        }}}
        if let Some((index,_))=best {
            remap.push(index);
            merged+=1;
        } else {
            let index=welded_vertices.len();
            welded_vertices.push(point);
            buckets.entry(base).or_default().push(index);
            remap.push(index);
        }
    }
    let face_count=geometry.indices.len()/3;
    let mut indices=Vec::with_capacity(geometry.indices.len());
    let mut source_triangles=Vec::with_capacity(face_count);
    let mut cap_source_loops=Vec::with_capacity(face_count);
    let mut removed=0usize;
    let mut invalid=usize::from(geometry.indices.len()%3!=0);
    let mut unique_faces=BTreeSet::new();
    for (face,tri) in geometry.indices.chunks_exact(3).enumerate(){
        if tri.iter().any(|index|*index>=remap.len()) {
            invalid+=1;removed+=1;continue;
        }
        let mapped=[remap[tri[0]],remap[tri[1]],remap[tri[2]]];
        let p=[welded_vertices[mapped[0]],welded_vertices[mapped[1]],welded_vertices[mapped[2]]];
        if mapped[0]==mapped[1]||mapped[1]==mapped[2]||mapped[2]==mapped[0]
            ||p.iter().any(|v|!v.finite())
            ||(p[1]-p[0]).cross(p[2]-p[0]).length_squared()<=tol.powi(4) {
            removed+=1;continue;
        }
        let mut face_key=mapped;
        face_key.sort_unstable();
        if !unique_faces.insert(face_key) {
            removed+=1;
            continue;
        }
        indices.extend(mapped);
        source_triangles.push(geometry.source_triangles.get(face).copied().flatten());
        cap_source_loops.push(geometry.cap_source_loops.get(face).copied().flatten());
    }
    // Compact vertices so the output contains only vertices referenced by valid faces.
    let mut compact_map=vec![usize::MAX;welded_vertices.len()];
    let mut compact_vertices=Vec::new();
    let mut compact_indices=Vec::with_capacity(indices.len());
    for &index in &indices {
        if compact_map[index]==usize::MAX {
            compact_map[index]=compact_vertices.len();
            compact_vertices.push(welded_vertices[index]);
        }
        compact_indices.push(compact_map[index]);
    }
    SectionGeometryWeldResult{
        geometry:ClosedSectionGeometry{
            vertices:compact_vertices,
            indices:compact_indices,
            source_triangles,
            cap_source_loops,
        },
        merged_vertex_count:merged,
        removed_triangle_count:removed,
        invalid_triangle_count:invalid,
    }
}

/// Topology diagnostics for a closed-section triangle soup. Coincident vertices
/// are grouped by tolerance for edge-incidence analysis; the source geometry is
/// never modified or silently welded.
#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub struct SectionMeshTopologyReport {
    pub triangle_count:usize,
    pub unique_vertex_count:usize,
    pub boundary_edge_count:usize,
    pub manifold_edge_count:usize,
    pub non_manifold_edge_count:usize,
    pub inconsistent_winding_edge_count:usize,
    pub degenerate_face_count:usize,
    pub invalid_index_face_count:usize,
    pub connected_component_count:usize,
    pub is_watertight:bool,
}
/// Checks edge incidence after tolerance-based positional welding. This is a
/// diagnostic view only: callers retain the original vertex/index buffers.
pub fn analyze_closed_section_topology(
    geometry:&ClosedSectionGeometry,
    tolerance:f64,
)->SectionMeshTopologyReport {
    use std::collections::{BTreeMap,BTreeSet};
    let tol=if tolerance.is_finite()&&tolerance>1e-10{tolerance}else{1e-7};
    let key=|p:Vec3|->(i64,i64,i64){
        ((p.x/tol).round() as i64,(p.y/tol).round() as i64,(p.z/tol).round() as i64)
    };
    let mut vertex_keys=BTreeSet::new();
    for p in &geometry.vertices { if p.finite(){vertex_keys.insert(key(*p));} }
    let triangles=geometry.indices.len()/3;
    let mut report=SectionMeshTopologyReport{
        triangle_count:triangles+usize::from(geometry.indices.len()%3!=0),
        unique_vertex_count:vertex_keys.len(),
        invalid_index_face_count:usize::from(geometry.indices.len()%3!=0),
        ..SectionMeshTopologyReport::default()
    };
    let mut edges:BTreeMap<((i64,i64,i64),(i64,i64,i64)),Vec<(usize,bool)>>=BTreeMap::new();
    let mut valid_faces=Vec::new();
    for (face,tri) in geometry.indices.chunks_exact(3).enumerate(){
        if tri.iter().any(|i|*i>=geometry.vertices.len()) {
            report.invalid_index_face_count+=1;
            continue;
        }
        let p=[geometry.vertices[tri[0]],geometry.vertices[tri[1]],geometry.vertices[tri[2]]];
        if p.iter().any(|v|!v.finite()) {
            report.degenerate_face_count+=1;
            continue;
        }
        let k=[key(p[0]),key(p[1]),key(p[2])];
        if k[0]==k[1]||k[1]==k[2]||k[2]==k[0]
            ||(p[1]-p[0]).cross(p[2]-p[0]).length_squared()<=tol.powi(4) {
            report.degenerate_face_count+=1;
            continue;
        }
        valid_faces.push(face);
        for (a,b) in [(k[0],k[1]),(k[1],k[2]),(k[2],k[0])] {
            let forward=a<=b;
            let edge=if forward{(a,b)}else{(b,a)};
            edges.entry(edge).or_default().push((face,forward));
        }
    }
    let mut parent:Vec<usize>=(0..triangles).collect();
    fn root(parent:&mut [usize],mut i:usize)->usize{
        while parent[i]!=i { let next=parent[i]; parent[i]=parent[next]; i=parent[i]; }
        i
    }
    for incident in edges.values(){
        match incident.len(){
            1=>report.boundary_edge_count+=1,
            2=>{
                report.manifold_edge_count+=1;
                if incident[0].1==incident[1].1 {
                    report.inconsistent_winding_edge_count+=1;
                }
            }
            n if n>2=>report.non_manifold_edge_count+=1,
            _=>{}
        }
        // Every face sharing an edge belongs to the same connected component,
        // including non-manifold junctions (which remain separately reported).
        if let Some((&(first,_),rest))=incident.split_first(){
            for &(other,_) in rest {
                let a=root(&mut parent,first);let b=root(&mut parent,other);
                if a!=b{parent[b]=a;}
            }
        }
    }
    let mut components=BTreeSet::new();
    for face in valid_faces { components.insert(root(&mut parent,face)); }
    report.connected_component_count=components.len();
    report.is_watertight=report.invalid_index_face_count==0
        &&report.degenerate_face_count==0
        &&report.boundary_edge_count==0
        &&report.non_manifold_edge_count==0
        &&report.inconsistent_winding_edge_count==0
        &&report.triangle_count>0;
    report
}
/// Joins clipped triangles and valid caps into one indexed triangle soup.
/// Cap winding is aligned to the requested outward normal; for a retained
/// positive half-space this is normally the negated section-plane normal.
pub fn assemble_closed_section_geometry(
    clipped:&ClippedGeometry,
    caps:&[Result<SectionCap,SectionCapError>],
    outward_normal:Vec3,
)->ClosedSectionGeometry{
    let mut out=ClosedSectionGeometry{
        vertices:clipped.vertices.clone(),
        indices:clipped.indices.clone(),
        source_triangles:clipped.source_triangles.iter().copied().map(Some).collect(),
        cap_source_loops:vec![None;clipped.indices.len()/3],
    };
    let desired=outward_normal.normalized();
    for cap_result in caps {
        let Ok(cap)=cap_result else{continue;};
        if cap.indices.len()%3!=0||cap.indices.iter().any(|i|*i>=cap.vertices.len()){continue;}
        let base=out.vertices.len();
        out.vertices.extend(cap.vertices.iter().copied());
        let reverse=desired.length_squared()>0.0&&cap.normal.dot(desired)<0.0;
        for tri in cap.indices.chunks_exact(3){
            if reverse {out.indices.extend([base+tri[0],base+tri[2],base+tri[1]]);}
            else {out.indices.extend([base+tri[0],base+tri[1],base+tri[2]]);}
            out.source_triangles.push(None);
            out.cap_source_loops.push(Some(cap.source_loop_index));
        }
    }
    out
}

/// Polylines formed by intersecting a triangle mesh with a section plane.
/// Open chains are retained at mesh boundaries; closed loops repeat their first point.
#[derive(Clone,Debug,Default,PartialEq)]
pub struct SectionContourDiagnostics {
    pub open_chain_count:usize,
    pub closed_loop_count:usize,
    pub branch_vertex_count:usize,
    pub dangling_endpoint_count:usize,
    pub duplicate_segment_count:usize,
    pub total_length:f64,
}
#[derive(Clone,Debug,PartialEq)]
pub struct SectionContours {
    pub polylines:Vec<Vec<Vec3>>,
    pub segment_count:usize,
    pub diagnostics:SectionContourDiagnostics,
}
fn section_point_key(p:Vec3,tol:f64)->(i64,i64,i64){
    ((p.x/tol).round() as i64,(p.y/tol).round() as i64,(p.z/tol).round() as i64)
}
/// Extracts section intersection curves from the original mesh. This is a
/// surface contour operation; it does not generate solid caps or infer watertightness.
/// Per-model output of a coordinated section operation. Model indices refer
/// to the input slice, while contour and clipped-face IDs remain local to that model.
#[derive(Clone,Debug,PartialEq)]
pub struct ModelSectionResult {
    pub model_index:usize,
    pub clipped:ClippedGeometry,
    pub contours:SectionContours,
}
pub fn extract_section_contours(model:&ModelGeometry<'_>,plane:SectionPlane,tolerance:f64)->SectionContours{
    use std::collections::{BTreeMap,BTreeSet};
    let tol=if tolerance.is_finite()&&tolerance>1e-10{tolerance}else{1e-6};
    let mut segments:Vec<(Vec3,Vec3)>=Vec::new();
    for tri in model.indices.chunks_exact(3){
        let (Some(a),Some(b),Some(c))=(vertex(model,tri[0]),vertex(model,tri[1]),vertex(model,tri[2]))else{continue;};
        let points=[a,b,c];let mut hits:Vec<Vec3>=Vec::new();
        for i in 0..3 {
            let p=points[i];let q=points[(i+1)%3];
            let dp=plane.signed_distance(p);let dq=plane.signed_distance(q);
            if dp.abs()<=tol {hits.push(p);}
            if (dp < -tol&&dq > tol)||(dp > tol&&dq < -tol) {
                let t=dp/(dp-dq);hits.push(p+(q-p)*t);
            }
        }
        let mut unique:Vec<Vec3>=Vec::new();
        for p in hits {if !unique.iter().any(|q|(p-*q).length_squared()<=tol*tol){unique.push(p);}}
        // Exactly two points = one crossing segment. Three or more unique points
        // only happens when the whole triangle lies in the plane; picking the
        // farthest pair there would fabricate a diagonal across the face, so a
        // fully coplanar triangle contributes no contour segment.
        if unique.len()==2 {
            let d=(unique[0]-unique[1]).length_squared();
            if d>tol*tol {segments.push((unique[0],unique[1]));}
        }
    }
    let mut nodes:BTreeMap<(i64,i64,i64),Vec3>=BTreeMap::new();
    let mut adjacency:BTreeMap<(i64,i64,i64),Vec<usize>>=BTreeMap::new();
    let mut edges=Vec::with_capacity(segments.len());
    let mut unique_edges=BTreeSet::new();
    let mut duplicate_segment_count=0usize;
    for (a,b) in &segments {
        let ka=section_point_key(*a,tol);let kb=section_point_key(*b,tol);
        if ka==kb {continue;}
        let key=if ka<=kb{(ka,kb)}else{(kb,ka)};
        if !unique_edges.insert(key){duplicate_segment_count+=1;continue;}
        nodes.entry(ka).or_insert(*a);nodes.entry(kb).or_insert(*b);
        let ei=edges.len();edges.push((ka,kb,false));
        adjacency.entry(ka).or_default().push(ei);adjacency.entry(kb).or_default().push(ei);
    }
    let branch_vertex_count=adjacency.values().filter(|e|e.len()>2).count();
    let dangling_endpoint_count=adjacency.values().filter(|e|e.len()==1).count();
    let mut polylines=Vec::new();
    let starts:Vec<_>=adjacency.iter().filter(|(_,e)|e.len()!=2).map(|(k,_)|*k).collect();
    for start in starts.into_iter().chain(adjacency.keys().copied()) {
        loop {
            let next=adjacency.get(&start).and_then(|list|list.iter().copied().find(|ei|!edges[*ei].2));
            let Some(mut edge)=next else{break;};
            let mut line=vec![nodes[&start]];let mut current=start;
            loop {
                let (a,b,_)=edges[edge];edges[edge].2=true;
                let other=if current==a{b}else{a};line.push(nodes[&other]);current=other;
                if current==start {break;}
                let candidate=adjacency.get(&current).and_then(|list|list.iter().copied().find(|ei|!edges[*ei].2));
                let Some(ei)=candidate else{break;};edge=ei;
            }
            if line.len()>=2 {polylines.push(line);}
        }
    }
    let mut diagnostics=SectionContourDiagnostics{
        branch_vertex_count,
        dangling_endpoint_count,
        duplicate_segment_count,
        ..SectionContourDiagnostics::default()
    };
    for line in &polylines {
        if line.len()<2 {continue;}
        let closed=(line[0]-line[line.len()-1]).length_squared()<=tol*tol;
        if closed {diagnostics.closed_loop_count+=1;} else {diagnostics.open_chain_count+=1;}
        diagnostics.total_length+=line.windows(2).map(|pair|(pair[1]-pair[0]).length()).sum::<f64>();
    }
    SectionContours{segment_count:edges.len(),polylines,diagnostics}
}

/// Applies one section plane consistently to an entire model set. Disabled
/// planes are treated as a no-op for clipping, but contour extraction still
/// requires an enabled plane and therefore returns empty diagnostics when disabled.
pub fn section_models(models:&[ModelGeometry<'_>],plane:SectionPlane,tolerance:f64)->Vec<ModelSectionResult>{
    models.iter().enumerate().map(|(model_index,model)|{
        let (clipped,contours)=if plane.enabled {
            (clip_model(model,&[plane]),extract_section_contours(model,plane,tolerance))
        } else {
            (clip_model(model,&[]),SectionContours{polylines:Vec::new(),segment_count:0,diagnostics:SectionContourDiagnostics::default()})
        };
        ModelSectionResult{model_index,clipped,contours}
    }).collect()
}

/// Closed-section output for one model. Failed contour caps are retained as
/// diagnostics instead of silently disappearing from the operation result.
#[derive(Clone,Debug,PartialEq)]
pub struct ModelClosedSectionResult {
    pub model_index:usize,
    pub geometry:ClosedSectionGeometry,
    pub cap_attempts:Vec<SectionCapAttempt>,
    pub contours:SectionContours,
}
/// Clips all models, extracts their section loops, triangulates supported loops,
/// and assembles each model's display mesh. For the retained positive half-space,
/// cap faces are oriented toward the discarded side (-plane.normal).
pub fn section_models_closed(
    models:&[ModelGeometry<'_>],
    plane:SectionPlane,
    tolerance:f64,
)->Vec<ModelClosedSectionResult>{
    section_models(models,plane,tolerance).into_iter().map(|section|{
        let cap_attempts=if plane.enabled {
            triangulate_section_caps_detailed(&section.contours,plane.normal,tolerance)
        } else {Vec::new()};
        let cap_results:Vec<Result<SectionCap,SectionCapError>>=
            cap_attempts.iter().map(|attempt|attempt.result.clone()).collect();
        let geometry=assemble_closed_section_geometry(
            &section.clipped,&cap_results,plane.normal * -1.0,
        );
        ModelClosedSectionResult{
            model_index:section.model_index,
            geometry,
            cap_attempts,
            contours:section.contours,
        }
    }).collect()
}

/// Triangulated cap generated from a single simple closed section loop.
/// Holes and self-intersecting contours are deliberately rejected rather than filled incorrectly.
#[derive(Clone,Debug,PartialEq)]
pub struct SectionCap {
    pub vertices:Vec<Vec3>,
    pub indices:Vec<usize>,
    pub source_loop_index:usize,
    pub normal:Vec3,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SectionCapError {
    OpenContour,
    TooFewVertices,
    Degenerate,
    SelfIntersecting,
    HoleUnsupported,
    NonPlanarContour,
    IntersectingContours,
}
fn orient2(a:(f64,f64),b:(f64,f64),c:(f64,f64))->f64{
    (b.0-a.0)*(c.1-a.1)-(b.1-a.1)*(c.0-a.0)
}
fn point_in_triangle_2d(p:(f64,f64),a:(f64,f64),b:(f64,f64),c:(f64,f64),eps:f64)->bool{
    let x=orient2(a,b,p);let y=orient2(b,c,p);let z=orient2(c,a,p);
    (x>=-eps&&y>=-eps&&z>=-eps)||(x<=eps&&y<=eps&&z<=eps)
}
fn point_on_segment_2d(p:(f64,f64),a:(f64,f64),b:(f64,f64),eps:f64)->bool{
    orient2(a,b,p).abs()<=eps
        && p.0>=a.0.min(b.0)-eps.sqrt() && p.0<=a.0.max(b.0)+eps.sqrt()
        && p.1>=a.1.min(b.1)-eps.sqrt() && p.1<=a.1.max(b.1)+eps.sqrt()
}
fn segments_intersect_2d(a:(f64,f64),b:(f64,f64),c:(f64,f64),d:(f64,f64),eps:f64)->bool{
    let o1=orient2(a,b,c);let o2=orient2(a,b,d);let o3=orient2(c,d,a);let o4=orient2(c,d,b);
    if ((o1>eps&&o2< -eps)||(o1< -eps&&o2>eps))
        && ((o3>eps&&o4< -eps)||(o3< -eps&&o4>eps)){return true;}
    point_on_segment_2d(c,a,b,eps)||point_on_segment_2d(d,a,b,eps)
        ||point_on_segment_2d(a,c,d,eps)||point_on_segment_2d(b,c,d,eps)
}
/// Ear-clips one simple closed contour. The caller should classify outer loops
/// and holes before invoking this function; each supplied loop is capped independently.
pub fn triangulate_section_loop(line:&[Vec3],normal:Vec3,tolerance:f64)->Result<SectionCap,SectionCapError>{
    let tol=if tolerance.is_finite()&&tolerance>1e-10{tolerance}else{1e-7};
    let n=normal.normalized();
    if n.length_squared()==0.0{return Err(SectionCapError::Degenerate);}
    if line.len()<4 || (line[0]-line[line.len()-1]).length()>tol{return Err(SectionCapError::OpenContour);}
    let mut points=line[..line.len()-1].to_vec();
    let mut cleaned=Vec::new();
    for p in points.drain(..){
        if !p.finite(){return Err(SectionCapError::Degenerate);}
        if cleaned.last().map_or(true,|q: &Vec3|(*q-p).length()>tol){cleaned.push(p);}
    }
    if cleaned.len()>2&&(cleaned[0]-cleaned[cleaned.len()-1]).length()<=tol{cleaned.pop();}
    if cleaned.len()<3{return Err(SectionCapError::TooFewVertices);}
    let axis=if n.x.abs()<=n.y.abs()&&n.x.abs()<=n.z.abs(){Vec3::new(1.0,0.0,0.0)}else if n.y.abs()<=n.z.abs(){Vec3::new(0.0,1.0,0.0)}else{Vec3::new(0.0,0.0,1.0)};
    let u=n.cross(axis).normalized();let v=n.cross(u).normalized();
    let origin=cleaned[0];
    if cleaned.iter().any(|p|((*p-origin).dot(n)).abs()>tol){return Err(SectionCapError::NonPlanarContour);}
    let projected:Vec<(f64,f64)>=cleaned.iter().map(|p|{let d=*p-origin;(d.dot(u),d.dot(v))}).collect();
    let mut area=0.0;
    for i in 0..projected.len(){let a=projected[i];let b=projected[(i+1)%projected.len()];area+=a.0*b.1-b.0*a.1;}
    if area.abs()<=tol*tol{return Err(SectionCapError::Degenerate);}
    let count=projected.len();
    for i in 0..count{let i2=(i+1)%count;for j in i+1..count{let j2=(j+1)%count;if i==j||i2==j||j2==i{continue;}if segments_intersect_2d(projected[i],projected[i2],projected[j],projected[j2],tol*tol){return Err(SectionCapError::SelfIntersecting);}}}
    let ccw=area>0.0;
    let mut remaining:Vec<usize>=(0..count).collect();
    if !ccw{remaining.reverse();}
    let mut indices=Vec::with_capacity((count-2)*3);
    let mut guard=0usize;
    while remaining.len()>3&&guard<count*count{
        guard+=1;let mut ear=None;
        for k in 0..remaining.len(){
            let ia=remaining[(k+remaining.len()-1)%remaining.len()];
            let ib=remaining[k];
            let ic=remaining[(k+1)%remaining.len()];
            if orient2(projected[ia],projected[ib],projected[ic])<=tol*tol{continue;}
            let contains=remaining.iter().copied().filter(|i|*i!=ia&&*i!=ib&&*i!=ic).any(|i|point_in_triangle_2d(projected[i],projected[ia],projected[ib],projected[ic],tol*tol));
            if !contains{ear=Some((k,ia,ib,ic));break;}
        }
        let Some((k,a,b,c))=ear else{return Err(SectionCapError::Degenerate);};
        indices.extend([a,b,c]);remaining.remove(k);
    }
    if remaining.len()!=3{return Err(SectionCapError::Degenerate);}
    indices.extend([remaining[0],remaining[1],remaining[2]]);
    // Ear clipping is performed in CCW projected order, which maps to +normal
    // because the local basis is constructed with u × v = normal.
    Ok(SectionCap{vertices:cleaned,indices,source_loop_index:0,normal:n})
}
/// Attempts to cap every closed contour independently. This intentionally does
/// not guess hole nesting: callers must omit inner loops until loop classification is available.
/// A cap attempt tied to its original contour index, including open chains
/// that cannot be triangulated.
#[derive(Clone,Debug,PartialEq)]
pub struct SectionCapAttempt {
    pub source_loop_index:usize,
    pub result:Result<SectionCap,SectionCapError>,
}
pub fn triangulate_section_caps(contours:&SectionContours,normal:Vec3,tolerance:f64)->Vec<Result<SectionCap,SectionCapError>>{
    let tol=if tolerance.is_finite()&&tolerance>1e-10{tolerance}else{1e-7};
    let n=normal.normalized();
    let axis=if n.x.abs()<=n.y.abs()&&n.x.abs()<=n.z.abs(){Vec3::new(1.0,0.0,0.0)}else if n.y.abs()<=n.z.abs(){Vec3::new(0.0,1.0,0.0)}else{Vec3::new(0.0,0.0,1.0)};
    let u=n.cross(axis).normalized();let v=n.cross(u).normalized();
    let closed:Vec<(usize,&Vec<Vec3>)>=contours.polylines.iter().enumerate().filter(|(_,line)|line.len()>=4&&(line[0]-line[line.len()-1]).length()<=tol).collect();
    if n.length_squared()==0.0{return vec![Err(SectionCapError::Degenerate);contours.polylines.len()];}
    let origin=closed.first().and_then(|(_,line)|line.first()).copied().unwrap_or(Vec3::ZERO);
    let project=|p:Vec3| {let d=p-origin;(d.dot(u),d.dot(v))};
    let inside=|point:(f64,f64),poly:&[(f64,f64)]|{
        let mut result=false;
        for i in 0..poly.len(){
            let a=poly[i];let b=poly[(i+1)%poly.len()];
            if (a.1>point.1)!=(b.1>point.1) && point.0<(b.0-a.0)*(point.1-a.1)/(b.1-a.1)+a.0 {result=!result;}
        }
        result
    };
    let polygons:Vec<Vec<(f64,f64)>>=closed.iter().map(|(_,line)|line[..line.len()-1].iter().copied().map(project).collect()).collect();
    let mut results=vec![Ok(());closed.len()];
    for i in 0..closed.len(){
        let line=closed[i].1;
        if line.iter().any(|p|((*p-origin).dot(n)).abs()>tol){results[i]=Err(SectionCapError::NonPlanarContour);continue;}
        for j in 0..i {
            let a=&polygons[i];let b=&polygons[j];
            let mut crossing=false;
            'edges: for ai in 0..a.len(){for bi in 0..b.len(){
                if segments_intersect_2d(a[ai],a[(ai+1)%a.len()],b[bi],b[(bi+1)%b.len()],tol*tol){crossing=true;break 'edges;}
            }}
            if crossing {results[i]=Err(SectionCapError::IntersectingContours);results[j]=Err(SectionCapError::IntersectingContours);}
        }
    }
    for i in 0..closed.len(){
        if results[i].is_err(){continue;}
        let sample=polygons[i][0];
        let nested=polygons.iter().enumerate().any(|(j,poly)|j!=i&&inside(sample,poly))
            || polygons.iter().enumerate().any(|(j,poly)|j!=i&&inside(poly[0],&polygons[i]));
        if nested {results[i]=Err(SectionCapError::HoleUnsupported);}
    }
    closed.iter().enumerate().map(|(i,(source_index,line))|{
        if let Err(error)=results[i]{return Err(error);}
        triangulate_section_loop(line,n,tol).map(|mut cap|{cap.source_loop_index=*source_index;cap})
    }).collect()
}

/// Detailed variant that reports every extracted polyline. Open chains receive
/// OpenContour, while closed-loop results preserve their source indices.
pub fn triangulate_section_caps_detailed(
    contours:&SectionContours,
    normal:Vec3,
    tolerance:f64,
)->Vec<SectionCapAttempt>{
    let closed_indices:Vec<usize>=contours.polylines.iter().enumerate()
        .filter(|(_,line)|line.len()>=4&&(line[0]-line[line.len()-1]).length()<=tolerance.max(1e-10))
        .map(|(i,_)|i).collect();
    let closed_results=triangulate_section_caps(contours,normal,tolerance);
    let mut result=Vec::with_capacity(contours.polylines.len());
    let mut closed_iter=closed_indices.into_iter().zip(closed_results);
    for (source_loop_index,line) in contours.polylines.iter().enumerate(){
        let is_closed=line.len()>=4&&(line[0]-line[line.len()-1]).length()<=tolerance.max(1e-10);
        if is_closed {
            if let Some((_,cap_result))=closed_iter.next(){
                result.push(SectionCapAttempt{source_loop_index,result:cap_result});
            }
        } else {
            result.push(SectionCapAttempt{source_loop_index,result:Err(SectionCapError::OpenContour)});
        }
    }
    result
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ClashKind { Hard }
#[derive(Clone,Debug,PartialEq)]
pub struct ClashResult { pub model_a:usize,pub model_b:usize,pub triangle_a:usize,pub triangle_b:usize,pub point:Vec3 }
fn triangle_bounds(a:Vec3,b:Vec3,c:Vec3)->Aabb{Aabb{min:a.min(b).min(c),max:a.max(b).max(c)}}
fn separated_on_axis(axis:Vec3,a:&[Vec3],b:&[Vec3],tol:f64)->bool{
    let l2=axis.length_squared();if l2<1e-20{return false;}let mut amin=f64::INFINITY;let mut amax=f64::NEG_INFINITY;let mut bmin=f64::INFINITY;let mut bmax=f64::NEG_INFINITY;
    for p in a{let v=p.dot(axis);amin=amin.min(v);amax=amax.max(v);}for p in b{let v=p.dot(axis);bmin=bmin.min(v);bmax=bmax.max(v);}
    let margin=tol*l2.sqrt();amax<bmin-margin||bmax<amin-margin
}
fn triangle_area2(t:&[Vec3;3])->f64{(t[1]-t[0]).cross(t[2]-t[0]).length_squared()}
fn point_in_triangle_3d(p:Vec3,t:&[Vec3;3],tol:f64)->bool{
    let n=(t[1]-t[0]).cross(t[2]-t[0]);let nn=n.length();
    if nn<1e-12 {return false;}
    if ((p-t[0]).dot(n)).abs()>tol*nn {return false;}
    let inside=|x:Vec3,y:Vec3|{
        let e=y-x;
        // (y-x)×(p-x)·n = |n|·|e|·s where s is the signed in-plane distance
        // from p to the edge line. Scaling the threshold by |e| keeps the
        // boundary band `tol` wide in world units regardless of triangle size;
        // without it the effective band is tol/|e| (too tight for large
        // triangles, too loose for small ones).
        (e.cross(p-x)).dot(n)>=-tol*e.length()*nn
    };
    inside(t[0],t[1])&&inside(t[1],t[2])&&inside(t[2],t[0])
}
/// Tolerant segment/triangle overlap for degenerate-triangle SAT fallbacks.
/// Covers endpoints inside, proper piercing, and the coplanar-parallel case.
fn segment_hits_triangle(p0:Vec3,p1:Vec3,t:&[Vec3;3],tol:f64)->bool{
    if point_in_triangle_3d(p0,t,tol)||point_in_triangle_3d(p1,t,tol){return true;}
    let d=p1-p0;let dl=d.length();
    let n=(t[1]-t[0]).cross(t[2]-t[0]);let nn=n.length();
    if nn<1e-12||dl<1e-12 {return false;}
    let denom=d.dot(n);
    // Angle-based parallel test (denom/(|d|·|n|)) so it is independent of scale.
    if denom.abs()<1e-12*nn*dl {
        // Parallel to the plane: only a coplanar overlap counts; the in-plane
        // axes (plane normal x segment direction, normal x triangle edges) decide.
        if ((p0-t[0]).dot(n)).abs()>tol*nn {return false;}
        let seg=[p0,p1];
        if separated_on_axis(n.cross(d),&seg,&t[..],tol){return false;}
        for i in 0..3 {
            let e=t[(i+1)%3]-t[i];
            if separated_on_axis(n.cross(e),&seg,&t[..],tol){return false;}
        }
        return true;
    }
    let u=((t[0]-p0).dot(n))/denom;
    // u is a segment parameter: a world-space tolerance of `tol` past either
    // endpoint corresponds to tol/|d| in parameter space, not `tol`.
    let utol=tol/dl;
    if !(-utol..=1.0+utol).contains(&u){return false;}
    point_in_triangle_3d(p0+d*u,t,tol)
}
fn degenerate_edges(t:&[Vec3;3])->Vec<(Vec3,Vec3)>{
    let mut out=Vec::new();
    for i in 0..3{let p=t[i];let q=t[(i+1)%3];if (p-q).length_squared()>1e-20{out.push((p,q));}}
    out
}
/// A collapsed (zero-area) triangle versus a valid one: any vertex inside the
/// triangle or any nonzero edge piercing it. Never falls back to the skipped-axis
/// SAT, which would report a false clash whenever the bounding boxes overlap.
fn degenerate_vs_valid(d:&[Vec3;3],t:&[Vec3;3],tol:f64)->bool{
    for p in d {if point_in_triangle_3d(*p,t,tol){return true;}}
    degenerate_edges(d).into_iter().any(|(p,q)|segment_hits_triangle(p,q,t,tol))
}
fn degenerate_vs_degenerate(a:&[Vec3;3],b:&[Vec3;3],tol:f64)->bool{
    use measure::closest_points_on_segments;
    let ea=degenerate_edges(a);let eb=degenerate_edges(b);
    match (ea.is_empty(),eb.is_empty()){
        (true,true)=>(a[0]-b[0]).length()<=tol,
        (true,false)=>eb.iter().any(|(q0,q1)|{let (_,cq)=closest_points_on_segments(a[0],a[0],*q0,*q1);(cq-a[0]).length()<=tol}),
        (false,true)=>ea.iter().any(|(p0,p1)|{let (cp,_)=closest_points_on_segments(*p0,*p1,b[0],b[0]);(cp-b[0]).length()<=tol}),
        (false,false)=>ea.iter().any(|(p0,p1)|eb.iter().any(|(q0,q1)|{
            let (cp,cq)=closest_points_on_segments(*p0,*p1,*q0,*q1);(cp-cq).length()<=tol})),
    }
}
/// Triangle/triangle SAT test. Includes face normals, edge cross products and
/// in-plane edge normals for coplanar triangles. Zero-area triangles are routed
/// to dedicated segment/point tests so their skipped separating axes cannot
/// produce false clashes.
pub fn triangles_intersect(a:[Vec3;3],b:[Vec3;3],tolerance:f64)->bool{
    if a.iter().chain(b.iter()).any(|p|!p.finite()){return false;}
    let tol=tolerance.max(0.0);
    match (triangle_area2(&a)<1e-20,triangle_area2(&b)<1e-20){
        (false,false)=>{
            let ea=[a[1]-a[0],a[2]-a[1],a[0]-a[2]];let eb=[b[1]-b[0],b[2]-b[1],b[0]-b[2]];
            let na=ea[0].cross(ea[1]);let nb=eb[0].cross(eb[1]);
            if separated_on_axis(na,&a,&b,tol)||separated_on_axis(nb,&a,&b,tol){return false;}
            for x in ea{for y in eb{if separated_on_axis(x.cross(y),&a,&b,tol){return false;}}}
            if na.length_squared()>1e-20{for e in ea{if separated_on_axis(na.cross(e),&a,&b,tol){return false;}}}
            if nb.length_squared()>1e-20{for e in eb{if separated_on_axis(nb.cross(e),&a,&b,tol){return false;}}}
            true
        }
        (true,false)=>degenerate_vs_valid(&a,&b,tol),
        (false,true)=>degenerate_vs_valid(&b,&a,tol),
        (true,true)=>degenerate_vs_degenerate(&a,&b,tol),
    }
}
/// Broad-phase BVH candidate search followed by triangle-level SAT. Results are
/// deterministic and contain each unordered model pair only once.
pub fn detect_hard_clashes(models:&[ModelGeometry<'_>],tolerance:f64)->Vec<ClashResult>{
    let index=SpatialIndex::build(models);let mut out=Vec::new();let tol=tolerance.max(0.0);
    for (ia,ma) in models.iter().enumerate(){
        let Some(ba)=Aabb::from_model(ma).or_else(||Aabb::from_points(ma.vertices.iter().map(|p|Vec3::new(p.x,p.y,p.z))))else{continue;};
        let expanded=Aabb{min:ba.min-Vec3::new(tol,tol,tol),max:ba.max+Vec3::new(tol,tol,tol)};
        for ib in index.query_aabb(expanded){if ib<=ia{continue;}let mb=&models[ib];
            let Some(bvh_b)=index.triangle_bvhs.get(ib) else { continue; };
            for (ta,tri_a) in ma.indices.chunks_exact(3).enumerate(){
                let (Some(a0),Some(a1),Some(a2))=(vertex(ma,tri_a[0]),vertex(ma,tri_a[1]),vertex(ma,tri_a[2]))else{continue;};
                let tri_box=triangle_bounds(a0,a1,a2);
                let expanded_a=Aabb{min:tri_box.min-Vec3::new(tol,tol,tol),max:tri_box.max+Vec3::new(tol,tol,tol)};
                for tb in bvh_b.query_aabb(expanded_a){
                    let base=tb*3;
                    let (Some(b0),Some(b1),Some(b2))=(mb.indices.get(base).and_then(|i|vertex(mb,*i)),mb.indices.get(base+1).and_then(|i|vertex(mb,*i)),mb.indices.get(base+2).and_then(|i|vertex(mb,*i)))else{continue;};
                    if triangles_intersect([a0,a1,a2],[b0,b1,b2],tol){
                        let (pa,pb)=triangle_closest_pair([a0,a1,a2],[b0,b1,b2]);
                        out.push(ClashResult{model_a:ia,model_b:ib,triangle_a:ta,triangle_b:tb,point:(pa+pb)*0.5});
                    }
                }
            }
        }
    }out
}

/// Surface-normal estimate for one triangle-pair clash contact.
/// These are geometric face normals, not a penetration direction or depth.
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct ClashContactDetail {
    pub model_a:usize,
    pub model_b:usize,
    pub triangle_a:usize,
    pub triangle_b:usize,
    pub point:Vec3,
    pub normal_a:Vec3,
    pub normal_b:Vec3,
    pub normal_alignment:f64,
    pub bisector_normal:Vec3,
}
fn model_triangle_normal(model:&ModelGeometry<'_>,triangle_index:usize)->Option<Vec3>{
    let base=triangle_index.checked_mul(3)?;
    let a=vertex(model,*model.indices.get(base)?)?;
    let b=vertex(model,*model.indices.get(base+1)?)?;
    let c=vertex(model,*model.indices.get(base+2)?)?;
    let normal=(b-a).cross(c-a).normalized();
    (normal.length_squared()>0.0).then_some(normal)
}
/// Enriches raw clash contacts with source-face normals for review and viewport
/// glyphs. Normal orientation follows source triangle winding and may be inconsistent
/// across imported meshes; callers should not interpret it as a signed penetration vector.
pub fn clash_contact_details(models:&[ModelGeometry<'_>],clashes:&[ClashResult])->Vec<ClashContactDetail>{
    clashes.iter().filter_map(|clash|{
        let a=models.get(clash.model_a)?;
        let b=models.get(clash.model_b)?;
        let normal_a=model_triangle_normal(a,clash.triangle_a)?;
        let normal_b=model_triangle_normal(b,clash.triangle_b)?;
        let alignment=normal_a.dot(normal_b).clamp(-1.0,1.0);
        let mut bisector=(normal_a-normal_b).normalized();
        if bisector.length_squared()==0.0 {bisector=normal_a;}
        Some(ClashContactDetail{
            model_a:clash.model_a,model_b:clash.model_b,
            triangle_a:clash.triangle_a,triangle_b:clash.triangle_b,
            point:clash.point,normal_a,normal_b,normal_alignment:alignment,bisector_normal:bisector,
        })
    }).collect()
}

/// One renderable line belonging to a clash marker. Source IDs are retained so
/// viewport picking can navigate back to the original model faces.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ClashMarkerLineKind { CrossAxis, NormalHint }
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct ClashMarkerLine {
    pub start:Vec3,
    pub end:Vec3,
    pub model_a:usize,
    pub model_b:usize,
    pub triangle_a:usize,
    pub triangle_b:usize,
    pub kind:ClashMarkerLineKind,
}
/// Builds a compact viewport overlay from clash contacts. The three-axis cross
/// is orientation independent; the optional normal hint is only a source-face
/// orientation cue and must not be interpreted as penetration depth/direction.
pub fn build_clash_marker_lines(details:&[ClashContactDetail],half_size:f64,include_normal_hint:bool)->Vec<ClashMarkerLine>{
    let size=if half_size.is_finite()&&half_size>1e-9{half_size}else{0.01};
    let mut lines=Vec::with_capacity(details.len()*(if include_normal_hint{4}else{3}));
    for detail in details {
        if !detail.point.finite(){continue;}
        let axes=[Vec3::new(1.0,0.0,0.0),Vec3::new(0.0,1.0,0.0),Vec3::new(0.0,0.0,1.0)];
        for axis in axes {
            lines.push(ClashMarkerLine{
                start:detail.point-axis*size,end:detail.point+axis*size,
                model_a:detail.model_a,model_b:detail.model_b,
                triangle_a:detail.triangle_a,triangle_b:detail.triangle_b,
                kind:ClashMarkerLineKind::CrossAxis,
            });
        }
        if include_normal_hint&&detail.bisector_normal.finite()&&detail.bisector_normal.length_squared()>1e-20 {
            lines.push(ClashMarkerLine{
                start:detail.point,end:detail.point+detail.bisector_normal.normalized()*size*1.5,
                model_a:detail.model_a,model_b:detail.model_b,
                triangle_a:detail.triangle_a,triangle_b:detail.triangle_b,
                kind:ClashMarkerLineKind::NormalHint,
            });
        }
    }
    lines
}

/// Spatially grouped clash contacts for a model pair. The representative point
/// is the arithmetic mean of contact points in the cluster; source triangle pairs
/// remain available for highlighting and diagnostics.
#[derive(Clone,Debug,PartialEq)]
pub struct ClashCluster {
    pub model_a:usize,
    pub model_b:usize,
    pub representative_point:Vec3,
    pub contact_count:usize,
    pub triangle_pairs:Vec<(usize,usize)>,
}
/// Groups raw triangle contacts by model pair and a world-space grid. This reduces
/// duplicate reports from tessellated adjacent faces without discarding source IDs.
pub fn cluster_clashes(clashes:&[ClashResult],cell_size:f64)->Vec<ClashCluster>{
    use std::collections::BTreeMap;
    let cell=if cell_size.is_finite()&&cell_size>1e-9{cell_size}else{1e-3};
    let mut groups:BTreeMap<(usize,usize,i64,i64,i64),Vec<&ClashResult>>=BTreeMap::new();
    for clash in clashes {
        if !clash.point.finite(){continue;}
        let key=(clash.model_a.min(clash.model_b),clash.model_a.max(clash.model_b),
            (clash.point.x/cell).floor() as i64,(clash.point.y/cell).floor() as i64,(clash.point.z/cell).floor() as i64);
        groups.entry(key).or_default().push(clash);
    }
    let mut result=Vec::with_capacity(groups.len());
    for ((model_a,model_b,_,_,_),items) in groups {
        let mut sum=Vec3::ZERO;
        let mut pairs=items.iter().map(|c|(c.triangle_a,c.triangle_b)).collect::<Vec<_>>();
        for item in &items{sum=sum+item.point;}
        pairs.sort_unstable();pairs.dedup();
        result.push(ClashCluster{model_a,model_b,representative_point:sum/(items.len() as f64),contact_count:items.len(),triangle_pairs:pairs});
    }
    result
}

/// Aggregate clash statistics for one unordered model pair.
#[derive(Clone,Debug,PartialEq)]
pub struct ClashPairSummary {
    pub model_a:usize,
    pub model_b:usize,
    pub contact_count:usize,
    pub unique_triangle_pair_count:usize,
    pub bounds:Option<Aabb>,
    pub centroid:Vec3,
}
/// Summarizes raw triangle contacts per model pair. Bounds and centroid describe
/// reported contact points only, not the volume of physical interference.
pub fn summarize_clash_pairs(clashes:&[ClashResult])->Vec<ClashPairSummary>{
    use std::collections::BTreeMap;
    let mut groups:BTreeMap<(usize,usize),Vec<&ClashResult>>=BTreeMap::new();
    for clash in clashes {
        if clash.point.finite(){
            groups.entry((clash.model_a.min(clash.model_b),clash.model_a.max(clash.model_b))).or_default().push(clash);
        }
    }
    groups.into_iter().map(|((model_a,model_b),items)|{
        let mut points=Vec::with_capacity(items.len());
        let mut pairs=Vec::with_capacity(items.len());
        let mut sum=Vec3::ZERO;
        for item in &items {
            points.push(item.point);
            sum=sum+item.point;
            pairs.push((item.triangle_a,item.triangle_b));
        }
        pairs.sort_unstable();
        pairs.dedup();
        ClashPairSummary{
            model_a,model_b,contact_count:items.len(),
            unique_triangle_pair_count:pairs.len(),
            bounds:Aabb::from_points(points),
            centroid:sum/(items.len() as f64),
        }
    }).collect()
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum DiffKind { Added,Removed,Modified,Unchanged }
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct ModelDiff { pub kind:DiffKind,pub key:String,pub baseline_index:Option<usize>,pub revision_index:Option<usize> }
fn stable_model_key(m:&ModelGeometry<'_>)->String{
    if !m.hierarchy_keys.is_empty(){m.hierarchy_keys.join("/") }else{m.name.to_string()}
}
fn geometry_equivalent(a:&ModelGeometry<'_>,b:&ModelGeometry<'_>,tol:f64)->bool{
    if a.vertices.len()!=b.vertices.len()||a.indices!=b.indices{return false;}
    a.vertices.iter().zip(b.vertices.iter()).all(|(x,y)|{let dx=x.x-y.x;let dy=x.y-y.y;let dz=x.z-y.z;dx*dx+dy*dy+dz*dz<=tol*tol})
}
/// Geometry-only revision diff. Stable hierarchy keys are preferred; property
/// record comparison can be layered on when importers expose a shared property schema.
pub fn diff_models(baseline:&[ModelGeometry<'_>],revision:&[ModelGeometry<'_>],tolerance:f64)->Vec<ModelDiff>{
    use std::collections::{HashMap,VecDeque};let mut old:HashMap<String,VecDeque<usize>>=HashMap::new();
    for (i,m) in baseline.iter().enumerate(){old.entry(stable_model_key(m)).or_default().push_back(i);}
    let mut result=Vec::new();let mut matched=vec![false;baseline.len()];
    for (ri,m) in revision.iter().enumerate(){let key=stable_model_key(m);
        if let Some(queue)=old.get_mut(&key){if let Some(bi)=queue.pop_front(){matched[bi]=true;let kind=if geometry_equivalent(&baseline[bi],m,tolerance.max(0.0)){DiffKind::Unchanged}else{DiffKind::Modified};result.push(ModelDiff{kind,key,baseline_index:Some(bi),revision_index:Some(ri)});continue;}}
        result.push(ModelDiff{kind:DiffKind::Added,key,baseline_index:None,revision_index:Some(ri)});
    }
    for (bi,m) in baseline.iter().enumerate(){if !matched[bi]{result.push(ModelDiff{kind:DiffKind::Removed,key:stable_model_key(m),baseline_index:Some(bi),revision_index:None});}}
    result
}

#[cfg(test)]
mod compatibility_tests {
    use super::*;
    #[test] fn triangle_bvh_filters_aabb_candidates(){
        let vertices=[
            DVec3::new(0.0,0.0,0.0),DVec3::new(1.0,0.0,0.0),DVec3::new(0.0,1.0,0.0),
            DVec3::new(100.0,100.0,0.0),DVec3::new(101.0,100.0,0.0),DVec3::new(100.0,101.0,0.0),
        ];
        let indices=[0usize,1,2,3,4,5];
        let keys:Vec<String>=Vec::new();
        let model=ModelGeometry{
            name:"bvh-test",hierarchy_keys:&keys,
            bounds:Aabb{min:Vec3::ZERO,max:Vec3::new(101.0,101.0,0.0)},
            vertices:&vertices,indices:&indices,
        };
        let bvh=TriangleBvh::build(&model);
        let query=Aabb{min:Vec3::new(-0.1,-0.1,-0.1),max:Vec3::new(1.1,1.1,0.1)};
        assert_eq!(bvh.query_aabb(query),vec![0]);
    }
    #[test] fn triangle_sat_detects_crossing_triangles(){
        let a=[Vec3::new(-1.0,0.0,0.0),Vec3::new(1.0,0.0,0.0),Vec3::new(0.0,1.0,0.0)];
        let b=[Vec3::new(0.0,0.25,-1.0),Vec3::new(0.0,0.25,1.0),Vec3::new(0.0,1.25,0.0)];
        assert!(triangles_intersect(a,b,1e-8));
    }
    #[test] fn triangle_sat_rejects_separated_coplanar_triangles(){
        let a=[Vec3::ZERO,Vec3::new(1.0,0.0,0.0),Vec3::new(0.0,1.0,0.0)];
        let b=[Vec3::new(2.0,0.0,0.0),Vec3::new(3.0,0.0,0.0),Vec3::new(2.0,1.0,0.0)];
        assert!(!triangles_intersect(a,b,1e-8));
    }
    #[test] fn degenerate_sliver_does_not_false_clash_when_boxes_overlap(){
        // Collinear sliver A crosses the plane of B outside B's area, but their
        // bounding boxes overlap; all SAT axes of A are degenerate and used to be
        // skipped, producing a false clash.
        let a=[Vec3::new(-0.5,1.5,0.0),Vec3::new(1.5,1.5,0.0),Vec3::new(0.5,1.5,0.0)];
        let b=[Vec3::ZERO,Vec3::new(1.0,0.0,0.0),Vec3::new(0.0,1.0,0.0)];
        assert!(!triangles_intersect(a,b,1e-8));
    }
    #[test] fn degenerate_edge_piercing_triangle_still_clashes(){
        // A vertical segment (degenerate triangle) that genuinely pierces B must
        // still be reported.
        let a=[Vec3::new(0.25,0.25,-1.0),Vec3::new(0.25,0.25,1.0),Vec3::new(0.25,0.25,0.0)];
        let b=[Vec3::ZERO,Vec3::new(1.0,0.0,0.0),Vec3::new(0.0,1.0,0.0)];
        assert!(triangles_intersect(a,b,1e-8));
    }
    #[test] fn degenerate_point_within_tolerance_of_huge_triangle_edge(){
        // The boundary band must stay `tol` wide in world units: a point 0.005
        // outside a 100000-long edge with tol=0.01 used to be rejected because
        // the edge threshold was not scaled by the edge length.
        let t=[Vec3::ZERO,Vec3::new(100000.0,0.0,0.0),Vec3::new(0.0,100000.0,0.0)];
        let d=[Vec3::new(0.0,-0.005,0.0),Vec3::new(0.0,-0.005,0.0),Vec3::new(0.0,-0.005,0.0)];
        assert!(triangles_intersect(d,t,0.01));
    }
    #[test] fn tiny_triangle_rejects_point_far_beyond_tolerance(){
        // Conversely, a tiny triangle (edge 1e-5) must not swallow a point 1.0
        // away: the old threshold inflated the band to tol/|edge| = 1000.
        let t=[Vec3::ZERO,Vec3::new(1e-5,0.0,0.0),Vec3::new(0.0,1e-5,0.0)];
        let d=[Vec3::new(1.0,-1.0,0.0),Vec3::new(1.0,-1.0,0.0),Vec3::new(1.0,-1.0,0.0)];
        assert!(!triangles_intersect(d,t,0.01));
    }
    #[test] fn long_segment_pierce_beyond_endpoint_respects_world_tolerance(){
        // A 100-long segment whose plane crossing lands 0.5 past its end
        // (beyond tol=0.01) must miss: the old `u` window of ±tol in parameter
        // space accepted crossings up to tol*|d| = 1.0 past the endpoint.
        let t=[Vec3::ZERO,Vec3::new(1.0,0.0,0.0),Vec3::new(0.0,1.0,0.0)];
        let miss=[Vec3::new(0.25,0.25,-100.5),Vec3::new(0.25,0.25,-0.5),Vec3::new(0.25,0.25,-0.5)];
        assert!(!triangles_intersect(miss,t,0.01));
        // Same shape with the crossing only 0.005 past the end (within tol)
        // must still hit.
        let hit=[Vec3::new(0.25,0.25,-100.005),Vec3::new(0.25,0.25,-0.005),Vec3::new(0.25,0.25,-0.005)];
        assert!(triangles_intersect(hit,t,0.01));
    }
    #[test] fn degenerate_segments_crossing_report_clash(){
        let a=[Vec3::new(-1.0,0.0,0.0),Vec3::new(1.0,0.0,0.0),Vec3::ZERO];
        let b=[Vec3::new(0.0,-1.0,0.0),Vec3::new(0.0,1.0,0.0),Vec3::ZERO];
        assert!(triangles_intersect(a,b,1e-8));
        let c=[Vec3::new(-1.0,5.0,0.0),Vec3::new(1.0,5.0,0.0),Vec3::ZERO];
        assert!(!triangles_intersect(a,c,1e-8));
    }
    #[test] fn coplanar_triangle_contributes_no_contour_segment(){
        // A flat triangle lying exactly in the section plane must not fabricate a
        // farthest-vertex diagonal contour.
        let vertices=[Vec3::ZERO,Vec3::new(4.0,0.0,0.0),Vec3::new(0.0,4.0,0.0)];
        let indices=[0usize,1,2];
        let keys:Vec<String>=Vec::new();
        let model=ModelGeometry{name:"coplanar",hierarchy_keys:&keys,
            bounds:Aabb{min:Vec3::ZERO,max:Vec3::new(4.0,4.0,0.0)},
            vertices:&vertices,indices:&indices};
        let plane=SectionPlane::new(Vec3::new(0.0,0.0,1.0),0.0).unwrap();
        let contours=extract_section_contours(&model,plane,1e-6);
        assert_eq!(contours.segment_count,0);
        assert!(contours.polylines.is_empty());
    }
    #[test] fn section_plane_keeps_the_positive_half_space(){
        let p=SectionPlane::new(Vec3::new(0.0,0.0,2.0),4.0).unwrap();
        assert!((p.signed_distance(Vec3::new(0.0,0.0,3.0))-1.0).abs()<1e-10);
        assert!(clip_polygon_against_plane(&[Vec3::ZERO,Vec3::new(1.0,0.0,0.0),Vec3::new(0.0,1.0,0.0)],p,1e-7).is_empty());
    }
}

#[derive(Clone,Copy,Debug,PartialEq)]
pub struct MeshClearance { pub distance:f64,pub point_a:Vec3,pub point_b:Vec3,pub triangle_a:usize,pub triangle_b:usize }
fn closest_points_segments(p1:Vec3,q1:Vec3,p2:Vec3,q2:Vec3)->(Vec3,Vec3){
    let d1=q1-p1;let d2=q2-p2;let r=p1-p2;let a=d1.dot(d1);let e=d2.dot(d2);let f=d2.dot(r);let (mut s,mut t);
    if a<=1e-20&&e<=1e-20{return(p1,p2);}
    if a<=1e-20{s=0.0;t=(f/e).clamp(0.0,1.0);}
    else{let c=d1.dot(r);if e<=1e-20{t=0.0;s=(-c/a).clamp(0.0,1.0);}else{let b=d1.dot(d2);let denom=a*e-b*b;s=if denom.abs()>1e-20{((b*f-c*e)/denom).clamp(0.0,1.0)}else{0.0};t=(b*s+f)/e;if t<0.0{t=0.0;s=(-c/a).clamp(0.0,1.0);}else if t>1.0{t=1.0;s=((b-c)/a).clamp(0.0,1.0);}}}
    (p1+d1*s,p2+d2*t)
}
fn triangle_closest_pair(a:[Vec3;3],b:[Vec3;3])->(Vec3,Vec3){
    let mut best=(a[0],b[0]);let mut d2=f64::INFINITY;
    for p in a{let q=closest_point_on_triangle(p,b[0],b[1],b[2]);let d=(q-p).length_squared();if d<d2{d2=d;best=(p,q);}}
    for p in b{let q=closest_point_on_triangle(p,a[0],a[1],a[2]);let d=(q-p).length_squared();if d<d2{d2=d;best=(q,p);}}
    for i in 0..3{for j in 0..3{let (p,q)=closest_points_segments(a[i],a[(i+1)%3],b[j],b[(j+1)%3]);let d=(q-p).length_squared();if d<d2{d2=d;best=(p,q);}}}
    best
}
/// Minimum triangle-surface distance between two imported triangle meshes.
/// Returns None when either model contains no valid triangle.
pub fn measure_mesh_to_mesh(a:&ModelGeometry<'_>,b:&ModelGeometry<'_>)->Option<MeshClearance>{
    let bvh=TriangleBvh::build(b);
    measure_mesh_to_mesh_with_index(a,b,&bvh)
}
pub fn measure_mesh_to_mesh_with_index(a:&ModelGeometry<'_>,b:&ModelGeometry<'_>,bvh:&TriangleBvh)->Option<MeshClearance>{
    if bvh.triangle_count()==0{return None;}
    let mut best=f64::INFINITY;let mut result=None;
    for (ia,ta) in a.indices.chunks_exact(3).enumerate(){
        let (Some(a0),Some(a1),Some(a2))=(vertex(a,ta[0]),vertex(a,ta[1]),vertex(a,ta[2]))else{continue;};
        let ba=triangle_bounds(a0,a1,a2);
        let query=if best.is_finite(){
            let margin=Vec3::new(best,best,best);
            Aabb{min:ba.min-margin,max:ba.max+margin}
        }else{Aabb{min:Vec3::new(f64::NEG_INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY),max:Vec3::new(f64::INFINITY,f64::INFINITY,f64::INFINITY)}};
        for ib in bvh.query_aabb(query){
            let base=ib*3;
            let (Some(b0),Some(b1),Some(b2))=(b.indices.get(base).and_then(|i|vertex(b,*i)),b.indices.get(base+1).and_then(|i|vertex(b,*i)),b.indices.get(base+2).and_then(|i|vertex(b,*i)))else{continue;};
            let bb=triangle_bounds(b0,b1,b2);
            let dx=(ba.min.x-bb.max.x).max(bb.min.x-ba.max.x).max(0.0);
            let dy=(ba.min.y-bb.max.y).max(bb.min.y-ba.max.y).max(0.0);
            let dz=(ba.min.z-bb.max.z).max(bb.min.z-ba.max.z).max(0.0);
            if dx*dx+dy*dy+dz*dz>best*best{continue;}
            let (pa,pb)=triangle_closest_pair([a0,a1,a2],[b0,b1,b2]);let d=(pb-pa).length();
            if d<best{best=d;result=Some(MeshClearance{distance:d,point_a:pa,point_b:pb,triangle_a:ia,triangle_b:ib});}
            if best<=1e-12{return result;}
        }
    }result
}
pub fn measure_angle(a:Vec3,b:Vec3)->f64{
    let la=a.length();let lb=b.length();if la<1e-12||lb<1e-12{return 0.0;}
    (a.dot(b)/(la*lb)).clamp(-1.0,1.0).acos().to_degrees()
}


#[cfg(test)]
mod section_and_overlay_tests {
    use super::*;

    #[test]
    fn section_cap_rejects_non_planar_loop() {
        let loop_points=[
            Vec3::new(0.0,0.0,0.0),Vec3::new(1.0,0.0,0.0),
            Vec3::new(1.0,1.0,0.1),Vec3::new(0.0,1.0,0.0),
            Vec3::new(0.0,0.0,0.0),
        ];
        assert_eq!(
            triangulate_section_loop(&loop_points,Vec3::new(0.0,0.0,1.0),1e-6),
            Err(SectionCapError::NonPlanarContour)
        );
    }

    #[test]
    fn robust_segment_intersection_detects_collinear_overlap_and_touch() {
        assert!(segments_intersect_2d((0.0,0.0),(2.0,0.0),(1.0,0.0),(3.0,0.0),1e-12));
        assert!(segments_intersect_2d((0.0,0.0),(1.0,1.0),(1.0,1.0),(2.0,0.0),1e-12));
        assert!(!segments_intersect_2d((0.0,0.0),(1.0,0.0),(2.0,0.0),(3.0,0.0),1e-12));
    }

    #[test]
    fn cap_assembly_aligns_winding_and_preserves_loop_provenance() {
        let clipped=ClippedGeometry::default();
        let cap=SectionCap{
            vertices:vec![Vec3::ZERO,Vec3::new(1.0,0.0,0.0),Vec3::new(0.0,1.0,0.0)],
            indices:vec![0,1,2],source_loop_index:7,normal:Vec3::new(0.0,0.0,1.0),
        };
        let closed=assemble_closed_section_geometry(&clipped,&[Ok(cap)],Vec3::new(0.0,0.0,-1.0));
        assert_eq!(closed.indices,vec![0,2,1]);
        assert_eq!(closed.source_triangles,vec![None]);
        assert_eq!(closed.cap_source_loops,vec![Some(7)]);
    }

    #[test]
    fn detailed_cap_attempts_report_open_chains_with_source_indices() {
        let contours=SectionContours{
            polylines:vec![
                vec![Vec3::ZERO,Vec3::new(1.0,0.0,0.0)],
                vec![
                    Vec3::new(0.0,0.0,0.0),Vec3::new(1.0,0.0,0.0),
                    Vec3::new(1.0,1.0,0.0),Vec3::new(0.0,1.0,0.0),
                    Vec3::new(0.0,0.0,0.0),
                ],
            ],
            segment_count:5,
            diagnostics:SectionContourDiagnostics::default(),
        };
        let attempts=triangulate_section_caps_detailed(&contours,Vec3::new(0.0,0.0,1.0),1e-7);
        assert_eq!(attempts.len(),2);
        assert_eq!(attempts[0].source_loop_index,0);
        assert_eq!(attempts[0].result,Err(SectionCapError::OpenContour));
        assert_eq!(attempts[1].source_loop_index,1);
        assert!(attempts[1].result.is_ok());
    }

    #[test]
    fn clash_marker_keeps_face_ids() {
        let detail=ClashContactDetail{
            model_a:2,model_b:5,triangle_a:11,triangle_b:19,
            point:Vec3::new(1.0,2.0,3.0),
            normal_a:Vec3::new(0.0,0.0,1.0),normal_b:Vec3::new(0.0,0.0,-1.0),
            normal_alignment:-1.0,bisector_normal:Vec3::new(0.0,0.0,1.0),
        };
        let lines=build_clash_marker_lines(&[detail],0.25,true);
        assert_eq!(lines.len(),4);
        assert!(lines.iter().all(|line|line.model_a==2&&line.model_b==5&&line.triangle_a==11&&line.triangle_b==19));
    }
}
