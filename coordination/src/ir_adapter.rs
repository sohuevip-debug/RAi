//! Adapters from the independent cad-IR document model into MYcad Compatibility metadata.
//! Geometry buffers remain owned by the importer/viewport; this module only projects
//! stable identity, hierarchy, material and property data onto the analysis/export APIs.
use std::collections::BTreeMap;

use cad_ir::{
    Document, GeometryId, Material, NodeId, NodeKind, Property, PropertyValue, SourceId, Transform,
};
use crate::{
    clash::ClashElementMetadata,
    export::MeshExportMetadata,
    ifc::IfcElementMetadata,
    revision_diff::RevisionElementMetadata,
};

fn source_key(source:Option<&SourceId>)->Option<String>{
    source.filter(|s|!s.namespace.trim().is_empty()&&!s.value.trim().is_empty())
        .map(|s|format!("{}:{}",s.namespace,s.value))
}
fn source_ifc_guid(source:Option<&SourceId>)->Option<String>{
    let source=source?;
    let namespace=source.namespace.to_ascii_lowercase();
    let value=source.value.trim();
    (namespace.contains("ifc")&&value.len()==22
        &&value.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'$'))
        .then(||value.to_string())
}
fn value_text(value:&PropertyValue)->String{
    match value{
        PropertyValue::String(v)=>v.clone(),
        PropertyValue::Integer(v)=>v.to_string(),
        PropertyValue::Unsigned(v)=>v.to_string(),
        PropertyValue::Float(v)=>v.to_string(),
        PropertyValue::Boolean(v)=>v.to_string(),
        PropertyValue::Vector3(v)=>format!("{},{},{}",v[0],v[1],v[2]),
        PropertyValue::Color(v)=>format!("{},{},{},{}",v[0],v[1],v[2],v[3]),
        PropertyValue::Strings(v)=>v.join("|"),
        PropertyValue::Null=>String::new(),
    }
}
fn properties(items:&[Property])->BTreeMap<String,String>{
    items.iter().map(|p|(p.name.clone(),value_text(&p.value))).collect()
}
fn effective_node_properties(doc:&Document,node_id:NodeId)->Vec<Property>{
    let Some(node)=doc.nodes.get(&node_id)else{return Vec::new()};
    let mut effective=node.instance_of
        .and_then(|definition_id|doc.nodes.get(&definition_id))
        .map(|definition|definition.properties.clone())
        .unwrap_or_default();
    for property in &node.properties{
        if let Some(existing)=effective.iter_mut().find(|item|item.name==property.name){
            *existing=property.clone();
        }else{
            effective.push(property.clone());
        }
    }
    effective
}
fn find_property(props:&[Property],names:&[&str])->Option<String>{
    props.iter().find(|p|names.iter().any(|n|p.name.eq_ignore_ascii_case(n)))
        .map(|p|value_text(&p.value)).filter(|v|!v.trim().is_empty())
}
fn model_identity(doc:&Document)->String{
    doc.source.source_path.clone().filter(|s|!s.trim().is_empty()).unwrap_or_else(||doc.source.file_name.clone())
}
fn node_group_and_layer(doc:&Document,node_id:NodeId)->(Option<String>,Option<String>){
    let Some(node)=doc.nodes.get(&node_id)else{return(None,None)};
    let group=node.parent.and_then(|id|doc.nodes.get(&id)).map(|p|source_key(p.source_id.as_ref()).unwrap_or_else(||p.name.clone()));
    let mut cursor=Some(node_id);let mut visited=std::collections::BTreeSet::new();let mut layer=None;
    while let Some(id)=cursor{
        if !visited.insert(id){break;}
        let Some(current)=doc.nodes.get(&id)else{break;};
        if current.kind==NodeKind::Layer{layer=Some(current.name.clone());break;}
        cursor=current.parent;
    }
    (group,layer)
}
fn node_world_transform(doc:&Document,node_id:NodeId)->Option<Transform>{
    let mut chain=Vec::new();
    let mut visited=std::collections::BTreeSet::new();
    let mut cursor=Some(node_id);
    while let Some(id)=cursor{
        if !visited.insert(id){return None;}
        let node=doc.nodes.get(&id)?;
        if !node.transform.is_affine(){return None;}
        chain.push(node.transform);
        cursor=node.parent;
    }
    let mut world=Transform::IDENTITY;
    for local in chain.iter().rev(){world=world.compose(local);}
    Some(world)
}
fn geometry_material(doc:&Document,id:GeometryId)->Option<&Material>{
    let geometry=doc.geometries.get(&id)?;
    doc.materials.get(geometry.material.as_ref()?)
}

