//! Unified, revision-bound drawing annotation planning and cross-type audit.
//! Existing DrawingPlan remains source-compatible; this layer composes its
//! dimensions with topology-backed GD&T and deterministically placed notes.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use super::{
    DrawingNote, DrawingPlan, DrawingProblem, DrawingProblemCode, DrawingSpec, NoteKind,
    PlannedDimension, PlannedGdtAnnotations, ProblemSeverity,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedDrawingNote {
    pub note_id: String,
    pub kind: NoteKind,
    pub view_id: Option<String>,
    pub sheet_number: u8,
    pub text: String,
    pub line_count: usize,
    pub origin_mm: [f64; 2],
    pub bounds_mm: [f64; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingAnnotationPlan {
    pub drawing_id: String,
    pub model_document_id: String,
    pub model_revision: u64,
    pub dimensions: Vec<PlannedDimension>,
    pub gdt: PlannedGdtAnnotations,
    pub notes: Vec<PlannedDrawingNote>,
}

fn note_lines(note: &DrawingNote, max_chars: usize) -> Vec<String> {
    let width = max_chars.max(1);
    let mut lines = Vec::new();
    for paragraph in note.text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let mut remaining = word;
            while !remaining.is_empty() {
                let available = width.saturating_sub(line.chars().count()
                    + usize::from(!line.is_empty()));
                if available == 0 {
                    lines.push(std::mem::take(&mut line));
                    continue;
                }
                let take = remaining.chars().count().min(available);
                let chunk = remaining.chars().take(take).collect::<String>();
                remaining = &remaining[chunk.len()..];
                if !line.is_empty() { line.push(' '); }
                line.push_str(&chunk);
                if !remaining.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
            }
        }
        if !line.is_empty() { lines.push(line); }
        if paragraph.trim().is_empty() { lines.push(String::new()); }
    }
    if lines.is_empty() { lines.push(String::new()); }
    lines
}
fn rect_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] - 1.0e-6 && b[0] < a[2] - 1.0e-6
        && a[1] < b[3] - 1.0e-6 && b[1] < a[3] - 1.0e-6
}

fn dimension_label(d: &PlannedDimension) -> [f64; 4] {
    let width = (d.formatted_text.chars().count().max(1) as f64 * 1.5).max(4.0);
    [d.anchor_mm[0] - width / 2.0, d.anchor_mm[1] - 1.5,
     d.anchor_mm[0] + width / 2.0, d.anchor_mm[1] + 1.5]
}

fn note_bounds(note: &PlannedDrawingNote) -> [f64; 4] {
    note.bounds_mm
}

/// Compose a unified annotation payload. Notes are wrapped and positioned in a
/// stable ID order; their sheet follows the referenced view or defaults to sheet 1.
pub fn plan_drawing_annotations(
    spec: &DrawingSpec,
    plan: &DrawingPlan,
    gdt: &super::gdt::GdtIntent,
    placed_gdt: &PlannedGdtAnnotations,
) -> Result<DrawingAnnotationPlan, String> {
    if spec.id != plan.drawing_id || spec.model_document_id != plan.model_document_id
        || spec.model_revision != plan.model_revision {
        return Err("annotation planning requires matching drawing and model revision".into());
    }
    if !plan.is_complete() {
        return Err("annotation planning requires a complete base drawing plan".into());
    }
    let findings = super::gdt_layout::audit_gdt_annotations(spec, plan, gdt, placed_gdt);
    if findings.iter().any(|p| p.severity == ProblemSeverity::Error) {
        return Err("annotation planning rejected invalid GD&T evidence".into());
    }
    let mut ordered = spec.notes.iter().collect::<Vec<_>>();
    ordered.sort_by(|a, b| a.id.cmp(&b.id));
    let mut notes = Vec::with_capacity(ordered.len());
    let mut row_by_sheet: BTreeMap<u8, usize> = BTreeMap::new();
    for note in ordered {
        let sheet_number = match &note.view_id {
            Some(view_id) => plan.views.iter().find(|v| v.view_id == *view_id)
                .ok_or_else(|| format!("note '{}' references an unplaced view", note.id))?.sheet_number,
            None => plan.sheets.iter().map(|s| s.number).min()
                .ok_or_else(|| "drawing plan contains no sheets".to_owned())?,
        };
        let lines = note_lines(note, 72);
        let row = row_by_sheet.entry(sheet_number).or_default();
        let y_top = 44.0 + *row as f64 * 4.5;
        let height = lines.len().max(1) as f64 * 4.0 + 1.5;
        let width = lines.iter().map(|line| line.chars().count() as f64 * 1.8)
            .fold(24.0_f64, f64::max).min(132.0);
        let text = lines.join("\n");
        notes.push(PlannedDrawingNote {
            note_id: note.id.clone(), kind: note.kind, view_id: note.view_id.clone(), sheet_number,
            text, line_count: lines.len(), origin_mm: [20.0, y_top],
            bounds_mm: [18.0, y_top - 1.0, 20.0 + width, y_top + height],
        });
        *row += lines.len().max(1) + 1;
    }
    Ok(DrawingAnnotationPlan {
        drawing_id: plan.drawing_id.clone(),
        model_document_id: plan.model_document_id.clone(),
        model_revision: plan.model_revision,
        dimensions: plan.dimensions.clone(),
        gdt: placed_gdt.clone(),
        notes,
    })
}

