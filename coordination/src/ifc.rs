//! IFC4 tessellated coordination export.
//! Each imported mesh becomes an IfcBuildingElementProxy with an
//! IfcTriangulatedFaceSet representation in project metres.

use crate::ModelGeometry;
use std::collections::BTreeMap;

/// Source identity and property/material data for one exported IFC element.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IfcElementMetadata {
    pub global_id: Option<String>,
    pub description: Option<String>,
    pub object_type: Option<String>,
    pub material_name: Option<String>,
    pub material_color: Option<[f64; 3]>,
    pub properties: BTreeMap<String, String>,
}

fn valid_ifc_guid(value: &str) -> bool {
    // IFC compressed GlobalId: 22 chars from the 64-char alphabet
    // "0-9A-Za-z_$". The first character encodes only the leading 2 bits of the
    // 128-bit GUID (21 chars x 6 bits cover the remaining 126), so it is
    // restricted to 0-3 per buildingSMART encoding.
    value.len() == 22
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
        && matches!(value.as_bytes()[0], b'0'..=b'3')
}

fn step_string(value: &str) -> String {
    let mut out = String::from("'");
    for ch in value.chars() {
        match ch {
            '\'' => out.push_str("''"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

fn step_number(value: f64) -> String {
    let mut text = format!("{value:.9}");
    while text.contains('.') && text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text
    } else if !text.contains('.') {
        format!("{text}.")
    } else {
        text
    }
}

fn guid(index: u128) -> String {
    const ALPHABET: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$";
    let value = 0x4d594341440000000000000000000000u128.wrapping_add(index);
    let mut out = String::with_capacity(22);
    out.push(ALPHABET[((value >> 126) & 0x03) as usize] as char);
    for group in 0..21 {
        let shift = 120 - group * 6;
        out.push(ALPHABET[((value >> shift) & 0x3f) as usize] as char);
    }
    out
}

fn emit(out: &mut String, id: &mut usize, entity: &str) -> usize {
    let current = *id;
    *id += 1;
    out.push_str(&format!("#{current}={entity};\n"));
    current
}

fn validate(model: &ModelGeometry<'_>) -> Result<(), String> {
    if model.indices.len() % 3 != 0 {
        return Err(format!("模型 '{}' 的索引数量不是三角形的整数倍", model.name));
    }
    if model.vertices.iter().any(|p| !p.is_finite()) {
        return Err(format!("模型 '{}' 含非有限坐标", model.name));
    }
    if model.indices.iter().any(|&i| i >= model.vertices.len()) {
        return Err(format!("模型 '{}' 含越界索引", model.name));
    }
    Ok(())
}

/// IFC length unit used for the exported coordinate values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IfcLengthUnit {
    Millimetre,
    Metre,
}

/// Export meshes as IFC4 tessellated building element proxies.
/// MYcad's normal modelling convention is millimetres.
pub fn export_ifc4(models: &[ModelGeometry<'_>], project_name: &str) -> Result<String, String> {
    export_ifc4_with_unit(models, project_name, IfcLengthUnit::Millimetre)
}

/// Export meshes with an explicit IFC project length unit.
pub fn export_ifc4_with_unit(
    models: &[ModelGeometry<'_>],
    project_name: &str,
    unit: IfcLengthUnit,
) -> Result<String, String> {
    export_ifc4_with_metadata(models,project_name,unit,&[])
}

/// Export IFC4 tessellated elements with source GlobalIds, property sets and surface styles.
pub fn export_ifc4_with_metadata(
    models:&[ModelGeometry<'_>],
    project_name:&str,
    unit:IfcLengthUnit,
    metadata:&[IfcElementMetadata],
)->Result<String,String>{
    let mut out = String::from(
        "ISO-10303-21;\nHEADER;\n\
         FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');\n\
         FILE_NAME('MYcad.ifc','2026-12-08T00:00:00',('MYcad'),('MYcad'),'MYcad','MYcad','');\n\
         FILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n"
    );
    let mut id = 1usize;
    let person = emit(&mut out, &mut id, "IFCPERSON($,$,'MYcad',$,$,$,$,$)");
    let org = emit(&mut out, &mut id, "IFCORGANIZATION($,'MYcad',$,$,$)");
    let person_org = emit(&mut out, &mut id, &format!("IFCPERSONANDORGANIZATION(#{person},#{org},$)"));
    let app = emit(&mut out, &mut id, &format!("IFCAPPLICATION(#{org},'0.1','MYcad','MYCAD')"));
    let owner = emit(&mut out, &mut id, &format!("IFCOWNERHISTORY(#{person_org},#{app},$,.ADDED.,$,$,$,0)"));
    let length_unit = match unit {
        IfcLengthUnit::Millimetre => emit(&mut out, &mut id, "IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.)"),
        IfcLengthUnit::Metre => emit(&mut out, &mut id, "IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.)"),
    };
    let units = emit(&mut out, &mut id, &format!("IFCUNITASSIGNMENT((#{length_unit}))"));
    let origin = emit(&mut out, &mut id, "IFCCARTESIANPOINT((0.,0.,0.))");
    let axis = emit(&mut out, &mut id, &format!("IFCAXIS2PLACEMENT3D(#{origin},$,$)"));
    let context = emit(&mut out, &mut id, &format!("IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,#{axis},$)"));
    let project = emit(&mut out, &mut id, &format!(
        "IFCPROJECT('{}',#{owner},{},$,$,$,$,(#{context}),#{units})",
        guid(1), step_string(project_name)
    ));
    let placement = emit(&mut out, &mut id, &format!("IFCLOCALPLACEMENT($,#{axis})"));
    let site = emit(&mut out, &mut id, &format!(
        "IFCSITE('{}',#{owner},'MYcad Site',$,$,#{placement},$,$,.ELEMENT.,$,$,$,$,$)",
        guid(2)
    ));
    emit(&mut out, &mut id, &format!(
        "IFCRELAGGREGATES('{}',#{owner},$,$,#{project},(#{site}))", guid(3)
    ));
    let building = emit(&mut out, &mut id, &format!(
        "IFCBUILDING('{}',#{owner},'MYcad Building',$,$,#{placement},$,$,.ELEMENT.,$,$,$)",
        guid(4)
    ));
    emit(&mut out, &mut id, &format!(
        "IFCRELAGGREGATES('{}',#{owner},$,$,#{site},(#{building}))", guid(5)
    ));
    let storey = emit(&mut out, &mut id, &format!(
        "IFCBUILDINGSTOREY('{}',#{owner},'Default Storey',$,$,#{placement},$,$,.ELEMENT.,0.)",
        guid(6)
    ));
    emit(&mut out, &mut id, &format!(
        "IFCRELAGGREGATES('{}',#{owner},$,$,#{building},(#{storey}))", guid(7)
    ));

    let coordinate_scale = match unit { IfcLengthUnit::Millimetre => 1.0, IfcLengthUnit::Metre => 0.001 };
    let mut products = Vec::new();
    for (index, model) in models.iter().enumerate() {
        validate(model)?;
        if model.indices.is_empty() || model.vertices.is_empty() {
            continue;
        }
        let mut points = String::new();
        for (i, p) in model.vertices.iter().enumerate() {
            if i != 0 { points.push(','); }
            points.push_str(&format!(
                "({},{},{})",
                step_number(p.x * coordinate_scale), step_number(p.y * coordinate_scale), step_number(p.z * coordinate_scale)
            ));
        }
        let coordinates = emit(&mut out, &mut id, &format!("IFCCARTESIANPOINTLIST3D(({points}))"));
        let mut faces = String::new();
        for (i, tri) in model.indices.chunks_exact(3).enumerate() {
            if i != 0 { faces.push(','); }
            faces.push_str(&format!("({},{},{})", tri[0] + 1, tri[1] + 1, tri[2] + 1));
        }
        let face_set = emit(&mut out, &mut id, &format!(
            "IFCTRIANGULATEDFACESET(#{coordinates},$,.F.,({faces}),$)"
        ));
        let shape = emit(&mut out, &mut id, &format!(
            "IFCSHAPEREPRESENTATION(#{context},'Body','Tessellation',(#{face_set}))"
        ));
        let product_shape = emit(&mut out, &mut id, &format!(
            "IFCPRODUCTDEFINITIONSHAPE($,$,(#{shape}))"
        ));
        let meta=metadata.get(index);
        let global_id=meta.and_then(|m|m.global_id.as_deref()).filter(|g|valid_ifc_guid(g)).map(str::to_string).unwrap_or_else(||guid(100+index as u128));
        let display_name=if model.name.trim().is_empty(){"Unnamed"}else{model.name};
        let name=step_string(display_name);
        let description=meta.and_then(|m|m.description.as_deref()).map(step_string).unwrap_or_else(||"$".into());
        let object_type=meta.and_then(|m|m.object_type.as_deref()).map(step_string).unwrap_or_else(||"$".into());
        let product=emit(&mut out,&mut id,&format!(
            "IFCBUILDINGELEMENTPROXY('{global_id}',#{owner},{name},{description},{object_type},#{placement},#{product_shape},$,.NOTDEFINED.)"
        ));
        if let Some(meta)=meta {
            let mut property_refs=Vec::new();
            for (property_name,property_value) in &meta.properties {
                let prop_name=step_string(property_name);
                let prop_value=step_string(property_value);
                let prop=emit(&mut out,&mut id,&format!("IFCPROPERTYSINGLEVALUE({prop_name},$ ,IFCTEXT({prop_value}),$)"));
                property_refs.push(format!("#{prop}"));
            }
            if let Some(material)=meta.material_name.as_deref().filter(|s|!s.trim().is_empty()) {
                let prop_name=step_string("Material");
                let prop_value=step_string(material);
                let prop=emit(&mut out,&mut id,&format!("IFCPROPERTYSINGLEVALUE({prop_name},$ ,IFCTEXT({prop_value}),$)"));
                property_refs.push(format!("#{prop}"));
            }
            if !property_refs.is_empty() {
                let pset=emit(&mut out,&mut id,&format!("IFCPROPERTYSET('{}',#{owner},'Pset_MYcad_Imported',$,({}))",guid(10_000+index as u128),property_refs.join(",")));
                emit(&mut out,&mut id,&format!("IFCRELDEFINESBYPROPERTIES('{}',#{owner},$,$,(#{product}),#{pset})",guid(20_000+index as u128)));
            }
            if let Some(rgb)=meta.material_color.filter(|v|v.iter().all(|x|x.is_finite())) {
                let colour=emit(&mut out,&mut id,&format!("IFCCOLOURRGB($,{},{},{})",step_number(rgb[0].clamp(0.0,1.0)),step_number(rgb[1].clamp(0.0,1.0)),step_number(rgb[2].clamp(0.0,1.0))));
                let shading=emit(&mut out,&mut id,&format!("IFCSURFACESTYLESHADING(#{colour},$)"));
                let style_name=step_string(meta.material_name.as_deref().unwrap_or("MYcad Material"));
                let style=emit(&mut out,&mut id,&format!("IFCSURFACESTYLE({style_name},.BOTH.,(#{shading}))"));
                emit(&mut out,&mut id,&format!("IFCSTYLEDITEM(#{face_set},(#{style}),$)"));
            }
        }
        products.push(product);
    }

    if !products.is_empty() {
        let refs = products.iter().map(|p| format!("#{p}")).collect::<Vec<_>>().join(",");
        emit(&mut out, &mut id, &format!(
            "IFCRELCONTAINEDINSPATIALSTRUCTURE('{}',#{owner},$,$,({refs}),#{storey})",
            guid(8)
        ));
    }
    out.push_str("ENDSEC;\nEND-ISO-10303-21;\n");
    Ok(out)
}

#[cfg(test)]
mod tests{
 use super::*;use cadrum::{DVec3,Mesh};
 #[test]fn metre_export_scales_millimetre_coordinates(){
  let mesh=Mesh{vertices:vec![DVec3::new(1000.,0.,0.),DVec3::new(0.,1000.,0.),DVec3::new(0.,0.,1000.)],normals:Vec::new(),indices:vec![0,1,2],face_ids:Vec::new(),colormap:std::collections::HashMap::new(),edges:Vec::new()};
  let bounds=[DVec3::new(0.,0.,0.),DVec3::new(1000.,1000.,1000.)];
  let model=ModelGeometry::from_parts("unit-test",&[],bounds,&mesh);
  let ifc=export_ifc4_with_unit(&[model],"Unit Test",IfcLengthUnit::Metre).unwrap();
  assert!(ifc.contains("(1.,0.,0.)"));assert!(ifc.contains("IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.)"));
 }
 #[test]fn metadata_export_preserves_global_id_properties_and_material_style(){
  let mesh=Mesh{vertices:vec![DVec3::new(0.,0.,0.),DVec3::new(1.,0.,0.),DVec3::new(0.,1.,0.)],normals:Vec::new(),indices:vec![0,1,2],face_ids:Vec::new(),colormap:std::collections::HashMap::new(),edges:Vec::new()};
  let model=ModelGeometry::from_parts("Beam",&[],[DVec3::new(0.,0.,0.),DVec3::new(1.,1.,0.)],&mesh);
  let mut metadata=IfcElementMetadata{global_id:Some("0123456789ABCDEFGHIJKL".into()),description:Some("Main deck beam".into()),object_type:Some("IfcBeam".into()),material_name:Some("Steel S355".into()),material_color:Some([0.2,0.3,0.4]),..Default::default()};
  metadata.properties.insert("Grade".into(),"S355".into());
  let ifc=export_ifc4_with_metadata(&[model],"Ship",IfcLengthUnit::Metre,&[metadata]).unwrap();
  assert!(ifc.contains("0123456789ABCDEFGHIJKL"));
  assert!(ifc.contains("IFCPROPERTYSET"));
  assert!(ifc.contains("IFCPROPERTYSINGLEVALUE"));
  assert!(ifc.contains("IFCSURFACESTYLESHADING"));
  assert!(ifc.contains("0.2,0.3,0.4"));
 }

}