/// Build clash metadata in the same order as the supplied viewport node IDs.
pub fn clash_metadata_for_nodes(
    doc: &Document,
    node_ids: &[NodeId],
) -> Vec<ClashElementMetadata> {
    node_ids.iter().map(|id| {
        let Some(node) = doc.nodes.get(id) else {
            return ClashElementMetadata::default();
        };
        let (group_key, hierarchy_layer) = node_group_and_layer(doc, *id);
        let effective_properties = effective_node_properties(doc, *id);
        let ifc_guid = find_property(
            &effective_properties,
            &["IfcGuid", "IFC GUID", "GlobalId", "Ifc GlobalId"],
        )
        .filter(|value| {
            value.len() == 22
                && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == 95 || byte == 36)
        })
        .or_else(|| source_ifc_guid(node.source_id.as_ref()));

        ClashElementMetadata {
            model_name: Some(doc.source.file_name.clone()),
            discipline: find_property(&effective_properties, &["Discipline", "System", "Classification"]),
            ifc_guid,
            layer: hierarchy_layer.or_else(|| find_property(&effective_properties, &["Layer", "LayerName"])),
            group_key,
            element_key: source_key(node.source_id.as_ref())
                .or_else(|| Some(format!("node:{}", id.0))),
            properties: properties(&effective_properties),
        }
    }).collect()
}

/// Build clash metadata in the same order as placed product occurrence IDs.
/// Effective instance properties and parent occurrence identity are preserved.
pub fn clash_metadata_for_occurrences(
    doc: &Document,
    occurrence_ids: &[cad_ir::products::OccurrenceId],
) -> Vec<ClashElementMetadata> {
    occurrence_ids.iter().map(|id| {
        let Some(occurrence) = doc.occurrences.iter().find(|item| item.id == *id) else {
            return ClashElementMetadata::default();
        };
        let effective = doc.occurrence_effective_properties(*id).unwrap_or_default();
        let property_items: Vec<Property> = effective.values().cloned().collect();
        let ifc_guid = find_property(
            &property_items,
            &["IfcGuid", "IFC GUID", "GlobalId", "Ifc GlobalId"],
        )
        .filter(|value| {
            value.len() == 22
                && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == 95 || byte == 36)
        })
        .or_else(|| source_ifc_guid(occurrence.source_id.as_ref()));
        let group_key = occurrence.parent.and_then(|parent_id| {
            doc.occurrences.iter().find(|parent| parent.id == parent_id).map(|parent| {
                source_key(parent.source_id.as_ref()).unwrap_or_else(|| {
                    parent.name.clone().unwrap_or_else(|| format!("occurrence:{}", parent.id.0))
                })
            })
        });

        ClashElementMetadata {
            model_name: Some(doc.source.file_name.clone()),
            discipline: find_property(&property_items, &["Discipline", "System", "Classification"]),
            ifc_guid,
            layer: find_property(&property_items, &["Layer", "LayerName"]),
            group_key,
            element_key: source_key(occurrence.source_id.as_ref())
                .or_else(|| Some(format!("occurrence:{}", occurrence.id.0))),
            properties: properties(&property_items),
        }
    }).collect()
}

/// Build property/transform-aware revision metadata in the supplied node order.
pub fn revision_metadata_for_nodes(doc:&Document,node_ids:&[NodeId])->Vec<RevisionElementMetadata>{
    node_ids.iter().map(|id|{
        let Some(node)=doc.nodes.get(id)else{return RevisionElementMetadata::default()};
        RevisionElementMetadata{
            element_key:source_key(node.source_id.as_ref()).unwrap_or_else(||format!("node:{}",id.0)),
            model_identity:Some(model_identity(doc)),
            class_name:Some(format!("{:?}",node.kind)),
            transform:node_world_transform(doc,*id).map(|world|world.matrix).unwrap_or(node.transform.matrix),
            properties:properties(&effective_node_properties(doc,*id)),
        }
    }).collect()
}