/// Validate the complete annotation set, not just each annotation family in
/// isolation. This is an additional gate; projection and model audits remain required.
pub fn audit_drawing_annotations(
    spec: &DrawingSpec,
    plan: &DrawingPlan,
    gdt_intent: &super::gdt::GdtIntent,
    annotations: &DrawingAnnotationPlan,
) -> Vec<DrawingProblem> {
    let mut out = super::gdt_layout::audit_gdt_annotations(spec, plan, gdt_intent, &annotations.gdt);
    if annotations.drawing_id != plan.drawing_id
        || annotations.model_document_id != plan.model_document_id
        || annotations.model_revision != plan.model_revision {
        out.push(DrawingProblem::error(DrawingProblemCode::WrongModel, Some(&spec.id),
            "unified annotation payload does not match drawing/model revision"));
        return out;
    }
    if annotations.dimensions != plan.dimensions {
        out.push(DrawingProblem::error(DrawingProblemCode::UnresolvedTopologyReference, Some(&spec.id),
            "unified annotation dimensions differ from the audited DrawingPlan"));
    }
    let mut note_ids = BTreeSet::new();
    let mut all_annotation_ids = annotations.dimensions.iter().map(|d| d.dimension_id.as_str())
        .chain(annotations.gdt.datums.iter().map(|d| d.datum_id.as_str()))
        .chain(annotations.gdt.frames.iter().map(|f| f.frame_id.as_str()))
        .collect::<BTreeSet<_>>();
    for note in &annotations.notes {
        if !all_annotation_ids.insert(note.note_id.as_str()) {
            out.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&note.note_id),
                "annotation identifier conflicts with a dimension or GD&T item"));
        }
    }
    let mut occupied: BTreeMap<u8, Vec<(String, [f64; 4])>> = BTreeMap::new();
    for note in &annotations.notes {
        if !note_ids.insert(note.note_id.as_str()) {
            out.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&note.note_id),
                "duplicate planned note identifier"));
        }
        let Some(intent) = spec.notes.iter().find(|n| n.id == note.note_id) else {
            out.push(DrawingProblem::error(DrawingProblemCode::MissingNoteText, Some(&note.note_id),
                "planned note has no authored note intent"));
            continue;
        };
        let expected_text = note_lines(intent, 72).join("\n");
        if note.text.trim().is_empty() || note.line_count == 0
            || note.view_id != intent.view_id || note.kind != intent.kind || note.text != expected_text {
            out.push(DrawingProblem::error(DrawingProblemCode::MissingNoteText, Some(&note.note_id),
                "planned note text/kind differs from authored note intent"));
        }
        let actual_lines = note.text.split('\n').count().max(1);
        let expected_width = note.text.lines().map(|line| line.chars().count() as f64 * 1.8)
            .fold(24.0_f64, f64::max).min(132.0);
        let expected_height = actual_lines as f64 * 4.0 + 1.5;
        let expected_bounds = [note.origin_mm[0]-2.0, note.origin_mm[1]-1.0,
            note.origin_mm[0]+expected_width, note.origin_mm[1]+expected_height];
        if note.line_count != actual_lines
            || note.origin_mm.iter().any(|v| !v.is_finite())
            || note.bounds_mm.iter().zip(expected_bounds).any(|(a,b)| !a.is_finite() || (*a-b).abs()>1.0e-6) {
            out.push(DrawingProblem::error(DrawingProblemCode::LayoutOverflow, Some(&note.note_id),
                "planned note bounds do not match its wrapped text geometry"));
        }
        let Some(sheet) = plan.sheets.iter().find(|s| s.number == note.sheet_number) else {
            out.push(DrawingProblem::error(DrawingProblemCode::MissingView, Some(&note.note_id),
                "planned note references a missing sheet"));
            continue;
        };
        if note.bounds_mm.iter().any(|v| !v.is_finite())
            || note.bounds_mm[0] < 10.0 || note.bounds_mm[1] < 42.0
            || note.bounds_mm[2] > sheet.width_mm - 10.0
            || note.bounds_mm[3] > sheet.height_mm - 42.0 {
            out.push(DrawingProblem::error(DrawingProblemCode::LayoutOverflow, Some(&note.note_id),
                "planned note exceeds the printable note area"));
        }
        let title_x = (sheet.width_mm - 160.0).max(12.0);
        if rect_overlap(note_bounds(note), [title_x, 10.0, title_x + 150.0, 38.0]) {
            out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(&note.note_id),
                "planned note collides with title block"));
        }
        for view in plan.views.iter().filter(|v| v.sheet_number == note.sheet_number) {
            if rect_overlap(note.bounds_mm, view.bounds_mm) {
                out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(&note.note_id),
                    format!("planned note overlaps view '{}'", view.view_id)));
            }
        }
        occupied.entry(note.sheet_number).or_default().push((note.note_id.clone(), note.bounds_mm));
    }
    if note_ids.len() != spec.notes.len() {
        out.push(DrawingProblem::error(DrawingProblemCode::MissingNoteText, Some(&spec.id),
            "planned note coverage differs from authored note intent"));
    }
    for note in &annotations.notes {
        for dimension in annotations.dimensions.iter().filter(|d| d.sheet_number == note.sheet_number) {
            if rect_overlap(note.bounds_mm, dimension_label(dimension)) {
                out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(&note.note_id),
                    format!("note '{}' overlaps dimension '{}'", note.note_id, dimension.dimension_id)));
            }
        }
        for datum in annotations.gdt.datums.iter().filter(|d| d.sheet_number == note.sheet_number) {
            if rect_overlap(note.bounds_mm, datum.bounds_mm) {
                out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(&note.note_id),
                    format!("note '{}' overlaps datum '{}'", note.note_id, datum.datum_id)));
            }
        }
        for frame in annotations.gdt.frames.iter().filter(|f| f.sheet_number == note.sheet_number) {
            if rect_overlap(note.bounds_mm, frame.bounds_mm) {
                out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(&note.note_id),
                    format!("note '{}' overlaps feature-control frame '{}'", note.note_id, frame.frame_id)));
            }
        }
    }
    for (sheet, items) in &occupied {
        for i in 0..items.len() {
            for j in i + 1..items.len() {
                if rect_overlap(items[i].1, items[j].1) {
                    out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(&items[j].0),
                        format!("note '{}' overlaps note '{}' on sheet {}", items[j].0, items[i].0, sheet)));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_wrapping_is_stable_and_preserves_all_words() {
        let note = DrawingNote {
            id: "note-1".into(),
            text: "Inspect all machined surfaces before final assembly.".into(),
            kind: super::super::NoteKind::Inspection,
            view_id: None,
        };
        let lines = note_lines(&note, 18);
        assert!(lines.len() > 1);
        assert_eq!(lines.join(" ").split_whitespace().collect::<Vec<_>>(),
            note.text.split_whitespace().collect::<Vec<_>>());
    }

    #[test]
    fn note_wrapping_splits_unbroken_tokens_without_losing_characters() {
        let note = DrawingNote {
            id: "note-long".into(),
            text: "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".into(),
            kind: super::super::NoteKind::Manufacturing,
            view_id: None,
        };
        let lines = note_lines(&note, 8);
        assert!(lines.iter().all(|line| line.chars().count() <= 8));
        assert_eq!(lines.concat(), note.text);
    }
}
