//! SVG renderer for revision-bound OCCT drawing projections.
//!
//! Analytic lines, circles, circular arcs and ellipses remain native SVG
//! primitives. General rational/non-rational NURBS are adaptively flattened
//! with an explicit caller-supplied chord tolerance because SVG has no native
//! general NURBS entity. The tolerance is recorded in the SVG metadata; failure
//! to meet it is an error, never a silent low-resolution fallback.

use std::fmt::Write as _;
use super::projection::{Curve2, CurveVisibility, ProjectionResult, ProjectedCurve};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SvgExportOptions {
    /// Target model-space chord deviation for adaptive NURBS polyline output (sampled, not a certified bound).
    pub nurbs_chord_tolerance: f64,
    /// Extra margin around projected geometry, in model units.
    pub margin: f64,
}
impl Default for SvgExportOptions {
    fn default() -> Self { Self { nurbs_chord_tolerance: 0.05, margin: 5.0 } }
}

type HPoint = [f64; 3];

fn add(a: HPoint, b: HPoint, t: f64) -> HPoint {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}
fn distance_to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx=b[0]-a[0]; let dy=b[1]-a[1];
    let len=dx*dx+dy*dy;
    if len <= f64::EPSILON { return ((p[0]-a[0]).powi(2)+(p[1]-a[1]).powi(2)).sqrt(); }
    let t=(((p[0]-a[0])*dx+(p[1]-a[1])*dy)/len).clamp(0.0,1.0);
    (((p[0]-(a[0]+t*dx)).powi(2)+(p[1]-(a[1]+t*dy)).powi(2))).sqrt()
}

fn evaluate_nurbs(
    degree: usize, poles: &[[f64;2]], weights: &[f64], knots: &[f64], u: f64,
) -> Result<[f64;2], String> {
    if poles.len() <= degree || knots.len() != poles.len()+degree+1 {
        return Err("NURBS control net and expanded knot vector are inconsistent".into());
    }
    let n=poles.len()-1;
    let mut span=degree;
    if u >= knots[n+1] { span=n; }
    else {
        for i in degree..=n {
            if u >= knots[i] && u < knots[i+1] { span=i; break; }
        }
    }
    let mut d=Vec::with_capacity(degree+1);
    for j in 0..=degree {
        let index=span-degree+j;
        let w=if weights.is_empty(){1.0}else{weights[index]};
        d.push([poles[index][0]*w,poles[index][1]*w,w]);
    }
    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let i=span-degree+j;
            let denom=knots[i+degree+1-r]-knots[i];
            let alpha=if denom.abs()<=f64::EPSILON {0.0}else{(u-knots[i])/denom};
            d[j]=add(d[j-1],d[j],alpha);
        }
    }
    let p=d[degree];
    if !p[2].is_finite() || p[2].abs()<=1.0e-14 {
        return Err("NURBS evaluation produced a zero or non-finite homogeneous weight".into());
    }
    let point=[p[0]/p[2],p[1]/p[2]];
    if point.iter().any(|v|!v.is_finite()) { return Err("NURBS evaluation produced a non-finite point".into()); }
    Ok(point)
}

