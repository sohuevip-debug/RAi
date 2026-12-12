//! Renderer-independent pre-release audit for native engineering drawings.
use std::collections::BTreeMap;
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
        let width=(d.formatted_text.chars().count().max(1) as f64*1.5).max(4.0);
        let cx=d.anchor_mm[0];let cy=d.anchor_mm[1];
        let label=[cx-width/2.0,cy-1.5,cx+width/2.0,cy+1.5];labels.entry(d.sheet_number).or_default().push((d.dimension_id.clone(),label));
        let tx=(s.width_mm-160.0).max(12.0);
        if overlap(label,[tx,10.0,tx+150.0,38.0]){out.push(issue(DrawingProblemCode.AnnotationCollision,Some(&d.dimension_id),"dimension label collides with title block"));}
    }
    for (sheet,items) in &labels{for i in 0..items.len(){for j in i+1..items.len(){if overlap(items[i].1,items[j].1){
        out.push(issue(DrawingProblemCode.AnnotationCollision,Some(&items[j].0),format!("dimension label overlaps '{}' on sheet {}",items[i].0,sheet)));
    }}}}
    for (sheet_number,sheet) in &sheets {
        let mut note_y=14.0;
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
            if text.chars().count() as f64*1.6>left-24.0||note_y>38.0 {
                out.push(issue(DrawingProblemCode::LayoutOverflow,Some(&n.id),format!("note exceeds reserved note band on sheet {sheet_number}")));
            }
            note_y+=4.5;
        }
    }
    out
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn detects_overlapping_rectangles(){assert!(overlap([0.0,0.0,10.0,4.0],[9.0,2.0,12.0,6.0]));}
    #[test]fn allows_touching_rectangles(){assert!(!overlap([0.0,0.0,10.0,4.0],[10.0,0.0,12.0,4.0]));}
    #[test]fn rejects_non_finite_annotation_points(){
        assert!(!finite_point([f64::NAN,12.0]));
        assert!(!finite_point([12.0,f64::INFINITY]));
        assert!(finite_point([12.0,12.0]));
    }
}
