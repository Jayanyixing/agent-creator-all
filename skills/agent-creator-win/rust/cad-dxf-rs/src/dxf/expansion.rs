//! Shared INSERT / DIMENSION traversal guards. Only expanded children consume
//! work, so independent top-level geometry survives even an oversized array.
use std::collections::BTreeSet;

use super::geom::{Point2, Transform2D};
use super::model::{Entity, EntityKind, HatchBoundary, HatchEdge, MeshTopology};

const MAX_BLOCK_DEPTH: usize = 64;
const MAX_WARNINGS: usize = 128;
pub(crate) const PREVIEW_WORK: usize = 250_000;
pub(crate) const EXTENTS_WORK: usize = 2_000_000;

pub(crate) struct Expansion {
    path: Vec<String>,
    remaining: usize,
    pub warnings: BTreeSet<String>,
}

impl Expansion {
    pub fn new(limit: usize) -> Self {
        Self {
            path: Vec::new(),
            remaining: limit,
            warnings: BTreeSet::new(),
        }
    }

    pub fn enter(&mut self, name: &str) -> bool {
        if self.path.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            self.warn(Some(name), "recursive block reference (cycle)");
            return false;
        }
        if self.path.len() >= MAX_BLOCK_DEPTH {
            self.warn(
                Some(name),
                &format!("block nesting depth limit ({MAX_BLOCK_DEPTH})"),
            );
            return false;
        }
        self.path.push(name.to_owned());
        true
    }

    pub fn leave(&mut self) {
        self.path.pop();
    }

    pub fn in_block(&self) -> bool {
        !self.path.is_empty()
    }

    pub fn is_exhausted(&self) -> bool {
        self.remaining == 0
    }

    fn warn(&mut self, next: Option<&str>, reason: &str) {
        if self.warnings.len() > MAX_WARNINGS {
            return;
        }
        let mut path = self.path.iter().map(String::as_str).chain(next);
        let name = path.next_back().unwrap_or_default();
        let mut message = if name.is_empty() {
            "Incomplete preview expansion".to_string()
        } else {
            format!("Incomplete expansion of block '{name}'")
        };
        if let Some(parent) = path.next_back() {
            message += &format!(" in '{parent}'");
            if let Some(root) = path.next() {
                message += &format!(" (root '{root}')");
            }
        }
        message += &format!(": {reason}");
        if self.warnings.len() == MAX_WARNINGS && !self.warnings.contains(&message) {
            self.warnings
                .insert("Additional block expansion warnings omitted".into());
        } else {
            self.warnings.insert(message);
        }
    }

    pub fn partial(&mut self, ent: &Entity, reason: &str) {
        if self.warnings.len() >= MAX_WARNINGS {
            self.warnings
                .insert("Additional DXF geometry warnings omitted".into());
            return;
        }
        let id = if ent.common.handle.is_empty() {
            "?"
        } else {
            &ent.common.handle
        };
        let owner = self
            .path
            .last()
            .map(|n| format!(" in block '{n}'"))
            .unwrap_or_default();
        self.warnings.insert(format!(
            "{} (#{id}){owner}: {reason}. Verify geometry and extents in AutoCAD or ezdxf.",
            ent.common.dxftype
        ));
    }

    // Each nonempty cell needs at least one visit. Skip grids which cannot
    // fit even at that lower bound, without starving subsequent small blocks.
    pub fn allow_grid(&mut self, cols: i32, rows: i32) -> bool {
        if i64::from(cols) * i64::from(rows) > self.remaining as i64 {
            self.warn(
                None,
                &format!("array {cols} x {rows} exceeds preview work limit"),
            );
            return false;
        }
        true
    }

    // Charge fixed work units (e.g. per active PaperSpace viewport).
    pub fn take_units(&mut self, cost: usize, reason: &str) -> bool {
        let cost = cost.max(1);
        if let Some(left) = self.remaining.checked_sub(cost) {
            self.remaining = left;
            true
        } else {
            self.remaining = 0;
            self.warn(None, reason);
            false
        }
    }

    // Charge even culled/invisible children and failed recursive references.
    // Large paths, curves and strings cost more than a two-point line.
    pub fn take(&mut self, child: &Entity) -> bool {
        let cost = entity_kind_cost(&child.kind).max(1);
        self.take_units(cost, "block expansion work limit reached")
    }
}

fn bulge_vertex_cost(bulge: f64) -> usize {
    if bulge.abs() >= 1e-9 {
        48
    } else {
        1
    }
}

