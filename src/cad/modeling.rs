use super::{
    document::{Body, CadDocument, CadLengthUnit, FeatureState},
    feature::{AxisReference, BodyId, FeatureDefinition, FeatureId, FeatureNode, ParameterUnit, ParameterValue},
    sketch::{SketchDefinition, SketchEntity, SketchEntityGeometry, SketchPlane},
    profile::{evaluate_profile, polygon_points, polygon_sketch, profile_to_text, validate_polygon},
};
use cadrum::Solid;

const BODY_ID: &str = "body-main";
const SKETCH_ID: &str = "sketch-profile";
const EXTRUDE_ID: &str = "extrude-main";
const REVOLVE_ID: &str = "revolve-main";
const POCKET_SKETCH_ID: &str = "z-pocket-sketch";
const POCKET_ID: &str = "pocket-main";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectExtrudeParameters {
    pub width: f64,
    pub height: f64,
    pub depth: f64,
}

impl Default for RectExtrudeParameters {
    fn default() -> Self {
        Self { width: 80.0, height: 55.0, depth: 35.0 }
    }
}

#[derive(Debug, Clone)]
pub struct NativeModelingSession {
    pub document: CadDocument,
    undo: Vec<CadDocument>,
    redo: Vec<CadDocument>,
}

impl Default for NativeModelingSession {
    fn default() -> Self { Self::new() }
}