/// Build GLB/OBJ/HTML metadata in the supplied geometry order.
pub fn mesh_export_metadata_for_geometries(doc:&Document,geometry_ids:&[GeometryId])->Vec<MeshExportMetadata>{
    geometry_ids.iter().map(|id|{
        let Some(geometry)=doc.geometries.get(id)else{return MeshExportMetadata::default()};
        let material=geometry_material(doc,*id);
        MeshExportMetadata{
            name:geometry.name.clone(),
            stable_id:source_key(geometry.source_id.as_ref()),
            material_name:material.and_then(|m|m.name.clone()),
            layer:find_property(&geometry.properties,&["Layer","LayerName"]),
            properties:properties(&geometry.properties),
            base_color:material.map(|m|m.base_color).unwrap_or([0.8,0.8,0.8,1.0]),
            visible:true,
        }
    }).collect()
}

/// Build IFC metadata without inventing GlobalIds. Source properties and material
/// appearance are retained; the IFC exporter generates an ID only when the source
/// document did not supply a valid compressed IFC GUID.
pub fn ifc_metadata_for_geometries(doc:&Document,geometry_ids:&[GeometryId])->Vec<IfcElementMetadata>{
    geometry_ids.iter().map(|id|{
        let Some(geometry)=doc.geometries.get(id)else{return IfcElementMetadata::default()};
        let material=geometry_material(doc,*id);
        let global_id=find_property(&geometry.properties,&["IfcGuid","IFC GUID","GlobalId","Ifc GlobalId"])
            .filter(|v|v.len()==22&&v.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'$'))
            .or_else(||source_ifc_guid(geometry.source_id.as_ref()));
        IfcElementMetadata{
            global_id,
            description:None,
            object_type:geometry.name.clone(),
            material_name:material.and_then(|m|m.name.clone()),
            material_color:material.map(|m|[m.base_color[0] as f64,m.base_color[1] as f64,m.base_color[2] as f64]),
            properties:properties(&geometry.properties),
        }
    }).collect()
}

#[cfg(test)]
mod tests{
    use super::*;
    use cad_ir::{SourceDocument,SourceFormat,Transform};

    #[test]
    fn projects_source_identity_properties_and_transform_into_compatibility(){
        let mut doc=Document::new(SourceDocument{format:SourceFormat::Rvt,file_name:"ship.rvt".into(),source_path:Some("C:/models/ship.rvt".into()),source_version:None});
        let mut node=cad_ir::Node::new("Deck Beam",NodeKind::Part);
        node.source_id=Some(SourceId{namespace:"rvt-element".into(),value:"beam-42".into()});
        node.transform=Transform::from_column_major([1.,0.,0.,0.,0.,1.,0.,0.,0.,0.,1.,0.,5.,6.,7.,1.]);
        node.properties.push(Property{name:"Grade".into(),value:PropertyValue::String("S355".into()),source_id:None});
        doc.nodes.insert(NodeId(1),node);
        let metadata=revision_metadata_for_nodes(&doc,&[NodeId(1)]);
        assert_eq!(metadata[0].element_key,"rvt-element:beam-42");
        assert_eq!(metadata[0].model_identity.as_deref(),Some("C:/models/ship.rvt"));
        assert_eq!(metadata[0].transform[12],5.0);
        assert_eq!(metadata[0].properties.get("Grade").map(String::as_str),Some("S355"));
        let clash=clash_metadata_for_nodes(&doc,&[NodeId(1)]);
        assert_eq!(clash[0].properties.get("Grade").map(String::as_str),Some("S355"));
    }
}

/// Owned mesh snapshot materialized from cad-IR for compatibility algorithms.
/// The IR document remains the source of truth; this is a temporary analysis view.
#[derive(Clone, Debug)]
pub struct IrMeshModel {
    pub name: String,
    pub hierarchy_keys: Vec<String>,
    pub bounds: crate::Aabb,
    pub mesh: cadrum::Mesh,
}
impl IrMeshModel {
    pub fn geometry(&self)->crate::ModelGeometry<'_>{
        crate::ModelGeometry{name:&self.name,hierarchy_keys:&self.hierarchy_keys,bounds:self.bounds,vertices:&self.mesh.vertices,indices:&self.mesh.indices}
    }
}

