//! Multi-discipline clash matrix, result grouping and portable reports.
use crate::{bcf::{export_bcf21, BcfCamera, BcfComponent, BcfTopic}, clash::{detect_clashes, ClashElementMetadata, ClashOptions, ClashPairResult, ClashTestType}, ModelGeometry, Vec3};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClashDiscipline { pub name:String, pub model_name_contains:Option<String>, pub hierarchy_contains:Option<String>, pub discipline_contains:Option<String> }
impl ClashDiscipline {
 pub fn matches(&self,model:&ModelGeometry<'_>,meta:Option<&ClashElementMetadata>)->bool{
  let name=meta.and_then(|m|m.model_name.as_deref()).unwrap_or(model.name);
  if self.model_name_contains.as_ref().is_some_and(|q|!name.to_ascii_lowercase().contains(&q.to_ascii_lowercase())){return false;}
  if let Some(q)=&self.discipline_contains {
   let discipline=meta.and_then(|m|m.discipline.as_deref()).unwrap_or("");
   if !discipline.to_ascii_lowercase().contains(&q.to_ascii_lowercase()){return false;}
  }
  if let Some(q)=&self.hierarchy_contains{if !model.hierarchy_keys.iter().any(|k|k.to_ascii_lowercase().contains(&q.to_ascii_lowercase())){return false;}}
  true
 }
}
#[derive(Clone,Debug,PartialEq)]
pub struct ClashMatrixCell{pub discipline_a:String,pub discipline_b:String,pub test_type:ClashTestType,pub tolerance:f64,pub enabled:bool,pub results:Vec<ClashPairResult>}
impl ClashMatrixCell{pub fn new(a:impl Into<String>,b:impl Into<String>,test_type:ClashTestType,tolerance:f64)->Self{Self{discipline_a:a.into(),discipline_b:b.into(),test_type,tolerance,enabled:true,results:Vec::new()}}}
#[derive(Clone,Debug,Default,PartialEq)]
pub struct ClashMatrix{pub name:String,pub disciplines:Vec<ClashDiscipline>,pub cells:Vec<ClashMatrixCell>,pub global_rules:Vec<crate::clash::ClashRule>}
impl ClashMatrix{
 pub fn new(name:impl Into<String>)->Self{Self{name:name.into(),..Default::default()}}
 pub fn add_discipline(&mut self,d:ClashDiscipline){self.disciplines.push(d);}
 pub fn populate_standard(&mut self,tolerance:f64,test_type:ClashTestType,include_self:bool){
  self.cells.clear();for i in 0..self.disciplines.len(){for j in (if include_self{i}else{i+1})..self.disciplines.len(){self.cells.push(ClashMatrixCell::new(self.disciplines[i].name.clone(),self.disciplines[j].name.clone(),test_type,tolerance));}}
 }
 /// Execute each enabled discipline pair. Model indices in results refer to the original input slice.
 pub fn execute(&mut self,models:&[ModelGeometry<'_>],metadata:&[ClashElementMetadata]){
  for cell in &mut self.cells{cell.results.clear();if !cell.enabled{continue;}
   let Some(a)=self.disciplines.iter().find(|d|d.name==cell.discipline_a)else{continue;};
   let Some(b)=self.disciplines.iter().find(|d|d.name==cell.discipline_b)else{continue;};
   let ia:Vec<usize>=(0..models.len()).filter(|&i|a.matches(&models[i],metadata.get(i))).collect();
   let ib:Vec<usize>=(0..models.len()).filter(|&i|b.matches(&models[i],metadata.get(i))).collect();
   if ia.is_empty()||ib.is_empty(){continue;}
   let mut original=ia.clone();original.extend(ib.iter().copied());
   let local:Vec<ModelGeometry<'_>>=original.iter().map(|&i|models[i]).collect();
   let local_meta:Vec<ClashElementMetadata>=original.iter().map(|&i|metadata.get(i).cloned().unwrap_or_default()).collect();
   let opts=ClashOptions{test_type:cell.test_type,tolerance:cell.tolerance,rules:self.global_rules.clone(),selection_a:None,selection_b:None};let split=ia.len();
   cell.results=detect_clashes(&local,&local_meta,&opts).into_iter().filter_map(|mut r|{
    let (x,y,swapped)=if r.model_a<split&&r.model_b>=split{(r.model_a,r.model_b,false)}else if r.model_b<split&&r.model_a>=split{(r.model_b,r.model_a,true)}else{return None;};
    let mut oa=original[x];let mut ob=original[y];if oa==ob{return None;}if swapped{std::mem::swap(&mut r.triangle_a,&mut r.triangle_b);}
    if oa>ob{std::mem::swap(&mut oa,&mut ob);std::mem::swap(&mut r.triangle_a,&mut r.triangle_b);}
    r.model_a=oa;r.model_b=ob;Some(r)
   }).collect();
   let mut unique=BTreeSet::new();
   cell.results.retain(|r|unique.insert((r.model_a,r.model_b,r.triangle_a,r.triangle_b)));
  }
 }
 pub fn total_clashes(&self)->usize{self.cells.iter().map(|c|c.results.len()).sum()}
 pub fn to_json(&self,models:&[ModelGeometry<'_>])->String{
  let cells:Vec<_>=self.cells.iter().map(|c|serde_json::json!({"disciplineA":c.discipline_a,"disciplineB":c.discipline_b,"testType":format!("{:?}",c.test_type),"tolerance":c.tolerance,"enabled":c.enabled,"count":c.results.len(),"results":c.results.iter().map(|r|serde_json::json!({"modelA":models.get(r.model_a).map(|m|m.name).unwrap_or(""),"modelB":models.get(r.model_b).map(|m|m.name).unwrap_or(""),"modelAIndex":r.model_a,"modelBIndex":r.model_b,"triangleA":r.triangle_a,"triangleB":r.triangle_b,"point":[r.point.x,r.point.y,r.point.z],"distance":r.distance})).collect::<Vec<_>>()})).collect();
  serde_json::json!({"name":self.name,"totalClashes":self.total_clashes(),"disciplines":self.disciplines.iter().map(|d|&d.name).collect::<Vec<_>>(),"cells":cells}).to_string()
 }
 pub fn export_bcf21(&self,models:&[ModelGeometry<'_>])->Result<Vec<u8>,String>{
  self.export_bcf21_with_metadata(models,&[])
 }
 /// Export clash topics with selected components using importer-supplied IFC GUIDs.
 /// Elements without a valid source GUID are deliberately omitted from BCF selection.
 pub fn export_bcf21_with_metadata(&self,models:&[ModelGeometry<'_>],metadata:&[ClashElementMetadata])->Result<Vec<u8>,String>{
  let mut topics=Vec::new();for cell in self.cells.iter().filter(|c|c.enabled){for(i,r)in cell.results.iter().enumerate(){
   let a=models.get(r.model_a).map(|m|m.name).unwrap_or("Model A");let b=models.get(r.model_b).map(|m|m.name).unwrap_or("Model B");
   let mut topic=BcfTopic::issue(format!("{} / {} clash {}",cell.discipline_a,cell.discipline_b,i+1),format!("{:?} test between '{}' and '{}'. Distance: {:.6}. Contact: ({:.6}, {:.6}, {:.6}).",r.test_type,a,b,r.distance,r.point.x,r.point.y,r.point.z));
   topic.camera=BcfCamera{viewpoint:[r.point.x+5.,r.point.y+5.,r.point.z+5.],direction:[-1.,-1.,-1.],up:[0.,0.,1.],field_of_view:60.,aspect_ratio:1.7777778,metres_per_unit:0.001,orthographic:false,view_to_world_scale:10.};
   for (slot,index) in [r.model_a,r.model_b].into_iter().enumerate(){if let Some(guid)=metadata.get(index).and_then(|m|m.ifc_guid.as_ref()).filter(|g|!g.trim().is_empty()){
    topic.components.push(BcfComponent{ifc_guid:guid.clone(),originating_system:Some("MYcad".into()),authoring_tool_id:metadata.get(index).and_then(|m|m.group_key.clone()),color:Some(if slot==0{[225,29,72]}else{[37,99,235]})});
   }}
   topics.push(topic);
  }}export_bcf21(&topics,&self.name)
 }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ClashGrouping{Proximity,PrimaryElement,ModelPair}
#[derive(Clone,Debug,PartialEq)]
pub struct ClashGroup{pub name:String,pub grouping:ClashGrouping,pub result_indices:Vec<usize>,pub representative_point:Vec3}
pub fn group_clashes(results:&[ClashPairResult],metadata:&[ClashElementMetadata],strategy:ClashGrouping,radius:f64,min_size:usize)->Vec<ClashGroup>{
 let mut buckets:BTreeMap<String,Vec<usize>>=BTreeMap::new();
 match strategy{
  ClashGrouping::ModelPair=>for(i,r)in results.iter().enumerate(){buckets.entry(format!("{}:{}",r.model_a.min(r.model_b),r.model_a.max(r.model_b))).or_default().push(i);},
  ClashGrouping::PrimaryElement=>for(i,r)in results.iter().enumerate(){for model in [r.model_a,r.model_b]{let key=metadata.get(model).and_then(|m|m.group_key.clone()).or_else(||metadata.get(model).and_then(|m|m.model_name.clone())).unwrap_or_else(||format!("model:{model}"));buckets.entry(key).or_default().push(i);}},
  ClashGrouping::Proximity=>{
   let mut parent:Vec<usize>=(0..results.len()).collect();
   fn root(p:&mut[usize],mut i:usize)->usize{while p[i]!=i{p[i]=p[p[i]];i=p[i];}i}
   let r2=radius.max(0.).powi(2);for i in 0..results.len(){for j in 0..i{if(results[i].point-results[j].point).length_squared()<=r2{let a=root(&mut parent,i);let b=root(&mut parent,j);if a!=b{parent[a]=b;}}}}
   for i in 0..results.len(){let k=root(&mut parent,i);buckets.entry(format!("cluster:{k}")).or_default().push(i);}
  }
 }
 let mut groups=Vec::new();for(key,mut ids)in buckets{ids.sort_unstable();ids.dedup();if ids.len()<min_size.max(1){continue;}
  let point=ids.iter().fold(Vec3::ZERO,|sum,&i|sum+results[i].point)/(ids.len()as f64);
  groups.push(ClashGroup{name:key,grouping:strategy,result_indices:ids,representative_point:point});
 }groups
}

fn html_escape(s:&str)->String{s.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;").replace('"',"&quot;").replace('\'',"&#39;")}
/// Export a standalone HTML clash matrix report with discipline summaries and
/// row-level contact coordinates. This complements the interactive 3D HTML viewer.
pub fn export_html_clash_report(matrix:&ClashMatrix,models:&[ModelGeometry<'_>])->String{
 let mut out=String::from("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>MYcad Clash Report</title><style>body{font:14px system-ui,sans-serif;margin:2rem;color:#20242a}table{border-collapse:collapse;width:100%;margin:1rem 0}th,td{border:1px solid #d7dce2;padding:.55rem;text-align:left}th{background:#f1f4f7}.summary{display:flex;gap:1rem;flex-wrap:wrap}.metric{padding:.8rem 1rem;background:#f1f4f7;border-radius:8px}</style></head><body>");
 out.push_str(&format!("<h1>{}</h1><div class=\"summary\"><div class=\"metric\">Total clashes: <b>{}</b></div><div class=\"metric\">Disciplines: <b>{}</b></div><div class=\"metric\">Tests: <b>{}</b></div></div>",html_escape(&matrix.name),matrix.total_clashes(),matrix.disciplines.len(),matrix.cells.len()));
 out.push_str("<h2>Clash matrix</h2><table><thead><tr><th>Discipline A</th><th>Discipline B</th><th>Test</th><th>Tolerance</th><th>Count</th></tr></thead><tbody>");
 for cell in &matrix.cells{out.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{:?}</td><td>{:.6}</td><td>{}</td></tr>",html_escape(&cell.discipline_a),html_escape(&cell.discipline_b),cell.test_type,cell.tolerance,cell.results.len()));}
 out.push_str("</tbody></table><h2>Clash details</h2><table><thead><tr><th>Discipline pair</th><th>Model A</th><th>Model B</th><th>Triangle A</th><th>Triangle B</th><th>Distance</th><th>Contact point</th></tr></thead><tbody>");
 for cell in &matrix.cells{for r in &cell.results{let a=models.get(r.model_a).map(|m|m.name).unwrap_or("");let b=models.get(r.model_b).map(|m|m.name).unwrap_or("");out.push_str(&format!("<tr><td>{} / {}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{:.6}</td><td>{:.6}, {:.6}, {:.6}</td></tr>",html_escape(&cell.discipline_a),html_escape(&cell.discipline_b),html_escape(a),html_escape(b),r.triangle_a.map(|x|x.to_string()).unwrap_or_default(),r.triangle_b.map(|x|x.to_string()).unwrap_or_default(),r.distance,r.point.x,r.point.y,r.point.z));}}
 out.push_str("</tbody></table><footer>Generated by MYcad</footer></body></html>");out
}

#[cfg(test)]
mod tests{
 use super::*;use cadrum::{DVec3,Mesh};
 fn model<'a>(name:&'a str,keys:&'a[String],mesh:&'a Mesh)->ModelGeometry<'a>{let b=crate::Aabb::from_points(mesh.vertices.iter().map(|p|Vec3::new(p.x,p.y,p.z))).unwrap();ModelGeometry{name,hierarchy_keys:keys,bounds:b,vertices:&mesh.vertices,indices:&mesh.indices}}
 fn tri(x:f64)->Mesh{Mesh{vertices:vec![DVec3::new(x,0.,0.),DVec3::new(x+1.,0.,0.),DVec3::new(x,1.,0.)],normals:Vec::new(),indices:vec![0,1,2],face_ids:Vec::new(),colormap:std::collections::HashMap::new(),edges:Vec::new()}}
 #[test]fn matrix_runs_cross_discipline_pairs(){let a=tri(0.);let b=tri(0.2);let keys=vec![];let models=[model("ARCH",&keys,&a),model("MEP",&keys,&b)];let mut m=ClashMatrix::new("test");m.add_discipline(ClashDiscipline{name:"Architecture".into(),model_name_contains:Some("ARCH".into()),hierarchy_contains:None,discipline_contains:None});m.add_discipline(ClashDiscipline{name:"MEP".into(),model_name_contains:Some("MEP".into()),hierarchy_contains:None,discipline_contains:None});m.populate_standard(0.,ClashTestType::Hard,false);m.execute(&models,&[]);assert_eq!(m.total_clashes(),1);assert_eq!(m.cells[0].results[0].model_a,0);assert_eq!(m.cells[0].results[0].model_b,1);}
 #[test]fn matrix_matches_explicit_discipline_metadata(){let a=tri(0.);let b=tri(0.2);let keys=vec![];let models=[model("Beam",&keys,&a),model("Duct",&keys,&b)];let metadata=[ClashElementMetadata{discipline:Some("结构".into()),..Default::default()},ClashElementMetadata{discipline:Some("机电".into()),..Default::default()}];let mut m=ClashMatrix::new("test");m.add_discipline(ClashDiscipline{name:"结构".into(),model_name_contains:None,hierarchy_contains:None,discipline_contains:Some("结构".into())});m.add_discipline(ClashDiscipline{name:"机电".into(),model_name_contains:None,hierarchy_contains:None,discipline_contains:Some("机电".into())});m.populate_standard(0.,ClashTestType::Hard,false);m.execute(&models,&metadata);assert_eq!(m.total_clashes(),1);assert_eq!((m.cells[0].results[0].model_a,m.cells[0].results[0].model_b),(0,1));}
 #[test]fn proximity_grouping_is_transitive(){let mk=|x|ClashPairResult{model_a:0,model_b:1,triangle_a:None,triangle_b:None,point:Vec3::new(x,0.,0.),distance:0.,test_type:ClashTestType::Hard};let rs=[mk(0.),mk(0.9),mk(1.8)];let g=group_clashes(&rs,&[],ClashGrouping::Proximity,1.,2);assert_eq!(g.len(),1);assert_eq!(g[0].result_indices.len(),3);}
}
