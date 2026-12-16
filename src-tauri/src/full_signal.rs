//! High-speed paged, multi-filter table store for `full_signal_by_time.csv`.
//! Matches `full_signal_table.py` semantics: 200 rows/page, case-insensitive fuzzy/exact
//! search on first 6 Digit columns, and arbitrary AND-ed column filters with `|` OR values.
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Seek};
use std::path::Path;
use std::sync::Mutex;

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

struct IndexedRow {
    position: csv::Position,
    meta_lower: [String; META_COLUMNS],
}

#[derive(Default)]
pub struct FullSignalStore {
    pub headers: Vec<String>,
    rows: Vec<IndexedRow>,
    snapshot: Option<Mutex<File>>,
}

impl ColumnFilter {
    fn matches(&self, lower: &str) -> bool {
        self.values.iter().any(|value| {
            if self.exact {
                lower == value
            } else {
                lower.contains(value)
            }
        })
    }
}

impl FullSignalStore {
    pub fn load_csv(&mut self, path: &Path) -> Result<(usize, usize)> {
        if !path.is_file() {
            bail!("文件不存在：{}", path.display());
        }
        // The analyzer can truncate and rewrite the same path during the next run.
        // Keep a private disk snapshot for as long as any query uses this store.
        let mut source = File::open(path)?;
        let before = source.metadata()?;
        let mut snapshot = tempfile::tempfile().context("创建全量信号临时文件失败")?;
        let copied =
            io::copy(&mut source, &mut snapshot).context("复制全量信号 CSV 到临时文件失败")?;
        let after = source.metadata()?;
        if copied != before.len()
            || copied != after.len()
            || before.modified().ok() != after.modified().ok()
        {
            bail!("全量信号 CSV 在读取期间发生变化，请重新打开");
        }

        snapshot.rewind()?;
        let mut rdr = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(&mut snapshot);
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
        let mut record = csv::StringRecord::new();
        while rdr.read_record(&mut record)? {
            if !record.is_empty() {
                rows.push(IndexedRow {
                    position: record.position().context("CSV 行位置缺失")?.clone(),
                    meta_lower: std::array::from_fn(|i| {
                        record.get(i).unwrap_or_default().to_lowercase()
                    }),
                });
            }
        }
        let counts = (rows.len(), headers.len());
        *self = Self {
            headers,
            rows,
            snapshot: Some(Mutex::new(snapshot)),
        };
        Ok(counts)
    }

    pub fn query(
        &self,
        query: &str,
        exact: bool,
        filters: &[ColumnFilter],
        page: usize,
        column_page: usize,
    ) -> Result<FullSignalPage> {
        let meta_count = self.headers.len().min(META_COLUMNS);
        let time_count = self.headers.len() - meta_count;
        let column_pages = time_count.div_ceil(TIME_PAGE_SIZE).max(1);
        let column_page = column_page.min(column_pages - 1);
        let column_start = meta_count + column_page * TIME_PAGE_SIZE;
        let column_end = (column_start + TIME_PAGE_SIZE).min(self.headers.len());
        let columns = (0..meta_count).chain(column_start..column_end);
        let mut result = FullSignalPage {
            headers: self.headers.clone(),
            visible_headers: columns
                .clone()
                .map(|col| self.headers[col].clone())
                .collect(),
            column_page,
            column_pages,
            column_page_size: TIME_PAGE_SIZE,
            total_rows: self.rows.len(),
            matched_rows: 0,
            page: 0,
            pages: 1,
            page_size: PAGE_SIZE,
            rows: Vec::new(),
        };
        let Some(snapshot) = &self.snapshot else {
            return Ok(result);
        };
        // Anonymous files are reclaimed even if the WebView exits while a
        // search is running. Serialize access to the shared file cursor.
        let mut file = snapshot
            .lock()
            .map_err(|_| anyhow::anyhow!("全量信号读取中断"))?;
        file.rewind()?;
        let mut rdr = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(&mut *file);
        let mut record = csv::StringRecord::new();

        let q = query.trim().to_lowercase();
        let (meta_filters, time_filters): (Vec<_>, Vec<_>) = filters
            .iter()
            .filter_map(|f| {
                let values: Vec<_> = f
                    .values
                    .iter()
                    .map(|v| v.trim().to_lowercase())
                    .filter(|v| !v.is_empty())
                    .collect();
                (!values.is_empty()).then_some(ColumnFilter {
                    column: f.column,
                    values,
                    exact: f.exact,
                })
            })
            .partition(|f| f.column < META_COLUMNS);
        let filtered = !q.is_empty() || !meta_filters.is_empty() || !time_filters.is_empty();
        let mut matched = Vec::new();
        if filtered {
            for (index, row) in self.rows.iter().enumerate() {
                if !q.is_empty()
                    && !row.meta_lower.iter().any(|cell| {
                        if exact {
                            cell == &q
                        } else {
                            cell.contains(&q)
                        }
                    })
                {
                    continue;
                }
                if !meta_filters
                    .iter()
                    .all(|f| f.matches(&row.meta_lower[f.column]))
                {
                    continue;
                }
                if !time_filters.is_empty() {
                    read_row(&mut rdr, row, &mut record)?;
                    if !time_filters.iter().all(|f| {
                        f.matches(&record.get(f.column).unwrap_or_default().to_lowercase())
                    }) {
                        continue;
                    }
                }
                matched.push(index);
            }
        }

        result.matched_rows = if filtered {
            matched.len()
        } else {
            self.rows.len()
        };
        result.pages = result.matched_rows.div_ceil(PAGE_SIZE).max(1);
        result.page = page.min(result.pages - 1);
        let start = result.page * PAGE_SIZE;
        let end = (start + PAGE_SIZE).min(result.matched_rows);
        let indices = (start..end).map(|position| {
            if filtered {
                matched[position]
            } else {
                position
            }
        });
        for (position, index) in (start..end).zip(indices) {
            read_row(&mut rdr, &self.rows[index], &mut record)?;
            result.rows.push(FullSignalRow {
                row_number: position + 1,
                cells: columns
                    .clone()
                    .map(|col| record.get(col).unwrap_or_default().to_owned())
                    .collect(),
            });
        }
        Ok(result)
    }
}

fn read_row(
    reader: &mut csv::Reader<&mut File>,
    row: &IndexedRow,
    record: &mut csv::StringRecord,
) -> Result<()> {
    reader.seek(row.position.clone())?;
    if !reader.read_record(record)? {
        bail!("全量信号临时文件中缺少第 {} 条记录", row.position.record());
    }
    Ok(())
}
