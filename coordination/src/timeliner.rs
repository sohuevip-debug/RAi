//! Navisworks-style 4D TimeLiner schedule model and XML exchange.
use chrono::{DateTime, FixedOffset, Utc};

#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub enum TaskType { #[default] Construct, Demolish, Temporary }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SimulationState { NotStarted, InProgress, Completed }

#[derive(Clone,Debug,PartialEq)]
pub struct TimeLinerTask {
    pub id:String, pub name:String, pub task_type:TaskType,
    pub planned_start:String, pub planned_end:String,
    pub actual_start:Option<String>, pub actual_end:Option<String>,
    pub planned_cost:Option<f64>, pub actual_cost:Option<f64>, pub progress:f64,
    pub selection_set:Option<String>, pub attached_node_ids:Vec<u64>,
    /// Stable MYcad element keys; not part of the standard Navisworks XML schema.
    pub attached_element_keys:Vec<String>,
    pub children:Vec<TimeLinerTask>,
}
impl TimeLinerTask {
    pub fn state_at(&self,when:DateTime<Utc>)->SimulationState{
        // Actual dates override planned dates when present, matching Navisworks
        // TimeLiner simulation semantics (a task that actually started/finished
        // reflects reality rather than the plan).
        let start=parse_date(self.actual_start.as_deref().unwrap_or(self.planned_start.as_str()));
        let end=parse_date(self.actual_end.as_deref().unwrap_or(self.planned_end.as_str()));
        match (start, end) {
            (Some(start), Some(_)) if when < start => SimulationState::NotStarted,
            (Some(_), Some(end)) if when > end => SimulationState::Completed,
            (Some(_), Some(_)) => SimulationState::InProgress,
            (Some(start), None) => if when < start { SimulationState::NotStarted } else { SimulationState::InProgress },
            (None, Some(end)) => if when >= end { SimulationState::Completed } else { SimulationState::NotStarted },
            (None, None) => SimulationState::NotStarted,
        }
    }
    pub fn flatten<'a>(&'a self,out:&mut Vec<&'a TimeLinerTask>){out.push(self);for child in &self.children{child.flatten(out);}}
}
#[derive(Clone,Debug,Default,PartialEq)]
pub struct TimeLinerSchedule { pub name:String,pub tasks:Vec<TimeLinerTask>,pub warnings:Vec<String> }
impl TimeLinerSchedule {
    pub fn flatten(&self)->Vec<&TimeLinerTask>{let mut out=Vec::new();for task in &self.tasks{task.flatten(&mut out);}out}
    pub fn active_tasks_at(&self,when:DateTime<Utc>)->Vec<&TimeLinerTask>{self.flatten().into_iter().filter(|t|t.state_at(when)==SimulationState::InProgress).collect()}
    /// Evaluate the construction state of an imported element using its stable MYcad key.
    /// Unlinked elements are considered completed/visible, matching Navisworks TimeLiner.
    /// Evaluate the state of a source scene node ID using attached_node_ids.
    pub fn node_state_at(&self,node_id:u64,when:DateTime<Utc>)->SimulationState{
        let related:Vec<_>=self.flatten().into_iter().filter(|t|t.attached_node_ids.contains(&node_id)).collect();
        if related.is_empty(){return SimulationState::Completed;}
        if related.iter().any(|t|t.state_at(when)==SimulationState::InProgress){return SimulationState::InProgress;}
        if related.iter().all(|t|t.state_at(when)==SimulationState::Completed){SimulationState::Completed}else{SimulationState::NotStarted}
    }
    pub fn element_state_at(&self,element_key:&str,when:DateTime<Utc>)->SimulationState{
        let related:Vec<_>=self.flatten().into_iter().filter(|t|t.attached_element_keys.iter().any(|k|k==element_key)).collect();
        if related.is_empty(){return SimulationState::Completed;}
        if related.iter().any(|t|t.state_at(when)==SimulationState::InProgress){return SimulationState::InProgress;}
        if related.iter().all(|t|t.state_at(when)==SimulationState::Completed){SimulationState::Completed}else{SimulationState::NotStarted}
    }
    /// Auto-link schedule tasks to imported geometry by exact, case-insensitive model
    /// name or hierarchy component name. Stable keys are hierarchy paths when present.
    pub fn auto_link_by_model_name(&mut self,models:&[crate::ModelGeometry<'_>])->usize{
        fn visit(tasks:&mut[TimeLinerTask],models:&[crate::ModelGeometry<'_>],count:&mut usize){
            for task in tasks{
                if task.attached_element_keys.is_empty(){
                    for model in models{
                        let key=if model.hierarchy_keys.is_empty(){model.name.to_string()}else{model.hierarchy_keys.join("/")};
                        let matched=model.name.eq_ignore_ascii_case(&task.name)||model.hierarchy_keys.iter().any(|k|k.eq_ignore_ascii_case(&task.name));
                        if matched&&!task.attached_element_keys.contains(&key){task.attached_element_keys.push(key);*count+=1;}
                    }
                }
                visit(&mut task.children,models,count);
            }
        }
        let mut count=0;visit(&mut self.tasks,models,&mut count);count
    }
    /// Overall schedule progress as the fraction of the effective simulation
    /// window elapsed. Uses each task's actual dates when present, matching
    /// [`TimeLinerTask::state_at`]; planned dates are the fallback.
    pub fn progress_at(&self,when:DateTime<Utc>)->f64{
        let tasks=self.flatten();
        let starts=tasks.iter().filter_map(|t|parse_date(t.actual_start.as_deref().unwrap_or(t.planned_start.as_str()))).collect::<Vec<_>>();
        let ends=tasks.iter().filter_map(|t|parse_date(t.actual_end.as_deref().unwrap_or(t.planned_end.as_str()))).collect::<Vec<_>>();
        let (Some(start),Some(end))=(starts.into_iter().min(),ends.into_iter().max())else{return 0.0;};
        let total=(end-start).num_milliseconds();
        if total<=0{return 0.0;}
        ((when-start).num_milliseconds() as f64/total as f64).clamp(0.0,1.0)
    }
    pub fn write_navisworks_xml(&self)->String{
        let mut out=String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<exchange xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"http://download.autodesk.com/us/navisworks/schemas/nw-timeliner-12.0.xsd\"");
        attr(&mut out,"name",&self.name);out.push_str(">\n  <tasks>\n");
        for task in &self.tasks{write_task(&mut out,task,2);}out.push_str("  </tasks>\n</exchange>\n");out
    }
    pub fn read_navisworks_xml(xml:&str)->Result<Self,String>{
        let doc=roxmltree::Document::parse(xml).map_err(|e|format!("TimeLiner XML parse error: {e}"))?;
        let root=doc.root_element();let mut schedule=Self{name:root.attribute("name").unwrap_or("TimeLiner Schedule").to_string(),..Self::default()};
        if let Some(tasks)=root.children().find(|n|n.is_element()&&n.tag_name().name()=="tasks"){
            let mut ordinal=0usize;for node in tasks.children().filter(|n|n.is_element()&&n.tag_name().name()=="task"){
                schedule.tasks.push(read_task(node,&mut ordinal,&mut schedule.warnings)?);
            }
        }Ok(schedule)
    }
}
fn parse_date(s:&str)->Option<DateTime<Utc>>{
    DateTime::<FixedOffset>::parse_from_rfc3339(s).ok().map(|d|d.with_timezone(&Utc))
        .or_else(||chrono::NaiveDateTime::parse_from_str(s,"%Y-%m-%dT%H:%M:%S").ok()
            .map(|d|DateTime::<Utc>::from_naive_utc_and_offset(d,Utc)))
        .or_else(||chrono::NaiveDate::parse_from_str(s,"%Y-%m-%d").ok()
            .and_then(|d|d.and_hms_opt(0,0,0))
            .map(|d|DateTime::<Utc>::from_naive_utc_and_offset(d,Utc)))
}
fn child_attr(node:roxmltree::Node<'_, '_>,parent:&str,attribute:&str)->Option<String>{node.children().find(|n|n.is_element()&&n.tag_name().name()==parent).and_then(|n|n.attribute(attribute)).map(str::to_owned)}
fn read_task(node:roxmltree::Node<'_, '_>,ordinal:&mut usize,warnings:&mut Vec<String>)->Result<TimeLinerTask,String>{
    *ordinal+=1;let id=node.attribute("id").filter(|s|!s.trim().is_empty()).map(str::to_owned).unwrap_or_else(||{let id=format!("task-{}",*ordinal);warnings.push(format!("Task {} missing id; generated {id}",*ordinal));id});
    let name=node.attribute("name").unwrap_or("Unnamed Task").to_string();
    let task_type=match node.attribute("type").unwrap_or("Construct").to_ascii_lowercase().as_str(){"demolish"=>TaskType::Demolish,"temporary"=>TaskType::Temporary,_=>TaskType::Construct};
    let planned_start=child_attr(node,"planned","start").unwrap_or_default();
    let planned_end=child_attr(node,"planned","end").unwrap_or_default();
    if planned_start.is_empty(){warnings.push(format!("Task '{id}' is missing planned start"));}
    else if parse_date(&planned_start).is_none(){warnings.push(format!("Task '{id}' has invalid planned start '{}'",planned_start));}
    if planned_end.is_empty(){warnings.push(format!("Task '{id}' is missing planned end"));}
    else if parse_date(&planned_end).is_none(){warnings.push(format!("Task '{id}' has invalid planned end '{}'",planned_end));}
    let actual_start=child_attr(node,"actual","start");let actual_end=child_attr(node,"actual","end");
    let planned_cost=child_attr(node,"planned","cost").and_then(|v|v.parse().ok());let actual_cost=child_attr(node,"actual","cost").and_then(|v|v.parse().ok());
    let progress=node.attribute("progress").and_then(|v|v.parse::<f64>().ok()).unwrap_or(0.0).clamp(0.0,1.0);
    let selection_set=node.children().find(|n|n.is_element()&&n.tag_name().name()=="selectionSet").and_then(|n|n.attribute("name")).map(str::to_owned);
    let mut task=TimeLinerTask{id,name,task_type,planned_start,planned_end,actual_start,actual_end,planned_cost,actual_cost,progress,selection_set,attached_node_ids:Vec::new(),attached_element_keys:Vec::new(),children:Vec::new()};
    for child in node.children().filter(|n|n.is_element()){
        if child.tag_name().name()=="attachedNodes"{for item in child.children().filter(|n|n.is_element()&&n.tag_name().name()=="node"){if let Some(id)=item.attribute("id").and_then(|v|v.parse().ok()){task.attached_node_ids.push(id);}}}
        if child.tag_name().name()=="elementKeys"{for item in child.children().filter(|n|n.is_element()&&n.tag_name().name()=="key"){if let Some(key)=item.text(){task.attached_element_keys.push(key.to_string());}}}
        if child.tag_name().name()=="tasks"{for sub in child.children().filter(|n|n.is_element()&&n.tag_name().name()=="task"){task.children.push(read_task(sub,ordinal,warnings)?);}}
    }Ok(task)
}
fn escape(s:&str)->String{s.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;").replace('"',"&quot;").replace('\'',"&apos;")}
fn attr(out:&mut String,key:&str,value:&str){out.push(' ');out.push_str(key);out.push_str("=\"");out.push_str(&escape(value));out.push('"');}
fn write_task(out:&mut String,t:&TimeLinerTask,depth:usize){
    let pad="  ".repeat(depth);out.push_str(&pad);out.push_str("<task");attr(out,"id",&t.id);attr(out,"name",&t.name);attr(out,"type",match t.task_type{TaskType::Construct=>"Construct",TaskType::Demolish=>"Demolish",TaskType::Temporary=>"Temporary"});attr(out,"progress",&format!("{:.3}",t.progress.clamp(0.0,1.0)));out.push_str(">\n");
    out.push_str(&format!("{pad}  <planned"));attr(out,"start",&t.planned_start);attr(out,"end",&t.planned_end);if let Some(v)=t.planned_cost{attr(out,"cost",&format!("{v:.2}"));}out.push_str(" />\n");
    if t.actual_start.is_some()||t.actual_end.is_some()||t.actual_cost.is_some(){out.push_str(&format!("{pad}  <actual"));if let Some(v)=&t.actual_start{attr(out,"start",v);}if let Some(v)=&t.actual_end{attr(out,"end",v);}if let Some(v)=t.actual_cost{attr(out,"cost",&format!("{v:.2}"));}out.push_str(" />\n");}
    if let Some(s)=&t.selection_set{out.push_str(&format!("{pad}  <selectionSet"));attr(out,"name",s);out.push_str(" />\n");}
    if !t.attached_node_ids.is_empty(){out.push_str(&format!("{pad}  <attachedNodes>\n"));for id in &t.attached_node_ids{out.push_str(&format!("{pad}    <node id=\"{id}\" />\n"));}out.push_str(&format!("{pad}  </attachedNodes>\n"));}
    if !t.attached_element_keys.is_empty(){out.push_str(&format!("{pad}  <elementKeys>\n"));for key in &t.attached_element_keys{out.push_str(&format!("{pad}    <key>{}</key>\n",escape(key)));}out.push_str(&format!("{pad}  </elementKeys>\n"));}
    if !t.children.is_empty(){out.push_str(&format!("{pad}  <tasks>\n"));for child in &t.children{write_task(out,child,depth+2);}out.push_str(&format!("{pad}  </tasks>\n"));}
    out.push_str(&pad);out.push_str("</task>\n");
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn roundtrip_preserves_nested_tasks_and_keys(){
        let xml=r#"<exchange name="Ship"><tasks><task id="A" name="Block A" type="Construct" progress="0.5"><planned start="2026-01-01T00:00:00Z" end="2026-02-01T00:00:00Z"/><elementKeys><key>rvm:123</key></elementKeys><tasks><task id="A1" name="Weld" type="Temporary"><planned start="2026-01-02T00:00:00Z" end="2026-01-03T00:00:00Z"/></task></tasks></task></tasks></exchange>"#;
        let s=TimeLinerSchedule::read_navisworks_xml(xml).unwrap();assert_eq!(s.tasks[0].children[0].id,"A1");assert_eq!(s.tasks[0].attached_element_keys[0],"rvm:123");
        let written=s.write_navisworks_xml();let reread=TimeLinerSchedule::read_navisworks_xml(&written).unwrap();assert_eq!(s,reread);
    }
    #[test]fn progress_at_matches_state_at_actual_dates(){
        let task=TimeLinerTask{id:"T1".into(),name:"Beam".into(),task_type:TaskType::Construct,planned_start:"2026-01-01T00:00:00Z".into(),planned_end:"2026-03-01T00:00:00Z".into(),actual_start:Some("2026-01-01T00:00:00Z".into()),actual_end:Some("2026-02-01T00:00:00Z".into()),planned_cost:None,actual_cost:None,progress:0.,selection_set:None,attached_node_ids:vec![],attached_element_keys:vec![],children:vec![]};
        let schedule=TimeLinerSchedule{name:"S".into(),tasks:vec![task],warnings:vec![]};
        let mid=parse_date("2026-02-15T00:00:00Z").unwrap();
        // Actual dates: the task finished 2026-02-01, so progress is 1.0 and
        // the state is Completed. Planned-only math would report 45/59 ~ 0.76
        // with an InProgress state, disagreeing with state_at.
        assert_eq!(schedule.progress_at(mid),1.0);
        assert_eq!(schedule.tasks[0].state_at(mid),SimulationState::Completed);
    }
}

