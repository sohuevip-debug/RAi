//! Multi-page vector PDF renderer for revision-bound engineering drawing plans.
//!
//! Uses only native PDF path/text operators; no rasterized screenshot or external
//! PDF dependency. The page coordinate system is millimetres, scaled to PDF points.
use std::fmt::Write as _;
use super::{DimensionKind, DrawingPlan, DrawingSpec};
use super::projection::{Curve2, CurveVisibility, ProjectionResult, ProjectedCurve};

const PT_PER_MM:f64=72.0/25.4;
#[derive(Debug,Clone,Copy)]
pub struct PdfExportOptions { pub nurbs_chord_tolerance:f64 }
impl Default for PdfExportOptions { fn default()->Self{Self{nurbs_chord_tolerance:0.05}} }

fn push(out:&mut String,args:std::fmt::Arguments<'_>){let _=out.write_fmt(args);}
fn gdt_cell_ascii(value:&str)->String{
    value.replace("S⌀","SDIA").replace("⌀","DIA")
        .replace("⏤","STR").replace("⏥","FLAT").replace("○","CIRC")
        .replace("⌭","CYL").replace("⌒","PROF-L").replace("⌓","PROF-S")
        .replace("∥","PAR").replace("⟂","PERP").replace("∠","ANG")
        .replace("⌖","POS").replace("◎","CONC").replace("≡","SYM")
        .replace("↗↗","TRUN").replace("↗","RUN")
}
fn pdf_text(out:&mut String,x:f64,y:f64,size:f64,value:&str)->Result<(),String>{
    if !x.is_finite()||!y.is_finite()||!size.is_finite()||size<=0.0{return Err("invalid PDF text placement".into());}
    let mut encoded=String::new();
    for ch in value.chars(){
        let n=ch as u32;
        if n>127{return Err(format!("PDF base-font renderer currently accepts ASCII only; character U+{n:04X} requires an embedded Unicode font"));}
        match ch{'('=>encoded.push_str("\\("),')'=>encoded.push_str("\\)'),'\\'=>encoded.push_str("\\\\"),c if c.is_control()=>encoded.push(' '),c=>encoded.push(c)}
    }
    push(out,format_args!("BT /F1 {size:.3} Tf {x:.4} {y:.4} Td ({encoded}) Tj ET\n"));Ok(())
}
fn line(out:&mut String,a:[f64;2],b:[f64;2],width:f64){
    push(out,format_args!("{width:.3} w {:.4} {:.4} m {:.4} {:.4} l S\n",a[0],a[1],b[0],b[1]));
}
fn rect(out:&mut String,x:f64,y:f64,w:f64,h:f64,width:f64){
    push(out,format_args!("{width:.3} w {x:.4} {y:.4} {w:.4} {h:.4} re S\n"));
}
fn cubic_arc(out:&mut String,c:[f64;2],rx:f64,ry:f64,rotation:f64,start:f64,end:f64){
    let sweep=end-start;let steps=(sweep.abs()/(std::f64::consts::FRAC_PI_2)).ceil().max(1.0) as usize;
    let ca=rotation.cos();let sa=rotation.sin();
    let point=|a:f64|[c[0]+rx*a.cos()*ca-ry*a.sin()*sa,c[1]+rx*a.cos()*sa+ry*a.sin()*ca];
    let p0=point(start);push(out,format_args!("{:.4} {:.4} m\n",p0[0],p0[1]));
    for i in 0..steps{
        let a=start+sweep*i as f64/steps as f64;let b=start+sweep*(i+1) as f64/steps as f64;
        let k=4.0/3.0*((b-a)/4.0).tan();let p=point(a);let q=point(b);
        let tangent=|t:f64|[-rx*t.sin()*ca-ry*t.cos()*sa,-rx*t.sin()*sa+ry*t.cos()*ca];
        let ta=tangent(a);let tb=tangent(b);
        push(out,format_args!("{:.4} {:.4} {:.4} {:.4} {:.4} {:.4} c\n",
            p[0]+k*ta[0],p[1]+k*ta[1],q[0]-k*tb[0],q[1]-k*tb[1],q[0],q[1]));
    }
}
fn expanded_knots(knots:&[f64],mults:&[u32])->Vec<f64>{
    let mut out=Vec::new();for (k,m) in knots.iter().zip(mults){for _ in 0..*m{out.push(*k);}}out
}
fn nurbs_point(degree:usize,poles:&[[f64;2]],weights:&[f64],knots:&[f64],u:f64)->Option<[f64;2]>{
    if poles.len()!=weights.len()||knots.len()!=poles.len()+degree+1{return None;}
    let n=poles.len()-1;
    let mut span=degree;
    if u>=knots[n+1]{span=n;}else{for i in degree..=n{if u>=knots[i]&&u<knots[i+1]{span=i;break;}}}
    let mut d=Vec::with_capacity(degree+1);
    for j in 0..=degree{let i=span-degree+j;let w=weights[i];d.push([poles[i][0]*w,poles[i][1]*w,w]);}
    for r in 1..=degree{for j in (r..=degree).rev(){let i=span-degree+j;let den=knots[i+degree-r+1]-knots[i];let alpha=if den.abs()<1e-14{0.0}else{(u-knots[i])/den};for k in 0..3{d[j][k]=(1.0-alpha)*d[j-1][k]+alpha*d[j][k];}}}
    let w=d[degree][2];if !w.is_finite()||w.abs()<1e-14{return None;}
    Some([d[degree][0]/w,d[degree][1]/w])
}
fn write_nurbs(out:&mut String,degree:u32,periodic:bool,first:f64,last:f64,poles:&[super::projection::Point2],weights:&[f64],knots:&[f64],mults:&[u32],tol:f64)->Result<(),String>{
    if periodic{return Err("periodic NURBS PDF export is not supported losslessly".into());}
    let expected=poles.len().saturating_add(degree as usize).saturating_add(1);
    let total=mults.iter().try_fold(0usize,|sum,m|sum.checked_add(*m as usize)).ok_or("NURBS knot multiplicity overflow")?;
    if total!=expected{return Err("NURBS knot multiplicities do not match pole count and degree".into());}
    let expanded=expanded_knots(knots,mults);
    if expanded.len()!=expected||first<expanded[degree as usize]||last>expanded[poles.len()]{return Err("NURBS parameter range is outside its active knot domain".into());}
    let ws=if weights.is_empty(){vec![1.0;poles.len()]}else{weights.to_vec()};
    let ps=poles.iter().map(|p|[p.x,p.y]).collect::<Vec<_>>();
    let count=(((last-first).abs().sqrt()*64.0)/tol.sqrt()).ceil().clamp(32.0,4096.0) as usize;
    let first_point=nurbs_point(degree as usize,&ps,&ws,&expanded,first).ok_or("invalid NURBS evaluation")?;
    push(out,format_args!("{:.4} {:.4} m\n",first_point[0],first_point[1]));
    for i in 1..=count{let u=first+(last-first)*i as f64/count as f64;let p=nurbs_point(degree as usize,&ps,&ws,&expanded,u).ok_or("NURBS evaluation failed")?;push(out,format_args!("{:.4} {:.4} l\n",p[0],p[1]));}
    out.push_str("S\n");Ok(())
}
fn write_curve(out:&mut String,c:&ProjectedCurve,tol:f64)->Result<(),String>{
    let (width,dash)=match c.visibility{CurveVisibility::Visible=>(0.25,"[] 0 d"),CurveVisibility::Hidden=>(0.18,"[2 1.5] 0 d"),CurveVisibility::Section=>(0.35,"[] 0 d")};
    push(out,format_args!("{width:.3} w {dash}\n"));
    match &c.geometry{
        Curve2::Line{start,end}=>line(out,[start.x,start.y],[end.x,end.y],width),
        Curve2::Circle{center,radius}=>{cubic_arc(out,[center.x,center.y],*radius,*radius,0.0,0.0,std::f64::consts::TAU);out.push_str("S\n");}
        Curve2::CircularArc{center,radius,start_angle,end_angle,clockwise}=>{
            let end=if *clockwise{if end_angle>=start_angle{end_angle-std::f64::consts::TAU}else{*end_angle}}else if end_angle<=start_angle{end_angle+std::f64::consts::TAU}else{*end_angle};
            cubic_arc(out,[center.x,center.y],*radius,*radius,0.0,*start_angle,end);out.push_str("S\n");
        }
        Curve2::Ellipse{center,major_axis,major_radius,minor_radius}=>{
            cubic_arc(out,[center.x,center.y],*major_radius,*minor_radius,major_axis.y.atan2(major_axis.x),0.0,std::f64::consts::TAU);out.push_str("S\n");
        }
        Curve2::Nurbs{degree,periodic,reversed,first,last,poles,weights,knots,multiplicities,..}=>{
            let (a,b)=if *reversed{(*last,*first)}else{(*first,*last)};
            write_nurbs(out,*degree,*periodic,a,b,poles,weights,knots,multiplicities,tol)?;
        }
    }
    Ok(())
}
fn bounds(p:&ProjectionResult)->Option<[f64;4]>{
    let mut b=[f64::INFINITY,f64::INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY];
    let mut add=|x:f64,y:f64|{b[0]=b[0].min(x);b[1]=b[1].min(y);b[2]=b[2].max(x);b[3]=b[3].max(y);};
    for c in &p.curves{match &c.geometry{
        Curve2::Line{start,end}=>{add(start.x,start.y);add(end.x,end.y);}
        Curve2::Circle{center,radius}|Curve2::CircularArc{center,radius,..}=>{add(center.x-radius,center.y-radius);add(center.x+radius,center.y+radius);}
        Curve2::Ellipse{center,major_axis,major_radius,minor_radius}=>{let rx=((major_axis.x*major_radius).powi(2)+(major_axis.y*minor_radius).powi(2)).sqrt();let ry=((major_axis.y*major_radius).powi(2)+(major_axis.x*minor_radius).powi(2)).sqrt();add(center.x-rx,center.y-ry);add(center.x+rx,center.y+ry);}
        Curve2::Nurbs{poles,..}=>for p in poles{add(p.x,p.y);},
    }}
    b.iter().all(|x|x.is_finite()).then_some(b)
}

/// Render all planned sheets as a single multi-page PDF. The drawing audit is
/// mandatory; unsupported geometry or unencodable text fails closed.
fn write_drawing_pdf_inner(spec:&DrawingSpec,plan:&DrawingPlan,projections:&[ProjectionResult],options:PdfExportOptions,gdt:Option<(&super::gdt::GdtIntent,&super::gdt_layout::PlannedGdtAnnotations)>)->Result<Vec<u8>,String>{
    if !options.nurbs_chord_tolerance.is_finite()||options.nurbs_chord_tolerance<=0.0{return Err("PDF NURBS chord tolerance must be finite and positive".into());}
    if !spec.id.is_ascii(){return Err("PDF document metadata currently requires an ASCII drawing identifier".into());}
    let audit=super::validation::audit_drawing_plan(spec,plan,projections);
    if !audit.is_empty(){return Err(format!("drawing audit failed: {}",audit.iter().map(|p|p.message.as_str()).collect::<Vec<_>>().join("; ")));}
    let mut sheets=plan.sheets.iter().collect::<Vec<_>>();sheets.sort_by_key(|s|s.number);
    if sheets.is_empty(){return Err("drawing plan contains no sheets".into());}
    let mut streams=Vec::new();
    for sheet in sheets{
        let mut c=String::from("q\n");
        push(&mut c,format_args!("{PT_PER_MM:.8} 0 0 {PT_PER_MM:.8} 0 0 cm\n"));
        rect(&mut c,10.0,10.0,sheet.width_mm-20.0,sheet.height_mm-20.0,0.25);
        for v in plan.views.iter().filter(|v|v.sheet_number==sheet.number){
            let p=projections.iter().find(|p|p.view_id==v.view_id).ok_or_else(||format!("missing projection '{}'",v.view_id))?;
            let b=bounds(p).ok_or_else(||format!("view '{}' has no geometry bounds",v.view_id))?;
            c.push_str("q\n");
            push(&mut c,format_args!("{:.8} 0 0 {:.8} {:.8} {:.8} cm\n",v.scale.factor(),v.scale.factor(),v.center_mm[0]-(b[0]+b[2])*v.scale.factor()/2.0,v.center_mm[1]-(b[1]+b[3])*v.scale.factor()/2.0));
            for curve in &p.curves{write_curve(&mut c,curve,options.nurbs_chord_tolerance)?;}
            c.push_str("Q\n");
            pdf_text(&mut c,v.bounds_mm[0],v.bounds_mm[3]+3.0,2.5,&format!("{}  {}:{}",v.view_id,v.scale.numerator,v.scale.denominator))?;
        }
        for d in plan.dimensions.iter().filter(|d|d.sheet_number==sheet.number){
            if d.kind == DimensionKind::Angle && d.angle_geometry.is_none() {
                return Err(format!("PDF angle dimension '{}' has no resolved angular arc geometry",d.dimension_id));
            }
            if (d.kind == DimensionKind::Angle) != d.angle_geometry.is_some() {
                return Err(format!("dimension '{}' has inconsistent angular geometry", d.dimension_id));
            }
            if !matches!(d.kind,DimensionKind::Linear|DimensionKind::Coordinate|DimensionKind::Radius|DimensionKind::Diameter|DimensionKind::HoleCallout|DimensionKind::Angle){return Err(format!("PDF dimension '{}' is not supported by the current renderer",d.dimension_id));}
            if let Some(arc) = &d.angle_geometry {
                let start=arc.start_angle_rad;let end=start+arc.sweep_rad;
                cubic_arc(&mut c,arc.center_mm,arc.radius_mm,arc.radius_mm,0.0,start,end);
                c.push_str("0.18 w S\n");
                for (angle,sign) in [(start,1.0),(end,-1.0)] {
                    let tip=[arc.center_mm[0]+arc.radius_mm*angle.cos(),arc.center_mm[1]+arc.radius_mm*angle.sin()];
                    let tangent=angle+sign*std::f64::consts::FRAC_PI_2;
                    for side in [-1.0,1.0] {
                        let wing=tangent+side*0.55;
                        line(&mut c,tip,[tip[0]+2.0*wing.cos(),tip[1]+2.0*wing.sin()],0.18);
                    }
                }
                let label=d.formatted_text.replace("°"," deg");
                pdf_text(&mut c,d.anchor_mm[0],d.anchor_mm[1],2.5,&label)?;
                continue;
            }
            let [a,b]=d.witness_points_mm;let mid=[(a[0]+b[0])/2.0,(a[1]+b[1])/2.0];let off=[d.anchor_mm[0]-mid[0],d.anchor_mm[1]-mid[1]];
            let p0=[a[0]+off[0],a[1]+off[1]];let p1=[b[0]+off[0],b[1]+off[1]];let n=off[0].hypot(off[1]).max(1e-9);let e=[off[0]/n*1.5,off[1]/n*1.5];
            line(&mut c,a,[p0[0]+e[0],p0[1]+e[1]],0.15);line(&mut c,b,[p1[0]+e[0],p1[1]+e[1]],0.15);line(&mut c,p0,p1,0.18);
            let angle=(p1[1]-p0[1]).atan2(p1[0]-p0[0]);let len=2.0;
            for (tip,sign) in [(p0,1.0),(p1,-1.0)]{let a1=angle+sign*0.45;let a2=angle-sign*0.45;line(&mut c,tip,[tip[0]+len*a1.cos(),tip[1]+len*a1.sin()],0.18);line(&mut c,tip,[tip[0]+len*a2.cos(),tip[1]+len*a2.sin()],0.18);}
            let pdf_label=d.formatted_text.replace("⌀","DIA ").replace("−","-").replace("×"," x ");
            pdf_text(&mut c,(p0[0]+p1[0])/2.0,(p0[1]+p1[1])/2.0+1.8,2.5,&pdf_label)?;
        }
        let tx=(sheet.width_mm-160.0).max(12.0);
        let mut ny=14.0;
        for n in &spec.notes{
            if let Some(id)=&n.view_id{let v=plan.views.iter().find(|v|&v.view_id==id).ok_or_else(||format!("note '{}' references missing view",n.id))?;if v.sheet_number!=sheet.number{continue;}}
            pdf_text(&mut c,12.0,ny,2.5,&format!("NOTE {}: {}",n.id,n.text))?;ny+=4.5;
        }
        rect(&mut c,tx,10.0,150.0,28.0,0.25);
        for y in [17.0,24.0,31.0]{line(&mut c,[tx,y],[tx+150.0,y],0.18);}
        let rows=[format!("DRAWING {}   REV {}   SHEET {}/{}",spec.title_block.drawing_number,spec.title_block.revision,sheet.number,plan.sheets.len()),spec.title_block.title.clone(),format!("MATERIAL {}",spec.title_block.material),format!("DRAWN BY {}   CHECKED BY {}",spec.title_block.drawn_by,spec.title_block.checked_by)];
        for (i,row) in rows.iter().enumerate(){if !row.trim().is_empty(){pdf_text(&mut c,tx+2.0,12.0+i as f64*7.0,2.5,row)?;}}
        if let Some((intent,placed)) = gdt {
            let findings=super::gdt_layout::audit_gdt_annotations(spec,plan,intent,placed);
            if !findings.is_empty() {
                return Err(format!("GD&T PDF audit failed: {}",findings.iter().map(|p|p.message.as_str()).collect::<Vec<_>>().join("; ")));
            }
            for datum in placed.datums.iter().filter(|item|item.sheet_number==sheet.number) {
                line(&mut c,datum.anchor_mm,datum.center_mm,0.25);
                cubic_arc(&mut c,datum.center_mm,3.0,3.0,0.0,0.0,std::f64::consts::TAU);
                c.push_str("S\n");
                pdf_text(&mut c,datum.center_mm[0]-1.0,datum.center_mm[1]-0.9,3.0,&datum.label)?;
            }
            for frame in placed.frames.iter().filter(|item|item.sheet_number==sheet.number) {
                line(&mut c,frame.anchor_mm,frame.origin_mm,0.25);
                let mut x=frame.origin_mm[0];
                for cell in &frame.cells {
                    let width=cell.chars().count() as f64*1.8+4.0;
                    rect(&mut c,x,frame.origin_mm[1]-3.5,width,7.0,0.25);
                    let label=gdt_cell_ascii(cell);
                    pdf_text(&mut c,x+1.0,frame.origin_mm[1]-0.9,2.2,&label)?;
                    x+=width;
                }
            }
        }
        c.push_str("Q\n");streams.push((sheet.width_mm*PT_PER_MM,sheet.height_mm*PT_PER_MM,c));
    }
    build_pdf(streams,&spec.id,spec.model_revision)
}


/// Render the complete multi-page drawing with topology-resolved GD&T annotations.
pub fn write_drawing_pdf_with_gdt(
    spec:&DrawingSpec,plan:&DrawingPlan,projections:&[ProjectionResult],options:PdfExportOptions,
    gdt:&super::gdt::GdtIntent,placed:&super::gdt_layout::PlannedGdtAnnotations
)->Result<Vec<u8>,String>{
    write_drawing_pdf_inner(spec,plan,projections,options,Some((gdt,placed)))
}

/// Backward-compatible PDF export without GD&T.
pub fn write_drawing_pdf(spec:&DrawingSpec,plan:&DrawingPlan,projections:&[ProjectionResult],options:PdfExportOptions)->Result<Vec<u8>,String>{
    write_drawing_pdf_inner(spec,plan,projections,options,None)
}

fn pdf_literal(value:&str)->String{
    let mut out=String::new();
    for ch in value.chars(){match ch{
        '('=>out.push_str("\\("),')'=>out.push_str("\\)"),'\\'=>out.push_str("\\\\"),
        c if c.is_ascii_control()=>out.push(' '),c if c.is_ascii()=>out.push(c),_=>out.push('?')
    }}
    out
}
fn build_pdf(pages:Vec<(f64,f64,String)>,drawing_id:&str,revision:u64)->Result<Vec<u8>,String>{
    let max_id=4+pages.len()*2;let mut objects:Vec<Vec<u8>>=vec![Vec::new();max_id+1];
    objects[1]=b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    let kids=(0..pages.len()).map(|i|format!("{} 0 R",3+i*2)).collect::<Vec<_>>().join(" ");
    objects[2]=format!("<< /Type /Pages /Kids [{kids}] /Count {} >>",pages.len()).into_bytes();
    let font_id=3+pages.len()*2;
    for (i,(w,h,stream)) in pages.iter().enumerate(){
        let page_id=3+i*2;let content_id=page_id+1;
        objects[page_id]=format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.4} {h:.4}] /Resources << /Font << /F1 {font_id} 0 R >> >> /Contents {content_id} 0 R >>").into_bytes();
        objects[content_id]=format!("<< /Length {} >>\nstream\n{}endstream",stream.as_bytes().len(),stream).into_bytes();
    }
    objects[font_id]=b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec();
    let info_id=font_id+1;
    objects[info_id]=format!("<< /Title (RAi engineering drawing) /Subject (Drawing {}, model revision {revision}) /Producer (RAi native vector PDF exporter) >>",pdf_literal(drawing_id)).into_bytes();
    let mut pdf=b"%PDF-1.4\n%RAi vector drawing\n".to_vec();let mut offsets=vec![0usize;objects.len()];
    for id in 1..objects.len(){offsets[id]=pdf.len();pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());pdf.extend_from_slice(&objects[id]);pdf.extend_from_slice(b"\nendobj\n");}
    let xref=pdf.len();pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n",objects.len()).as_bytes());
    for off in offsets.iter().skip(1){pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());}
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info {} 0 R >>\nstartxref\n{xref}\n%%EOF\n",objects.len(),info_id).as_bytes());
    Ok(pdf)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn pdf_literal_escapes_delimiters(){let mut s=String::new();pdf_text(&mut s,1.0,2.0,3.0,"A (B) \\ C").unwrap();assert!(s.contains(r"(A \(B\) \\ C) Tj"));}
    #[test]fn rejects_non_ascii_text_without_embedded_unicode_font(){let mut s=String::new();assert!(pdf_text(&mut s,0.0,0.0,3.0,"孔").is_err());}
    #[test]fn emits_pdf_header_and_xref(){let pdf=build_pdf(vec![(100.0,80.0,"0 0 m 1 1 l S\n".into())],"D-1",2).unwrap();assert!(pdf.starts_with(b"%PDF-1.4"));assert!(pdf.ends_with(b"%%EOF\n"));assert!(std::str::from_utf8(&pdf).unwrap().contains("xref\n"));}
    #[test]fn de_boor_evaluates_a_linear_nurbs(){let p=nurbs_point(1,&[[0.0,0.0],[10.0,0.0]],&[1.0,1.0],&[0.0,0.0,1.0,1.0],0.25).unwrap();assert!((p[0]-2.5).abs()<1e-9);assert!(p[1].abs()<1e-9);}
    #[test]fn serializes_quarter_circle_as_vector_bezier_arc(){
        let mut commands=String::new();
        cubic_arc(&mut commands,[20.0,30.0],8.0,8.0,0.0,0.0,std::f64::consts::FRAC_PI_2);
        assert!(commands.contains(" m\n"));
        assert!(commands.contains(" c\n"));
    }
    #[test]fn creates_a_single_document_with_multiple_pages(){let pdf=build_pdf(vec![(100.0,80.0,String::new()),(200.0,140.0,String::new())],"D-2",3).unwrap();let text=std::str::from_utf8(&pdf).unwrap();assert!(text.contains("/Count 2"));assert!(text.contains("/MediaBox [0 0 566.9291 396.8504]"));}
}
