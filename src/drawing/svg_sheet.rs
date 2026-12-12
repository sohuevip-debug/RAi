//! Complete-sheet SVG composition from the native drawing spec and resolved plan.
//!
//! Geometry remains vector output. Exact analytic entities are preserved where
//! SVG has a native primitive; NURBS use the explicitly tolerance-controlled
//! path conversion in this module. Dimensions, notes, view labels, frame and
//! title block are composed in sheet coordinates, not baked into model geometry.

use std::fmt::Write as _;
use super::{DimensionKind, DrawingPlan, DrawingSpec};
use super::projection::{Curve2, CurveVisibility, Point2, ProjectionResult, ProjectedCurve};

fn sheet_projection_bounds(projection:&ProjectionResult)->Option<[f64;4]>{
    let mut b=[f64::INFINITY,f64::INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY];
    let mut add=|x:f64,y:f64|{b[0]=b[0].min(x);b[1]=b[1].min(y);b[2]=b[2].max(x);b[3]=b[3].max(y);};
    for c in &projection.curves{
        match &c.geometry{
            Curve2::Line{start,end}=>{add(start.x,start.y);add(end.x,end.y);}
            Curve2::Circle{center,radius}|Curve2::CircularArc{center,radius,..}=>{
                add(center.x-radius,center.y-radius);add(center.x+radius,center.y+radius);
            }
            Curve2::Ellipse{center,major_axis,major_radius,minor_radius}=>{
                let ux=major_axis.x*major_radius;let uy=major_axis.y*major_radius;
                let vx=-major_axis.y*minor_radius;let vy=major_axis.x*minor_radius;
                let rx=(ux*ux+vx*vx).sqrt();let ry=(uy*uy+vy*vy).sqrt();
                add(center.x-rx,center.y-ry);add(center.x+rx,center.y+ry);
            }
            Curve2::Nurbs{poles,..}=>for p in poles{add(p.x,p.y);},
        }
    }
    if b.iter().all(|v|v.is_finite()){Some(b)}else{None}
}
fn svg_text(out:&mut String,x:f64,y:f64,height:f64,value:&str,anchor:&str){
    let _=writeln!(out,"<text x=\"{x:.4}\" y=\"{y:.4}\" font-family=\"Arial,sans-serif\" font-size=\"{height:.3}\" text-anchor=\"{anchor}\" fill=\"#111\">{}</text>",xml_escape(value));
}
fn line(out:&mut String,a:[f64;2],b:[f64;2],class:&str){
    let _=writeln!(out,"<line x1=\"{:.4}\" y1=\"{:.4}\" x2=\"{:.4}\" y2=\"{:.4}\" class=\"{class}\"/>",a[0],a[1],b[0],b[1]);
}
fn sheet_y(height:f64,y:f64)->f64{height-y}

