//! Navisworks-style clash test modes and rule filtering.
use std::collections::{BTreeMap, BTreeSet};
use crate::{detect_hard_clashes, measure_mesh_to_mesh, Aabb, ClashResult, ModelGeometry, Vec3};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClashTestType { #[default] Hard, Clearance, Duplicates, Conservative }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClashElementMetadata {
    pub model_name: Option<String>,
    /// Normalized discipline inferred or supplied by the source importer.
    pub discipline: Option<String>,
    pub ifc_guid: Option<String>,
    pub layer: Option<String>,
    pub group_key: Option<String>,
    /// Stable source element identity shared by mesh fragments of one element.
    pub element_key: Option<String>,
    pub properties: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClashRule {
    IgnoreSameLayer,
    IgnoreSameGroup,
    IgnoreSameModel,
    IgnoreMinPenetration { threshold: f64 },
    IgnorePropertyEquals { name: String, value: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClashOptions {
    pub test_type: ClashTestType,
    pub tolerance: f64,
    pub rules: Vec<ClashRule>,
    /// Optional model-index selection for side A. `None` means all models.
    pub selection_a: Option<BTreeSet<usize>>,
    /// Optional model-index selection for side B. `None` means all models.
    pub selection_b: Option<BTreeSet<usize>>,
}
impl Default for ClashOptions {
    fn default() -> Self { Self { test_type: ClashTestType::Hard, tolerance: 0.001, rules: Vec::new(), selection_a: None, selection_b: None } }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClashPairResult {
    pub model_a: usize, pub model_b: usize,
    pub triangle_a: Option<usize>, pub triangle_b: Option<usize>,
    pub point: Vec3, pub distance: f64, pub test_type: ClashTestType,
}

fn model_bounds(m: &ModelGeometry<'_>) -> Option<Aabb> {
    Aabb::from_model(m).or_else(|| Aabb::from_points(m.vertices.iter().map(|p| Vec3::new(p.x,p.y,p.z))))
}
fn bounds_distance(a:Aabb,b:Aabb)->f64 {
    let dx=(a.min.x-b.max.x).max(b.min.x-a.max.x).max(0.0);
    let dy=(a.min.y-b.max.y).max(b.min.y-a.max.y).max(0.0);
    let dz=(a.min.z-b.max.z).max(b.min.z-a.max.z).max(0.0);
    (dx*dx+dy*dy+dz*dz).sqrt()
}
fn duplicate_geometry(a:&ModelGeometry<'_>,b:&ModelGeometry<'_>,tol:f64)->bool {
    if a.indices.len()!=b.indices.len() || a.vertices.len()!=b.vertices.len(){return false;}
    let tolerance_squared=tol.max(0.0).powi(2);
    if a.vertices.iter().zip(b.vertices).any(|(x,y)|{
        let dx=x.x-y.x;let dy=x.y-y.y;let dz=x.z-y.z;
        !(dx*dx+dy*dy+dz*dz<=tolerance_squared)
    }) { return false; }
    a.indices==b.indices
}
fn ignored(rule:&ClashRule,a:usize,b:usize,d:f64,meta:&[ClashElementMetadata])->bool{
    let ma=meta.get(a);let mb=meta.get(b);
    match rule{
        ClashRule::IgnoreSameLayer=>ma.and_then(|m|m.layer.as_ref()).zip(mb.and_then(|m|m.layer.as_ref())).is_some_and(|(x,y)|x.eq_ignore_ascii_case(y)),
        ClashRule::IgnoreSameGroup=>ma.and_then(|m|m.group_key.as_ref()).zip(mb.and_then(|m|m.group_key.as_ref())).is_some_and(|(x,y)|x==y),
        ClashRule::IgnoreSameModel=>ma.and_then(|m|m.model_name.as_ref()).zip(mb.and_then(|m|m.model_name.as_ref())).is_some_and(|(x,y)|x.eq_ignore_ascii_case(y)),
        ClashRule::IgnoreMinPenetration{threshold}=>d.abs()<threshold.max(0.0),
        ClashRule::IgnorePropertyEquals{name,value}=>{
            let get=|m:Option<&ClashElementMetadata>|m.and_then(|x|x.properties.iter().find(|(k,_)|k.eq_ignore_ascii_case(name)).map(|(_,v)|v.clone()));
            match value {
                Some(expected)=>get(ma).is_some_and(|v|v.eq_ignore_ascii_case(expected))&&get(mb).is_some_and(|v|v.eq_ignore_ascii_case(expected)),
                None=>get(ma).is_some()&&get(mb).is_some(),
            }
        }
    }
}

/// Detect hard intersections, clearance violations, duplicate meshes or conservative
/// bounding-box overlaps. Metadata is parallel to the model slice and enables rules.
pub fn detect_clashes(models:&[ModelGeometry<'_>],metadata:&[ClashElementMetadata],options:&ClashOptions)->Vec<ClashPairResult>{
    let tol=options.tolerance.max(0.0);let mut out=Vec::new();
    if options.test_type==ClashTestType::Hard{
        // Navisworks Hard semantics: detect actual triangle intersections first;
        // tolerance is a minimum penetration threshold, not a geometric gap allowance.
        // Zero-depth/touching contacts are retained even when tolerance is positive.
        out.extend(detect_hard_clashes(models,0.0).into_iter().filter_map(|c:ClashResult|{
            let penetration=match (model_bounds(&models[c.model_a]),model_bounds(&models[c.model_b])) {
                (Some(a),Some(b)) if a.intersects(b) => {
                    let x=(a.max.x.min(b.max.x)-a.min.x.max(b.min.x)).max(0.0);
                    let y=(a.max.y.min(b.max.y)-a.min.y.max(b.min.y)).max(0.0);
                    let z=(a.max.z.min(b.max.z)-a.min.z.max(b.min.z)).max(0.0);
                    x.min(y).min(z)
                }, _=>0.0
            };
            if penetration > 0.0 && penetration < tol { return None; }
            Some(ClashPairResult{model_a:c.model_a,model_b:c.model_b,triangle_a:Some(c.triangle_a),triangle_b:Some(c.triangle_b),point:c.point,distance:-penetration,test_type:ClashTestType::Hard})
        }));
    }else{
        let bounds:Vec<_>=models.iter().map(model_bounds).collect();
        for a in 0..models.len(){let Some(ba)=bounds[a]else{continue;};for b in a+1..models.len(){let Some(bb)=bounds[b]else{continue;};
            let gap=bounds_distance(ba,bb);
            let candidate=match options.test_type{
                ClashTestType::Conservative=>if ba.intersects(bb){
                    let overlap=Vec3::new((ba.max.x.min(bb.max.x)-ba.min.x.max(bb.min.x)).max(0.0),(ba.max.y.min(bb.max.y)-ba.min.y.max(bb.min.y)).max(0.0),(ba.max.z.min(bb.max.z)-ba.min.z.max(bb.min.z)).max(0.0));
                    let min=Vec3::new(ba.min.x.max(bb.min.x),ba.min.y.max(bb.min.y),ba.min.z.max(bb.min.z));
                    let max=Vec3::new(ba.max.x.min(bb.max.x),ba.max.y.min(bb.max.y),ba.max.z.min(bb.max.z));
                    Some(((min+max)*0.5,-overlap.x.min(overlap.y).min(overlap.z),None,None))
                }else{None},
                ClashTestType::Clearance=>if gap>tol{None}else{measure_mesh_to_mesh(&models[a],&models[b]).filter(|m|m.distance<=tol).map(|m|((m.point_a+m.point_b)*0.5,m.distance,Some(m.triangle_a),Some(m.triangle_b)))},
                ClashTestType::Duplicates=>if duplicate_geometry(&models[a],&models[b],tol){Some(((ba.center()+bb.center())*0.5,0.0,None,None))}else{None},
                ClashTestType::Hard=>None,
            };
            if let Some((point,distance,ta,tb))=candidate{out.push(ClashPairResult{model_a:a,model_b:b,triangle_a:ta,triangle_b:tb,point,distance,test_type:options.test_type});}
        }}
    }
    out.into_iter().filter(|c| {
        let same_element = metadata.get(c.model_a).and_then(|m| m.element_key.as_ref())
            .zip(metadata.get(c.model_b).and_then(|m| m.element_key.as_ref()))
            .is_some_and(|(a,b)| !a.is_empty() && a == b);
        if same_element { return false; }
        let in_a = options.selection_a.as_ref().is_none_or(|set| set.contains(&c.model_a));
        let in_b = options.selection_b.as_ref().is_none_or(|set| set.contains(&c.model_b));
        let reverse_a = options.selection_a.as_ref().is_none_or(|set| set.contains(&c.model_b));
        let reverse_b = options.selection_b.as_ref().is_none_or(|set| set.contains(&c.model_a));
        (in_a && in_b || reverse_a && reverse_b)
            && !options.rules.iter().any(|r| ignored(r, c.model_a, c.model_b, c.distance, metadata))
    }).collect()
}

#[cfg(test)]
mod tests{
 use super::*;use cadrum::{DVec3,Mesh};
 fn make<'a>(name:&'a str,mesh:&'a Mesh)->ModelGeometry<'a>{
  let bounds=Aabb::from_points(mesh.vertices.iter().map(|p|Vec3::new(p.x,p.y,p.z))).unwrap_or(Aabb::empty());
  ModelGeometry{name,hierarchy_keys:&[],bounds,vertices:&mesh.vertices,indices:&mesh.indices}
 }
 fn tri(x:f64)->Mesh{Mesh{vertices:vec![DVec3::new(x,0.,0.),DVec3::new(x+1.,0.,0.),DVec3::new(x,1.,0.)],normals:Vec::new(),indices:vec![0,1,2],face_ids:Vec::new(),colormap:std::collections::HashMap::new(),edges:Vec::new()}}
 fn box_mesh(x0:f64,x1:f64)->Mesh{
  let vertices=vec![
   DVec3::new(x0,0.,0.),DVec3::new(x1,0.,0.),DVec3::new(x1,1.,0.),DVec3::new(x0,1.,0.),
   DVec3::new(x0,0.,1.),DVec3::new(x1,0.,1.),DVec3::new(x1,1.,1.),DVec3::new(x0,1.,1.),
  ];
  let indices=vec![
   0,2,1,0,3,2, 4,5,6,4,6,7,
   0,1,5,0,5,4, 1,2,6,1,6,5,
   2,3,7,2,7,6, 3,0,4,3,4,7,
  ];
  Mesh{vertices,normals:Vec::new(),indices,face_ids:Vec::new(),colormap:std::collections::HashMap::new(),edges:Vec::new()}
 }
 #[test]fn selection_sets_limit_pairs_to_cross_selection(){
  let a=tri(0.);let b=tri(0.2);let c=tri(0.4);
  let ms=[make("a",&a),make("b",&b),make("c",&c)];
  let mut side_a=BTreeSet::new();side_a.insert(0);
  let mut side_b=BTreeSet::new();side_b.insert(2);
  let opts=ClashOptions{test_type:ClashTestType.Conservative,selection_a:Some(side_a),selection_b:Some(side_b),..Default::default()};
  let results=detect_clashes(&ms,&[],&opts);
  assert_eq!(results.len(),1);
  assert_eq!((results[0].model_a,results[0].model_b),(0,2));
 }
 #[test]fn selection_sets_accept_reverse_model_order(){
  let a=tri(0.);let b=tri(0.2);let ms=[make("a",&a),make("b",&b)];
  let mut side_a=BTreeSet::new();side_a.insert(1);
  let mut side_b=BTreeSet::new();side_b.insert(0);
  let opts=ClashOptions{test_type:ClashTestType.Conservative,selection_a:Some(side_a),selection_b:Some(side_b),..Default::default()};
  assert_eq!(detect_clashes(&ms,&[],&opts).len(),1);
 }
 #[test]fn hard_tolerance_is_minimum_penetration_not_gap_allowance(){
  let a=box_mesh(0.,1.);let b=box_mesh(0.99,1.99);let ms=[make("a",&a),make("b",&b)];
  let filtered=ClashOptions{test_type:ClashTestType::Hard,tolerance:0.02,..Default::default()};
  assert!(detect_clashes(&ms,&[],&filtered).is_empty());
  let retained=ClashOptions{test_type:ClashTestType::Hard,tolerance:0.005,..Default::default()};
  assert!(!detect_clashes(&ms,&[],&retained).is_empty());
 }
 #[test]fn hard_tolerance_does_not_report_nearby_separated_meshes(){
  let a=box_mesh(0.,1.);let b=box_mesh(1.0001,2.0001);let ms=[make("a",&a),make("b",&b)];
  let opts=ClashOptions{test_type:ClashTestType::Hard,tolerance:1.0,..Default::default()};
  assert!(detect_clashes(&ms,&[],&opts).is_empty());
 }
 #[test]fn hard_keeps_zero_depth_touching_contact_with_positive_tolerance(){
  let a=box_mesh(0.,1.);let b=box_mesh(1.,2.);let ms=[make("a",&a),make("b",&b)];
  let opts=ClashOptions{test_type:ClashTestType::Hard,tolerance:0.5,..Default::default()};
  assert!(!detect_clashes(&ms,&[],&opts).is_empty());
 }
 #[test]fn fragments_of_the_same_source_element_are_not_reported_as_a_clash(){
  let a=box_mesh(0.,1.);let b=box_mesh(0.5,1.5);let ms=[make("fragment-a",&a),make("fragment-b",&b)];
  let meta=[
   ClashElementMetadata{element_key:Some("element-42".into()),..Default::default()},
   ClashElementMetadata{element_key:Some("element-42".into()),..Default::default()},
  ];
  assert!(detect_clashes(&ms,&meta,&ClashOptions::default()).is_empty());
 }
 #[test]fn conservative_detects_box_overlap(){let a=tri(0.);let b=tri(0.2);let ms=[make("a",&a),make("b",&b)];let r=detect_clashes(&ms,&[],&ClashOptions{test_type:ClashTestType::Conservative,..Default::default()});assert_eq!(r.len(),1);}
 #[test]fn clearance_detects_near_meshes(){let a=tri(0.);let b=tri(0.);let ms=[make("a",&a),make("b",&b)];let r=detect_clashes(&ms,&[],&ClashOptions{test_type:ClashTestType::Clearance,tolerance:0.01,..Default::default()});assert_eq!(r.len(),1);}
 #[test]fn duplicate_requires_same_vertex_topology(){let a=tri(0.);let b=tri(0.);let ms=[make("a",&a),make("b",&b)];let r=detect_clashes(&ms,&[],&ClashOptions{test_type:ClashTestType::Duplicates,..Default::default()});assert_eq!(r.len(),1);}
 #[test]fn min_penetration_rule_filters_zero_depth_contacts_but_zero_threshold_keeps_them(){
  let a=tri(0.);let b=tri(0.2);let ms=[make("a",&a),make("b",&b)];
  let filtered=ClashOptions{test_type:ClashTestType::Hard,tolerance:0.0,rules:vec![ClashRule::IgnoreMinPenetration{threshold:0.1}]};
  assert!(detect_clashes(&ms,&[],&filtered).is_empty());
  let kept=ClashOptions{test_type:ClashTestType::Hard,tolerance:0.0,rules:vec![ClashRule::IgnoreMinPenetration{threshold:0.0}]};
  assert!(!detect_clashes(&ms,&[],&kept).is_empty());
 }

}
