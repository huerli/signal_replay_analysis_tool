//! Logs and overlapping API chunks can arrive out of order. Sort only the keys
//! and file positions. The anonymous backing file closes on success or error.
use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Serialize};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, Write};

pub(crate) struct OrderedRows<K> {
    file: BufWriter<File>,
    entries: Vec<(K, u64, usize)>,
    offset: u64,
    buffer: Vec<u8>,
}

impl<K: Ord> OrderedRows<K> {
    pub(crate) fn new() -> Result<Self> {
        let file = tempfile::tempfile().context("无法创建信号排序临时文件")?;
        Ok(Self {
            file: BufWriter::new(file),
            entries: Vec::new(),
            offset: 0,
            buffer: Vec::new(),
        })
    }

    pub(crate) fn push(&mut self, key: K, row: &impl Serialize) -> Result<()> {
        self.buffer.clear();
        serde_json::to_writer(&mut self.buffer, row)?;
        self.file
            .write_all(&self.buffer)
            .context("写入信号排序临时文件失败")?;
        let size = self.buffer.len();
        self.entries.push((key, self.offset, size));
        self.offset += size as u64;
        Ok(())
    }

    pub(crate) fn sorted<T: DeserializeOwned>(
        mut self,
    ) -> Result<impl Iterator<Item = Result<(K, T)>>> {
        // Stable sort preserves packet order within one timestamp.
        self.entries.sort_by(|a, b| a.0.cmp(&b.0));
        self.file.rewind()?;
        let mut reader = BufReader::new(self.file.into_inner().map_err(|e| e.into_error())?);
        let mut position = 0;
        let mut buffer = self.buffer;
        Ok(self.entries.into_iter().map(move |(key, offset, size)| {
            if position != offset {
                reader.seek_relative(offset as i64 - position as i64)?;
            }
            buffer.resize(size, 0);
            reader.read_exact(&mut buffer)?;
            position = offset + size as u64;
            Ok((key, serde_json::from_slice(&buffer)?))
        }))
    }
}