/// Render one complete sheet. The caller supplies the already resolved
/// revision-bound DrawingPlan; unresolved or unsupported author intents fail closed.
pub fn write_sheet_svg(
    spec:&DrawingSpec,plan:&DrawingPlan,projections:&[ProjectionResult],sheet_number:u8,
    options:super::svg::SvgExportOptions,
)->Result<String,String>{
    let audit = super::validation::audit_drawing_plan(spec, plan, projections);
    if !audit.is_empty() {
        return Err(format!("drawing pre-release audit failed: {}", audit.iter().map(|p| p.message.as_str()).collect::<Vec<_>>().join("; ")));
    }
    if spec.id!=plan.drawing_id||spec.model_document_id!=plan.model_document_id||spec.model_revision!=plan.model_revision{
        return Err("drawing specification and plan identity/revision do not match".into());
    }
    if !plan.is_complete(){return Err("cannot export an incomplete drawing plan".into());}
    if !options.nurbs_chord_tolerance.is_finite()||options.nurbs_chord_tolerance<=0.0{
        return Err("NURBS chord tolerance must be finite and positive".into());
    }
    let sheet=plan.sheets.iter().find(|s|s.number==sheet_number).ok_or_else(||format!("sheet {sheet_number} does not exist"))?;
    let placed:Vec<_>=plan.views.iter().filter(|v|v.sheet_number==sheet_number).collect();
    if placed.is_empty(){return Err(format!("sheet {sheet_number} has no placed views"));}
    let mut resolved=Vec::new();
    for placement in &placed{
        let projection=projections.iter().find(|p|p.view_id==placement.view_id)
            .ok_or_else(||format!("missing exact projection for view '{}'",placement.view_id))?;
        let errors=projection.validate_for_model(&spec.model_document_id,spec.model_revision,&placement.view_id);
        if !errors.is_empty(){return Err(format!("view '{}' has stale/invalid projection: {}",placement.view_id,errors.join("; ")));}
        let bounds=sheet_projection_bounds(projection).ok_or_else(||format!("view '{}' has no drawable geometry",placement.view_id))?;
        resolved.push((*placement,projection,bounds));
    }
    for intent in &spec.dimensions{
        if !plan.dimensions.iter().any(|d|d.dimension_id==intent.id){
            return Err(format!("dimension '{}' has not been resolved from OCCT topology",intent.id));
        }
    }
    for d in &plan.dimensions{
        let intent=spec.dimensions.iter().find(|i|i.id==d.dimension_id).ok_or_else(||format!("planned dimension '{}' has no intent",d.dimension_id))?;
        let view=plan.views.iter().find(|v|v.view_id==d.view_id).ok_or_else(||format!("dimension '{}' references an unplaced view",d.dimension_id))?;
        if intent.view_id!=d.view_id||intent.kind!=d.kind||view.sheet_number!=d.sheet_number{
            return Err(format!("dimension '{}' is inconsistent with its intent or sheet placement",d.dimension_id));
        }
        if d.kind == DimensionKind::Angle && d.angle_geometry.is_none() {
            return Err(format!("angle dimension '{}' has no resolved arc geometry",d.dimension_id));
        }
        if (dimension d.kind == DimensionKind::Angle) != dimension d.angle_geometry.is_some() {
            return Err(format!("dimension '{}' has inconsistent angular geometry", dimension d.dimension_id));
        }
        if !matches!(d.kind,DimensionKind::Linear|DimensionKind::Coordinate|DimensionKind::Radius|DimensionKind::Diameter|DimensionKind::HoleCallout|DimensionKind::Angle){
            return Err(format!("dimension '{}' is not yet supported by SVG sheet renderer",d.dimension_id));
        }
    }

    let w=sheet.width_mm;let h=sheet.height_mm;
    let mut out=String::new();
    let _=writeln!(out,"<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let _=writeln!(out,"<svg xmlns=\"http://www.w3.org/2000/svg\" version=\"1.1\" width=\"{w:.3}mm\" height=\"{h:.3}mm\" viewBox=\"0 0 {w:.3} {h:.3}\">");
    let _=writeln!(out,"<metadata>drawing={};model={};revision={};sheet={}/{};standard={:?};units={:?};nurbs_chord_tolerance={:.9}</metadata>",
        xml_escape(&spec.id),xml_escape(&spec.model_document_id),spec.model_revision,sheet_number,plan.sheets.len(),spec.standard,spec.units,options.nurbs_chord_tolerance);
    let _=writeln!(out,"<defs><marker id=\"dim-arrow\" markerWidth=\"3\" markerHeight=\"3\" refX=\"1.5\" refY=\"1.5\" orient=\"auto-start-reverse\"><path d=\"M 3 0 L 0 1.5 L 3 3\" fill=\"none\" stroke=\"#111\" stroke-width=\"0.35\"/></marker></defs>");
    let _=writeln!(out,"<style>.frame,.title-grid{{fill:none;stroke:#222;stroke-width:0.25}}.view-geometry{{fill:none}}.dim-line{{stroke:#111;stroke-width:0.18;marker-start:url(#dim-arrow);marker-end:url(#dim-arrow)}}.extension{{stroke:#555;stroke-width:0.15}}.dim-text{{font-family:Arial,sans-serif;font-size:3px;fill:#111}}</style>");

    // ISO-style frame.
    let left=10.0;let bottom=10.0;let right=w-10.0;let top=h-10.0;
    let _=writeln!(out,"<rect class=\"frame\" x=\"{left}\" y=\"{:.4}\" width=\"{:.4}\" height=\"{:.4}\"/>",sheet_y(h,top),right-left,top-bottom);

    // Model geometry is independently transformed per view. The negative Y
    // scale converts model-up into SVG-down without flipping annotation text.
    for (placement,projection,bounds) in &resolved{
        let sx=placement.scale.factor();
        let _=writeln!(out,"<g class=\"view-geometry\" transform=\"translate({:.6} {:.6}) scale({:.9} {:.9}) translate({:.9} {:.9})\">",
            placement.center_mm[0],sheet_y(h,placement.center_mm[1]),sx,-sx,-(bounds[0]+bounds[2])*0.5,-(bounds[1]+bounds[3])*0.5);
        for curve in &projection.curves{write_svg_curve(&mut out,curve,options.nurbs_chord_tolerance)?;}
        let _=writeln!(out,"</g>");
        let scale_label=if placement.scale.numerator==1{format!("1:{}",placement.scale.denominator)}else{format!("{}:{}",placement.scale.numerator,placement.scale.denominator)};
        svg_text(&mut out,placement.bounds_mm[0],sheet_y(h,placement.bounds_mm[3]+3.0),2.5,&format!("{}  {}",placement.view_id,scale_label),"start");
    }

    // Dimensions: witness extensions, offset dimension line, arrows and value.
    for d in plan.dimensions.iter().filter(|d|d.sheet_number==sheet_number){
        if let Some(arc) = &d.angle_geometry {
            let start = arc.start_angle_rad;
            let end = start + arc.sweep_rad;
            let sx = arc.center_mm[0] + arc.radius_mm * start.cos();
            let sy = arc.center_mm[1] + arc.radius_mm * start.sin();
            let ex = arc.center_mm[0] + arc.radius_mm * end.cos();
            let ey = arc.center_mm[1] + arc.radius_mm * end.sin();
            let large = if arc.sweep_rad > std::f64::consts::PI { 1 } else { 0 };
            let _ = writeln!(out,
                "<path class=\"dim-line\" d=\"M {:.3} {:.3} A {:.3} {:.3} 0 {} 0 {:.3} {:.3}\" marker-start=\"url(#dim-arrow)\" marker-end=\"url(#dim-arrow)\"/>",
                sx, sheet_y(h,sy), arc.radius_mm, arc.radius_mm, large, ex, sheet_y(h,ey));
            svg_text(&mut out,d.anchor_mm[0],sheet_y(h,d.anchor_mm[1]),2.5,&d.formatted_text,"middle");
            continue;
        }
        let [a,b]=d.witness_points_mm;let mid=[(a[0]+b[0])*0.5,(a[1]+b[1])*0.5];
        let off=[d.anchor_mm[0]-mid[0],d.anchor_mm[1]-mid[1]];
        let p0=[a[0]+off[0],a[1]+off[1]];let p1=[b[0]+off[0],b[1]+off[1]];
        let norm=off[0].hypot(off[1]).max(1.0e-9);let ext=[off[0]/norm*1.5,off[1]/norm*1.5];
        line(&mut out,[a[0],sheet_y(h,a[1])],[p0[0]+ext[0],sheet_y(h,p0[1]+ext[1])],"extension");
        line(&mut out,[b[0],sheet_y(h,b[1])],[p1[0]+ext[0],sheet_y(h,p1[1]+ext[1])],"extension");
        line(&mut out,[p0[0],sheet_y(h,p0[1])],[p1[0],sheet_y(h,p1[1])],"dim-line");
        svg_text(&mut out,(p0[0]+p1[0])*0.5,sheet_y(h,(p0[1]+p1[1])*0.5+1.8),2.5,&d.formatted_text,"middle");
    }

    // Notes occupy the lower-left reserved band; overflow is a hard error.
    let title_x=(w-160.0).max(12.0);let title_y=10.0;let title_top=38.0;
    let mut note_y=14.0;
    for note in &spec.notes{
        if let Some(view_id)=&note.view_id{
            let note_view=plan.views.iter().find(|v|&v.view_id==view_id).ok_or_else(||format!("note '{}' references an unplaced view",note.id))?;
            if note_view.sheet_number!=sheet_number{continue;}
        }
        let value=format!("NOTE {}: {}",note.id,note.text);
        if value.chars().count() as f64*1.6>title_x-24.0||note_y>title_top{
            return Err(format!("notes exceed reserved area on sheet {sheet_number}; refusing to clip '{}'",note.id));
        }
        svg_text(&mut out,12.0,sheet_y(h,note_y),2.5,&value,"start");
        note_y+=4.5;
    }

    // Structured title block with explicit row separators.
    let tx=title_x;let ty=title_y;let tw=150.0;let th=28.0;
    let _=writeln!(out,"<rect class=\"frame\" x=\"{tx:.3}\" y=\"{:.3}\" width=\"{tw:.3}\" height=\"{th:.3}\"/>",sheet_y(h,ty+th));
    for offset in [7.0,14.0,21.0]{
        let y=sheet_y(h,ty+offset);
        line(&mut out,[tx,y],[tx+tw,y],"title-grid");
    }
    let rows=[
        format!("DRAWING {}   REV {}   SHEET {}/{}",spec.title_block.drawing_number,spec.title_block.revision,sheet_number,plan.sheets.len()),
        spec.title_block.title.clone(),
        format!("MATERIAL {}",spec.title_block.material),
        format!("DRAWN BY {}   CHECKED BY {}",spec.title_block.drawn_by,spec.title_block.checked_by),
    ];
    for (index,value) in rows.iter().enumerate(){
        if !value.trim().is_empty(){svg_text(&mut out,tx+2.0,sheet_y(h,ty+2.0+index as f64*7.0),2.5,value,"start");}
    }
    let _=writeln!(out,"</svg>");
    Ok(out)
}

