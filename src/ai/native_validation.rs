//! Evidence-producing validation of the native RAi document through its OCCT evaluator.
//! The SHA-256 binds evidence to the exact canonical native-document JSON snapshot.
use sha2::{Digest, Sha256};

use crate::cad::NativeModelingSession;
use super::{DesignSession, DesignSessionStatus, ValidationEvidence};

#[derive(Debug, Clone, PartialEq)]
pub struct BodyValidationMetrics {
    pub body_id: String,
    pub volume_mm3: f64,
    pub bounds_min_mm: [f64; 3],
    pub bounds_max_mm: [f64; 3],
    pub dimensions_mm: [f64; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeValidationReport {
    pub evidence: ValidationEvidence,
    pub body_count: usize,
    pub valid_body_count: usize,
    pub total_volume_mm3: f64,
    pub bodies: Vec<BodyValidationMetrics>,
}

/// Recompute every native Body through the existing OCCT-backed feature evaluator,
/// then bind the result to the exact serialized CadDocument revision.
pub fn validate_native_document(
    session: &NativeModelingSession,
) -> Result<NativeValidationReport, String> {
    let document = &session.document;
    let snapshot = document.to_json().map_err(|error| error.to_string())?;
    let digest = Sha256::digest(snapshot.as_bytes());
    let model_sha256 = format!("{:x}", digest);
    let solids = session.current_body_solids()?;

    if document.bodies.is_empty() {
        return Err("原生文档没有 Body，不能生成几何验证证据。".into());
    }
    if solids.len() != document.bodies.len() {
        return Err(format!(
            "OCCT 重算结果不完整：文档有 {} 个 Body，得到 {} 个实体。",
            document.bodies.len(), solids.len()
        ));
    }

    let mut total_volume_mm3 = 0.0_f64;
    let mut bodies = Vec::with_capacity(solids.len());
    for (body_id, solid) in &solids {
        if !solid.is_valid() {
            return Err(format!("Body '{}' 的 OCCT B-Rep 无效。", body_id.0));
        }
        let volume = solid.volume();
        if !volume.is_finite() || volume <= 0.0 {
            return Err(format!("Body '{}' 的体积不是有限正数。", body_id.0));
        }

        let bounds = solid.bounding_box();
        let min = bounds[0].to_array();
        let max = bounds[1].to_array();
        let mut dimensions = [0.0_f64; 3];
        for axis in 0..3 {
            if !min[axis].is_finite() || !max[axis].is_finite() || max[axis] <= min[axis] {
                return Err(format!("Body '{}' 的包围盒第 {} 轴无效。", body_id.0, axis + 1));
            }
            dimensions[axis] = max[axis] - min[axis];
            if !dimensions[axis].is_finite() || dimensions[axis] <= 0.0 {
                return Err(format!("Body '{}' 的第 {} 轴尺寸无效。", body_id.0, axis + 1));
            }
        }

        total_volume_mm3 += volume;
        bodies.push(BodyValidationMetrics {
            body_id: body_id.0.clone(),
            volume_mm3: volume,
            bounds_min_mm: min,
            bounds_max_mm: max,
            dimensions_mm: dimensions,
        });
    }
    if !total_volume_mm3.is_finite() || total_volume_mm3 <= 0.0 {
        return Err("所有 Body 的总体积无效。".into());
    }

    let id = format!("occt-{}-{}", document.revision, &model_sha256[..16]);
    Ok(NativeValidationReport {
        evidence: ValidationEvidence {
            id,
            validator: "rai-native-occt-validator".into(),
            summary: format!(
                "OCCT 重算通过：{} 个 Body 均为有效 B-Rep；体积均为有限正数；包围盒三轴均有效；总计体积 {:.6} mm³。",
                solids.len(), total_volume_mm3
            ),
            passed: true,
            document_id: document.id.clone(),
            document_revision: document.revision,
            model_sha256,
            report_reference: None,
        },
        body_count: document.bodies.len(),
        valid_body_count: solids.len(),
        total_volume_mm3,
        bodies,
    })
}

/// Return the stable identity of the exact current native document snapshot.
pub fn native_snapshot_identity(
    native: &NativeModelingSession,
) -> Result<(String, u64, String), String> {
    let document = &native.document;
    let snapshot = document.to_json().map_err(|error| error.to_string())?;
    let digest = Sha256::digest(snapshot.as_bytes());
    Ok((document.id.clone(), document.revision, format!("{:x}", digest)))
}

/// Attach freshly computed evidence only when the approved design session has
/// already been marked Applied against this exact native document snapshot.
pub fn validate_applied_design(
    design: &mut DesignSession,
    native: &NativeModelingSession,
) -> Result<NativeValidationReport, String> {
    if design.status != DesignSessionStatus::Applied {
        return Err("只有已应用状态的设计会话才能接收 OCCT 验证证据。".into());
    }
    let report = validate_native_document(native)?;
    design.add_validation_evidence(report.evidence.clone())?;
    Ok(report)
}
