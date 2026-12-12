//! Typed exact-projection interchange contract for OCCT HLR output.
//!
//! This module does not calculate visibility. cadrum/OCCT owns HLR and section
//! computation; RAi validates and consumes the resulting exact 2D curves. No
//! mesh/tessellation fallback is represented by this contract.

use serde::{Deserialize, Serialize};
use crate::cad::TopologyReference;

const BASIS_EPSILON: f64 = 1.0e-8;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point2 { pub x: f64, pub y: f64 }
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point3 { pub x: f64, pub y: f64, pub z: f64 }

/// Right-handed orthonormal projection frame. right × up = direction.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProjectionFrame {
    pub origin: Point3, pub right: Point3, pub up: Point3, pub direction: Point3,
}
impl ProjectionFrame {
    pub fn validate(&self) -> Result<(), &'static str> {
        let vectors = [self.origin, self.right, self.up, self.direction];
        if vectors.iter().any(|v| !finite3(*v)) { return Err("projection frame contains non-finite coordinates"); }
        let (r,u,d) = (self.right,self.up,self.direction);
        if (dot(r,r)-1.0).abs()>BASIS_EPSILON || (dot(u,u)-1.0).abs()>BASIS_EPSILON
            || (dot(d,d)-1.0).abs()>BASIS_EPSILON || dot(r,u).abs()>BASIS_EPSILON
            || dot(r,d).abs()>BASIS_EPSILON || dot(u,d).abs()>BASIS_EPSILON {
            return Err("projection basis must be orthonormal");
        }
        if distance3(cross(r,u),d)>BASIS_EPSILON { return Err("projection basis must be right-handed"); }
        Ok(())
    }
    /// Orthographic projection in model units; no tessellation or perspective.
    pub fn project(&self, point: Point3) -> Result<Point2, &'static str> {
        self.validate()?;
        if !finite3(point) { return Err("projected point is non-finite"); }
        let delta=Point3{x:point.x-self.origin.x,y:point.y-self.origin.y,z:point.z-self.origin.z};
        Ok(Point2{x:dot(delta,self.right),y:dot(delta,self.up)})
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum CurveVisibility { Visible, Hidden, Section }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum CurveRole { Silhouette, SharpEdge, Seam, IsoLine, SectionBoundary, Unknown }

