//! High-speed paged, multi-filter table store for `full_signal_by_time.csv`.
//! Matches `full_signal_table.py` semantics: 200 rows/page, case-insensitive fuzzy/exact
//! search on first 6 Digit columns, and arbitrary AND-ed column filters with `|` OR values.
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const PAGE_SIZE: usize = 200;
const META_COLUMNS: usize = 6;
const TIME_PAGE_SIZE: usize = 32;

#[derive(Debug, Clone, Deserialize)]
pub struct ColumnFilter {
    pub column: usize,
    pub values: Vec<String>,
    pub exact: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FullSignalPage {
    pub headers: Vec<String>,
    pub visible_headers: Vec<String>,
    pub column_page: usize,
    pub column_pages: usize,
    pub column_page_size: usize,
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
    rows: Vec<csv::StringRecord>,
    meta_lower: Vec<[String; META_COLUMNS]>,
}

impl FullSignalStore {
    pub fn load_csv(&mut self, path: &Path) -> Result<(usize, usize)> {
        self.clear();
        if !path.is_file() {
            bail!("文件不存在：{}", path.display());
        }
        let mut rdr = csv::ReaderBuilder::new().flexible(true).from_path(path)?;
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
        if headers.len() < META_COLUMNS {
            bail!("CSV 需要前六个信号配置列（index、name、ad、point_type、inverted、unit）");
        }
        let mut rows = Vec::new();
        let mut meta_lower = Vec::new();
        for record in rdr.records() {
            let record = record?;
            if record.is_empty() {
                continue;
            }
            let meta =
                std::array::from_fn(|i| record.get(i).map(str::to_lowercase).unwrap_or_default());
            rows.push(record);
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
        column_page: usize,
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

        let matched_indices: Option<Vec<usize>> =
            if q.is_empty() && active_filters.is_empty() {
                None
            } else {
                Some(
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
                                let cell_lower = if *col < META_COLUMNS {
                                    self.meta_lower[idx][*col].as_str()
                                } else {
                                    self.rows[idx].get(*col).unwrap_or("")
                                };
                                let ok = if *col < META_COLUMNS {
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
                        .collect(),
                )
            };

        let matched_rows = matched_indices.as_ref().map_or(self.rows.len(), Vec::len);
        let pages = matched_rows.div_ceil(PAGE_SIZE).max(1);
        let clamped_page = page.min(pages - 1);
        let start = clamped_page * PAGE_SIZE;
        let end = (start + PAGE_SIZE).min(matched_rows);
        let meta_count = self.headers.len().min(META_COLUMNS);
        let time_count = self.headers.len() - meta_count;
        let column_pages = time_count.div_ceil(TIME_PAGE_SIZE).max(1);
        let column_page = column_page.min(column_pages - 1);
        let column_start = meta_count + column_page * TIME_PAGE_SIZE;
        let column_end = (column_start + TIME_PAGE_SIZE).min(self.headers.len());
        let columns = (0..meta_count).chain(column_start..column_end);
        let visible_headers = columns
            .clone()
            .map(|col| self.headers[col].clone())
            .collect();
        let rows = (start..end)
            .map(|position| {
                let index = matched_indices
                    .as_ref()
                    .map_or(position, |indices| indices[position]);
                FullSignalRow {
                    row_number: position + 1,
                    cells: columns
                        .clone()
                        .map(|col| self.rows[index].get(col).unwrap_or("").to_owned())
                        .collect(),
                }
            })
            .collect();

        FullSignalPage {
            headers: self.headers.clone(),
            visible_headers,
            column_page,
            column_pages,
            column_page_size: TIME_PAGE_SIZE,
            total_rows: self.rows.len(),
            matched_rows,
            page: clamped_page,
            pages,
            page_size: PAGE_SIZE,
            rows,
        }
    }
}
