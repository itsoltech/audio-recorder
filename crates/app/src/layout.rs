//! Automatic arrangement of the modules, left to right: sources in the first
//! column, every other module one column after its furthest input, and
//! modules without outputs (recorders, monitors, a final meter) together in
//! the last column. The order within each column is chosen to reduce
//! crossing wires, and each module sits level with its inputs where there
//! is room.

use std::collections::HashMap;

use ar_graph::{Block, BlockId, BlockRole, Session};

/// Rounds of the crossing reduction; more barely change the result.
const SWEEPS: usize = 4;

pub struct Grid {
    /// Distance between the left edges of two columns.
    pub column: f32,
    /// Smallest space between two modules in a column.
    pub gap: f32,
    /// Positions are multiples of this from the origin.
    pub step: f32,
}

/// New top-left positions, the first column starting at `origin`;
/// `height` gives each module's height on the canvas.
pub fn arrange(
    session: &Session,
    origin: [f32; 2],
    grid: &Grid,
    height: impl Fn(&Block) -> f32,
) -> Vec<(BlockId, [f32; 2])> {
    let mut column: HashMap<BlockId, usize> = HashMap::new();
    for id in session.topo_order() {
        let Some(block) = session.block(id) else { continue };
        let inputs = session.inputs_of(id);
        let c = match inputs.iter().filter_map(|i| column.get(i)).max() {
            Some(c) => c + 1,
            None if block.kind.role() == BlockRole::Source => 0,
            // A processor or output with nothing connected yet.
            None => 1,
        };
        column.insert(id, c);
    }
    let terminal = |id: &BlockId| {
        session
            .block(*id)
            .is_some_and(|b| b.kind.role() != BlockRole::Source)
            && session.outputs_of(*id).is_empty()
    };
    let last = column
        .iter()
        .filter(|(id, _)| terminal(id))
        .map(|(_, c)| *c)
        .max()
        .unwrap_or(1);
    for (id, c) in &mut column {
        if terminal(id) {
            *c = last;
        }
    }

    // Columns without modules (e.g. nothing at depth 1) are closed up.
    let mut used: Vec<usize> = column.values().copied().collect();
    used.sort_unstable();
    used.dedup();
    let mut columns: Vec<Vec<BlockId>> = vec![Vec::new(); used.len()];
    for b in &session.blocks {
        if let Some(c) = column.get(&b.id) {
            let index = used.binary_search(c).expect("column in use");
            columns[index].push(b.id);
        }
    }
    // Start from the current vertical order.
    let y = |id: &BlockId| session.block(*id).map_or(0.0, |b| b.position[1]);
    for col in &mut columns {
        col.sort_by(|a, b| y(a).total_cmp(&y(b)));
    }

    let mut row = rows(&columns);
    for _ in 0..SWEEPS {
        for c in 1..columns.len() {
            reorder(&mut columns[c], &row, |id| session.inputs_of(id));
            row = rows(&columns);
        }
        for c in (0..columns.len().saturating_sub(1)).rev() {
            reorder(&mut columns[c], &row, |id| session.outputs_of(id));
            row = rows(&columns);
        }
    }

    // Sources are stacked; every later column follows its inputs.
    let mut top: HashMap<BlockId, f32> = HashMap::new();
    for (c, col) in columns.iter().enumerate() {
        let heights: Vec<f32> = col
            .iter()
            .map(|id| session.block(*id).map_or(0.0, &height))
            .collect();
        let mut stacked = 0.0;
        let wanted: Vec<f32> = col
            .iter()
            .zip(&heights)
            .map(|(id, h)| {
                let from: Vec<f32> = session
                    .inputs_of(*id)
                    .iter()
                    .filter_map(|i| top.get(i).copied())
                    .collect();
                let wanted =
                    if c == 0 || from.is_empty() { stacked } else { from.iter().sum::<f32>() / from.len() as f32 };
                stacked += h + grid.gap;
                wanted
            })
            .collect();
        let placed = spread(&wanted, &heights, grid);
        for (id, y) in col.iter().zip(placed) {
            top.insert(*id, y);
        }
    }
    // Start at the origin even when a column moved up.
    let min = top.values().copied().fold(f32::INFINITY, f32::min);
    let min = if min.is_finite() { min } else { 0.0 };
    let mut out = Vec::with_capacity(session.blocks.len());
    for (c, col) in columns.iter().enumerate() {
        for id in col {
            out.push((*id, [origin[0] + c as f32 * grid.column, origin[1] + top[id] - min]));
        }
    }
    out
}

/// Positions as close to `wanted` as the gaps between modules of
/// `heights` allow, keeping their order and their mean, on multiples of
/// the grid step.
fn spread(wanted: &[f32], heights: &[f32], grid: &Grid) -> Vec<f32> {
    let mut y: Vec<f32> = Vec::with_capacity(wanted.len());
    for (i, w) in wanted.iter().enumerate() {
        let floor = y
            .last()
            .map_or(f32::NEG_INFINITY, |p| p + heights[i - 1] + grid.gap);
        y.push(w.max(floor));
    }
    if !y.is_empty() {
        let n = y.len() as f32;
        let shift = (wanted.iter().sum::<f32>() - y.iter().sum::<f32>()) / n;
        for v in &mut y {
            *v += shift;
        }
    }
    y.iter().map(|v| (v / grid.step).round() * grid.step).collect()
}

/// Row index of every module within its column.
fn rows(columns: &[Vec<BlockId>]) -> HashMap<BlockId, f32> {
    columns
        .iter()
        .flat_map(|col| col.iter().enumerate().map(|(i, id)| (*id, i as f32)))
        .collect()
}

/// Sorts a column by the mean row of each module's neighbours; modules
/// without neighbours keep their row.
fn reorder(col: &mut [BlockId], row: &HashMap<BlockId, f32>, neighbours: impl Fn(BlockId) -> Vec<BlockId>) {
    let key = |id: &BlockId| {
        let rows: Vec<f32> = neighbours(*id)
            .iter()
            .filter_map(|n| row.get(n).copied())
            .collect();
        if rows.is_empty() {
            row.get(id).copied().unwrap_or(0.0)
        } else {
            rows.iter().sum::<f32>() / rows.len() as f32
        }
    };
    let mut keyed: Vec<(f32, BlockId)> = col.iter().map(|id| (key(id), *id)).collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (slot, (_, id)) in col.iter_mut().zip(keyed) {
        *slot = id;
    }
}
