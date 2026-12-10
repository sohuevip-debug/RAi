//! Interoperable mesh export helpers for coordination workflows.
//! The GLB writer emits a standards-compliant glTF 2.0 binary container.
//! The HTML export is a lightweight browser viewer and loads Three.js from a CDN.

use crate::{ModelGeometry, Vec3};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Per-element export data supplied by the importer or the cad-IR adapter.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshExportMetadata {
    pub name: Option<String>,
    pub stable_id: Option<String>,
    pub material_name: Option<String>,
    pub layer: Option<String>,
    pub properties: BTreeMap<String, String>,
    /// Linear RGBA base colour in the 0..=1 range.
    pub base_color: [f32; 4],
    pub visible: bool,
}
impl Default for MeshExportMetadata {
    fn default() -> Self { Self { name: None, stable_id: None, material_name: None, layer: None, properties: BTreeMap::new(), base_color: [0.8,0.8,0.8,1.0], visible: true } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjExportBundle { pub obj: String, pub mtl: String }

fn export_name(model:&ModelGeometry<'_>,meta:Option<&MeshExportMetadata>)->String {
    meta.and_then(|m|m.name.as_ref()).filter(|s|!s.trim().is_empty()).cloned().unwrap_or_else(||model_name(model))
}
fn material_key(model:&ModelGeometry<'_>,meta:Option<&MeshExportMetadata>)->String {
    meta.and_then(|m|m.material_name.as_ref()).filter(|s|!s.trim().is_empty()).cloned().unwrap_or_else(||format!("{}_material",export_name(model,meta)))
}
fn safe_material_name(value:&str)->String {
    let cleaned:String=value.chars().map(|c|if c.is_ascii_alphanumeric()||matches!(c,'_'|'-'|'.'){c}else{'_'}).collect();
    if cleaned.is_empty(){"mycad_material".into()}else{cleaned}
}

fn obj_comment_value(value:&str)->String {
    value.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}
fn export_color(meta:Option<&MeshExportMetadata>)->[f32;4] {
    meta.map(|m|m.base_color).unwrap_or([0.8,0.8,0.8,1.0]).map(|v|if v.is_finite(){v.clamp(0.0,1.0)}else{0.8})
}

fn validate_model(model: &ModelGeometry<'_>) -> Result<(), String> {
    if model.indices.len() % 3 != 0 {
        return Err(format!("模型 '{}' 的索引数量不是三角形的整数倍", model.name));
    }
    if model.vertices.iter().any(|p| !p.is_finite()) {
        return Err(format!("模型 '{}' 含非有限顶点坐标", model.name));
    }
    if model.indices.iter().any(|&i| i >= model.vertices.len()) {
        return Err(format!("模型 '{}' 含越界网格索引", model.name));
    }
    Ok(())
}

fn model_name(model: &ModelGeometry<'_>) -> String {
    if model.name.trim().is_empty() {
        "Unnamed".to_string()
    } else {
        model.name.to_string()
    }
}

fn append_f32(out: &mut Vec<u8>, value: f64) -> Result<(), String> {
    let value = value as f32;
    if !value.is_finite() {
        return Err("坐标超出 glTF float32 可表示范围".to_string());
    }
    out.extend_from_slice(&value.to_le_bytes());
    Ok(())
}

fn align4(bytes: &mut Vec<u8>) {
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
}

/// Export OBJ and companion MTL, preserving per-element colour and material names.
pub fn export_obj_with_metadata(models:&[ModelGeometry<'_>],metadata:&[MeshExportMetadata])->Result<ObjExportBundle,String>{
    let mut obj=String::from("# MYcad coordination OBJ export\nmtllib model.mtl\n");
    let mut materials:BTreeMap<String,[f32;4]>=BTreeMap::new();
    let mut vertex_base=1usize;
    for(i,model)in models.iter().enumerate(){
        validate_model(model)?;let meta=metadata.get(i);
        if meta.is_some_and(|m|!m.visible)||model.indices.is_empty(){continue;}
        let name=obj_comment_value(&export_name(model,meta));
        let mat=safe_material_name(&material_key(model,meta));materials.insert(mat.clone(),export_color(meta));
        obj.push_str(&format!("\no {}\n",name));
        if let Some(meta)=meta {
            if let Some(id)=meta.stable_id.as_deref().filter(|v|!v.trim().is_empty()) {
                obj.push_str(&format!("# stable_id: {}\n",obj_comment_value(id)));
            }
            if let Some(layer)=meta.layer.as_deref().filter(|v|!v.trim().is_empty()) {
                obj.push_str(&format!("# layer: {}\n",obj_comment_value(layer)));
            }
            for (key,value) in &meta.properties {
                obj.push_str(&format!("# property: {}={}\n",obj_comment_value(key),obj_comment_value(value)));
            }
        }
        obj.push_str(&format!("usemtl {mat}\n"));
        for p in model.vertices{obj.push_str(&format!("v {:.9} {:.9} {:.9}\n",p.x,p.y,p.z));}
        for tri in model.indices.chunks_exact(3){obj.push_str(&format!("f {} {} {}\n",tri[0]+vertex_base,tri[1]+vertex_base,tri[2]+vertex_base));}
        vertex_base=vertex_base.saturating_add(model.vertices.len());
    }
    let mut mtl=String::from("# MYcad coordination materials\n");
    for(name,color)in materials{mtl.push_str(&format!("newmtl {name}\nKa 0 0 0\nKd {:.6} {:.6} {:.6}\nKs 0.1 0.1 0.1\nNs 32.0\nd {:.6}\nillum 2\n\n",color[0],color[1],color[2],color[3]));}
    Ok(ObjExportBundle{obj,mtl})
}

/// Export geometry-only Wavefront OBJ. Use export_obj_with_metadata for a matching MTL bundle.
pub fn export_obj(models:&[ModelGeometry<'_>])->Result<String,String>{
    let mut out=String::from("# MYcad coordination OBJ export\n");
    let mut vertex_base=1usize;
    for model in models{
        validate_model(model)?;
        if model.indices.is_empty(){continue;}
        out.push_str("\no ");out.push_str(&model_name(model).replace(['\n','\r']," "));out.push('\n');
        for p in model.vertices{out.push_str(&format!("v {:.9} {:.9} {:.9}\n",p.x,p.y,p.z));}
        for tri in model.indices.chunks_exact(3){out.push_str(&format!("f {} {} {}\n",tri[0]+vertex_base,tri[1]+vertex_base,tri[2]+vertex_base));}
        vertex_base=vertex_base.saturating_add(model.vertices.len());
    }
    Ok(out)
}

/// Export a collection of triangle meshes to a glTF 2.0 GLB binary document.
pub fn export_glb(models: &[ModelGeometry<'_>]) -> Result<Vec<u8>, String> {
    export_glb_with_metadata(models,&[])
}

/// Export GLB with per-mesh materials, visibility, stable IDs and display names.
pub fn export_glb_with_metadata(models:&[ModelGeometry<'_>],metadata:&[MeshExportMetadata])->Result<Vec<u8>,String>{
    let mut binary = Vec::<u8>::new();
    let mut buffer_views = Vec::<Value>::new();
    let mut accessors = Vec::<Value>::new();
    let mut meshes = Vec::<Value>::new();
    let mut nodes = Vec::<Value>::new();
    let mut materials = Vec::<Value>::new();

    for (model_index,model) in models.iter().enumerate() {
        validate_model(model)?;
        let meta=metadata.get(model_index);
        if meta.is_some_and(|m|!m.visible)||model.indices.is_empty() || model.vertices.is_empty() {
            continue;
        }

        align4(&mut binary);
        let position_offset = binary.len();
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for p in model.vertices {
            let values = [p.x, p.y, p.z];
            for axis in 0..3 {
                min[axis] = min[axis].min(values[axis]);
                max[axis] = max[axis].max(values[axis]);
                append_f32(&mut binary, values[axis])?;
            }
        }
        let position_length = binary.len() - position_offset;
        let position_view = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": position_offset,
            "byteLength": position_length,
            "target": 34962
        }));
        let position_accessor = accessors.len();
        accessors.push(json!({
            "bufferView": position_view,
            "byteOffset": 0,
            "componentType": 5126,
            "count": model.vertices.len(),
            "type": "VEC3",
            "min": min,
            "max": max
        }));

        let mut normals = vec![Vec3::ZERO; model.vertices.len()];
        for tri in model.indices.chunks_exact(3) {
            let a = model.vertices[tri[0]];
            let b = model.vertices[tri[1]];
            let c = model.vertices[tri[2]];
            let face = Vec3::new(b.x - a.x, b.y - a.y, b.z - a.z)
                .cross(Vec3::new(c.x - a.x, c.y - a.y, c.z - a.z));
            normals[tri[0]] = normals[tri[0]] + face;
            normals[tri[1]] = normals[tri[1]] + face;
            normals[tri[2]] = normals[tri[2]] + face;
        }
        for normal in &mut normals {
            *normal = normal.normalized();
        }
        align4(&mut binary);
        let normal_offset = binary.len();
        for normal in &normals {
            append_f32(&mut binary, normal.x)?;
            append_f32(&mut binary, normal.y)?;
            append_f32(&mut binary, normal.z)?;
        }
        let normal_view = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": normal_offset,
            "byteLength": binary.len() - normal_offset,
            "target": 34962
        }));
        let normal_accessor = accessors.len();
        accessors.push(json!({
            "bufferView": normal_view,
            "byteOffset": 0,
            "componentType": 5126,
            "count": normals.len(),
            "type": "VEC3"
        }));

        align4(&mut binary);
        let index_offset = binary.len();
        for &index in model.indices {
            let index = u32::try_from(index)
                .map_err(|_| format!("模型 '{}' 的索引超过 glTF uint32 范围", model.name))?;
            binary.extend_from_slice(&index.to_le_bytes());
        }
        let index_length = binary.len() - index_offset;
        let index_view = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": index_offset,
            "byteLength": index_length,
            "target": 34963
        }));
        let index_accessor = accessors.len();
        accessors.push(json!({
            "bufferView": index_view,
            "byteOffset": 0,
            "componentType": 5125,
            "count": model.indices.len(),
            "type": "SCALAR"
        }));

        let mesh_index = meshes.len();
        let color=export_color(meta);
        let material_index=materials.len();
        materials.push(json!({
            "name": material_key(model,meta),
            "pbrMetallicRoughness": {
                "baseColorFactor": color,
                "metallicFactor": 0.0,
                "roughnessFactor": 0.8
            },
            "alphaMode": if color[3] < 1.0 {"BLEND"} else {"OPAQUE"}
        }));
        let name=export_name(model,meta);
        meshes.push(json!({
            "name": name,
            "primitives": [{
                "attributes": { "POSITION": position_accessor, "NORMAL": normal_accessor },
                "indices": index_accessor,
                "material": material_index,
                "mode": 4
            }]
        }));
        let mut node=json!({ "name": name, "mesh": mesh_index });
        let extras=json!({
            "stableId":meta.and_then(|m|m.stable_id.as_deref()),
            "layer":meta.and_then(|m|m.layer.as_deref()),
            "hierarchy":model.hierarchy_keys,
            "properties":meta.map(|m|&m.properties)
        });
        node["extras"]=extras;
        nodes.push(node);
    }

    if meshes.is_empty() {
        return Err("没有可导出的三角网格".to_string());
    }

    let document = json!({
        "asset": { "version": "2.0", "generator": "MYcad Coordination" },
        "scene": 0,
        "scenes": [{ "nodes": (0..nodes.len()).collect::<Vec<_>>() }],
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
        "buffers": [{ "byteLength": binary.len() }],
        "bufferViews": buffer_views,
        "accessors": accessors
    });
    let mut json_chunk = serde_json::to_vec(&document)
        .map_err(|e| format!("glTF JSON 序列化失败: {e}"))?;
    while json_chunk.len() % 4 != 0 {
        json_chunk.push(b' ');
    }
    align4(&mut binary);

    let total_len = 12usize
        .checked_add(8 + json_chunk.len())
        .and_then(|n| n.checked_add(8 + binary.len()))
        .ok_or_else(|| "GLB 文件长度溢出".to_string())?;
    let total_len = u32::try_from(total_len).map_err(|_| "GLB 文件超过 4 GiB".to_string())?;

    let mut glb = Vec::with_capacity(total_len as usize);
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&total_len.to_le_bytes());
    glb.extend_from_slice(&(json_chunk.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
    glb.extend_from_slice(&json_chunk);
    glb.extend_from_slice(&(binary.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
    glb.extend_from_slice(&binary);
    Ok(glb)
}

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let a = chunk[0] as u32;
        let b = chunk.get(1).copied().unwrap_or(0) as u32;
        let c = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (a << 16) | (b << 8) | c;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn html_escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&#39;")
}

/// Export a browser-viewable HTML report with an embedded GLB payload.
/// Rendering uses Three.js from jsDelivr; the geometry itself is embedded.
pub fn export_html(models: &[ModelGeometry<'_>]) -> Result<String, String> {
    export_html_with_metadata(models,&[])
}

/// Export a browser-viewable report with embedded geometry and per-element metadata.
pub fn export_html_with_metadata(models:&[ModelGeometry<'_>],metadata:&[MeshExportMetadata])->Result<String,String>{
    let glb = export_glb_with_metadata(models,metadata)?;
    let payload = base64(&glb);
    let visible = |i:usize,m:&&ModelGeometry<'_>| metadata.get(i).is_none_or(|meta|meta.visible) && !m.indices.is_empty();
    let model_count = models.iter().enumerate().filter(|(i,m)|visible(*i,m)).count();
    let triangle_count: usize = models.iter().enumerate().filter(|(i,m)|visible(*i,m)).map(|(_,m)|m.indices.len()/3).sum();
    let title = html_escape("MYcad Coordination Model");
    let html = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title}</title>
<style>
html,body{margin:0;width:100%;height:100%;overflow:hidden;background:#20242a;color:#eee;font:14px sans-serif}
#view{width:100%;height:100%}
#panel{position:absolute;top:12px;left:12px;padding:10px 14px;background:#111c;border-radius:6px;line-height:1.6}
#sidebar{position:absolute;left:12px;top:76px;bottom:12px;width:300px;max-width:32vw;overflow:auto;background:#111e;padding:12px;border-radius:6px;box-sizing:border-box}
#search{width:100%;box-sizing:border-box;padding:8px;background:#2b3038;color:#fff;border:1px solid #667}
#tree{display:grid;gap:4px;margin-top:8px}
.item{display:flex;gap:6px;align-items:center;padding:5px;background:#242a32;border-radius:4px}
.item button{flex:1;text-align:left;overflow-wrap:anywhere;background:transparent;border:0;color:#eee;cursor:pointer}
#properties{white-space:pre-wrap;overflow-wrap:anywhere;font-size:12px;line-height:1.45}
</style></head><body><div id="view"></div><div id="panel"><b>{title}</b><br>{model_count} meshes · {triangle_count} triangles</div>
<aside id="sidebar"><input id="search" placeholder="Search elements / layers"><div id="tree"></div><hr><b>Element properties</b><pre id="properties">Select a mesh to inspect its source identity and properties.</pre></aside>
<script type="importmap">{"imports":{"three":"https://cdn.jsdelivr.net/npm/three@0.160.0/build/three.module.js","three/addons/":"https://cdn.jsdelivr.net/npm/three@0.160.0/examples/jsm/"}}</script>
<script type="module">
import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';
const scene=new THREE.Scene();scene.background=new THREE.Color(0x20242a);
const camera=new THREE.PerspectiveCamera(45,innerWidth/innerHeight,0.01,1e12);camera.position.set(8,8,8);
const renderer=new THREE.WebGLRenderer({antialias:true});renderer.setPixelRatio(devicePixelRatio);renderer.setSize(innerWidth,innerHeight);document.querySelector('#view').appendChild(renderer.domElement);
scene.add(new THREE.HemisphereLight(0xffffff,0x667080,2));const light=new THREE.DirectionalLight(0xffffff,2);light.position.set(5,10,7);scene.add(light);
const controls=new OrbitControls(camera,renderer.domElement);controls.enableDamping=true;
const tree=document.querySelector('#tree'),props=document.querySelector('#properties'),search=document.querySelector('#search');
let selected=null;
function selectObject(object,button){
 if(selected&&selected.material&&selected.material.emissive)selected.material.emissive.setHex(0x000000);
 selected=object;
 if(selected.material&&selected.material.emissive)selected.material.emissive.setHex(0x555555);
 const data=object.userData||{};
 props.textContent=JSON.stringify({name:object.name,stableId:data.stableId||null,layer:data.layer||null,hierarchy:data.hierarchy||[],properties:data.properties||{}},null,2);
}
function buildTree(root){
 root.traverse(object=>{
  if(!object.isMesh)return;
  const row=document.createElement('div');row.className='item';
  const visible=document.createElement('input');visible.type='checkbox';visible.checked=true;visible.title='Visible';visible.onchange=()=>object.visible=visible.checked;
  const button=document.createElement('button');button.textContent=object.name||'Unnamed mesh';button.onclick=()=>selectObject(object,button);
  row.append(visible,button);tree.appendChild(row);
  row.dataset.search=(object.name+' '+(object.userData.layer||'')+' '+(object.userData.hierarchy||[]).join(' ')).toLowerCase();
 });
 search.addEventListener('input',()=>{const q=search.value.toLowerCase();for(const row of tree.children)row.hidden=!row.dataset.search.includes(q);});
}
const bytes=Uint8Array.from(atob('{payload}'),c=>c.charCodeAt(0));
new GLTFLoader().parse(bytes.buffer,'',g=>{
 scene.add(g.scene);buildTree(g.scene);
 const box=new THREE.Box3().setFromObject(g.scene);const center=box.getCenter(new THREE.Vector3());const size=box.getSize(new THREE.Vector3()).length();
 controls.target.copy(center);camera.position.copy(center).add(new THREE.Vector3(size,size,size).multiplyScalar(0.8));camera.near=Math.max(size/10000,0.001);camera.far=Math.max(size*100,1000);camera.updateProjectionMatrix();
},e=>console.error(e));
addEventListener('resize',()=>{camera.aspect=innerWidth/innerHeight;camera.updateProjectionMatrix();renderer.setSize(innerWidth,innerHeight)});
function animate(){requestAnimationFrame(animate);controls.update();renderer.render(scene,camera)}animate();
</script></body></html>"#;
    Ok(html.replace("{title}",&title).replace("{model_count}",&model_count.to_string()).replace("{triangle_count}",&triangle_count.to_string()).replace("{payload}",&payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadrum::{DVec3, Mesh};

    fn sample() -> Mesh {
        Mesh { vertices: vec![DVec3::new(0.0,0.0,0.0),DVec3::new(1.0,0.0,0.0),DVec3::new(0.0,1.0,0.0)], normals: Vec::new(), indices: vec![0,1,2], face_ids: Vec::new(), colormap: std::collections::HashMap::new(), edges: Vec::new() }
    }
    fn model<'a>(mesh:&'a Mesh)->ModelGeometry<'a>{
        let bounds=crate::Aabb::from_points(mesh.vertices.iter().map(|p|Vec3::new(p.x,p.y,p.z))).unwrap();
        ModelGeometry{name:"Beam",hierarchy_keys:&[],bounds,vertices:&mesh.vertices,indices:&mesh.indices}
    }

    #[test]
    fn obj_bundle_contains_material_and_color() {
        let mesh=sample();let models=[model(&mesh)];
        let meta=[MeshExportMetadata{name:Some("Main Beam".into()),stable_id:Some("cad-ir:beam-1".into()),material_name:Some("Steel S355".into()),layer:Some("Structure".into()),properties:BTreeMap::new(),base_color:[0.2,0.3,0.4,0.75],visible:true}];
        let bundle=export_obj_with_metadata(&models,&meta).unwrap();
        assert!(bundle.obj.contains("mtllib model.mtl"));
        assert!(bundle.obj.contains("usemtl Steel_S355"));
        assert!(bundle.mtl.contains("Kd 0.200000 0.300000 0.400000"));
        assert!(bundle.mtl.contains("d 0.750000"));
    }

    #[test]
    fn obj_exports_stable_identity_layer_and_properties_as_comments() {
        let mesh=sample();let models=[model(&mesh)];
        let mut properties=BTreeMap::new();properties.insert("Grade".into(),"S355".into());
        let meta=[MeshExportMetadata{name:Some("Main Beam".into()),stable_id:Some("cad-ir:beam-1".into()),material_name:Some("Steel".into()),layer:Some("Structure".into()),properties,base_color:[0.8,0.8,0.8,1.0],visible:true}];
        let bundle=export_obj_with_metadata(&models,&meta).unwrap();
        assert!(bundle.obj.contains("# stable_id: cad-ir:beam-1"));
        assert!(bundle.obj.contains("# layer: Structure"));
        assert!(bundle.obj.contains("# property: Grade=S355"));
    }

    #[test]
    fn glb_embeds_material_and_stable_identity() {
        let mesh=sample();let models=[model(&mesh)];
        let meta=[MeshExportMetadata{name:None,stable_id:Some("cad-ir:beam-1".into()),material_name:Some("Steel".into()),layer:None,properties:BTreeMap::new(),base_color:[0.1,0.2,0.3,1.0],visible:true}];
        let glb=export_glb_with_metadata(&models,&meta).unwrap();
        let json_len=u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let doc:Value=serde_json::from_slice(&glb[20..20+json_len]).unwrap();
        assert_eq!(doc["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"][0],0.1);
        assert_eq!(doc["nodes"][0]["extras"]["stableId"],"cad-ir:beam-1");
    }
}