fn nurbs_points(curve:&Curve2,tolerance:f64)->Result<Vec<[f64;2]>,String>{
    let Curve2::Nurbs{degree,rational,periodic,reversed,first,last,poles,weights,knots,multiplicities}=curve else {unreachable!()};
    if *periodic { return Err("periodic NURBS SVG export is not supported until periodic closure is proven".into()); }
    let mut expanded=Vec::new();
    for (k,m) in knots.iter().zip(multiplicities) {
        for _ in 0..*m { expanded.push(*k); }
    }
    if expanded.len()!=poles.len()+*degree as usize+1 {
        return Err("NURBS expanded knot vector has an invalid length".into());
    }
    let n=poles.len()-1;
    if *first < expanded[*degree as usize]-1.0e-12 || *last > expanded[n+1]+1.0e-12 {
        return Err("NURBS trim interval lies outside the active knot domain".into());
    }
    let effective_weights=if *rational {weights.to_vec()} else {Vec::new()};
    let eval=|t:f64| {
        let u=if *reversed {*last-t*(*last-*first)}else{*first+t*(*last-*first)};
        evaluate_nurbs(*degree as usize,&poles.iter().map(|p|[p.x,p.y]).collect::<Vec<_>>(),&effective_weights,&expanded,u)
    };
    let p0=eval(0.0)?; let p1=eval(1.0)?;
    fn split<F:Fn(f64)->Result<[f64;2],String>>(
        eval:&F,t0:f64,p0:[f64;2],t1:f64,p1:[f64;2],tol:f64,depth:u8,out:&mut Vec<[f64;2]>
    )->Result<(),String>{
        let tm=(t0+t1)*0.5; let tq1=(t0+tm)*0.5; let tq3=(tm+t1)*0.5;
        let pm=eval(tm)?; let pq1=eval(tq1)?; let pq3=eval(tq3)?;
        let error=distance_to_segment(pm,p0,p1).max(distance_to_segment(pq1,p0,p1)).max(distance_to_segment(pq3,p0,p1));
        if error<=tol {out.push(p1);return Ok(());}
        if depth>=22 {return Err(format!("NURBS subdivision did not meet chord tolerance {tol}"));}
        split(eval,t0,p0,tm,pm,tol,depth+1,out)?;
        split(eval,tm,pm,t1,p1,tol,depth+1,out)
    }
    let mut points=vec![p0];
    split(&eval,0.0,p0,1.0,p1,tolerance,0,&mut points)?;
    Ok(points)
}

fn sample_curve(curve:&ProjectedCurve,tolerance:f64)->Result<Vec<[f64;2]>,String>{
    let pts=match &curve.geometry{
        Curve2::Line{start,end}=>vec![[start.x,start.y],[end.x,end.y]],
        Curve2::Circle{center,radius}=> (0..=96).map(|i|{let a=std::f64::consts::TAU*i as f64/96.0;[center.x+radius*a.cos(),center.y+radius*a.sin()]}).collect(),
        Curve2::CircularArc{center,radius,start_angle,end_angle,clockwise}=>{
            let delta=if *clockwise {(*start_angle-*end_angle).rem_euclid(std::f64::consts::TAU)} else {(*end_angle-*start_angle).rem_euclid(std::f64::consts::TAU)};
            (0..=48).map(|i|{let sign=if *clockwise{-1.0}else{1.0};let a=*start_angle+sign*delta*i as f64/48.0;[center.x+radius*a.cos(),center.y+radius*a.sin()]}).collect()
        }
        Curve2::Ellipse{center,major_axis,major_radius,minor_radius}=>{
            let angle=major_axis.y.atan2(major_axis.x);
            (0..=96).map(|i|{let t=std::f64::consts::TAU*i as f64/96.0;let x=major_radius*t.cos();let y=minor_radius*t.sin();[center.x+x*angle.cos()-y*angle.sin(),center.y+x*angle.sin()+y*angle.cos()]}).collect()
        }
        Curve2::Nurbs{..}=>nurbs_points(&curve.geometry,tolerance)?,
    };
    Ok(pts)
}

pub(super) fn xml_escape(value:&str)->String{
    value.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;").replace('"',"&quot;").replace('\'',"&apos;")
}
fn stroke(curve:&ProjectedCurve)->(&'static str,&'static str){
    match curve.visibility {
        CurveVisibility::Hidden=>("#777","stroke-dasharray=\"4 2\""),
        CurveVisibility::Section=>("#c33",""),
        CurveVisibility::Visible=>("#111",""),
    }
}
fn write_polyline(out:&mut String,points:&[[f64;2]]) {
    if let Some(first)=points.first(){let _=write!(out,"M {:.9} {:.9}",first[0],first[1]);}
    for p in points.iter().skip(1){let _=write!(out," L {:.9} {:.9}",p[0],p[1]);}
}

