use serde::{Deserialize, Serialize};
use crate::cad::BooleanOperation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LengthUnit { Millimeter, Centimeter, Meter }

impl LengthUnit {
    pub fn to_mm(self, value: f64) -> f64 {
        match self { Self::Millimeter => value, Self::Centimeter => value * 10.0, Self::Meter => value * 1000.0 }
    }
    pub fn symbol(self) -> &'static str {
        match self { Self::Millimeter => "mm", Self::Centimeter => "cm", Self::Meter => "m" }
    }
    pub(crate) fn parse_suffix(value: &str) -> Option<Self> {
        let value = value.trim_start().to_ascii_lowercase();
        if value.starts_with("mm") || value.starts_with("毫米") { Some(Self::Millimeter) }
        else if value.starts_with("cm") || value.starts_with("厘米") { Some(Self::Centimeter) }
        else if value.starts_with('m') || value.starts_with("米") { Some(Self::Meter) }
        else { None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CircularPocketParameters {
    pub center_x_mm: f64,
    pub center_y_mm: f64,
    pub radius_mm: f64,
    pub depth_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoftSectionParameters {
    pub width_mm: f64,
    pub height_mm: f64,
    pub z_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelingIntent {
    LoftedRectangularSections { sections: Vec<LoftSectionParameters>, ruled: bool },
    RectangularExtrusionWithBooleanTool { width_mm: f64, height_mm: f64, depth_mm: f64, tool_width_mm: f64, tool_height_mm: f64, tool_depth_mm: f64, tool_center_x_mm: f64, tool_center_y_mm: f64, operation: BooleanOperation },
    RectangularExtrusion { width_mm: f64, height_mm: f64, depth_mm: f64 },
    CircularExtrusion { radius_mm: f64, depth_mm: f64 },
    RectangularExtrusionWithThroughAllPocket { width_mm: f64, height_mm: f64, depth_mm: f64, hole_radius_mm: f64, hole_center_x_mm: f64, hole_center_y_mm: f64 },
    RectangularExtrusionWithCircularPocket {
        width_mm: f64, height_mm: f64, depth_mm: f64,
        hole_radius_mm: f64, pocket_depth_mm: f64,
        hole_center_x_mm: f64, hole_center_y_mm: f64,
    },
    RectangularExtrusionWithMultiplePockets {
        width_mm: f64, height_mm: f64, depth_mm: f64,
        pockets: Vec<CircularPocketParameters>,
    },
    RectangularExtrusionWithRectangularPocket {
        width_mm: f64, height_mm: f64, depth_mm: f64,
        pocket_width_mm: f64, pocket_height_mm: f64, pocket_depth_mm: f64,
        center_x_mm: f64, center_y_mm: f64, angle_degrees: f64,
    },
    RectangularExtrusionWithCounterborePocket {
        width_mm: f64, height_mm: f64, depth_mm: f64,
        pilot_radius_mm: f64, pilot_depth_mm: f64,
        counterbore_radius_mm: f64, counterbore_depth_mm: f64,
        center_x_mm: f64, center_y_mm: f64,
    },
    RectangularExtrusionWithSlotPocket {
        width_mm: f64, height_mm: f64, depth_mm: f64,
        slot_length_mm: f64, slot_width_mm: f64, slot_depth_mm: f64,
        center_x_mm: f64, center_y_mm: f64, angle_degrees: f64,
    },
    FilletSelectedEdges { radius_mm: f64 },
    ChamferSelectedEdges { distance_mm: f64 },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelingRequest {
    pub source_text: String,
    pub intent: ModelingIntent,
    pub assumptions: Vec<String>,
}
