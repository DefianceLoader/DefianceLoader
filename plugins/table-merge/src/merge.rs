//! The per-record merge of one patch table into a game table, on plain bytes.
//!
//! A table is a rectangular grid of byte strings whose row 0 is the header.
//! Rows are matched on the `sysname` column. A patch table needs only the
//! `sysname` column and the columns it changes:
//!
//! - a row whose `sysname` the base has updates that row; an empty patch cell
//!   leaves the base cell as it is, and [`EMPTY`] clears it;
//! - a row the base lacks is appended, with the cells the patch does not give
//!   left empty;
//! - a column the base lacks is appended, empty in every row the patch does
//!   not set;
//! - a non-empty cell in the [`DELETE`] column removes the row;
//! - a row with an empty `sysname`, and a column with an empty name, are
//!   ignored, as blank spreadsheet rows and trailing cells are.
//!
//! Cells are bytes, not text: the game's ANSI tables are not UTF-8, and the
//! merge compares and copies them unchanged.
use std::collections::HashMap;

/// The column rows are matched on.
pub const KEY: &[u8] = b"sysname";
/// A patch column whose non-empty cell deletes its row.
pub const DELETE: &[u8] = b"$delete";
/// A patch cell that clears the base cell (an empty patch cell keeps it).
pub const EMPTY: &[u8] = b"$empty";
/// [`diff`]'s error for a stock table that is not keyed by [`KEY`].
pub const NO_STOCK_KEY: &str = "the stock table has no sysname column";

pub type Cell = Vec<u8>;

/// A rectangular table: `cells` holds `rows * cols` cells, row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    pub cols: usize,
    pub cells: Vec<Cell>,
}

impl Grid {
    pub fn rows(&self) -> usize {
        self.cells.len().checked_div(self.cols).unwrap_or(0)
    }

    fn row(&self, row: usize) -> &[Cell] {
        &self.cells[row * self.cols..(row + 1) * self.cols]
    }

    fn column(&self, name: &[u8]) -> Option<usize> {
        self.row(0).iter().position(|cell| cell == name)
    }

    #[cfg(test)]
    pub fn from_rows(rows: &[&[&str]]) -> Self {
        let cols = rows[0].len();
        assert!(rows.iter().all(|row| row.len() == cols));
        Grid {
            cols,
            cells: rows
                .iter()
                .flat_map(|row| row.iter().map(|cell| cell.as_bytes().to_vec()))
                .collect(),
        }
    }
}

/// Which mod last set each cell of one table, by `(sysname, column)`, so a
/// later mod that sets the same cell is reported.
pub type Owners = HashMap<(Cell, Cell), String>;

/// What one patch did to a table.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub updated: usize,
    pub added: usize,
    pub deleted: usize,
    pub columns: Vec<String>,
    /// Cells an earlier mod had set: `row.column (earlier mod)`.
    pub conflicts: Vec<String>,
    /// Deletions of rows the table does not have.
    pub missing: Vec<String>,
}