/// Export every planned sheet in sheet-number order. A failure aborts the
/// batch rather than returning a misleading partial deliverable.
pub fn write_drawing_svg_sheets(
    spec:&DrawingSpec,plan:&DrawingPlan,projections:&[ProjectionResult],options:super::svg::SvgExportOptions,
)->Result<Vec<(u8,String)>,String>{
    let mut outputs=Vec::with_capacity(plan.sheets.len());
    let mut sheets:Vec<_>=plan.sheets.iter().collect();
    sheets.sort_by_key(|sheet|sheet.number);
    for sheet in sheets{
        outputs.push((sheet.number,write_sheet_svg(spec,plan,projections,sheet.number,options)?));
    }
    if outputs.is_empty(){return Err("drawing plan contains no sheets".into());}
    Ok(outputs)
}

#[cfg(test)]
mod tests{
    use super::*;
    use crate::drawing::{plan_projection_layout,DrawingStandard,DrawingUnits,DrawingNote,DimensionIntent,DimensionKind,PlacementPreference,PlannedDimension,NoteKind,SheetPolicy,TitleBlock,ViewIntent,ViewKind};
    use crate::drawing::projection::{CurveRole,Point3,ProjectionFrame};
    fn fixture()->(DrawingSpec,DrawingPlan,Vec<ProjectionResult>){
        let spec=DrawingSpec{schema_version:1,id:"sheet-svg".into(),model_document_id:"part".into(),model_revision:9,
            standard:DrawingStandard::Iso,units:DrawingUnits::Millimeter,sheet:SheetPolicy::default(),
            title_block:TitleBlock{drawing_number:"P-009".into(),title:"Test bracket".into(),revision:"A".into(),material:"S355".into(),..TitleBlock::default()},
            views:vec![ViewIntent{id:"front".into(),kind:ViewKind::Front,scale:None},ViewIntent{id:"top".into(),kind:ViewKind::Top,scale:None}],
            dimensions:Vec::new(),notes:vec![DrawingNote{id:"N1".into(),text:"Deburr edges".into(),kind:NoteKind::Manufacturing,view_id:None}]};
        let projections=spec.views.iter().map(|v|ProjectionResult{schema_version:1,model_document_id:"part".into(),model_revision:9,view_id:v.id.clone(),
            frame:ProjectionFrame{origin:Point3{x:0.0,y:0.0,z:0.0},right:Point3{x:1.0,y:0.0,z:0.0},up:Point3{x:0.0,y:1.0,z:0.0},direction:Point3{x:0.0,y:0.0,z:1.0}},
            tolerance:1e-6,curves:vec![ProjectedCurve{id:format!("{}-edge",v.id),visibility:CurveVisibility::Visible,role:CurveRole::SharpEdge,
                geometry:Curve2::Line{start:Point2{x:-20.0,y:-10.0},end:Point2{x:20.0,y:10.0}},source_edges:Vec::new()}]}).collect::<Vec<_>>();
        let plan=plan_projection_layout(&spec,&projections);
        (spec,plan,projections)
    }
    #[test]fn composes_multiple_views_frame_title_and_notes(){
        let (spec,plan,projections)=fixture();
        let svg=write_sheet_svg(&spec,&plan,&projections,1,super::super::svg::SvgExportOptions::default()).unwrap();
        assert!(svg.contains("<svg"));assert_eq!(svg.matches(r#"class="view-geometry""#).count(),2);
        assert!(svg.contains("DRAWING P-009"));assert!(svg.contains("Test bracket"));assert!(svg.contains("NOTE N1: Deburr edges"));
        assert!(svg.contains("revision=9"));assert!(svg.ends_with("</svg>"));
    }
    #[test]fn renders_resolved_dimensions_with_witnesses_and_arrows(){
        use crate::cad::{FeatureId,TopologyReference,TopologyReferenceKind};
        let (mut spec,mut plan,projections)=fixture();
        spec.dimensions.push(DimensionIntent{id:"width".into(),view_id:"front".into(),kind:DimensionKind::Linear,
            references:vec![
                TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Vertex,persistent_name:"v-left".into()},
                TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Vertex,persistent_name:"v-right".into()},
            ],placement:PlacementPreference::Automatic,prefix:None,suffix:None});
        plan.dimensions.push(PlannedDimension{dimension_id:"width".into(),view_id:"front".into(),sheet_number:1,
            value_mm:40.0,formatted_text:"40.00 mm".into(),anchor_mm:[150.0,150.0],
            witness_points_mm:[[130.0,140.0],[170.0,140.0]],angle_geometry:None,kind:DimensionKind::Linear,basis:"OCCT topology".into()});
        let svg=write_sheet_svg(&spec,&plan,&projections,1,super::super::svg::SvgExportOptions::default()).unwrap();
        assert!(svg.contains("marker-start:url(#dim-arrow)"));
        assert!(svg.contains("40.00 mm"));
        assert!(svg.contains(r#"class="extension""#));
    }
    #[test]fn renders_native_angular_arc_and_degree_label(){
        use crate::cad::{FeatureId,TopologyReference,TopologyReferenceKind};
        let (mut spec,mut plan,projections)=fixture();
        spec.dimensions.push(DimensionIntent{id:"angle".into(),view_id:"front".into(),kind:DimensionKind::Angle,
            references:vec![
                TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Edge,persistent_name:"edge-a".into()},
                TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Edge,persistent_name:"edge-b".into()},
            ],placement:PlacementPreference::Automatic,prefix:None,suffix:None});
        plan.dimensions.push(PlannedDimension{dimension_id:"angle".into(),view_id:"front".into(),sheet_number:1,
            value_mm:90.0,formatted_text:"90.00°".into(),anchor_mm:[150.0,163.0],
            witness_points_mm:[[158.0,150.0],[150.0,158.0]],
            angle_geometry:Some(crate::drawing::PlannedAngleGeometry{
                center_mm:[150.0,150.0],start_angle_rad:0.0,sweep_rad:std::f64::consts::FRAC_PI_2,radius_mm:8.0,
            }),kind:DimensionKind::Angle,basis:"exact OCCT edge tangents".into()});
        let svg=write_sheet_svg(&spec,&plan,&projections,1,super::super::svg::SvgExportOptions::default()).unwrap();
        assert!(svg.contains(" A 8.000 8.000 0 0 0 "));
        assert!(svg.contains("90.00°"));
    }
    #[test]fn exports_all_sheets_in_deterministic_order(){
        let (mut spec,_,mut projections)=fixture();
        for index in 0..5{
            let id=format!("extra-{index}");
            spec.views.push(ViewIntent{id:id.clone(),kind:ViewKind::Front,scale:None});
            let mut projection=projections[0].clone();
            projection.view_id=id.clone();
            projection.curves[0].id=format!("{id}-edge");
            projections.push(projection);
        }
        let plan=plan_projection_layout(&spec,&projections);
        assert!(plan.is_complete(),"{:?}",plan.problems);
        let outputs=write_drawing_svg_sheets(&spec,&plan,&projections,super::super::svg::SvgExportOptions::default()).unwrap();
        assert_eq!(outputs.iter().map(|(number,_)|*number).collect::<Vec<_>>(),vec![1,2]);
        assert!(outputs.iter().all(|(_,svg)|svg.starts_with("<?xml")));
    }
    #[test]fn rejects_stale_plan_and_missing_sheet(){
        let (spec,mut plan,projections)=fixture();
        plan.model_revision+=1;
        assert!(write_sheet_svg(&spec,&plan,&projections,1,super::super::svg::SvgExportOptions::default()).is_err());
        let (spec,plan,projections)=fixture();
        assert!(write_sheet_svg(&spec,&plan,&projections,9,super::super::svg::SvgExportOptions::default()).is_err());
    }
}