fn ir_triangle_mesh(doc:&Document,id:GeometryId)->Option<&cad_ir::TriangleMesh>{
    let geometry=doc.geometries.get(&id)?;
    match &geometry.data{
        cad_ir::GeometryData::TriangleMesh(mesh)=>Some(mesh),
        cad_ir::GeometryData::FacetedMesh{mesh,..}=>Some(mesh),
        cad_ir::GeometryData::MorphTargetMesh{mesh,..}=>Some(mesh),
        cad_ir::GeometryData::Hybrid{mesh,..}=>Some(mesh),
        // These records do not contain a ready-to-consume triangle mesh.
        // Keep their typed/exact representation in cad-IR rather than
        // coercing them into degenerate triangles in this compatibility view.
        cad_ir::GeometryData::Primitive(_)
        |cad_ir::GeometryData::FacetedSurface(_)
        |cad_ir::GeometryData::Parametric(_)
        |cad_ir::GeometryData::BRep(_)=>None,
    }
}

/// Materialize a definition-local cad-IR tessellation as an owned MYcad analysis mesh.
pub fn ir_mesh_model(doc:&Document,id:GeometryId,hierarchy_keys:Vec<String>)->Option<IrMeshModel>{
    let geometry=doc.geometries.get(&id)?;
    let mesh=ir_triangle_mesh(doc,id)?;
    if mesh.indices.len()%3!=0||mesh.indices.iter().any(|&i|i as usize>=mesh.positions.len()){return None;}
    let vertices=mesh.positions.iter().map(|p|cadrum::DVec3::new(p[0],p[1],p[2])).collect::<Vec<_>>();
    let normals=if mesh.normals.len()==vertices.len(){mesh.normals.iter().map(|n|cadrum::DVec3::new(n[0],n[1],n[2])).collect()}else{Vec::new()};
    let indices=mesh.indices.iter().map(|&i|i as usize).collect::<Vec<_>>();
    let face_ids=if mesh.source_face_ids.len()==indices.len()/3{mesh.source_face_ids.clone()}else{Vec::new()};
    let mut colormap=std::collections::HashMap::new();
    for (triangle,face_id) in face_ids.iter().enumerate(){
        let material_id=mesh.triangle_materials.get(triangle).copied().flatten().or(geometry.material);
        if let Some(material)=material_id.and_then(|material_id|doc.materials.get(&material_id)){
            colormap.insert(*face_id,cadrum::Color{r:material.base_color[0],g:material.base_color[1],b:material.base_color[2]});
        }
    }
    let bounds=crate::Aabb::from_points(vertices.iter().map(|p|crate::Vec3::new(p.x,p.y,p.z)))?;
    Some(IrMeshModel{name:geometry.name.clone().or_else(||source_key(geometry.source_id.as_ref())).unwrap_or_else(||format!("Geometry {}",id.0)),hierarchy_keys,bounds,mesh:cadrum::Mesh{vertices,normals,indices,face_ids,colormap,edges:Vec::new()}})
}

/// Materialize one placed product occurrence in document-world coordinates.
/// The occurrence must reference a definition that owns the requested geometry.
pub fn ir_occurrence_mesh_model(doc:&Document,occurrence_id:cad_ir::products::OccurrenceId,geometry_id:GeometryId,hierarchy_keys:Vec<String>)->Option<IrMeshModel>{
    let occurrence=doc.occurrences.iter().find(|item|item.id==occurrence_id)?;
    let definition=doc.product_definitions.iter().find(|item|item.id==occurrence.definition)?;
    if !definition.geometries.contains(&geometry_id){return None;}
    let mut model=ir_mesh_model(doc,geometry_id,hierarchy_keys)?;
    let transform=doc.occurrence_world_transform_in_document_units(occurrence_id)?;
    for vertex in &mut model.mesh.vertices{
        let p=transform.transform_point([vertex.x,vertex.y,vertex.z])?;
        *vertex=cadrum::DVec3::new(p[0],p[1],p[2]);
    }
    for normal in &mut model.mesh.normals{
        let n=transform.transform_normal([normal.x,normal.y,normal.z])?;
        *normal=cadrum::DVec3::new(n[0],n[1],n[2]);
    }
    model.bounds=crate::Aabb::from_points(model.mesh.vertices.iter().map(|p|crate::Vec3::new(p.x,p.y,p.z)))?;
    if let Some(name)=&occurrence.name{model.name=name.clone();}
    Some(model)
}

