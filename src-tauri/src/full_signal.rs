//! High-speed paged, multi-filter table store for `full_signal_by_time.csv`.
//! Matches `full_signal_table.py` semantics: 200 rows/page, case-insensitive fuzzy/exact
//! search on first 6 Digit columns, and arbitrary AND-ed column filters with `|` OR values.
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const PAGE_SIZE: usize = 200;

#[derive(Debug, Clone, Deserialize)]
pub struct ColumnFilter {
    pub column: usize,
    pub values: Vec<String>,
    pub exact: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FullSignalPage {
    pub headers: Vec<String>,
    pub total_rows: usize,
    pub matched_rows: usize,
    pub page: usize,
    pub pages: usize,
    pub page_size: usize,
    pub rows: Vec<FullSignalRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FullSignalRow {
    pub row_number: usize,
    pub cells: Vec<String>,
}

#[derive(Default)]
pub struct FullSignalStore {
    pub headers: Vec<String>,
    rows: Vec<Vec<String>>,
    meta_lower: Vec<[String; 6]>,
}

impl FullSignalStore {
    pub fn load_csv(&mut self, path: &Path) -> Result<(usize, usize)> {
        self.clear();
        if !path.is_file() {
            bail!("文件不存在：{}", path.display());
        }
        let mut rdr = csv::ReaderBuilder::new()
            .flexible(true)
            .from_path(path)?;
        let headers: Vec<String> = rdr
            .headers()?
            .iter()
            .enumerate()
            .map(|(i, h)| {
                if i == 0 {
                    h.trim_start_matches('\u{feff}').to_owned()
                } else {
                    h.to_owned()
                }
            })
            .collect();
        if headers.len() < 6 {
            bail!("CSV 需要前六个信号配置列（index、name、ad、point_type、inverted、unit）");
        }
        let mut rows = Vec::new();
        let mut meta_lower = Vec::new();
        for record in rdr.records() {
            let record = record?;
            if record.is_empty() {
                continue;
            }
            let cells: Vec<String> = record.iter().map(str::to_owned).collect();
            let meta = std::array::from_fn(|i| {
                cells
                    .get(i)
                    .map(|s| s.to_lowercase())
                    .unwrap_or_default()
            });
            rows.push(cells);
            meta_lower.push(meta);
        }
        let col_count = headers.len();
        let row_count = rows.len();
        self.headers = headers;
        self.rows = rows;
        self.meta_lower = meta_lower;
        Ok((row_count, col_count))
    }

    pub fn clear(&mut self) {
        self.headers.clear();
        self.rows.clear();
        self.meta_lower.clear();
    }

    pub fn query(
        &self,
        query: &str,
        exact: bool,
        filters: &[ColumnFilter],
        page: usize,
    ) -> FullSignalPage {
        let q = query.trim().to_lowercase();
        let active_filters: Vec<(usize, Vec<String>, bool)> = filters
            .iter()
            .filter_map(|f| {
                let vals: Vec<String> = f
                    .values
                    .iter()
                    .map(|v| v.trim().to_lowercase())
                    .filter(|v| !v.is_empty())
                    .collect();
                if vals.is_empty() {
                    None
                } else {
                    Some((f.column, vals, f.exact))
                }
            })
            .collect();

        let matched_indices: Vec<usize> = if q.is_empty() && active_filters.is_empty() {
            (0..self.rows.len()).collect()
        } else {
            (0..self.rows.len())
                .filter(|&idx| {
                    if !q.is_empty() {
                        let meta = &self.meta_lower[idx];
                        let ok = meta.iter().any(|cell| {
                            if exact {
                                cell == &q
                            } else {
                                cell.contains(&q)
                            }
                        });
                        if !ok {
                            return false;
                        }
                    }
                    for (col, vals, f_exact) in &active_filters {
                        let cell_lower = if *col < 6 {
                            self.meta_lower[idx][*col].as_str()
                        } else {
                            self.rows[idx]
                                .get(*col)
                                .map(String::as_str)
                                .unwrap_or("")
                        };
                        let ok = if *col < 6 {
                            vals.iter().any(|v| {
                                if *f_exact {
                                    cell_lower == v
                                } else {
                                    cell_lower.contains(v)
                                }
                            })
                        } else {
                            let low = cell_lower.to_lowercase();
                            vals.iter().any(|v| {
                                if *f_exact {
                                    &low == v
                                } else {
                                    low.contains(v)
                                }
                            })
                        };
                        if !ok {
                            return false;
                        }
                    }
                    true
                })
                .collect()
        };

        let matched_rows = matched_indices.len();
        let pages = matched_rows.div_ceil(PAGE_SIZE).max(1);
        let clamped_page = page.min(pages - 1);
        let start = clamped_page * PAGE_SIZE;
        let end = (start + PAGE_SIZE).min(matched_rows);
        let rows = matched_indices[start..end]
            .iter()
            .enumerate()
            .map(|(offset, &src_idx)| FullSignalRow {
                row_number: start + offset + 1,
                cells: self.rows[src_idx].clone(),
            })
            .collect();

        FullSignalPage {
            headers: self.headers.clone(),
            total_rows: self.rows.len(),
            matched_rows,
            page: clamped_page,
            pages,
            page_size: PAGE_SIZE,
            rows,
        }
    }
}