impl NativeModelingSession {
    pub fn new() -> Self {
        Self {
            document: CadDocument::new("rai-native-document", "未命名零件", CadLengthUnit::Millimeter),
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn can_undo(&self) -> bool { !self.undo.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo.is_empty() }

    pub fn create_rectangle_extrusion(&mut self, parameters: RectExtrudeParameters) -> Result<Solid, String> {
        validate_parameters(parameters)?;
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前原生文档已有特征；请使用参数编辑命令更新现有拉伸".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let sketch_id = FeatureId::new(SKETCH_ID);
            let extrude_id = FeatureId::new(EXTRUDE_ID);
            let sketch = rectangle_sketch(parameters.width, parameters.height);
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: "主体".into(), tip: Some(extrude_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(), name: "草图（矩形）".into(),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(extrude_id.clone(), FeatureNode {
                id: extrude_id, body: body_id, name: "拉伸".into(),
                definition: FeatureDefinition::Extrude {
                    profile: sketch_id,
                    distance: ParameterValue::Scalar { value: parameters.depth, unit: ParameterUnit::Millimeter },
                    symmetric: false,
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    pub fn create_profile_extrusion(&mut self, points: Vec<[f64; 2]>, depth: f64) -> Result<Solid, String> {
        validate_profile_extrusion(&points, depth)?;
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前原生文档已有特征；请新建文档后创建轮廓拉伸".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let sketch_id = FeatureId::new(SKETCH_ID);
            let extrude_id = FeatureId::new(EXTRUDE_ID);
            let sketch = polygon_sketch(&points)?;
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: "主体".into(), tip: Some(extrude_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(),
                name: format!("草图（{} 边轮廓）", points.len()),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(extrude_id, FeatureNode {
                id: FeatureId::new(EXTRUDE_ID), body: body_id, name: "拉伸".into(),
                definition: FeatureDefinition::Extrude {
                    profile: sketch_id,
                    distance: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter },
                    symmetric: false,
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    /// Create a native Sketch → Revolve body from a closed XY profile.
    pub fn create_revolve(
        &mut self, sketch: SketchDefinition, axis: AxisReference, angle_degrees: f64,
    ) -> Result<Solid, String> {
        validate_revolve_parameters(&sketch, &axis, angle_degrees)?;
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前原生文档已有特征；请新建文档后创建旋转实体".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let sketch_id = FeatureId::new(SKETCH_ID);
            let revolve_id = FeatureId::new(REVOLVE_ID);
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: "主体".into(), tip: Some(revolve_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(),
                name: format!("旋转草图（{} 个曲线实体）", sketch.entities.len()),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(revolve_id.clone(), FeatureNode {
                id: revolve_id, body: body_id, name: format!("旋转（{angle_degrees:.3}°）"),
                definition: FeatureDefinition::Revolve {
                    profile: sketch_id,
                    axis,
                    angle: ParameterValue::Scalar { value: angle_degrees, unit: ParameterUnit::Degree },
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    /// Add one top-face Pocket to the current native Sketch → Extrude body.
    pub fn create_pocket(&mut self, sketch: SketchDefinition, depth: f64) -> Result<Solid, String> {
        validate_depth(depth)?;
        evaluate_profile(&sketch)?;
        self.validate_supported_document()?;
        if self.document.features.len() != 2 || self.document.bodies.len() != 1
            || !self.document.features.contains_key(&FeatureId::new(EXTRUDE_ID)) {
            return Err("当前版本只允许在基础 Sketch → Extrude 实体上创建一个 Pocket。".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let pocket_sketch_id = FeatureId::new(POCKET_SKETCH_ID);
            let pocket_id = FeatureId::new(POCKET_ID);
            self.document.features.insert(pocket_sketch_id.clone(), FeatureNode {
                id: pocket_sketch_id.clone(), body: body_id.clone(),
                name: format!("Pocket 草图（{} 个曲线实体）", sketch.entities.len()),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(pocket_id.clone(), FeatureNode {
                id: pocket_id.clone(), body: body_id.clone(), name: "Pocket（拉伸切除）".into(),
                definition: FeatureDefinition::Pocket {
                    target: FeatureId::new(EXTRUDE_ID), profile: pocket_sketch_id,
                    depth: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter },
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            let body = self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?;
            body.tip = Some(pocket_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    pub fn solve_and_update_sketch(
        &mut self, sketch: SketchDefinition, depth: f64,
    ) -> Result<(Solid, super::solver::SketchSolveReport), String> {
        let (solved, report) = super::solver::solve_sketch(&sketch)?;
        let solid = if self.document.features.is_empty() && self.document.bodies.is_empty() {
            self.create_sketch_extrusion(solved, depth)?
        } else {
            self.edit_sketch_extrusion(solved, depth)?
        };
        Ok((solid, report))
    }

    pub fn create_sketch_extrusion(&mut self, sketch: SketchDefinition, depth: f64) -> Result<Solid, String> {
        validate_depth(depth)?;
        evaluate_profile(&sketch)?;
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前原生文档已有特征；请新建文档后创建轮廓拉伸".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let sketch_id = FeatureId::new(SKETCH_ID);
            let extrude_id = FeatureId::new(EXTRUDE_ID);
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: "主体".into(), tip: Some(extrude_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(),
                name: format!("草图（{} 个曲线实体）", sketch.entities.len()),
                definition: FeatureDefinition::Sketch { sketch: sketch.clone() },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(extrude_id.clone(), FeatureNode {
                id: extrude_id, body: body_id,
                name: "拉伸".into(),
                definition: FeatureDefinition::Extrude {
                    profile: sketch_id,
                    distance: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter },
                    symmetric: false,
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    pub fn edit_profile_extrusion(&mut self, points: Vec<[f64; 2]>, depth: f64) -> Result<Solid, String> {
        validate_profile_extrusion(&points, depth)?;
        if self.document.features.is_empty() && self.document.bodies.is_empty() {
            return self.create_profile_extrusion(points, depth);
        }
        self.validate_supported_document()?;
        let before = self.document.clone();
        let result = (|| {
            let sketch_node = self.document.features.get_mut(&FeatureId::new(SKETCH_ID)).ok_or("找不到草图轮廓特征")?;
            let FeatureDefinition::Sketch { sketch } = &mut sketch_node.definition else {
                return Err("草图特征类型不匹配".to_string());
            };
            *sketch = polygon_sketch(&points)?;
            sketch_node.name = format!("草图（{} 边轮廓）", points.len());
            sketch_node.state = FeatureState::UpToDate;
            sketch_node.last_error = None;
            let extrude_node = self.document.features.get_mut(&FeatureId::new(EXTRUDE_ID)).ok_or("找不到拉伸特征")?;
            let FeatureDefinition::Extrude { distance, .. } = &mut extrude_node.definition else {
                return Err("拉伸特征类型不匹配".to_string());
            };
            *distance = ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter };
            extrude_node.state = FeatureState::UpToDate;
            extrude_node.last_error = None;
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    pub fn edit_sketch_extrusion(&mut self, sketch: SketchDefinition, depth: f64) -> Result<Solid, String> {
        validate_depth(depth)?;
        evaluate_profile(&sketch)?;
        if self.document.features.is_empty() && self.document.bodies.is_empty() {
            return self.create_sketch_extrusion(sketch, depth);
        }
        self.validate_supported_document()?;
        let before = self.document.clone();
        let result = (|| {
            let sketch_node = self.document.features.get_mut(&FeatureId::new(SKETCH_ID)).ok_or("找不到草图轮廓特征")?;
            let FeatureDefinition::Sketch { sketch: target } = &mut sketch_node.definition else {
                return Err("草图特征类型不匹配".to_string());
            };
            *target = sketch.clone();
            sketch_node.name = format!("草图（{} 个曲线实体）", sketch.entities.len());
            sketch_node.state = FeatureState::UpToDate;
            sketch_node.last_error = None;
            let extrude_node = self.document.features.get_mut(&FeatureId::new(EXTRUDE_ID)).ok_or("找不到拉伸特征")?;
            let FeatureDefinition::Extrude { distance, .. } = &mut extrude_node.definition else {
                return Err("拉伸特征类型不匹配".to_string());
            };
            *distance = ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter };
            extrude_node.state = FeatureState::UpToDate;
            extrude_node.last_error = None;
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    pub fn open_profile_document(path: &std::path::Path) -> Result<(Self, Solid), String> {
        let json = std::fs::read_to_string(path).map_err(|error| format!("读取 .rai 文件失败：{error}"))?;
        let document = CadDocument::from_json(&json).map_err(|error| error.to_string())?;
        let session = Self { document, undo: Vec::new(), redo: Vec::new() };
        session.validate_supported_document()?;
        let solid = session.rebuild_current_solid()?;
        Ok((session, solid))
    }

    pub fn edit_dimensions(&mut self, parameters: RectExtrudeParameters) -> Result<Solid, String> {
        validate_parameters(parameters)?;
        if self.document.features.is_empty() && self.document.bodies.is_empty() {
            return self.create_rectangle_extrusion(parameters);
        }
        self.validate_supported_document()?;
        let before = self.document.clone();
        let result = (|| {
            let sketch_node = self.document.features.get_mut(&FeatureId::new(SKETCH_ID)).ok_or("找不到矩形草图特征")?;
            let FeatureDefinition::Sketch { sketch } = &mut sketch_node.definition else {
                return Err("草图特征类型不匹配".to_string());
            };
            *sketch = rectangle_sketch(parameters.width, parameters.height);
            sketch_node.state = FeatureState::UpToDate;
            sketch_node.last_error = None;
            let extrude_node = self.document.features.get_mut(&FeatureId::new(EXTRUDE_ID)).ok_or("找不到拉伸特征")?;
            let FeatureDefinition::Extrude { distance, .. } = &mut extrude_node.definition else {
                return Err("拉伸特征类型不匹配".to_string());
            };
            *distance = ParameterValue::Scalar { value: parameters.depth, unit: ParameterUnit::Millimeter };
            extrude_node.state = FeatureState::UpToDate;
            extrude_node.last_error = None;
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    pub fn undo(&mut self) -> Result<Option<Solid>, String> {
        let previous = self.undo.last().cloned().ok_or("没有可撤销的建模操作")?;
        let candidate = Self { document: previous, undo: Vec::new(), redo: Vec::new() };
        let rebuilt = if candidate.document.features.is_empty() { None } else { Some(candidate.rebuild_current_solid()?) };
        let current = std::mem::replace(&mut self.document, candidate.document);
        let _ = self.undo.pop();
        self.redo.push(current);
        Ok(rebuilt)
    }

    pub fn redo(&mut self) -> Result<Option<Solid>, String> {
        let next = self.redo.last().cloned().ok_or("没有可重做的建模操作")?;
        let candidate = Self { document: next, undo: Vec::new(), redo: Vec::new() };
        let rebuilt = if candidate.document.features.is_empty() { None } else { Some(candidate.rebuild_current_solid()?) };
        let current = std::mem::replace(&mut self.document, candidate.document);
        let _ = self.redo.pop();
        self.undo.push(current);
        Ok(rebuilt)
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        self.validate_supported_document()?;
        if self.document.features.is_empty() { return Err("空文档没有可保存的参数化实体".into()); }
        let json = self.document.to_json().map_err(|error| error.to_string())?;
        std::fs::write(path, json).map_err(|error| format!("保存 .rai 文件失败：{error}"))
    }

    pub fn open(path: &std::path::Path) -> Result<(Self, Solid, RectExtrudeParameters), String> {
        let json = std::fs::read_to_string(path).map_err(|error| format!("读取 .rai 文件失败：{error}"))?;
        let document = CadDocument::from_json(&json).map_err(|error| error.to_string())?;
        let session = Self { document, undo: Vec::new(), redo: Vec::new() };
        session.validate_supported_document()?;
        let parameters = session.current_parameters()?;
        let solid = session.rebuild_current_solid()?;
        Ok((session, solid, parameters))
    }

    pub fn export_step(&self, path: &std::path::Path) -> Result<(), String> {
        self.validate_supported_document()?;
        if self.document.features.is_empty() { return Err("空文档没有可导出的实体".into()); }
        let solid = self.rebuild_current_solid()?;
        let mut file = std::fs::File::create(path).map_err(|error| format!("创建 STEP 文件失败：{error}"))?;
        Solid::write_step(&[solid], &mut file, Default::default())
            .map_err(|error| format!("导出 OCCT STEP 失败：{error:?}"))
    }

    pub fn current_parameters(&self) -> Result<RectExtrudeParameters, String> {
        self.validate_supported_document()?;
        let sketch_node = self.document.features.get(&FeatureId::new(SKETCH_ID)).ok_or("文档中没有矩形草图")?;
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else { return Err("草图特征类型不匹配".into()); };
        let (width, height) = rectangle_dimensions(sketch)?;
        let extrude = self.document.features.get(&FeatureId::new(EXTRUDE_ID)).ok_or("文档中没有拉伸特征")?;
        let FeatureDefinition::Extrude { profile, distance, symmetric } = &extrude.definition else { return Err("拉伸特征类型不匹配".into()); };
        if profile.0 != SKETCH_ID || *symmetric { return Err("当前拉伸必须引用唯一矩形草图，并使用单向拉伸".into()); }
        let depth = match distance {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } => *value,
            _ => return Err("当前拉伸深度不是毫米数值参数".into()),
        };
        let parameters = RectExtrudeParameters { width, height, depth };
        validate_parameters(parameters)?;
        Ok(parameters)
    }

    pub fn current_profile_points(&self) -> Result<Vec<[f64; 2]>, String> {
        self.validate_supported_document()?;
        let sketch_node = self.document.features.get(&FeatureId::new(SKETCH_ID)).ok_or("文档中没有草图轮廓")?;
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else { return Err("草图特征类型不匹配".into()); };
        polygon_points(sketch)
    }

    fn validate_supported_document(&self) -> Result<(), String> {
        self.document.validate().map_err(|error| error.to_string())?;
        if self.document.features.is_empty() && self.document.bodies.is_empty() { return Ok(()); }
        let has_pocket = self.document.features.len() == 4;
        let has_revolve = self.document.features.len() == 2 && self.document.features.contains_key(&FeatureId::new(REVOLVE_ID));
        if self.document.bodies.len() != 1 || (self.document.features.len() != 2 && !has_pocket) {
            return Err("当前建模闭环支持单主体 Sketch → Extrude / Revolve，以及可选的一个 Pocket 特征".into());
        }
        let body = self.document.bodies.get(&BodyId::new(BODY_ID)).ok_or("原生文档缺少主体 Body")?;
        let expected_tip = if has_pocket { POCKET_ID } else if has_revolve { REVOLVE_ID } else { EXTRUDE_ID };
        if body.tip.as_ref().map_or(true, |tip| tip.0 != expected_tip) { return Err("主体 Body 的末端特征与当前建模链不匹配".into()); }
        let sketch_node = self.document.features.get(&FeatureId::new(SKETCH_ID)).ok_or("原生文档缺少草图轮廓")?;
        if sketch_node.body != body.id { return Err("草图特征的 Body 归属不匹配".into()); }
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else { return Err("草图特征类型不匹配".into()); };
        evaluate_profile(sketch)?;
        if has_revolve {
            let revolve_node = self.document.features.get(&FeatureId::new(REVOLVE_ID)).ok_or("原生文档缺少旋转特征")?;
            if revolve_node.body != body.id { return Err("旋转特征的 Body 归属不匹配".into()); }
            let FeatureDefinition::Revolve { profile, axis, angle } = &revolve_node.definition else { return Err("旋转特征定义类型不匹配".into()); };
            if profile.0 != SKETCH_ID { return Err("旋转特征必须引用基础草图".into()); }
            let degrees = match angle {
                ParameterValue::Scalar { value, unit: ParameterUnit::Degree } => *value,
                ParameterValue::Scalar { value, unit: ParameterUnit::Radian } => value.to_degrees(),
                _ => return Err("旋转角度必须是有效的角度数值参数".into()),
            };
            validate_revolve_parameters(sketch, axis, degrees)?;
        } else {
            let _ = self.current_extrusion_depth()?;
        }
        if has_pocket {
            let pocket_sketch_node = self.document.features.get(&FeatureId::new(POCKET_SKETCH_ID)).ok_or("原生文档缺少 Pocket 草图")?;
            let pocket_node = self.document.features.get(&FeatureId::new(POCKET_ID)).ok_or("原生文档缺少 Pocket 特征")?;
            if pocket_sketch_node.body != body.id || pocket_node.body != body.id { return Err("Pocket 特征的 Body 归属不匹配".into()); }
            let FeatureDefinition::Sketch { sketch } = &pocket_sketch_node.definition else { return Err("Pocket 轮廓特征类型不匹配".into()); };
            evaluate_profile(sketch)?;
            let FeatureDefinition::Pocket { target, profile, depth } = &pocket_node.definition else { return Err("Pocket 特征定义类型不匹配".into()); };
            if target.0 != EXTRUDE_ID || profile.0 != POCKET_SKETCH_ID { return Err("Pocket 必须引用基础拉伸实体和独立 Pocket 草图".into()); }
            match depth {
                ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => {}
                _ => return Err("Pocket 深度必须是有效的毫米数值参数".into()),
            }
        }
        let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        let expected_order = if has_pocket {
            vec![FeatureId::new(SKETCH_ID), FeatureId::new(EXTRUDE_ID), FeatureId::new(POCKET_SKETCH_ID), FeatureId::new(POCKET_ID)]
        } else if has_revolve {
            vec![FeatureId::new(SKETCH_ID), FeatureId::new(REVOLVE_ID)]
        } else {
            vec![FeatureId::new(SKETCH_ID), FeatureId::new(EXTRUDE_ID)]
        };
        if plan.ordered_features != expected_order { return Err("原生文档特征依赖顺序不符合当前建模链".into()); }
        Ok(())
    }

    fn rebuild_current_solid(&self) -> Result<Solid, String> { super::evaluator::recompute_document(&self.document) }

    pub fn current_extrusion_depth(&self) -> Result<f64, String> {
        let extrude = self.document.features.get(&FeatureId::new(EXTRUDE_ID)).ok_or("文档中没有拉伸特征")?;
        let FeatureDefinition::Extrude { profile, distance, symmetric } = &extrude.definition else { return Err("拉伸特征类型不匹配".into()); };
        if profile.0 != SKETCH_ID || *symmetric { return Err("当前拉伸必须引用唯一草图，并使用单向拉伸".into()); }
        let depth = match distance {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } => *value,
            _ => return Err("当前拉伸深度不是毫米数值参数".into()),
        };
        if !depth.is_finite() || depth <= 0.0 || depth > 1.0e6 { return Err("拉伸深度必须是有效的正毫米数值".into()); }
        Ok(depth)
    }

    pub fn current_profile_sketch(&self) -> Result<SketchDefinition, String> {
        self.validate_supported_document()?;
        let node = self.document.features.get(&FeatureId::new(SKETCH_ID)).ok_or("文档中没有草图轮廓")?;
        let FeatureDefinition::Sketch { sketch } = &node.definition else { return Err("草图特征类型不匹配".into()); };
        Ok(sketch.clone())
    }

    pub fn current_profile_text(&self) -> Result<String, String> { profile_to_text(&self.current_profile_sketch()?) }

    pub fn current_revolve_parameters(&self) -> Result<(AxisReference, f64), String> {
        self.validate_supported_document()?;
        let node = self.document.features.get(&FeatureId::new(REVOLVE_ID)).ok_or("文档中没有旋转特征")?;
        let FeatureDefinition::Revolve { axis, angle, .. } = &node.definition else { return Err("旋转特征定义类型不匹配".into()); };
        let degrees = match angle {
            ParameterValue::Scalar { value, unit: ParameterUnit::Degree } => *value,
            ParameterValue::Scalar { value, unit: ParameterUnit::Radian } => value.to_degrees(),
            _ => return Err("旋转角度必须是有效的角度数值参数".into()),
        };
        validate_revolve_parameters(&self.current_profile_sketch()?, axis, degrees)?;
        Ok((axis.clone(), degrees))
    }

    pub fn current_pocket_profile_text(&self) -> Result<String, String> {
        self.validate_supported_document()?;
        let node = self.document.features.get(&FeatureId::new(POCKET_SKETCH_ID)).ok_or("文档中没有 Pocket 草图")?;
        let FeatureDefinition::Sketch { sketch } = &node.definition else { return Err("Pocket 草图特征类型不匹配".into()); };
        profile_to_text(sketch)
    }

    pub fn current_pocket_depth(&self) -> Result<f64, String> {
        self.validate_supported_document()?;
        let node = self.document.features.get(&FeatureId::new(POCKET_ID)).ok_or("文档中没有 Pocket 特征")?;
        let FeatureDefinition::Pocket { depth, .. } = &node.definition else { return Err("Pocket 特征定义类型不匹配".into()); };
        match depth {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => Ok(*value),
            _ => Err("Pocket 深度不是有效的毫米数值参数".into()),
        }
    }

    fn build_exact_solid(&self, _parameters: RectExtrudeParameters) -> Result<Solid, String> { self.rebuild_current_solid() }
    fn build_exact_profile_solid(&self, _points: &[[f64; 2]], _depth: f64) -> Result<Solid, String> { self.rebuild_current_solid() }
    fn build_exact_sketch_solid(&self, _sketch: &SketchDefinition, _depth: f64) -> Result<Solid, String> { self.rebuild_current_solid() }
}

fn validate_revolve_parameters(sketch: &SketchDefinition, axis: &AxisReference, angle_degrees: f64) -> Result<(), String> {
    if sketch.plane != SketchPlane::GlobalXy { return Err("当前旋转草图只支持全局 XY 平面".into()); }
    evaluate_profile(sketch)?;
    if axis.origin.iter().chain(axis.direction.iter()).any(|v| !v.is_finite()) { return Err("旋转轴原点和方向必须是有限数值".into()); }
    let length = axis.direction.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !length.is_finite() || length <= 1.0e-10 { return Err("旋转轴方向不能为零向量".into()); }
    if !angle_degrees.is_finite() || angle_degrees <= 0.0 || angle_degrees > 360.0 { return Err("旋转角度必须在 (0, 360°] 范围内".into()); }
    Ok(())
}

fn validate_profile_extrusion(points: &[[f64; 2]], depth: f64) -> Result<(), String> {
    validate_depth(depth)?;
    validate_polygon(points)?;
    Ok(())
}

fn validate_depth(depth: f64) -> Result<(), String> {
    if !depth.is_finite() || depth <= 0.0 || depth > 1.0e6 {
        return Err("拉伸深度必须是有效的正毫米数值（0 < depth ≤ 1,000,000）".into());
    }
    Ok(())
}

fn validate_parameters(p: RectExtrudeParameters) -> Result<(), String> {
    for (name, value) in [("宽度", p.width), ("高度", p.height), ("拉伸深度", p.depth)] {
        if !value.is_finite() || value <= 0.0 { return Err(format!("{name}必须是有限的正数（毫米）")); }
        if value > 1.0e6 { return Err(format!("{name}超出当前建模范围")); }
    }
    Ok(())
}

fn rectangle_sketch(width: f64, height: f64) -> SketchDefinition {
    let x = width * 0.5;
    let y = height * 0.5;
    let points = [[-x, -y], [x, -y], [x, y], [-x, y]];
    let entities = (0..4).map(|i| SketchEntity {
        id: format!("edge-{}", i + 1),
        geometry: SketchEntityGeometry::Line { start: points[i], end: points[(i + 1) % 4] },
    }).collect();
    SketchDefinition { plane: SketchPlane::GlobalXy, entities, constraints: Vec::new() }
}

fn rectangle_dimensions(sketch: &SketchDefinition) -> Result<(f64, f64), String> {
    if sketch.plane != SketchPlane::GlobalXy { return Err("当前矩形拉伸只支持全局 XY 草图平面".into()); }
    if sketch.entities.len() != 4 { return Err("当前闭环仅支持四边矩形草图".into()); }
    let mut points = Vec::with_capacity(4);
    let mut lines = Vec::with_capacity(4);
    for entity in &sketch.entities {
        let SketchEntityGeometry::Line { start, end } = &entity.geometry else { return Err("矩形轮廓包含非直线实体".into()); };
        if !start.iter().chain(end.iter()).all(|value| value.is_finite()) { return Err("矩形草图包含无效坐标".into()); }
        lines.push((*start, *end));
        points.push(*start);
    }
    for index in 0..4 {
        let (start, end) = lines[index];
        let (next_start, _) = lines[(index + 1) % 4];
        if end != next_start { return Err("矩形草图边线未按顺序首尾闭合".into()); }
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        if (dx.abs() <= f64::EPSILON) == (dy.abs() <= f64::EPSILON) { return Err("矩形草图必须由水平线和垂直线组成".into()); }
    }
    let min_x = points.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let max_x = points.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
    let min_y = points.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let max_y = points.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
    let width = max_x - min_x;
    let height = max_y - min_y;
    let expected = [[min_x, min_y], [max_x, min_y], [max_x, max_y], [min_x, max_y]];
    let mut actual = points.clone();
    actual.sort_by(|a,b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let mut expected_sorted = expected;
    expected_sorted.sort_by(|a,b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    if width <= 0.0 || height <= 0.0 || actual != expected_sorted { return Err("草图不是有效的轴对齐矩形轮廓".into()); }
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revolve_creates_persistent_native_body_and_roundtrips_history() {
        let mut session = NativeModelingSession::new();
        let sketch = crate::cad::parse_profile_text("L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0").unwrap();
        let axis = AxisReference { origin: [0.0,0.0,0.0], direction: [0.0,1.0,0.0] };
        let solid = session.create_revolve(sketch, axis.clone(), 360.0).unwrap();
        assert!(solid.is_valid());
        let expected = std::f64::consts::PI * (30.0_f64.powi(2) - 10.0_f64.powi(2)) * 20.0;
        assert!((solid.volume() - expected).abs() < expected * 1.0e-6);
        assert_eq!(session.document.features.len(), 2);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0, REVOLVE_ID);
        assert_eq!(session.current_revolve_parameters().unwrap(), (axis, 360.0));
        let json = session.document.to_json().unwrap();
        let restored = NativeModelingSession { document: CadDocument::from_json(&json).unwrap(), undo: Vec::new(), redo: Vec::new() };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - solid.volume()).abs() < 1.0e-5);
        assert!(session.undo().unwrap().is_none());
        assert!(session.document.features.is_empty());
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - solid.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn invalid_revolve_axis_or_angle_is_rejected_without_mutation() {
        let mut session = NativeModelingSession::new();
        let sketch = crate::cad::parse_profile_text("L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0").unwrap();
        let before = session.document.clone();
        let invalid_axis = AxisReference { origin: [0.0;3], direction: [0.0;3] };
        assert!(session.create_revolve(sketch.clone(), invalid_axis, 360.0).is_err());
        let axis = AxisReference { origin: [0.0;3], direction: [0.0,1.0,0.0] };
        assert!(session.create_revolve(sketch, axis, 361.0).is_err());
        assert_eq!(session.document, before);
        assert!(!session.can_undo());
    }

    #[test]
    fn pocket_removes_material_from_top_face_and_survives_history_and_json() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters { width:80.0,height:55.0,depth:35.0 }).unwrap();
        let pocket_sketch = crate::cad::parse_profile_text("L,10,10,30,10\nL,30,10,30,30\nL,30,30,10,30\nL,10,30,10,10").unwrap();
        let cut = session.create_pocket(pocket_sketch,10.0).unwrap();
        assert!(cut.is_valid());
        assert!((base.volume()-cut.volume()-4000.0).abs()<1.0e-5);
        assert_eq!(session.document.features.len(),4);
        assert_eq!(session.document.recompute_plan().unwrap().ordered_features.iter().map(|id|id.0.as_str()).collect::<Vec<_>>(),vec![SKETCH_ID,EXTRUDE_ID,POCKET_SKETCH_ID,POCKET_ID]);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0,POCKET_ID);
        assert!(session.current_pocket_profile_text().unwrap().contains("L,10"));
        assert!((session.current_pocket_depth().unwrap()-10.0).abs()<1.0e-9);
        let json=session.document.to_json().unwrap();
        let restored=NativeModelingSession{document:CadDocument::from_json(&json).unwrap(),undo:Vec::new(),redo:Vec::new()};
        let rebuilt=restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume()-cut.volume()).abs()<1.0e-5);
        assert!((restored.current_pocket_depth().unwrap()-10.0).abs()<1.0e-9);
        let undone=session.undo().unwrap().unwrap();
        assert!((undone.volume()-base.volume()).abs()<1.0e-5);
        let redone=session.redo().unwrap().unwrap();
        assert!((redone.volume()-cut.volume()).abs()<1.0e-5);
    }

    #[test]
    fn failed_pocket_does_not_change_document_or_history() {
        let mut session=NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let before=session.document.clone();
        let undo_len=session.undo.len();
        let outside=crate::cad::parse_profile_text("L,100,100,120,100\nL,120,100,120,120\nL,120,120,100,120\nL,100,120,100,100").unwrap();
        assert!(session.create_pocket(outside,5.0).is_err());
        assert_eq!(session.document,before);
        assert_eq!(session.undo.len(),undo_len);
        assert!(!session.can_redo());
    }

    // Existing regression tests continue below.
}