pub(super) fn write_svg_curve(out:&mut String,curve:&ProjectedCurve,tolerance:f64)->Result<(),String>{
    let (color,dash)=stroke(curve);
    let id=xml_escape(&curve.id);
    let common=format!("fill=\"none\" stroke=\"{color}\" stroke-width=\"0.25\" {dash} data-curve-id=\"{id}\"");
    match &curve.geometry{
        Curve2::Line{start,end}=>{let _=writeln!(out,"<line x1=\"{:.9}\" y1=\"{:.9}\" x2=\"{:.9}\" y2=\"{:.9}\" {common}/>",start.x,start.y,end.x,end.y);}
        Curve2::Circle{center,radius}=>{let _=writeln!(out,"<circle cx=\"{:.9}\" cy=\"{:.9}\" r=\"{:.9}\" {common}/>",center.x,center.y,radius);}
        Curve2::Ellipse{center,major_axis,major_radius,minor_radius}=>{
            let angle=-major_axis.y.atan2(major_axis.x).to_degrees();
            let _=writeln!(out,"<ellipse cx=\"{:.9}\" cy=\"{:.9}\" rx=\"{:.9}\" ry=\"{:.9}\" transform=\"rotate({angle:.9} {:.9} {:.9})\" {common}/>",center.x,center.y,major_radius,minor_radius,center.x,center.y);
        }
        Curve2::CircularArc{center,radius,start_angle,end_angle,clockwise}=>{
            let delta=if *clockwise{(*start_angle-*end_angle).rem_euclid(std::f64::consts::TAU)}else{(*end_angle-*start_angle).rem_euclid(std::f64::consts::TAU)};
            let sign=if *clockwise{-1.0}else{1.0};
            let a0=*start_angle;let a1=a0+sign*delta;
            let p0=[center.x+radius*a0.cos(),center.y+radius*a0.sin()];
            let p1=[center.x+radius*a1.cos(),center.y+radius*a1.sin()];
            let large=if delta>std::f64::consts::PI{1}else{0};
            let sweep=if *clockwise{0}else{1};
            let _=writeln!(out,"<path d=\"M {:.9} {:.9} A {:.9} {:.9} 0 {large} {sweep} {:.9} {:.9}\" {common}/>",p0[0],p0[1],radius,radius,p1[0],p1[1]);
        }
        _=>{
            let points=sample_curve(curve,tolerance)?;
            let mut path=String::new();write_polyline(&mut path,&points);
            let _=writeln!(out,"<path d=\"{path}\" {common} data-approximation=\"nurbs-chordal\" data-chord-tolerance=\"{tolerance:.9}\"/>");
        }
    }
    Ok(())
}

/// Render a projection to SVG. NURBS are polyline-approximated only at the
/// explicit chord tolerance in options; all analytic curve families remain
/// native SVG primitives. The output carries source model/revision metadata.
pub fn write_projection_svg(projection:&ProjectionResult,options:SvgExportOptions)->Result<String,String>{
    let errors=projection.validate_for_model(&projection.model_document_id,projection.model_revision,&projection.view_id);
    if !errors.is_empty(){return Err(format!("cannot export invalid projection: {}",errors.join("; ")));}
    if !options.nurbs_chord_tolerance.is_finite()||options.nurbs_chord_tolerance<=0.0||!options.margin.is_finite()||options.margin<0.0{
        return Err("SVG chord tolerance must be positive and margin must be finite and non-negative".into());
    }
    let mut bounds=[f64::INFINITY,f64::INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY];
    for curve in &projection.curves{
        for p in sample_curve(curve,options.nurbs_chord_tolerance)?{
            bounds[0]=bounds[0].min(p[0]);bounds[1]=bounds[1].min(p[1]);bounds[2]=bounds[2].max(p[0]);bounds[3]=bounds[3].max(p[1]);
        }
    }
    if !bounds[0].is_finite(){bounds=[0.0,0.0,1.0,1.0];}
    let margin=options.margin;
    let width=(bounds[2]-bounds[0]+2.0*margin).max(1.0e-6);
    let height=(bounds[3]-bounds[1]+2.0*margin).max(1.0e-6);
    let model=xml_escape(&projection.model_document_id);let view=xml_escape(&projection.view_id);
    let mut out=String::new();
    let _=writeln!(out,"<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let _=writeln!(out,"<svg xmlns=\"http://www.w3.org/2000/svg\" version=\"1.1\" viewBox=\"{:.9} {:.9} {:.9} {:.9}\" width=\"{width:.9}mm\" height=\"{height:.9}mm\">",bounds[0]-margin,-bounds[3]-margin,width,height);
    let _=writeln!(out,"<metadata>model={model};revision={};view={view};nurbs_chord_tolerance={:.9}</metadata>",projection.model_revision,options.nurbs_chord_tolerance);
    let _=writeln!(out,"<g transform=\"scale(1,-1)\">");
    for curve in &projection.curves{write_svg_curve(&mut out,curve,options.nurbs_chord_tolerance)?;}
    let _=writeln!(out,"</g></svg>");
    Ok(out)
}

