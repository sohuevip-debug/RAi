//! TimeLiner exchange adapters for Microsoft Project XML and Primavera P6 XER.
//! MYcad extension fields preserve stable element keys and selection-set links.
use std::collections::HashMap;
use crate::timeliner::{TaskType, TimeLinerSchedule, TimeLinerTask};

fn xml_escape(s:&str)->String{s.chars().map(|c|match c{'&'=>"&amp;".into(),'<'=>"&lt;".into(),'>'=>"&gt;".into(),'"'=>"&quot;".into(),'\''=>"&apos;".into(),c if c.is_control()&&!matches!(c,'\n'|'\r'|'\t')=>String::new(),c=>c.to_string()}).collect()}
fn clean(s:&str)->String{s.replace(['\t','\r','\n']," ")}
fn type_name(t:TaskType)->&'static str{match t{TaskType::Construct=>"Construct",TaskType::Demolish=>"Demolish",TaskType::Temporary=>"Temporary"}}
fn parse_type(s:&str)->TaskType{match s.to_ascii_lowercase().as_str(){"demolish"|"demolition"=>TaskType::Demolish,"temporary"|"temp"=>TaskType::Temporary,_=>TaskType::Construct}}
fn parse_date(s:&str)->Option<chrono::DateTime<chrono::Utc>>{
 chrono::DateTime::parse_from_rfc3339(s).ok().map(|d|d.with_timezone(&chrono::Utc))
 .or_else(||chrono::NaiveDateTime::parse_from_str(s,"%Y-%m-%dT%H:%M:%S").ok().map(|d|chrono::DateTime::from_naive_utc_and_offset(d,chrono::Utc)))
 .or_else(||chrono::NaiveDate::parse_from_str(s,"%Y-%m-%d").ok().and_then(|d|d.and_hms_opt(0,0,0)).map(|d|chrono::DateTime::from_naive_utc_and_offset(d,chrono::Utc)))
}
fn xer_date(s:&str)->String{parse_date(s).map(|d|d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()}
fn duration_hours(start:&str,end:&str)->f64{match(parse_date(start),parse_date(end)){(Some(a),Some(b))=>(b-a).num_seconds().max(0) as f64/3600.0,_=>0.0}}
fn from_xer_date(s:&str)->String{chrono::NaiveDateTime::parse_from_str(s,"%Y-%m-%d %H:%M").map(|d|d.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()}
fn normalize_csv_date(s:&str)->String{if let Some(d)=parse_date(s){return d.to_rfc3339();}chrono::NaiveDateTime::parse_from_str(s,"%Y-%m-%d %H:%M:%S").map(|d|d.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_else(|_|s.to_string())}
fn csv_date(s:&str)->String{parse_date(s).map(|d|d.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()}

/// Serialize a schedule to Microsoft Project XML. Nested tasks use OutlineLevel;
/// MYcad task type, selection set and stable element keys are preserved in Notes.
pub fn write_ms_project_xml(s:&TimeLinerSchedule)->String{
 let mut out=format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Project xmlns=\"http://schemas.microsoft.com/project\"><Name>{}</Name><Tasks>\n",xml_escape(&s.name));
 fn emit(ts:&[TimeLinerTask],level:usize,prefix:&str,uid:&mut usize,out:&mut String){
  for(i,t)in ts.iter().enumerate(){let id=*uid;*uid+=1;let outline=if prefix.is_empty(){format!("{}",i+1)}else{format!("{prefix}.{}",i+1)};
   out.push_str(&format!("<Task><UID>{id}</UID><ID>{id}</ID><Name>{}</Name><Active>1</Active><IsNull>0</IsNull><OutlineLevel>{level}</OutlineLevel><OutlineNumber>{outline}</OutlineNumber><WBS>{}</WBS><Start>{}</Start><Finish>{}</Finish><PercentComplete>{}</PercentComplete>",
    xml_escape(&t.name),xml_escape(&t.id),xml_escape(&t.planned_start),xml_escape(&t.planned_end),(t.progress.clamp(0.0,1.0)*100.0).round() as u32));
   if let Some(v)=t.planned_cost{out.push_str(&format!("<Cost>{v:.2}</Cost>"));}if let Some(v)=&t.actual_start{out.push_str(&format!("<ActualStart>{}</ActualStart>",xml_escape(v)));}if let Some(v)=&t.actual_end{out.push_str(&format!("<ActualFinish>{}</ActualFinish>",xml_escape(v)));}if let Some(v)=t.actual_cost{out.push_str(&format!("<ActualCost>{v:.2}</ActualCost>"));}
   let mut notes=format!("MYCAD_TASK_TYPE={}\n",type_name(t.task_type));if let Some(v)=&t.selection_set{notes.push_str(&format!("MYCAD_SELECTION_SET={v}\n"));}if !t.attached_element_keys.is_empty(){notes.push_str(&format!("MYCAD_ELEMENT_KEYS={}",t.attached_element_keys.join("|")));}
   out.push_str(&format!("<Notes>{}</Notes></Task>\n",xml_escape(&notes)));emit(&t.children,level+1,&outline,uid,out);
  }
 }
 let mut uid=1usize; emit(&s.tasks,1,"",&mut uid,&mut out);
 out.push_str("</Tasks></Project>\n");out
}

/// Read Microsoft Project XML, reconstructing task nesting from OutlineLevel.
pub fn read_ms_project_xml(xml:&str)->Result<TimeLinerSchedule,String>{
 let doc=roxmltree::Document::parse(xml).map_err(|e|format!("MS Project XML parse error: {e}"))?;let root=doc.root_element();
 let val=|n:roxmltree::Node<'_, '_>,k:&str|n.children().find(|x|x.is_element()&&x.tag_name().name()==k).and_then(|x|x.text()).map(str::to_owned).unwrap_or_default();
 let mut s=TimeLinerSchedule{name:root.children().find(|x|x.is_element()&&x.tag_name().name()=="Name").and_then(|x|x.text()).unwrap_or("MS Project Schedule").to_string(),..Default::default()};
 let Some(tasks)=root.children().find(|x|x.is_element()&&x.tag_name().name()=="Tasks")else{return Ok(s)};
 let mut stack:Vec<TimeLinerTask>=Vec::new();
 for(i,n)in tasks.children().filter(|x|x.is_element()&&x.tag_name().name()=="Task").enumerate(){
  if val(n,"IsNull")=="1"||val(n,"UID")=="0"{continue;}let level=val(n,"OutlineLevel").parse::<usize>().unwrap_or(1).max(1);
  while stack.len()>=level{let t=stack.pop().unwrap();if let Some(p)=stack.last_mut(){p.children.push(t)}else{s.tasks.push(t)}}
  let notes=val(n,"Notes");let line=|prefix:&str|notes.lines().find_map(|l|l.strip_prefix(prefix)).map(str::to_string);
  let id=if val(n,"WBS").is_empty(){val(n,"UID").to_string()}else{val(n,"WBS").to_string()};
  let pct=val(n,"PercentComplete").parse::<f64>().unwrap_or(0.0);
  let cost=|k:&str|val(n,k).parse::<f64>().ok();
  let keys=line("MYCAD_ELEMENT_KEYS=").unwrap_or_default();
  stack.push(TimeLinerTask{id:if id.is_empty(){format!("task-{}",i+1)}else{id},name:val(n,"Name").to_string(),task_type:parse_type(&line("MYCAD_TASK_TYPE=").unwrap_or_default()),
   planned_start:val(n,"Start").to_string(),planned_end:val(n,"Finish").to_string(),actual_start:(!val(n,"ActualStart").is_empty()).then(||val(n,"ActualStart").to_string()),actual_end:(!val(n,"ActualFinish").is_empty()).then(||val(n,"ActualFinish").to_string()),
   planned_cost:cost("Cost"),actual_cost:cost("ActualCost"),progress:(pct/100.0).clamp(0.0,1.0),selection_set:line("MYCAD_SELECTION_SET="),attached_node_ids:Vec::new(),
   attached_element_keys:keys.split('|').filter(|x|!x.is_empty()).map(str::to_string).collect(),children:Vec::new()});
 }
 while let Some(t)=stack.pop(){if let Some(p)=stack.last_mut(){p.children.push(t)}else{s.tasks.push(t)}}
 Ok(s)
}

/// Serialize to Primavera P6 XER. PROJWBS records preserve the hierarchy; MYcad
/// extension columns preserve task type, selection set and stable element keys.
pub fn write_primavera_xer(s:&TimeLinerSchedule)->String{
 let all=s.flatten();let start=all.iter().filter_map(|t|parse_date(&t.planned_start)).min().map(|d|d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
 let end=all.iter().filter_map(|t|parse_date(&t.planned_end)).max().map(|d|d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
 let export_date=start.get(0..10).unwrap_or("1970-01-01");
 let mut out=format!("ERMHDR\t21.12\t{}\tPROJECT\tEXPORT\tMYcad TimeLiner\n%T\tPROJECT\n%F\tproj_id\tproj_short_name\tplan_start_date\tplan_end_date\tstatus_code\n%R\t1\t{}\t{}\t{}\tActive\n%T\tPROJWBS\n%F\twbs_id\tproj_id\tparent_wbs_id\twbs_short_name\twbs_name\n%R\t100\t1\t\tROOT\t{}\n",
  export_date,clean(&s.name),start,end,clean(&s.name));
 let mut wr=String::new();let mut tr=String::new();let(mut wid,mut tid)=(101usize,1001usize);
 fn emit(ts:&[TimeLinerTask],parent:usize,wid:&mut usize,tid:&mut usize,wr:&mut String,tr:&mut String){
  for t in ts{let w=*wid;*wid+=1;let id=*tid;*tid+=1;
   wr.push_str(&format!("%R\t{w}\t1\t{parent}\t{}\t{}\n",clean(&t.id),clean(&t.name)));
   tr.push_str(&format!("%R\t{id}\t1\t{w}\t{}\t{}\tTT_Task\t{}\t{}\t{}\t{}\t{}\t{:.1}\t{:.1}\t{}\t{}\t{}\t{}\t{}\n",
    clean(&t.id),clean(&t.name),if t.progress>=1.0{"TK_Complete"}else if t.progress>0.0{"TK_Active"}else{"TK_NotStart"},
    xer_date(&t.planned_start),xer_date(&t.planned_end),t.actual_start.as_deref().map(xer_date).unwrap_or_default(),t.actual_end.as_deref().map(xer_date).unwrap_or_default(),
    duration_hours(&t.planned_start,&t.planned_end),t.progress.clamp(0.0,1.0)*100.0,t.planned_cost.map(|v|format!("{v:.2}")).unwrap_or_default(),t.actual_cost.map(|v|format!("{v:.2}")).unwrap_or_default(),
    type_name(t.task_type),clean(t.selection_set.as_deref().unwrap_or("")),clean(&t.attached_element_keys.join("|"))));
   emit(&t.children,w,wid,tid,wr,tr);
  }
 }
 emit(&s.tasks,100,&mut wid,&mut tid,&mut wr,&mut tr);out.push_str(&wr);
 out.push_str("%T\tTASK\n%F\ttask_id\tproj_id\twbs_id\ttask_code\ttask_name\ttask_type\tstatus_code\ttarget_start_date\ttarget_end_date\tact_start_date\tact_end_date\ttarget_drtn_hr_cnt\tphys_complete_pct\ttarget_cost\tact_cost\tmycad_task_type\tmycad_selection_set\tmycad_element_keys\n");
 out.push_str(&tr);out.push_str("%E\n");out
}

/// Read Primavera P6 XER, rebuilding task hierarchy from PROJWBS parent IDs.
pub fn read_primavera_xer(xer:&str)->Result<TimeLinerSchedule,String>{
 let(mut table,mut fields)=(String::new(),Vec::<String>::new());let mut name="Primavera P6 Schedule".to_string();
 let mut parents:HashMap<String,Option<String>>=HashMap::new();let mut wbs_order:Vec<String>=Vec::new();let mut task_rows:Vec<HashMap<String,String>>=Vec::new();
 for line in xer.lines(){let p:Vec<&str>=line.split('\t').collect();if p.is_empty(){continue;}match p[0]{
  "%T"=>{table=p.get(1).unwrap_or(&"").to_string();fields.clear()},
  "%F"=>{fields=p.iter().skip(1).map(|x|x.trim().to_ascii_lowercase()).collect()},
  "%R" if !fields.is_empty()=>{let mut m=HashMap::new();for(k,v)in fields.iter().zip(p.iter().skip(1)){m.insert(k.clone(),v.to_string());}
   if table=="PROJECT"{if let Some(v)=m.get("proj_short_name"){name=v.clone();}}
   else if table=="PROJWBS"{let id=m.get("wbs_id").cloned().unwrap_or_default();let parent=m.get("parent_wbs_id").cloned().filter(|x|!x.is_empty());if !id.is_empty(){wbs_order.push(id.clone());}parents.insert(id,parent);}
   else if table=="TASK"{task_rows.push(m);}
  },_=>{}}
 }
 let mut tasks:HashMap<String,TimeLinerTask>=HashMap::new();
 for(i,m)in task_rows.iter().enumerate(){let w=m.get("wbs_id").cloned().unwrap_or_default();let id=m.get("task_code").cloned().filter(|x|!x.is_empty()).unwrap_or_else(||format!("task-{}",i+1));
  let pct=m.get("phys_complete_pct").and_then(|x|x.parse::<f64>().ok()).unwrap_or(0.0);let keys=m.get("mycad_element_keys").map(|x|x.split('|').filter(|v|!v.is_empty()).map(str::to_string).collect()).unwrap_or_default();
  tasks.insert(w,TimeLinerTask{id:id.clone(),name:m.get("task_name").cloned().unwrap_or_else(||id.clone()),task_type:parse_type(m.get("mycad_task_type").or_else(||m.get("nwcio_task_type")).map(String::as_str).unwrap_or("Construct")),
   planned_start:from_xer_date(m.get("target_start_date").map(String::as_str).unwrap_or("")),planned_end:from_xer_date(m.get("target_end_date").map(String::as_str).unwrap_or("")),
   actual_start:m.get("act_start_date").map(|x|from_xer_date(x)).filter(|x|!x.is_empty()),actual_end:m.get("act_end_date").map(|x|from_xer_date(x)).filter(|x|!x.is_empty()),
   planned_cost:m.get("target_cost").and_then(|x|x.parse().ok()),actual_cost:m.get("act_cost").and_then(|x|x.parse().ok()),progress:(pct/100.0).clamp(0.0,1.0),
   selection_set:m.get("mycad_selection_set").filter(|x|!x.is_empty()).cloned(),attached_node_ids:Vec::new(),attached_element_keys:keys,children:Vec::new()});
 }
 fn build(w:&str,tasks:&mut HashMap<String,TimeLinerTask>,parents:&HashMap<String,Option<String>>,order:&[String],seen:&mut Vec<String>)->Option<TimeLinerTask>{
  if seen.iter().any(|x|x==w){return None;}seen.push(w.to_string());let mut task=tasks.remove(w)?;
  let children:Vec<String>=order.iter().filter(|id|parents.get(*id).and_then(|p|p.as_deref())==Some(w)).cloned().collect();
  for child in children{if let Some(t)=build(&child,tasks,parents,order,seen){task.children.push(t);}}
  seen.pop();Some(task)
 }
 let roots:Vec<String>=wbs_order.iter().filter(|w|parents.get(*w).and_then(|p|p.as_deref())==Some("100")||parents.get(*w).is_none()).cloned().collect();
 let mut schedule=TimeLinerSchedule{name,warnings:Vec::new(),tasks:Vec::new()};
 let mut seen=Vec::new();for id in roots{if let Some(t)=build(&id,&mut tasks,&parents,&wbs_order,&mut seen){schedule.tasks.push(t);}}
 // If a producer omits PROJWBS, retain all TASK rows as root tasks.
 schedule.tasks.extend(tasks.into_values());Ok(schedule)
}


/// Serialize a TimeLiner schedule to CSV with explicit hierarchy and MYcad element keys.
pub fn write_timeliner_csv(s:&TimeLinerSchedule)->String{
 fn quote(v:&str)->String{let v=v.replace('\n'," ").replace('\r'," ");if v.contains(',')||v.contains('"'){format!("\"{}\"",v.replace('"',"\"\""))}else{v}}
 let mut out=String::from("Task ID,Task Name,Task Type,Planned Start,Planned End,Actual Start,Actual End,Planned Cost,ActualCost,Attached Set,Progress,Outline Level,Element Keys\n");
 fn emit(ts:&[TimeLinerTask],level:usize,out:&mut String){
  for t in ts{let values=vec![t.id.clone(),t.name.clone(),type_name(t.task_type).into(),csv_date(&t.planned_start),csv_date(&t.planned_end),t.actual_start.as_deref().map(csv_date).unwrap_or_default(),t.actual_end.as_deref().map(csv_date).unwrap_or_default(),t.planned_cost.map(|v|format!("{v:.2}")).unwrap_or_default(),t.actual_cost.map(|v|format!("{v:.2}")).unwrap_or_default(),t.selection_set.clone().unwrap_or_default(),format!("{:.0}%",t.progress.clamp(0.0,1.0)*100.0),level.to_string(),t.attached_element_keys.join("|")];
   out.push_str(&values.iter().map(|v|quote(v)).collect::<Vec<_>>().join(","));out.push('\n');emit(&t.children,level+1,out);
  }
 }
 emit(&s.tasks,1,&mut out);out
}

/// Read MYcad TimeLiner CSV, accepting the standard NwcIO column order and
/// the additional Outline Level / Element Keys columns emitted by this module.
pub fn read_timeliner_csv(csv:&str)->Result<TimeLinerSchedule,String>{
 fn parse(line:&str)->Vec<String>{let(mut out,mut cell,mut quoted)=(Vec::new(),String::new(),false);let mut chars=line.chars().peekable();while let Some(c)=chars.next(){match c{'"' if quoted&&chars.peek()==Some(&'"')=>{cell.push('"');chars.next();},'"'=>quoted=!quoted,',' if !quoted=>{out.push(std::mem::take(&mut cell));},_=>cell.push(c)}}out.push(cell);out}
 let mut lines=csv.lines();let Some(header)=lines.next()else{return Ok(TimeLinerSchedule{name:"TimeLiner Schedule".into(),..Default::default()})};
 let names=parse(header).iter().map(|x|x.trim().to_ascii_lowercase()).collect::<Vec<_>>();
 let col=|name:&str|names.iter().position(|x|x==&name.to_ascii_lowercase());
 let mut schedule=TimeLinerSchedule{name:"TimeLiner Schedule".into(),..Default::default()};let mut stack:Vec<TimeLinerTask>=Vec::new();
 for(row,line)in lines.enumerate(){if line.trim().is_empty(){continue;}let fields=parse(line);
  let get=|name:&str|{let alias=match name{"actual cost"=>"actualcost","selection set"=>"attached set",_=>name};col(name).or_else(||col(alias)).and_then(|i|fields.get(i)).map(String::as_str).unwrap_or("")};
  let id=if get("task id").trim().is_empty(){let id=format!("row-{}",row+2);schedule.warnings.push(format!("Row {}: task ID missing; generated {}",row+2,id));id}else{get("task id").to_string()};
  let level=get("outline level").parse::<usize>().unwrap_or(1).max(1);
  while stack.len()>=level{let t=stack.pop().unwrap();if let Some(p)=stack.last_mut(){p.children.push(t)}else{schedule.tasks.push(t)}}
  let raw_start=normalize_csv_date(get("planned start"));let raw_end=normalize_csv_date(get("planned end"));
  let parsed_start=parse_date(&raw_start);let parsed_end=parse_date(&raw_end);
  let start=if parsed_start.is_some(){raw_start}else{let d=parsed_end.clone().map(|x|x-chrono::Duration::days(7)).unwrap_or_else(||chrono::DateTime::from_timestamp(0,0).unwrap());schedule.warnings.push(format!("Row {} ('{}'): invalid/missing planned start; fallback used",row+2,id));d.to_rfc3339()};
  let end=if parsed_end.is_some(){raw_end}else{let d=parsed_start.clone().map(|x|x+chrono::Duration::days(7)).unwrap_or_else(||chrono::DateTime::from_timestamp(0,0).unwrap());schedule.warnings.push(format!("Row {} ('{}'): invalid/missing planned end; fallback used",row+2,id));d.to_rfc3339()};
  let actual_start=if get("actual start").trim().is_empty(){None}else{let v=normalize_csv_date(get("actual start"));if parse_date(&v).is_some(){Some(v)}else{schedule.warnings.push(format!("Row {} ('{}'): invalid actual start ignored",row+2,id));None}};
  let actual_end=if get("actual end").trim().is_empty(){None}else{let v=normalize_csv_date(get("actual end"));if parse_date(&v).is_some(){Some(v)}else{schedule.warnings.push(format!("Row {} ('{}'): invalid actual end ignored",row+2,id));None}};
  let parse_cost=|name:&str|get(name).parse::<f64>().ok();
  let raw_progress=get("progress").trim().trim_end_matches('%').parse::<f64>().unwrap_or(0.0);
  let progress=if get("progress").contains('%')||raw_progress>1.0{raw_progress/100.0}else{raw_progress};
  let keys=get("element keys").split('|').filter(|x|!x.is_empty()).map(str::to_string).collect();
  stack.push(TimeLinerTask{id,name:get("task name").to_string(),task_type:parse_type(get("task type")),planned_start:start,planned_end:end,actual_start,actual_end,
   planned_cost:parse_cost("planned cost"),actual_cost:parse_cost("actual cost"),progress:progress.clamp(0.0,1.0),
   selection_set:(!get("selection set").is_empty()).then(||get("selection set").to_string()),attached_node_ids:Vec::new(),attached_element_keys:keys,children:Vec::new()});
 }
 while let Some(t)=stack.pop(){if let Some(p)=stack.last_mut(){p.children.push(t)}else{schedule.tasks.push(t)}}
 Ok(schedule)
}
#[cfg(test)]
mod tests{
 use super::*;
 fn sample()->TimeLinerSchedule{
  let child=TimeLinerTask{id:"A.1".into(),name:"Weld".into(),task_type:TaskType::Temporary,planned_start:"2026-01-02T00:00:00Z".into(),planned_end:"2026-01-03T00:00:00Z".into(),actual_start:None,actual_end:None,planned_cost:Some(10.0),actual_cost:None,progress:0.25,selection_set:Some("Block A".into()),attached_node_ids:vec![],attached_element_keys:vec!["rvm:child".into()],children:vec![]};
  let parent=TimeLinerTask{id:"A".into(),name:"Block A".into(),task_type:TaskType::Construct,planned_start:"2026-01-01T00:00:00Z".into(),planned_end:"2026-02-01T00:00:00Z".into(),actual_start:Some("2026-01-02T00:00:00Z".into()),actual_end:None,planned_cost:Some(100.0),actual_cost:Some(5.0),progress:0.5,selection_set:None,attached_node_ids:vec![],attached_element_keys:vec!["rvm:parent".into()],children:vec![child]};
  TimeLinerSchedule{name:"Ship Project".into(),tasks:vec![parent],warnings:vec![]}
 }
 #[test]fn ms_project_roundtrip_preserves_hierarchy_and_keys(){let s=sample();let r=read_ms_project_xml(&write_ms_project_xml(&s)).unwrap();assert_eq!(r.tasks.len(),1);assert_eq!(r.tasks[0].children.len(),1);assert_eq!(r.tasks[0].children[0].task_type,TaskType::Temporary);assert_eq!(r.tasks[0].children[0].attached_element_keys,vec!["rvm:child"]);}
 #[test]fn xer_roundtrip_preserves_hierarchy_and_keys(){let s=sample();let r=read_primavera_xer(&write_primavera_xer(&s)).unwrap();assert_eq!(r.tasks.len(),1);assert_eq!(r.tasks[0].children.len(),1);assert_eq!(r.tasks[0].children[0].task_type,TaskType::Temporary);assert_eq!(r.tasks[0].children[0].attached_element_keys,vec!["rvm:child"]);}
 #[test]fn csv_roundtrip_preserves_hierarchy_and_keys(){let s=sample();let r=read_timeliner_csv(&write_timeliner_csv(&s)).unwrap();assert_eq!(r.tasks.len(),1);assert_eq!(r.tasks[0].children.len(),1);assert_eq!(r.tasks[0].children[0].attached_element_keys,vec!["rvm:child"]);}

}
