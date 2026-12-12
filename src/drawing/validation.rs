//! Renderer-independent pre-release audit for native engineering drawings.
use std::collections::{BTreeMap, BTreeSet};
use super::{DrawingPlan, DrawingProblem, DrawingProblemCode, DrawingSpec, ProblemSeverity};
use super::projection::{Curve2, ProjectionResult};

const EPS:f64=1.0e-6;
fn issue(code:DrawingProblemCode,id:Option<&str>,message:impl Into<String>)->DrawingProblem{
    DrawingProblem{code,severity:ProblemSeverity::Error,item_id:id.map(str::to_owned),message:message.into()}
}
fn bounds(p:&ProjectionResult)->Option<[f64;4]>{
    let mut b=[f64::INFINITY,f64::INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY];
    let mut add=|x:f64,y:f64|{b[0]=b[0].min(x);b[1]=b[1].min(y);b[2]=b[2].max(x);b[3]=b[3].max(y);};
    for c in &p.curves{match &c.geometry{
        Curve2::Line{start,end}=>{add(start.x,start.y);add(end.x,end.y);}
        Curve2::Circle{center,radius}|Curve2::CircularArc{center,radius,..}=>{add(center.x-radius,center.y-radius);add(center.x+radius,center.y+radius);}
        Curve2::Ellipse{center,major_axis,major_radius,minor_radius}=>{
            let ux=major_axis.x*major_radius;let uy=major_axis.y*major_radius;let vx=-major_axis.y*minor_radius;let vy=major_axis.x*minor_radius;
            let rx=(ux*ux+vx*vx).sqrt();let ry=(uy*uy+vy*vy).sqrt();add(center.x-rx,center.y-ry);add(center.x+rx,center.y+ry);
        }
        Curve2::Nurbs{poles,..}=>for q in poles{add(q.x,q.y);},
    }}
    b.iter().all(|v|v.is_finite()).then_some(b)
}
fn overlap(a:[f64;4],b:[f64;4])->bool{a[0]<b[2]-EPS&&b[0]<a[2]-EPS&&a[1]<b[3]-EPS&&b[1]<a[3]-EPS}
fn finite_point(p:[f64;2])->bool{p[0].is_finite()&&p[1].is_finite()}
fn orient(a:[f64;2],b:[f64;2],c:[f64;2])->f64{(b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0])}
fn on_segment(a:[f64;2],p:[f64;2],b:[f64;2])->bool{p[0]>=a[0].min(b[0])-EPS&&p[0]<=a[0].max(b[0])+EPS&&p[1]>=a[1].min(b[1])-EPS&&p[1]<=a[1].max(b[1])+EPS}
fn segments_intersect(a:[f64;2],b:[f64;2],c:[f64;2],d:[f64;2])->bool{
 let(o1,o2,o3,o4)=(orient(a,b,c),orient(a,b,d),orient(c,d,a),orient(c,d,b));
 if ((o1>EPS&&o2< -EPS)||(o1< -EPS&&o2>EPS))&&((o3>EPS&&o4< -EPS)||(o3< -EPS&&o4>EPS)){return true;}
 (o1.abs()<=EPS&&on_segment(a,c,b))||(o2.abs()<=EPS&&on_segment(a,d,b))||(o3.abs()<=EPS&&on_segment(c,a,d))||(o4.abs()<=EPS&&on_segment(c,b,d))
}
fn segment_hits_rect(a:[f64;2],b:[f64;2],r:[f64;4])->bool{
 let inside=|p:[f64;2]|p[0]>=r[0]-EPS&&p[0]<=r[2]+EPS&&p[1]>=r[1]-EPS&&p[1]<=r[3]+EPS;
 if inside(a)||inside(b){return true;}
 let q=[[r[0],r[1]],[r[2],r[1]],[r[2],r[3]],[r[0],r[3]]];
 (0..4).any(|i|segments_intersect(a,b,q[i],q[(i+1)%4]))
}
fn dimension_segments(d:&super::PlannedDimension)->Vec<[[f64;2];2]>{
 if let Some(arc)=&d.angle_geometry {
  let mut segments=Vec::with_capacity(24);
  let mut previous=[arc.center_mm[0]+arc.radius_mm*arc.start_angle_rad.cos(),arc.center_mm[1]+arc.radius_mm*arc.start_angle_rad.sin()];
  for i in 1..=24 {
   let angle=arc.start_angle_rad+arc.sweep_rad*i as f64/24.0;
   let next=[arc.center_mm[0]+arc.radius_mm*angle.cos(),arc.center_mm[1]+arc.radius_mm*angle.sin()];
   segments.push([previous,next]);previous=next;
  }
  return segments;
 }
 let [a,b]=d.witness_points_mm;let mid=[(a[0]+b[0])*0.5,(a[1]+b[1])*0.5];
 let offset=[d.anchor_mm[0]-mid[0],d.anchor_mm[1]-mid[1]];
 let p0=[a[0]+offset[0],a[1]+offset[1]];let p1=[b[0]+offset[0],b[1]+offset[1]];
 vec![[a,p0],[b,p1],[p0,p1]]
}
fn note_label_rect(y:f64,width:f64)->[f64;4]{[12.0,y-1.25,12.0+width,y+1.25]}

