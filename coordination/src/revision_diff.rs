//! Property- and transform-aware model revision comparison.
use crate::{DiffKind, ModelGeometry, Vec3};
use std::collections::{BTreeMap, HashMap, VecDeque};

#[derive(Clone,Debug,Default,PartialEq)]
pub struct RevisionElementMetadata {
    /// Stable source identity from the importer/IR; preferred over display names.
    pub element_key:String,
    pub model_identity:Option<String>,
    pub class_name:Option<String>,
    /// Column-major 4x4 world transform. Translation occupies indices 12..14.
    pub transform:[f64;16],
    pub properties:BTreeMap<String,String>,
}
#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub struct PropertyChange { pub name:String,pub old_value:Option<String>,pub new_value:Option<String>,pub kind:PropertyChangeKind }
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub enum PropertyChangeKind { Added,Removed,#[default] Modified }
#[derive(Clone,Debug,PartialEq)]
pub struct RevisionDiffOptions { pub geometric_tolerance:f64,pub transform_tolerance:f64,pub compare_properties:bool,pub compare_transforms:bool,pub name_filter:Option<String> }
impl Default for RevisionDiffOptions { fn default()->Self{Self{geometric_tolerance:0.005,transform_tolerance:1e-6,compare_properties:true,compare_transforms:true,name_filter:None}} }
#[derive(Clone,Debug,PartialEq)]
pub struct RevisionDiffItem {
 pub key:String,pub name:String,pub class_name:Option<String>,pub kind:DiffKind,
 pub baseline_index:Option<usize>,pub revision_index:Option<usize>,
 pub geometry_changed:bool,pub transform_changed:bool,pub translation_delta:Vec3,
 pub property_changes:Vec<PropertyChange>,
}
#[derive(Clone,Debug,Default,PartialEq)]
pub struct RevisionDiffReport { pub baseline_name:String,pub revision_name:String,pub items:Vec<RevisionDiffItem> }
impl RevisionDiffReport {
 pub fn added(&self)->usize{self.items.iter().filter(|x|x.kind==DiffKind::Added).count()}
 pub fn removed(&self)->usize{self.items.iter().filter(|x|x.kind==DiffKind::Removed).count()}
 pub fn modified(&self)->usize{self.items.iter().filter(|x|x.kind==DiffKind::Modified).count()}
 pub fn unchanged(&self)->usize{self.items.iter().filter(|x|x.kind==DiffKind::Unchanged).count()}
 pub fn export_bcf21(&self,baseline:&[ModelGeometry<'_>],revision:&[ModelGeometry<'_>])->Result<Vec<u8>,String>{
  self.export_bcf21_with_metadata(baseline,&[],revision,&[])
 }
 pub fn export_bcf21_with_metadata(&self,baseline:&[ModelGeometry<'_>],baseline_meta:&[RevisionElementMetadata],revision:&[ModelGeometry<'_>],revision_meta:&[RevisionElementMetadata])->Result<Vec<u8>,String>{
  let mut topics=Vec::new();
  for item in self.items.iter().filter(|x|x.kind!=DiffKind::Unchanged){
   let model=item.revision_index.and_then(|i|revision.get(i)).or_else(||item.baseline_index.and_then(|i|baseline.get(i)));
   let p=model.and_then(|m|m.bounds.valid().then_some(m.bounds.center())).unwrap_or(Vec3::ZERO);
   let details=item.property_changes.iter().map(|x|format!("{}: {:?} -> {:?}",x.name,x.old_value,x.new_value)).collect::<Vec<_>>().join("; ");
   let description=format!("Revision change: {:?}. Element: {}. Geometry changed: {}. Transform changed: {}. Translation delta: ({:.6}, {:.6}, {:.6}). {}",item.kind,item.key,item.geometry_changed,item.transform_changed,item.translation_delta.x,item.translation_delta.y,item.translation_delta.z,details);
   let mut topic=crate::bcf::BcfTopic::issue(format!("{:?}: {}",item.kind,item.name),description);
   let metadata=item.revision_index.and_then(|i|revision_meta.get(i)).or_else(||item.baseline_index.and_then(|i|baseline_meta.get(i)));
   if let Some(guid)=metadata.and_then(|m|m.properties.iter().find(|(k,_)|k.eq_ignore_ascii_case("IfcGuid")||k.eq_ignore_ascii_case("GlobalId")).map(|(_,v)|v)).filter(|v|!v.trim().is_empty()){topic.components.push(crate::bcf::BcfComponent{ifc_guid:guid.clone(),originating_system:Some("MYcad".into()),authoring_tool_id:None,color:Some(match item.kind{DiffKind::Added=>[34,197,94],DiffKind::Removed=>[225,29,72],DiffKind::Modified=>[245,158,11],DiffKind::Unchanged=>[148,163,184]})});}
   topic.camera=crate::bcf::BcfCamera{viewpoint:[p.x+5.,p.y+5.,p.z+5.],direction:[-1.,-1.,-1.],up:[0.,0.,1.],field_of_view:60.,aspect_ratio:1.7777778,metres_per_unit:0.001,orthographic:false,view_to_world_scale:10.};
   topics.push(topic);
  }
  crate::bcf::export_bcf21(&topics,&format!("{} -> {}",self.baseline_name,self.revision_name))
 }
 pub fn to_json(&self)->String{
  let items:Vec<_>=self.items.iter().map(|i|serde_json::json!({"key":i.key,"name":i.name,"className":i.class_name,"kind":format!("{:?}",i.kind),"baselineIndex":i.baseline_index,"revisionIndex":i.revision_index,"geometryChanged":i.geometry_changed,"transformChanged":i.transform_changed,"translationDelta":[i.translation_delta.x,i.translation_delta.y,i.translation_delta.z],"propertyChanges":i.property_changes.iter().map(|p|serde_json::json!({"name":p.name,"oldValue":p.old_value,"newValue":p.new_value,"kind":format!("{:?}",p.kind)})).collect::<Vec<_>>()})).collect();
  serde_json::json!({"baseline":self.baseline_name,"revision":self.revision_name,"summary":{"added":self.added(),"removed":self.removed(),"modified":self.modified(),"unchanged":self.unchanged()},"items":items}).to_string()
 }
}
fn stable_key(m:&ModelGeometry<'_>,meta:Option<&RevisionElementMetadata>)->String{
 meta.map(|x|x.element_key.trim()).filter(|x|!x.is_empty()).map(str::to_string).unwrap_or_else(||if m.hierarchy_keys.is_empty(){m.name.to_string()}else{m.hierarchy_keys.join("/")})
}
fn passes_filter(model:&ModelGeometry<'_>,meta:Option<&RevisionElementMetadata>,filter:Option<&str>)->bool{
 let Some(filter)=filter.filter(|s|!s.trim().is_empty())else{return true;};
 model.name.to_lowercase().contains(&filter.to_lowercase())||meta.and_then(|m|m.class_name.as_ref()).is_some_and(|s|s.to_lowercase().contains(&filter.to_lowercase()))
}
fn geometry_changed(a:&ModelGeometry<'_>,b:&ModelGeometry<'_>,tol:f64)->bool{
 if a.vertices.len()!=b.vertices.len()||a.indices!=b.indices{return true;}
 let t=tol.max(0.0);a.vertices.iter().zip(b.vertices).any(|(x,y)|{let dx=x.x-y.x;let dy=x.y-y.y;let dz=x.z-y.z;dx*dx+dy*dy+dz*dz>t*t})
}
fn compare_properties(a:Option<&RevisionElementMetadata>,b:Option<&RevisionElementMetadata>)->Vec<PropertyChange>{
 let mut old=BTreeMap::new();let mut new=BTreeMap::new();
 if let Some(meta)=a{for(name,value)in &meta.properties{old.insert(name.to_ascii_lowercase(),(name.clone(),value.clone()));}}
 if let Some(meta)=b{for(name,value)in &meta.properties{new.insert(name.to_ascii_lowercase(),(name.clone(),value.clone()));}}
 let names:std::collections::BTreeSet<_>=old.keys().chain(new.keys()).cloned().collect();
 names.into_iter().filter_map(|key|{
  let before=old.get(&key);let after=new.get(&key);
  let old_value=before.map(|x|x.1.clone());let new_value=after.map(|x|x.1.clone());
  if old_value==new_value{return None;}
  let name=after.map(|x|x.0.clone()).or_else(||before.map(|x|x.0.clone())).unwrap_or(key);
  let kind=match(&old_value,&new_value){(None,Some(_))=>PropertyChangeKind::Added,(Some(_),None)=>PropertyChangeKind::Removed,_=>PropertyChangeKind::Modified};
  Some(PropertyChange{name,old_value,new_value,kind})
 }).collect()
}
fn compare_transform(a:Option<&RevisionElementMetadata>,b:Option<&RevisionElementMetadata>,tol:f64)->(bool,Vec3){
 let (Some(a),Some(b))=(a,b)else{return(false,Vec3::ZERO);};
 let changed=a.transform.iter().zip(b.transform.iter()).any(|(x,y)|!x.is_finite()||!y.is_finite()||(x-y).abs()>tol.max(0.0));
 let d=Vec3::new(b.transform[12]-a.transform[12],b.transform[13]-a.transform[13],b.transform[14]-a.transform[14]);
 (changed,d)
}
/// Compare imported meshes using stable element identities, geometric tolerance,
/// node transforms and property records. Metadata arrays are parallel to model arrays.
pub fn diff_models_with_metadata(
 baseline:&[ModelGeometry<'_>],baseline_meta:&[RevisionElementMetadata],
 revision:&[ModelGeometry<'_>],revision_meta:&[RevisionElementMetadata],
 options:&RevisionDiffOptions,baseline_name:impl Into<String>,revision_name:impl Into<String>
)->RevisionDiffReport{
 let mut old:HashMap<String,VecDeque<usize>>=HashMap::new();
 for(i,m)in baseline.iter().enumerate(){old.entry(stable_key(m,baseline_meta.get(i))).or_default().push_back(i);}
 let mut report=RevisionDiffReport{baseline_name:baseline_name.into(),revision_name:revision_name.into(),items:Vec::new()};
 let mut matched=vec![false;baseline.len()];
 for(ri,m)in revision.iter().enumerate(){let meta=revision_meta.get(ri);
  if !passes_filter(m,meta,options.name_filter.as_deref()){continue;}
  let key=stable_key(m,meta);
  let matched_index=old.get_mut(&key).and_then(|queue|{
   let wanted=meta.and_then(|x|x.model_identity.as_deref()).unwrap_or("");
   if !wanted.is_empty(){
    let count=queue.len();let mut selected=None;
    for _ in 0..count{let index=queue.pop_front()?;let candidate=baseline_meta.get(index).and_then(|x|x.model_identity.as_deref()).unwrap_or("");
     if selected.is_none()&&candidate.eq_ignore_ascii_case(wanted){selected=Some(index);}else{queue.push_back(index);}
    }
    selected.or_else(||queue.pop_front())
   }else{queue.pop_front()}
  });
  if let Some(bi)=matched_index{matched[bi]=true;
   let geom=geometry_changed(&baseline[bi],m,options.geometric_tolerance);
   let props=if options.compare_properties{compare_properties(baseline_meta.get(bi),revision_meta.get(ri))}else{Vec::new()};
   let (transform,delta)=if options.compare_transforms{compare_transform(baseline_meta.get(bi),revision_meta.get(ri),options.transform_tolerance)}else{(false,Vec3::ZERO)};
   let changed=geom||transform||!props.is_empty();
   report.items.push(RevisionDiffItem{key,name:m.name.to_string(),class_name:revision_meta.get(ri).and_then(|x|x.class_name.clone()).or_else(||baseline_meta.get(bi).and_then(|x|x.class_name.clone())),kind:if changed{DiffKind::Modified}else{DiffKind::Unchanged},baseline_index:Some(bi),revision_index:Some(ri),geometry_changed:geom,transform_changed:transform,translation_delta:delta,property_changes:props});continue;
  }
  report.items.push(RevisionDiffItem{key,name:m.name.to_string(),class_name:revision_meta.get(ri).and_then(|x|x.class_name.clone()),kind:DiffKind::Added,baseline_index:None,revision_index:Some(ri),geometry_changed:false,transform_changed:false,translation_delta:Vec3::ZERO,property_changes:Vec::new()});
 }
 for(bi,m)in baseline.iter().enumerate(){if !matched[bi]&&passes_filter(m,baseline_meta.get(bi),options.name_filter.as_deref()){report.items.push(RevisionDiffItem{key:stable_key(m,baseline_meta.get(bi)),name:m.name.to_string(),class_name:baseline_meta.get(bi).and_then(|x|x.class_name.clone()),kind:DiffKind::Removed,baseline_index:Some(bi),revision_index:None,geometry_changed:false,transform_changed:false,translation_delta:Vec3::ZERO,property_changes:Vec::new()});}}
 report
}
#[cfg(test)]
mod tests{
 use super::*;use cadrum::{DVec3,Mesh};
 fn make<'a>(name:&'a str,keys:&'a[String],mesh:&'a Mesh)->ModelGeometry<'a>{let bounds=crate::Aabb::from_points(mesh.vertices.iter().map(|p|Vec3::new(p.x,p.y,p.z))).unwrap();ModelGeometry{name,hierarchy_keys:keys,bounds,vertices:&mesh.vertices,indices:&mesh.indices}}
 #[test]fn detects_property_and_transform_changes(){let keys=vec!["element-1".into()];let mesh=Mesh{vertices:vec![DVec3::new(0.,0.,0.),DVec3::new(1.,0.,0.),DVec3::new(0.,1.,0.)],normals:Vec::new(),indices:vec![0,1,2],face_ids:Vec::new(),colormap:std::collections::HashMap::new(),edges:Vec::new()};let a=make("Beam",&keys,&mesh);let b=make("Beam",&keys,&mesh);
  let mut old=RevisionElementMetadata{element_key:"global-1".into(),..Default::default()};old.properties.insert("Grade".into(),"A".into());
  let mut new=old.clone();new.properties.insert("Grade".into(),"B".into());new.transform[12]=2.;
  let r=diff_models_with_metadata(&[a],&[old],&[b],&[new],&RevisionDiffOptions::default(),"old","new");
  assert_eq!(r.modified(),1);assert!(r.items[0].transform_changed);assert_eq!(r.items[0].property_changes.len(),1);assert_eq!(r.items[0].translation_delta.x,2.);
 }
}