impl Report {
    pub fn changed(&self) -> bool {
        self.updated + self.added + self.deleted + self.columns.len() > 0
    }
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Merge `patch` from mod `owner` into `base`, or say why the patch is
/// refused. A refused patch leaves `base` untouched.
pub fn apply(
    base: &mut Grid,
    patch: &Grid,
    owner: &str,
    owners: &mut Owners,
) -> Result<Report, String> {
    if base.cols == 0 || base.rows() == 0 {
        return Err("the table has no header row".into());
    }
    let base_key = base.column(KEY).ok_or("the table has no sysname column")?;
    if patch.cols == 0 || patch.rows() == 0 {
        return Err("the patch has no header row".into());
    }
    let patch_key = patch.column(KEY).ok_or("the patch has no sysname column")?;
    let delete = patch.column(DELETE);
    let header = patch.row(0);
    for (i, name) in header.iter().enumerate() {
        if !name.is_empty() && header[..i].contains(name) {
            return Err(format!("the patch repeats column {}", text(name)));
        }
    }

    let mut report = Report::default();
    // Map each patch column to a base column, appending the new ones.
    let mut targets = Vec::with_capacity(patch.cols);
    let mut new_columns = Vec::new();
    for (i, name) in header.iter().enumerate() {
        if name.is_empty() || i == patch_key || Some(i) == delete {
            targets.push(None);
            continue;
        }
        let target = base.column(name).unwrap_or_else(|| {
            new_columns.push(name.clone());
            base.cols + new_columns.len() - 1
        });
        targets.push(Some(target));
    }
    if !new_columns.is_empty() {
        let cols = base.cols + new_columns.len();
        let mut cells = Vec::with_capacity(cols * (base.rows() + patch.rows()));
        for (row, chunk) in base.cells.chunks(base.cols).enumerate() {
            cells.extend_from_slice(chunk);
            if row == 0 {
                cells.extend(new_columns.iter().cloned());
            } else {
                cells.resize(cells.len() + new_columns.len(), Cell::new());
            }
        }
        base.cols = cols;
        base.cells = cells;
        report.columns = new_columns.iter().map(|name| text(name)).collect();
    }

    let mut index: HashMap<Cell, usize> = HashMap::new();
    for row in (1..base.rows()).rev() {
        index.insert(base.row(row)[base_key].clone(), row);
    }
    let mut doomed = vec![false; base.rows()];
    for row in 1..patch.rows() {
        let cells = patch.row(row);
        let key = &cells[patch_key];
        if key.is_empty() {
            continue;
        }
        if delete.is_some_and(|column| !cells[column].is_empty()) {
            match index.get(key) {
                Some(&target) if !doomed[target] => {
                    doomed[target] = true;
                    report.deleted += 1;
                }
                Some(_) => {}
                None => report.missing.push(text(key)),
            }
            continue;
        }
        let target = match index.get(key) {
            Some(&target) => {
                report.updated += 1;
                // A row deleted earlier in this patch and given again is kept.
                if doomed[target] {
                    doomed[target] = false;
                    report.deleted -= 1;
                }
                target
            }
            None => {
                let target = base.rows();
                base.cells.resize(base.cells.len() + base.cols, Cell::new());
                base.cells[target * base.cols + base_key] = key.clone();
                index.insert(key.clone(), target);
                doomed.push(false);
                report.added += 1;
                target
            }
        };
        for (column, value) in cells.iter().enumerate() {
            let Some(to) = targets[column] else {
                continue;
            };
            if value.is_empty() {
                continue;
            }
            let value = if value == EMPTY {
                Cell::new()
            } else {
                value.clone()
            };
            let owner_key = (key.clone(), base.row(0)[to].clone());
            // Rewriting a cell with its current value is no conflict: full
            // copies often derive from another mod's copy.
            let cell = target * base.cols + to;
            if let Some(earlier) = owners
                .get(&owner_key)
                .filter(|earlier| *earlier != owner && base.cells[cell] != value)
            {
                report.conflicts.push(format!(
                    "{}.{} (was {earlier})",
                    text(key),
                    text(&owner_key.1)
                ));
            }
            owners.insert(owner_key, owner.to_owned());
            base.cells[cell] = value;
        }
    }
    if report.deleted > 0 {
        let cols = base.cols;
        let mut row = 0;
        base.cells.retain(|_| {
            let keep = !doomed[row / cols];
            row += 1;
            keep
        });
    }
    Ok(report)
}

/// The patch that turns `stock` into `full`, a mod's whole copy of the table,
/// as far as a patch can: the cells `full` changes, its new rows and its new
/// columns. A cell `full` empties becomes [`EMPTY`]. Rows `full` lacks are
/// left alone, not deleted, so a mod that ships an old copy of a table does
/// not remove rows a later game version adds. Rows match on the first row
/// with each `sysname`, as [`apply`] matches them.
pub fn diff(stock: &Grid, full: &Grid) -> Result<Grid, String> {
    if stock.cols == 0 || stock.rows() == 0 {
        return Err("the stock table has no header row".into());
    }
    let stock_key = stock.column(KEY).ok_or(NO_STOCK_KEY)?;
    if full.cols == 0 || full.rows() == 0 {
        return Err("the mod's table has no header row".into());
    }
    let full_key = full
        .column(KEY)
        .ok_or("the mod's table has no sysname column")?;
    let header = full.row(0);
    // Each usable column of `full` and its stock column, if any.
    let columns: Vec<(usize, Option<usize>)> = header
        .iter()
        .enumerate()
        .filter(|&(i, name)| {
            !name.is_empty() && i != full_key && name != DELETE && !header[..i].contains(name)
        })
        .map(|(i, name)| (i, stock.column(name)))
        .collect();
    let mut index: HashMap<&[u8], usize> = HashMap::new();
    for row in (1..stock.rows()).rev() {
        index.insert(&stock.row(row)[stock_key], row);
    }

    let mut seen = std::collections::HashSet::new();
    let mut rows: Vec<(Cell, Vec<(usize, Cell)>)> = Vec::new();
    for row in 1..full.rows() {
        let cells = full.row(row);
        let key = &cells[full_key];
        if key.is_empty() || !seen.insert(key.as_slice()) {
            continue;
        }
        let stock_row = index.get(key.as_slice()).map(|&row| stock.row(row));
        let changes: Vec<(usize, Cell)> = columns
            .iter()
            .enumerate()
            .filter_map(|(slot, &(from, to))| {
                let value = &cells[from];
                let before = stock_row
                    .zip(to)
                    .map_or(&[][..], |(stock_row, to)| &stock_row[to]);
                if value == before {
                    None
                } else if value.is_empty() {
                    Some((slot, EMPTY.to_vec()))
                } else {
                    Some((slot, value.clone()))
                }
            })
            .collect();
        if !changes.is_empty() || stock_row.is_none() {
            rows.push((key.clone(), changes));
        }
    }

    // Keep only the columns some row changes.
    let mut used = vec![false; columns.len()];
    for (_, changes) in &rows {
        for &(slot, _) in changes {
            used[slot] = true;
        }
    }
    let mut position = vec![0; columns.len()];
    let mut out_header = vec![KEY.to_vec()];
    for (slot, &(from, _)) in columns.iter().enumerate() {
        if used[slot] {
            position[slot] = out_header.len();
            out_header.push(header[from].clone());
        }
    }
    let cols = out_header.len();
    let mut cells = out_header;
    for (key, changes) in rows {
        let start = cells.len();
        cells.resize(start + cols, Cell::new());
        cells[start] = key;
        for (slot, value) in changes {
            cells[start + position[slot]] = value;
        }
    }
    Ok(Grid { cols, cells })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Grid {
        Grid::from_rows(&[
            &["sysname", "mass", "speed"],
            &["tank", "40", "10"],
            &["jeep", "2", "30"],
        ])
    }

    fn merge(base: &mut Grid, patch: &[&[&str]], owner: &str, owners: &mut Owners) -> Report {
        apply(base, &Grid::from_rows(patch), owner, owners).unwrap()
    }

    #[test]
    fn updates_only_the_cells_a_patch_gives() {
        let mut table = base();
        let report = merge(
            &mut table,
            &[&["speed", "sysname"], &["12", "tank"], &["", "jeep"]],
            "a",
            &mut Owners::new(),
        );
        assert_eq!(
            table,
            Grid::from_rows(&[
                &["sysname", "mass", "speed"],
                &["tank", "40", "12"],
                &["jeep", "2", "30"],
            ])
        );
        assert_eq!(report.updated, 2);
        assert!(report.changed());
    }

    #[test]
    fn adds_columns_and_rows() {
        let mut table = base();
        let report = merge(
            &mut table,
            &[
                &["sysname", "supply_radius_fuel", "mass"],
                &["jeep", "80", ""],
                &["truck", "120", "9"],
            ],
            "a",
            &mut Owners::new(),
        );
        assert_eq!(
            table,
            Grid::from_rows(&[
                &["sysname", "mass", "speed", "supply_radius_fuel"],
                &["tank", "40", "10", ""],
                &["jeep", "2", "30", "80"],
                &["truck", "9", "", "120"],
            ])
        );
        assert_eq!(report.columns, ["supply_radius_fuel"]);
        assert_eq!((report.updated, report.added), (1, 1));
    }

    #[test]
    fn deletes_and_clears() {
        let mut table = base();
        let report = merge(
            &mut table,
            &[
                &["sysname", "$delete", "mass"],
                &["tank", "1", ""],
                &["jeep", "", "$empty"],
                &["ghost", "yes", ""],
            ],
            "a",
            &mut Owners::new(),
        );
        assert_eq!(
            table,
            Grid::from_rows(&[&["sysname", "mass", "speed"], &["jeep", "", "30"]])
        );
        assert_eq!(report.deleted, 1);
        assert_eq!(report.missing, ["ghost"]);
    }

    #[test]
    fn ignores_blank_rows_and_unnamed_columns() {
        let mut table = base();
        let report = merge(
            &mut table,
            &[
                &["sysname", "", "mass"],
                &["", "x", "1"],
                &["tank", "y", ""],
            ],
            "a",
            &mut Owners::new(),
        );
        assert_eq!(table, base());
        assert!(report.columns.is_empty());
    }

    #[test]
    fn a_later_mod_wins_and_the_overlap_is_reported() {
        let mut table = base();
        let mut owners = Owners::new();
        merge(
            &mut table,
            &[&["sysname", "mass"], &["tank", "41"]],
            "first",
            &mut owners,
        );
        let report = merge(
            &mut table,
            &[&["sysname", "mass", "speed"], &["tank", "42", "11"]],
            "second",
            &mut owners,
        );
        assert_eq!(table.cells[4..6], [b"42".to_vec(), b"11".to_vec()]);
        assert_eq!(report.conflicts, ["tank.mass (was first)"]);
    }

    #[test]
    fn rewriting_the_same_value_is_no_conflict() {
        let mut table = base();
        let mut owners = Owners::new();
        let patch: &[&[&str]] = &[&["sysname", "mass"], &["tank", "41"]];
        merge(&mut table, patch, "first", &mut owners);
        let report = merge(&mut table, patch, "second", &mut owners);
        assert!(report.conflicts.is_empty());
    }

    #[test]
    fn refuses_patches_it_cannot_match() {
        let mut table = base();
        for patch in [
            Grid::from_rows(&[&["name", "mass"], &["tank", "1"]]),
            Grid::from_rows(&[&["sysname", "mass", "mass"], &["tank", "1", "2"]]),
            Grid {
                cols: 0,
                cells: vec![],
            },
        ] {
            assert!(apply(&mut table, &patch, "a", &mut Owners::new()).is_err());
        }
        assert_eq!(table, base());
        let mut headless = Grid::from_rows(&[&["name"], &["tank"]]);
        assert!(apply(&mut headless, &base(), "a", &mut Owners::new()).is_err());
    }

    #[test]
    fn a_diff_holds_only_what_a_full_copy_changes() {
        let full = Grid::from_rows(&[
            &["speed", "sysname", "mass", "fuel", ""],
            &["10", "tank", "", "5", "junk"],
            &["30", "jeep", "2", "", ""],
            &["99", "tank", "1", "1", ""],
            &["7", "truck", "9", "", ""],
        ]);
        let patch = diff(&base(), &full).unwrap();
        assert_eq!(
            patch,
            Grid::from_rows(&[
                &["sysname", "speed", "mass", "fuel"],
                &["tank", "", "$empty", "5"],
                &["truck", "7", "9", ""],
            ])
        );
        // The diff reproduces the full copy's rows on stock.
        let mut table = base();
        apply(&mut table, &patch, "a", &mut Owners::new()).unwrap();
        assert_eq!(
            table,
            Grid::from_rows(&[
                &["sysname", "mass", "speed", "fuel"],
                &["tank", "", "10", "5"],
                &["jeep", "2", "30", ""],
                &["truck", "9", "7", ""],
            ])
        );
    }

    #[test]
    fn a_diff_keeps_rows_the_copy_lacks_and_needs_sysname() {
        let full = Grid::from_rows(&[&["sysname", "mass"], &["jeep", "2"]]);
        let patch = diff(&base(), &full).unwrap();
        assert_eq!(patch, Grid::from_rows(&[&["sysname"]]));
        let mut table = base();
        let report = apply(&mut table, &patch, "a", &mut Owners::new()).unwrap();
        assert!(!report.changed());
        let nameless = Grid::from_rows(&[&["name"], &["jeep"]]);
        assert!(diff(&base(), &nameless).is_err());
        assert!(diff(&nameless, &base()).is_err());
    }

    #[test]
    fn cells_are_compared_as_bytes() {
        let mut table = Grid {
            cols: 2,
            cells: vec![
                b"sysname".to_vec(),
                b"x".to_vec(),
                vec![0xd2, 0xe0],
                b"1".to_vec(),
            ],
        };
        let patch = Grid {
            cols: 2,
            cells: vec![
                b"sysname".to_vec(),
                b"x".to_vec(),
                vec![0xd2, 0xe0],
                vec![0xff],
            ],
        };
        apply(&mut table, &patch, "a", &mut Owners::new()).unwrap();
        assert_eq!(table.cells[3], [0xff]);
    }
}