/// Exact 2D curve payload. NURBS retain their rational definition and are not
/// flattened into polylines during projection transfer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag="kind",rename_all="snake_case")]
pub enum Curve2 {
    Line { start:Point2,end:Point2 },
    Circle { center:Point2,radius:f64 },
    CircularArc { center:Point2,radius:f64,start_angle:f64,end_angle:f64,clockwise:bool },
    Ellipse { center:Point2,major_axis:Point2,major_radius:f64,minor_radius:f64 },
    Nurbs { degree:u32,rational:bool,periodic:bool,#[serde(default)] reversed:bool,first:f64,last:f64,poles:Vec<Point2>,weights:Vec<f64>,knots:Vec<f64>,multiplicities:Vec<u32> },
}
impl Curve2 {
    pub fn validate(&self)->Result<(), &'static str>{
        match self {
            Self::Line{start,end}=>{
                if !finite2(*start)||!finite2(*end){return Err("line has non-finite endpoint");}
                if distance2(*start,*end)<=BASIS_EPSILON{return Err("line has zero length");}
            }
            Self::Circle{center,radius}=>{
                if !finite2(*center)||!radius.is_finite()||*radius<=0.0{return Err("invalid circle");}
            }
            Self::CircularArc{center,radius,start_angle,end_angle,..}=>{
                if !finite2(*center)||!radius.is_finite()||*radius<=0.0||!start_angle.is_finite()||!end_angle.is_finite()||(start_angle-end_angle).abs()<=BASIS_EPSILON{return Err("invalid circular arc");}
            }
            Self::Ellipse{center,major_axis,major_radius,minor_radius}=>{
                if !finite2(*center)||!finite2(*major_axis)||!major_radius.is_finite()||!minor_radius.is_finite()||*major_radius<=0.0||*minor_radius<=0.0||(major_radius-minor_radius).abs()<=BASIS_EPSILON||(major_axis.x*major_axis.x+major_axis.y*major_axis.y-1.0).abs()>BASIS_EPSILON{return Err("invalid ellipse");}
            }
            Self::Nurbs{degree,rational,first,last,poles,weights,knots,multiplicities,..}=>{
                if *degree==0||!first.is_finite()||!last.is_finite()||first>=last||poles.len()<(*degree as usize+1)||poles.iter().any(|p|!finite2(*p))||knots.len()!=multiplicities.len()||knots.len()<2||knots.iter().any(|v|!v.is_finite())||knots.windows(2).any(|w|w[0]>w[1])||multiplicities.iter().any(|m|*m==0)||(*rational&&(weights.len()!=poles.len()||weights.iter().any(|w|!w.is_finite()||*w<=0.0)))||(!*rational&&!weights.is_empty()){return Err("invalid NURBS definition");}
            }
        } Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectedCurve {
    pub id:String,pub visibility:CurveVisibility,pub role:CurveRole,pub geometry:Curve2,
    /// Multiple source edges may contribute to one generated HLR curve.
    #[serde(default)] pub source_edges:Vec<TopologyReference>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectionResult {
    pub schema_version:u32,pub model_document_id:String,pub model_revision:u64,pub view_id:String,
    pub frame:ProjectionFrame,pub tolerance:f64,pub curves:Vec<ProjectedCurve>,
}
impl ProjectionResult {
    pub fn validate_for_model(&self,model_id:&str,revision:u64,view_id:&str)->Vec<String>{
        let mut errors=Vec::new();
        if self.schema_version!=1{errors.push("unsupported projection schema".into());}
        if self.model_document_id!=model_id||self.model_revision!=revision{errors.push("projection result is stale or belongs to another model".into());}
        if self.view_id!=view_id{errors.push("projection result belongs to another view".into());}
        if self.frame.validate().is_err(){errors.push("invalid projection frame".into());}
        if !self.tolerance.is_finite()||self.tolerance<=0.0{errors.push("projection tolerance must be finite and positive".into());}
        let mut ids=std::collections::BTreeSet::new();
        for curve in &self.curves{
            if curve.id.trim().is_empty()||!ids.insert(curve.id.as_str()){errors.push(format!("empty or duplicate projected curve id '{}'",curve.id));}
            if curve.geometry.validate().is_err(){errors.push(format!("curve '{}' has invalid exact geometry",curve.id));}
        } errors
    }
}
fn finite2(p:Point2)->bool{p.x.is_finite()&&p.y.is_finite()}
fn finite3(p:Point3)->bool{p.x.is_finite()&&p.y.is_finite()&&p.z.is_finite()}
fn dot(a:Point3,b:Point3)->f64{a.x*b.x+a.y*b.y+a.z*b.z}
fn cross(a:Point3,b:Point3)->Point3{Point3{x:a.y*b.z-a.z*b.y,y:a.z*b.x-a.x*b.z,z:a.x*b.y-a.y*b.x}}
fn distance3(a:Point3,b:Point3)->f64{((a.x-b.x).powi(2)+(a.y-b.y).powi(2)+(a.z-b.z).powi(2)).sqrt()}
fn distance2(a:Point2,b:Point2)->f64{((a.x-b.x).powi(2)+(a.y-b.y).powi(2)).sqrt()}

#[cfg(test)]
mod tests{
 use super::*;
 fn front()->ProjectionFrame{ProjectionFrame{origin:Point3{x:0.0,y:0.0,z:0.0},right:Point3{x:1.0,y:0.0,z:0.0},up:Point3{x:0.0,y:1.0,z:0.0},direction:Point3{x:0.0,y:0.0,z:1.0}}}
 #[test] fn projects_orthographically_in_model_units(){assert_eq!(front().project(Point3{x:12.0,y:-4.0,z:99.0}).unwrap(),Point2{x:12.0,y:-4.0});}
 #[test] fn rejects_left_handed_and_non_orthonormal_frames(){let mut f=front();f.direction.z=-1.0;assert!(f.validate().is_err());f=front();f.up.x=0.25;assert!(f.validate().is_err());}
 #[test] fn rejects_degenerate_and_non_finite_curves(){assert!(Curve2::Line{start:Point2{x:1.0,y:1.0},end:Point2{x:1.0,y:1.0}}.validate().is_err());assert!(Curve2::Circle{center:Point2{x:0.0,y:0.0},radius:f64::NAN}.validate().is_err());}
}