#[cfg(test)]
mod ir_mesh_tests{
    use super::*;
    use cad_ir::{Geometry,GeometryData,SourceDocument,SourceFormat,TriangleMesh,MeshQuality};

    #[test]
    fn materializes_ir_triangle_mesh_for_compatibility(){
        let mut doc=Document::new(SourceDocument{format:SourceFormat::Rvm,file_name:"part.rvm".into(),source_path:None,source_version:None});
        doc.geometries.insert(GeometryId(7),Geometry{
            source_id:Some(SourceId{namespace:"rvm-geometry".into(),value:"body-7".into()}),
            material:None,name:Some("Hull".into()),
            data:GeometryData::TriangleMesh(TriangleMesh{
                positions:vec![[0.,0.,0.],[1.,0.,0.],[0.,1.,0.]],
                normals:Vec::new(),indices:vec![0,1,2],source_face_ids:Vec::new(),
                triangle_materials:Vec::new(),edges:Vec::new(),quality:MeshQuality::default(),lods:Vec::new(),
            }),
            properties:Vec::new(),
        });
        let owned=ir_mesh_model(&doc,GeometryId(7),vec!["Ship".into(),"Hull".into()]).unwrap();
        let view=owned.geometry();
        assert_eq!(view.vertices.len(),3);
        assert_eq!(view.indices, &[0,1,2]);
        assert_eq!(view.name,"Hull");
        assert_eq!(view.bounds.max.x,1.0);
    }
}

#[cfg(test)]
mod ir_occurrence_tests{
    use super::*;
    use cad_ir::{Geometry,GeometryData,SourceDocument,SourceFormat,TriangleMesh,MeshQuality,UnitSystem,Transform};
    use cad_ir::products::{ComponentOccurrence,OccurrenceId,ProductDefinition,ProductDefinitionId,ProductDefinitionKind};

    #[test]
    fn occurrence_mesh_uses_document_world_transform(){
        let mut doc=Document::new(SourceDocument{format:SourceFormat::Unknown,file_name:"assembly.iam".into(),source_path:None,source_version:None});
        doc.units=UnitSystem::Millimeter;
        doc.geometries.insert(GeometryId(7),Geometry{
            source_id:None,material:None,name:Some("Bracket".into()),
            data:GeometryData::TriangleMesh(TriangleMesh{
                positions:vec![[0.,0.,0.],[1.,0.,0.],[0.,1.,0.]],normals:Vec::new(),indices:vec![0,1,2],
                source_face_ids:Vec::new(),triangle_materials:Vec::new(),edges:Vec::new(),quality:MeshQuality::default(),lods:Vec::new(),
            }),properties:Vec::new(),
        });
        let mut definition=ProductDefinition::new(ProductDefinitionId(1),ProductDefinitionKind::Part);
        definition.units=Some(UnitSystem::Millimeter);definition.geometries.push(GeometryId(7));
        doc.product_definitions.push(definition);
        let mut occurrence=ComponentOccurrence::new(OccurrenceId(1),ProductDefinitionId(1));
        occurrence.transform=Transform::from_column_major([1.,0.,0.,0.,0.,1.,0.,0.,0.,0.,1.,0.,5.,6.,7.,1.]);
        occurrence.name=Some("Bracket Instance".into());
        doc.occurrences.push(occurrence);
        let model=ir_occurrence_mesh_model(&doc,OccurrenceId(1),GeometryId(7),vec!["Assembly".into()]).unwrap();
        assert_eq!(model.mesh.vertices[0].x,5.0);
        assert_eq!(model.mesh.vertices[0].y,6.0);
        assert_eq!(model.mesh.vertices[0].z,7.0);
        assert_eq!(model.name,"Bracket Instance");
    }
}