/// Audit the full drawing before export/release. Checks revision identity,
/// projection coverage, printable bounds, view overlap, unresolved dimensions,
/// dimension annotation bounds/collisions, and note-band capacity. Text width
/// uses a conservative 1.5 mm per Unicode scalar estimate; final font metrics
/// remain the renderer's responsibility.
pub fn audit_drawing_plan(spec:&DrawingSpec,plan:&DrawingPlan,projections:&[ProjectionResult])->Vec<DrawingProblem>{
    let mut out=spec.validate_for_model(&plan.model_document_id,plan.model_revision);
    if !plan.is_complete(){out.push(issue(DrawingProblemCode::LayoutOverflow,Some(&spec.id),"drawing plan is incomplete"));}
    if spec.id!=plan.drawing_id||spec.model_document_id!=plan.model_document_id||spec.model_revision!=plan.model_revision{
        out.push(issue(DrawingProblemCode::WrongModel,Some(&spec.id),"drawing specification and plan identity/revision do not match"));return out;
    }
    let mut sheets=BTreeMap::new();
    for s in &plan.sheets{
        if s.number==0||!s.width_mm.is_finite()||!s.height_mm.is_finite()||s.width_mm<=20.0||s.height_mm<=20.0||sheets.insert(s.number,s).is_some(){
            out.push(issue(DrawingProblemCode::InvalidSheetPolicy,Some(&spec.id),format!("sheet {} has invalid dimensions or duplicate number",s.number)));
        }
    }
    let mut by_id=BTreeMap::new();
    for p in projections{if by_id.insert(p.view_id.as_str(),p).is_some(){out.push(issue(DrawingProblemCode::DuplicateIdentifier,Some(&p.view_id),"duplicate projection supplied"));}}
    let mut rects:BTreeMap<u8,Vec<(String,[f64;4])>>=BTreeMap::new();
    for v in &plan.views{
        let Some(s)=sheets.get(&v.sheet_number)else{out.push(issue(DrawingProblemCode::MissingView,Some(&v.view_id),"view references missing sheet"));continue;};
        let [x0,y0,x1,y1]=v.bounds_mm;
        if [x0,y0,x1,y1].iter().any(|x|!x.is_finite())||x0<20.0-EPS||y0<42.0-EPS||x1>s.width_mm-20.0+EPS||y1>s.height_mm-20.0+EPS||x0>=x1||y0>=y1{
            out.push(issue(DrawingProblemCode::LayoutOverflow,Some(&v.view_id),"view rectangle exceeds printable view area"));
        }
        rects.entry(v.sheet_number).or_default().push((v.view_id.clone(),v.bounds_mm));
        let Some(p)=by_id.get(v.view_id.as_str())else{out.push(issue(DrawingProblemCode::MissingView,Some(&v.view_id),"required exact projection is missing"));continue;};
        for e in p.validate_for_model(&spec.model_document_id,spec.model_revision,&v.view_id){out.push(issue(DrawingProblemCode::StaleModelRevision,Some(&v.view_id),e));}
        let Some(b)=bounds(p)else{out.push(issue(DrawingProblemCode::UnsupportedProjection,Some(&v.view_id),"projection has no finite drawable geometry"));continue;};
        let scale=v.scale.factor();
        let actual=[v.center_mm[0]-(b[2]-b[0])*scale/2.0,v.center_mm[1]-(b[3]-b[1])*scale/2.0,v.center_mm[0]+(b[2]-b[0])*scale/2.0,v.center_mm[1]+(b[3]-b[1])*scale/2.0];
        if actual[0]<x0-EPS||actual[1]<y0-EPS||actual[2]>x1+EPS||actual[3]>y1+EPS{out.push(issue(DrawingProblemCode.LayoutOverflow,Some(&v.view_id),"scaled projected geometry escapes its allocated rectangle"));}
    }
    for (sheet,items) in &rects{for i in 0..items.len(){for j in i+1..items.len(){if overlap(items[i].1,items[j].1){
        out.push(issue(DrawingProblemCode.AnnotationCollision,Some(&items[j].0),format!("view allocation overlaps '{}' on sheet {}",items[i].0,sheet)));
    }}}}
    for i in &spec.dimensions{if !plan.dimensions.iter().any(|d|d.dimension_id==i.id){out.push(issue(DrawingProblemCode.UnresolvedTopologyReference,Some(&i.id),"authored dimension has no resolved plan item"));}}
    let mut dimension_ids=std::collections::BTreeSet::new();
    let mut labels:BTreeMap<u8,Vec<(String,[f64;4])>>=BTreeMap::new();
    for d in &plan.dimensions{
        if !dimension_ids.insert(d.dimension_id.as_str()){
            out.push(issue(DrawingProblemCode::DuplicateIdentifier,Some(&d.dimension_id),"duplicate planned dimension identifier"));
        }
        let Some(intent)=spec.dimensions.iter().find(|i|i.id==d.dimension_id)else{
            out.push(issue(DrawingProblemCode::UnresolvedTopologyReference,Some(&d.dimension_id),"planned dimension has no authored intent"));continue;
        };
        let Some(view)=plan.views.iter().find(|v|v.view_id==d.view_id)else{
            out.push(issue(DrawingProblemCode::MissingView,Some(&d.dimension_id),"dimension references an unplaced view"));continue;
        };
        if intent.view_id!=d.view_id||intent.kind!=d.kind||view.sheet_number!=d.sheet_number{
            out.push(issue(DrawingProblemCode::UnresolvedTopologyReference,Some(&d.dimension_id),"planned dimension does not match its authored intent or view placement"));
        }
        if d.kind == super::DimensionKind::Angle && d.angle_geometry.is_none() {
            out.push(issue(DrawingProblemCode::UnsupportedProjection,Some(&d.dimension_id),"angle dimension has no exact resolved arc geometry"));
        }
        if d.kind != super::DimensionKind::Angle && d.angle_geometry.is_some() {
            out.push(issue(DrawingProblemCode::UnsupportedProjection,Some(&d.dimension_id),"non-angular dimension unexpectedly contains angular arc geometry"));
        }
        if !d.value_mm.is_finite()||d.formatted_text.trim().is_empty()||d.basis.trim().is_empty(){
            out.push(issue(DrawingProblemCode::UnsupportedProjection,Some(&d.dimension_id),"dimension value, formatted text, or measurement basis is invalid"));
        }
        let Some(s)=sheets.get(&d.sheet_number)else{out.push(issue(DrawingProblemCode.MissingView,Some(&d.dimension_id),"dimension references missing sheet"));continue;};
        let pts=d.witness_points_mm;
        // Reject NaN/Inf before bounds checks; IEEE comparisons with NaN are false.
        let invalid=pts.iter().any(|p|!finite_point(*p)||p[0]<10.0||p[0]>s.width_mm-10.0||p[1]<10.0||p[1]>s.height_mm-10.0)
            ||!finite_point(d.anchor_mm)
            ||d.anchor_mm[0]<10.0||d.anchor_mm[0]>s.width_mm-10.0||d.anchor_mm[1]<10.0||d.anchor_mm[1]>s.height_mm-10.0;
        if invalid{out.push(issue(DrawingProblemCode.LayoutOverflow,Some(&d.dimension_id),"dimension witness or anchor lies outside printable sheet"));continue;}
        if let Some(arc)=&d.angle_geometry {
            if !arc.center_mm.iter().all(|v|v.is_finite())||!arc.start_angle_rad.is_finite()
                ||!arc.sweep_rad.is_finite()||arc.sweep_rad<=0.0||arc.sweep_rad>std::f64::consts::PI+EPS
                ||!arc.radius_mm.is_finite()||arc.radius_mm<=0.0
                ||arc.center_mm[0]-arc.radius_mm<10.0||arc.center_mm[0]+arc.radius_mm>s.width_mm-10.0
                ||arc.center_mm[1]-arc.radius_mm<10.0||arc.center_mm[1]+arc.radius_mm>s.height_mm-10.0 {
                out.push(issue(DrawingProblemCode::LayoutOverflow,Some(&d.dimension_id),"angular arc geometry is invalid or exceeds printable sheet bounds"));
                continue;
            }
            let point_at=|angle:f64|[arc.center_mm[0]+arc.radius_mm*angle.cos(),arc.center_mm[1]+arc.radius_mm*angle.sin()];
            let start=point_at(arc.start_angle_rad);
            let end=point_at(arc.start_angle_rad+arc.sweep_rad);
            let close=|a:[f64;2],b:[f64;2]|(a[0]-b[0]).hypot(a[1]-b[1])<=1.0e-4;
            let witnesses_match=(close(start,pts[0])&&close(end,pts[1]))||(close(start,pts[1])&&close(end,pts[0]));
            let value_matches=(d.value_mm.to_radians()-arc.sweep_rad).abs()<=1.0e-5;
            if !witnesses_match||!value_matches {
                out.push(issue(DrawingProblemCode::UnsupportedProjection,Some(&d.dimension_id),
                    "angular arc endpoints or sweep disagree with the serialized witness points/degree value"));
                continue;
            }
        }
        let width=(d.formatted_text.chars().count().max(1) as f64*1.5).max(4.0);
        let cx=d.anchor_mm[0];let cy=d.anchor_mm[1];
        let label=[cx-width/2.0,cy-1.5,cx+width/2.0,cy+1.5];labels.entry(d.sheet_number).or_default().push((d.dimension_id.clone(),label));
        let tx=(s.width_mm-160.0).max(12.0);
        if overlap(label,[tx,10.0,tx+150.0,38.0]){out.push(issue(DrawingProblemCode.AnnotationCollision,Some(&d.dimension_id),"dimension label collides with title block"));}
    }
    for (sheet,items) in &labels{for i in 0..items.len(){for j in i+1..items.len(){if overlap(items[i].1,items[j].1){
        out.push(issue(DrawingProblemCode.AnnotationCollision,Some(&items[j].0),format!("dimension label overlaps '{}' on sheet {}",items[i].0,sheet)));
    }}}}
    // Re-audit serialized leaders independently of the placement planner. A plan
    // may have been deserialized or authored by another client, so planner-side
    // collision avoidance is not a release guarantee.
    for (sheet_number,sheet) in &sheets {
        let dims:Vec<_>=plan.dimensions.iter().filter(|d|d.sheet_number==*sheet_number).collect();
        let title=[(sheet.width_mm-160.0).max(12.0),10.0,(sheet.width_mm-160.0).max(12.0)+150.0,38.0];
        let note=[12.0,10.0,(sheet.width_mm-160.0).max(12.0),38.0];
        for (i,d) in dims.iter().enumerate(){
            let segments=dimension_segments(d);
            if segments.iter().flatten().any(|p|!finite_point(*p)){continue;}
            for segment in segments{
                if segment_hits_rect(segment[0],segment[1],title)||segment_hits_rect(segment[0],segment[1],note){
                    out.push(issue(DrawingProblemCode.AnnotationCollision,Some(&d.dimension_id),"dimension line or extension crosses the reserved title-block or note band"));
                }
                for (j,other) in dims.iter().enumerate(){
                    if i==j{continue;}
                    let width=(other.formatted_text.chars().count().max(1) as f64*1.5).max(4.0);
                    let a=other.anchor_mm;
                    let label=[a[0]-width/2.0,a[1]-1.5,a[0]+width/2.0,a[1]+1.5];
                    if segment_hits_rect(segment[0],segment[1],label){
                        out.push(issue(DrawingProblemCode::AnnotationCollision,Some(&d.dimension_id),format!("dimension line or extension crosses label '{}'",other.dimension_id)));
                    }
                    if i<j&&dimension_segments(other).iter().any(|other_segment|segments_intersect(segment[0],segment[1],other_segment[0],other_segment[1])){
                        out.push(issue(DrawingProblemCode::AnnotationCollision,Some(&d.dimension_id),format!("dimension line or extension crosses dimension '{}'",other.dimension_id)));
                    }
                }
            }
        }
    }
    for (sheet_number,sheet) in &sheets {
        let mut note_y=14.0;
        let mut note_labels:Vec<(String,[f64;4])>=Vec::new();
        for n in &spec.notes {
            if let Some(id)=&n.view_id {
                let Some(view)=plan.views.iter().find(|v|&v.view_id==id) else {
                    out.push(issue(DrawingProblemCode::MissingView,Some(&n.id),format!("note references missing view '{id}'")));
                    continue;
                };
                if view.sheet_number!=*sheet_number { continue; }
            }
            let left=(sheet.width_mm-160.0).max(12.0);
            let text=format!("NOTE {}: {}",n.id,n.text);
            let note_width=text.chars().count() as f64*1.6;
            let note_rect=note_label_rect(note_y,note_width);
            let title_rect=[(sheet.width_mm-160.0).max(12.0),10.0,(sheet.width_mm-160.0).max(12.0)+150.0,38.0];
            if overlap(note_rect,title_rect){
                out.push(issue(DrawingProblemCode::AnnotationCollision,Some(&n.id),format!("note '{}' overlaps the title block on sheet {}",n.id,sheet_number)));
            }
            for (other_id,other_rect) in &note_labels {
                if overlap(note_rect,*other_rect){
                    out.push(issue(DrawingProblemCode::AnnotationCollision,Some(&n.id),format!("note '{}' overlaps note '{}' on sheet {}",n.id,other_id,sheet_number)));
                }
            }
            note_labels.push((n.id.clone(),note_rect));
            if let Some(dimension_labels)=labels.get(sheet_number){
                for (dimension_id,label_rect) in dimension_labels {
                    if overlap(note_rect,*label_rect){
                        out.push(issue(DrawingProblemCode::AnnotationCollision,Some(dimension_id),format!("dimension label overlaps note '{}' on sheet {}",n.id,sheet_number)));
                    }
                }
            }
            if note_width>left-24.0||note_y>38.0 {
                out.push(issue(DrawingProblemCode::LayoutOverflow,Some(&n.id),format!("note exceeds reserved note band on sheet {sheet_number}")));
            }
            note_y+=4.5;
        }
    }
    // Keep diagnostics stable and actionable: the same serialized leader can
    // intersect several of another dimension's segments, but one pair should
    // produce one collision finding rather than a flood of duplicates.
    let mut collision_keys=BTreeSet::new();
    out.retain(|problem|{
        if problem.code!=DrawingProblemCode::AnnotationCollision{return true;}
        collision_keys.insert((problem.item_id.clone(),problem.message.clone()))
    });
    out
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn detects_overlapping_rectangles(){assert!(overlap([0.0,0.0,10.0,4.0],[9.0,2.0,12.0,6.0]));}
    #[test]fn allows_touching_rectangles(){assert!(!overlap([0.0,0.0,10.0,4.0],[10.0,0.0,12.0,4.0]));}
    #[test]fn audits_rendered_dimension_lines_and_extensions(){
        let d=super::super::PlannedDimension{dimension_id:"a".into(),view_id:"v".into(),sheet_number:1,value_mm:1.0,formatted_text:"1".into(),anchor_mm:[5.0,10.0],witness_points_mm:[[0.0,0.0],[10.0,0.0]],angle_geometry:None,kind:super::super::DimensionKind::Linear,basis:"test".into()};
        let segments=dimension_segments(&d);
        assert_eq!(segments[0],[[0.0,0.0],[0.0,10.0]]);
        assert_eq!(segments[1],[[10.0,0.0],[10.0,10.0]]);
        assert_eq!(segments[2],[[0.0,10.0],[10.0,10.0]]);
        assert!(segment_hits_rect([0.0,5.0],[20.0,5.0],[8.0,0.0,12.0,10.0]));
    }
    #[test]fn angular_arc_audit_geometry_is_segmented_for_collision_checks(){
        let d=super::super::PlannedDimension{
            dimension_id:"angle".into(),view_id:"front".into(),sheet_number:1,value_mm:90.0,
            formatted_text:"90.00°".into(),anchor_mm:[50.0,63.0],
            witness_points_mm:[[58.0,50.0],[50.0,58.0]],
            angle_geometry:Some(super::super::PlannedAngleGeometry{
                center_mm:[50.0,50.0],start_angle_rad:0.0,
                sweep_rad:std::f64::consts::FRAC_PI_2,radius_mm:8.0,
            }),
            kind:super::super::DimensionKind::Angle,basis:"exact OCCT edges".into(),
        };
        let segments=dimension_segments(&d);
        assert_eq!(segments.len(),24);
        assert!((segments[0][0][0]-58.0).abs()<1.0e-9);
        assert!((segments[23][1][1]-58.0).abs()<1.0e-9);
        assert!(segments.iter().any(|segment|segment_hits_rect(segment[0],segment[1],[55.0,55.0,57.0,57.0])));
    }
    #[test]fn note_label_bounds_match_reserved_note_band(){
        let note=note_label_rect(14.0,40.0);
        assert_eq!(note,[12.0,12.75,52.0,15.25]);
        assert!(overlap(note,[40.0,13.0,60.0,15.0]));
        assert!(!overlap(note,[53.0,13.0,60.0,15.0]));
    }
    #[test]fn note_text_collision_detects_title_block_intersection(){
        let title=[260.0,10.0,410.0,38.0];
        assert!(!overlap(note_label_rect(14.0,240.0),title));
        assert!(overlap(note_label_rect(14.0,250.0),title));
    }
    #[test]fn rejects_non_finite_annotation_points(){
        assert!(!finite_point([f64::NAN,12.0]));
        assert!(!finite_point([12.0,f64::INFINITY]));
        assert!(finite_point([12.0,12.0]));
    }
}