fn entity_kind_cost(kind: &EntityKind) -> usize {
    match kind {
        EntityKind::Circle { .. } | EntityKind::Arc { .. } | EntityKind::Ellipse { .. } => 48,
        EntityKind::Solid { .. } => 64,
        EntityKind::LwPolyline { vertices, .. } => vertices
            .iter()
            .map(|v| bulge_vertex_cost(v.bulge))
            .sum::<usize>()
            .max(1),
        EntityKind::Polyline { vertices, mesh, .. } => {
            let vcost: usize = vertices
                .iter()
                .map(|(_, b)| bulge_vertex_cost(*b))
                .sum::<usize>();
            vcost.saturating_add(match mesh {
                Some(MeshTopology::Polyface(faces)) => faces.len().saturating_mul(4),
                Some(MeshTopology::Grid { .. }) => vertices.len(),
                None => 0,
            })
        }
        EntityKind::MultiLeader { lines, text, .. } => 32usize
            .saturating_add(text.len().saturating_mul(4))
            .saturating_add(lines.iter().map(Vec::len).sum::<usize>()),
        EntityKind::Leader { vertices } => vertices.len(),
        EntityKind::Spline {
            degree,
            control_points,
            fit_points,
            ..
        } => {
            let p = (*degree)
                .clamp(1, control_points.len().saturating_sub(1).max(1))
                .min(64);
            let tess = if control_points.len() >= 2 {
                control_points.len().saturating_mul(12).clamp(24, 512)
            } else {
                fit_points.len()
            };
            64usize
                .saturating_add(tess)
                .saturating_add(control_points.len())
                .saturating_add(fit_points.len())
                .saturating_add(p.saturating_mul(p))
        }
        EntityKind::Hatch {
            solid_fill,
            boundaries,
            ..
        } => {
            let base: usize = boundaries
                .iter()
                .map(|b| match b {
                    HatchBoundary::Polyline { vertices, .. } => vertices
                        .iter()
                        .map(|v| bulge_vertex_cost(v.bulge))
                        .sum::<usize>()
                        .max(1),
                    HatchBoundary::Edges(edges) => edges
                        .iter()
                        .map(|e| match e {
                            HatchEdge::Spline {
                                degree,
                                control_points,
                                fit_points,
                                ..
                            } => {
                                let p = (*degree)
                                    .clamp(1, control_points.len().saturating_sub(1).max(1))
                                    .min(64);
                                let tess = if control_points.len() >= 2 {
                                    control_points.len().saturating_mul(12).clamp(24, 512)
                                } else {
                                    fit_points.len()
                                };
                                64usize
                                    .saturating_add(tess)
                                    .saturating_add(control_points.len())
                                    .saturating_add(fit_points.len())
                                    .saturating_add(p.saturating_mul(p))
                            }
                            HatchEdge::Arc { .. } | HatchEdge::Ellipse { .. } => 48,
                            HatchEdge::Line { .. } => 8,
                        })
                        .sum::<usize>()
                        .max(1),
                })
                .sum();
            let mult = if *solid_fill { 1 } else { 2 };
            64usize.saturating_add(base.saturating_mul(mult))
        }
        EntityKind::Dimension { text_override, .. } => {
            64usize.saturating_add(text_override.len().saturating_mul(4))
        }
        EntityKind::Text(td) => 64usize.saturating_add(td.text.len().saturating_mul(4)),
        EntityKind::AttDef { content, .. } => entity_kind_cost(content),
        EntityKind::MText {
            text, ref_width, ..
        } => {
            let body = if *ref_width > 0.0 {
                text.len().saturating_mul(16)
            } else {
                text.len().saturating_mul(4)
            };
            64usize.saturating_add(body)
        }
        EntityKind::Insert { attribs, .. } => 1usize.saturating_add(
            attribs
                .iter()
                .map(|a| entity_kind_cost(&a.kind))
                .sum::<usize>(),
        ),
        _ => 1,
    }
}

/// World-space column and row offsets. The containing transforms and the
/// INSERT's rotation affect grid spacing, but its own scale only affects geometry.
pub(crate) struct Grid {
    col: Point2,
    row: Point2,
}

impl Grid {
    pub fn new(frame: Transform2D, col_spacing: f64, row_spacing: f64) -> Self {
        Self {
            col: Point2::new(frame.a * col_spacing, frame.c * col_spacing),
            row: Point2::new(frame.b * row_spacing, frame.d * row_spacing),
        }
    }

    pub fn offset(&self, col: i32, row: i32) -> Point2 {
        let cx = if col == 0 {
            0.0
        } else {
            self.col.x * f64::from(col)
        };
        let cy = if col == 0 {
            0.0
        } else {
            self.col.y * f64::from(col)
        };
        let rx = if row == 0 {
            0.0
        } else {
            self.row.x * f64::from(row)
        };
        let ry = if row == 0 {
            0.0
        } else {
            self.row.y * f64::from(row)
        };
        Point2::new(cx + rx, cy + ry)
    }
}