#[cfg(test)]
mod tests{
    use super::*;
    use crate::drawing::projection::{CurveRole,Point2,Point3,ProjectionFrame};
    fn projection(geometry:Curve2)->ProjectionResult{
        ProjectionResult{schema_version:1,model_document_id:"part<&>".into(),model_revision:7,view_id:"front".into(),
            frame:ProjectionFrame{origin:Point3{x:0.0,y:0.0,z:0.0},right:Point3{x:1.0,y:0.0,z:0.0},up:Point3{x:0.0,y:1.0,z:0.0},direction:Point3{x:0.0,y:0.0,z:1.0}},
            tolerance:1e-6,curves:vec![ProjectedCurve{id:"edge-1".into(),visibility:CurveVisibility::Visible,role:CurveRole::SharpEdge,geometry,source_edges:Vec::new()}]}
    }
    #[test]fn analytic_curves_remain_native_svg_primitives(){
        let mut p=projection(Curve2::Circle{center:Point2{x:0.0,y:0.0},radius:5.0});
        p.curves.push(ProjectedCurve{id:"arc".into(),visibility:CurveVisibility::Hidden,role:CurveRole::Unknown,geometry:Curve2::CircularArc{center:Point2{x:0.0,y:0.0},radius:3.0,start_angle:0.0,end_angle:std::f64::consts::PI,clockwise:false},source_edges:Vec::new()});
        let svg=write_projection_svg(&p,SvgExportOptions::default()).unwrap();
        assert!(svg.contains("<circle"));assert!(svg.contains(" A "));assert!(svg.contains("stroke-dasharray"));
        assert!(svg.contains("part&lt;&amp;&gt;"));assert!(svg.contains("revision=7"));
    }
    #[test]fn nurbs_export_records_tolerance_and_uses_adaptive_subdivision(){
        let p=projection(Curve2::Nurbs{degree:2,rational:true,periodic:false,reversed:false,first:0.0,last:1.0,
            poles:vec![Point2{x:0.0,y:0.0},Point2{x:5.0,y:10.0},Point2{x:10.0,y:0.0}],
            weights:vec![1.0,0.7071067811865476,1.0],knots:vec![0.0,1.0],multiplicities:vec![3,3]});
        let svg=write_projection_svg(&p,SvgExportOptions{nurbs_chord_tolerance:0.01,margin:2.0}).unwrap();
        assert!(svg.contains("data-approximation=\"nurbs-chordal\""));assert!(svg.contains("data-chord-tolerance=\"0.010000000\""));
        assert!(svg.matches(" L ").count()>1);
    }
    #[test]fn rejects_periodic_nurbs_and_invalid_tolerance(){
        let p=projection(Curve2::Nurbs{degree:2,rational:false,periodic:true,reversed:false,first:0.0,last:1.0,
            poles:vec![Point2{x:0.0,y:0.0},Point2{x:1.0,y:0.0},Point2{x:1.0,y:1.0}],
            weights:vec![],knots:vec![0.0,1.0],multiplicities:vec![2,1]});
        assert!(write_projection_svg(&p,SvgExportOptions::default()).is_err());
        let p=projection(Curve2::Line{start:Point2{x:0.0,y:0.0},end:Point2{x:1.0,y:1.0}});
        assert!(write_projection_svg(&p,SvgExportOptions{nurbs_chord_tolerance:0.0,margin:1.0}).is_err());
    }
}