#[cfg(test)]
mod linking_tests{
 use super::*;use cadrum::{DVec3,Mesh};
 #[test]fn auto_link_and_element_state_use_stable_hierarchy_key(){
  let mesh=Mesh{vertices:vec![DVec3::new(0.,0.,0.),DVec3::new(1.,0.,0.),DVec3::new(0.,1.,0.)],normals:Vec::new(),indices:vec![0,1,2],face_ids:Vec::new(),colormap:std::collections::HashMap::new(),edges:Vec::new()};
  let keys=vec!["Building-A".to_string(),"Beam-01".to_string()];
  let bounds=crate::Aabb::from_points(mesh.vertices.iter().map(|p|crate::Vec3::new(p.x,p.y,p.z))).unwrap();
  let model=crate::ModelGeometry{name:"Beam-01",hierarchy_keys:&keys,bounds,vertices:&mesh.vertices,indices:&mesh.indices};
  let task=TimeLinerTask{id:"T1".into(),name:"Beam-01".into(),task_type:TaskType::Construct,planned_start:"2026-01-01T00:00:00Z".into(),planned_end:"2026-01-03T00:00:00Z".into(),actual_start:None,actual_end:None,planned_cost:None,actual_cost:None,progress:0.,selection_set:None,attached_node_ids:vec![42],attached_element_keys:vec![],children:vec![]};
  let mut schedule=TimeLinerSchedule{name:"S".into(),tasks:vec![task],warnings:vec![]};
  assert_eq!(schedule.auto_link_by_model_name(&[model]),1);
  assert_eq!(schedule.tasks[0].attached_element_keys[0],"Building-A/Beam-01");
  let when=DateTime::parse_from_rfc3339("2026-01-02T00:00:00Z").unwrap().with_timezone(&Utc);
  assert_eq!(schedule.element_state_at("Building-A/Beam-01",when),SimulationState::InProgress);
  assert_eq!(schedule.node_state_at(42,when),SimulationState::InProgress);
  let end=DateTime::parse_from_rfc3339("2026-01-03T00:00:00Z").unwrap().with_timezone(&Utc);
  assert_eq!(schedule.tasks[0].state_at(end),SimulationState::InProgress);
  assert_eq!(schedule.node_state_at(999,end),SimulationState::Completed);
 }
}
