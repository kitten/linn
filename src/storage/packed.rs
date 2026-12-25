//! Physical chunks retain exact float bits across changes in logical order.
//! @ref LLP 0001#embedding-publication
use super::*;
use crate::retrieval::similarity::Matrix;

const WIDTH: usize = 512;
const ROW_BYTES: usize = WIDTH * size_of::<f32>();

// The packed row order is independent of the scoring matrix. Match complete
// rows, including duplicate occurrences. Only discard a chunk if some of its
// rows no longer occur (for example, a beam term lost eligibility).
pub(super) async fn write(db: &Connection, kind: &str, matrix: &Matrix) -> Result<()> {
    let mut chunks = db
        .query(
            "SELECT part,data FROM fallback_vectors WHERE kind=? ORDER BY part",
            [kind],
        )
        .await?;
    let mut destinations = HashMap::<&[u8], Vec<usize>>::new();
    let mut order = Vec::new();
    let mut retired = Vec::new();
    let mut next = 0;
    while let Some(row) = chunks.next().await? {
        let part = row.get::<i64>(0)?;
        if cfg!(target_endian = "big") {
            retired.push(part);
            continue;
        }
        if next == 0 {
            for i in (0..matrix.row_count()).rev() {
                destinations
                    .entry(bytemuck::cast_slice(matrix.row(i)))
                    .or_default()
                    .push(i);
            }
        }
        next = part + 1;
        let bytes: Vec<u8> = row.get(1)?;
        let start = order.len();
        for source in bytes.chunks_exact(ROW_BYTES) {
            let Some(index) = destinations.get_mut(source).and_then(Vec::pop) else {
                break;
            };
            order.push(index);
        }
        if (order.len() - start) * ROW_BYTES != bytes.len() {
            retired.push(part);
            for i in order.drain(start..).rev() {
                destinations
                    .get_mut(bytemuck::cast_slice::<_, u8>(matrix.row(i)))
                    .unwrap()
                    .push(i);
            }
        }
    }
    drop(chunks);
    for part in retired {
        db.execute(
            "DELETE FROM fallback_vectors WHERE kind=? AND part=?",
            params![kind, part],
        )
        .await?;
    }
    let insert = db
        .prepare("INSERT INTO fallback_vectors VALUES(?,?,?)")
        .await?;
    if order.is_empty() {
        for (part, values) in matrix.chunks().enumerate() {
            let bytes: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
            insert.execute(params![kind, part as i64, bytes]).await?;
            insert.reset();
        }
    } else {
        let mut remaining: Vec<_> = destinations.into_values().flatten().collect();
        remaining.sort_unstable();
        for part in remaining.chunks(16384) {
            let mut bytes = Vec::with_capacity(part.len() * ROW_BYTES);
            for &i in part {
                bytes.extend_from_slice(bytemuck::cast_slice(matrix.row(i)));
            }
            insert.execute(params![kind, next, bytes]).await?;
            insert.reset();
            next += 1;
        }
        order.extend(remaining);
    }
    save_order(db, kind, &order).await
}

async fn save_order(db: &Connection, kind: &str, order: &[usize]) -> Result<()> {
    let positions = if order.iter().copied().eq(0..order.len()) {
        Vec::new()
    } else {
        serde_json::to_vec(&order)?
    };
    db.execute(
        "INSERT OR REPLACE INTO fallback_order VALUES(?,?)",
        params![kind, positions],
    )
    .await?;
    Ok(())
}

pub(crate) enum Row {
    Stored(usize),
    New(Vec<f32>),
}

// Keep the inverse permutation and physical chunk boundaries. Looking up a
// vector, or retaining an entire chunk, needs no scan of sibling vectors.
pub(crate) struct Layout {
    kind: &'static str,
    locations: Vec<(i64, usize)>,
    parts: Vec<(i64, Vec<usize>)>,
}

fn invalid_layout() -> Error {
    Error::Invalid("invalid numerical projection order or dimensions".into())
}

impl Layout {
    pub(crate) async fn load(db: &Connection, kind: &'static str, count: usize) -> Result<Self> {
        let mut rows = db
            .query("SELECT positions FROM fallback_order WHERE kind=?", [kind])
            .await?;
        let bytes: Vec<u8> = rows.next().await?.ok_or_else(invalid_layout)?.get(0)?;
        drop(rows);
        let order: Vec<usize> = if bytes.is_empty() {
            (0..count).collect()
        } else {
            serde_json::from_slice(&bytes)?
        };
        if order.len() != count {
            return Err(invalid_layout());
        }
        let mut locations = vec![None; count];
        let mut parts = Vec::new();
        let mut rows = db
            .query(
                "SELECT part,length(data) FROM fallback_vectors WHERE kind=? ORDER BY part",
                [kind],
            )
            .await?;
        let mut start = 0;
        while let Some(row) = rows.next().await? {
            let part = row.get::<i64>(0)?;
            let bytes = row.get::<i64>(1)? as usize;
            let end = start + bytes / ROW_BYTES;
            if !bytes.is_multiple_of(ROW_BYTES) || end > count {
                return Err(invalid_layout());
            }
            let ids = &order[start..end];
            for (offset, &id) in ids.iter().enumerate() {
                if id >= count || locations[id].replace((part, offset)).is_some() {
                    return Err(invalid_layout());
                }
            }
            parts.push((part, ids.to_vec()));
            start = end;
        }
        Ok(Self {
            kind,
            locations: locations
                .into_iter()
                .collect::<Option<_>>()
                .ok_or_else(invalid_layout)?,
            parts,
        })
    }
    pub(crate) async fn row(&self, db: &Connection, id: usize) -> Result<Vec<f32>> {
        let &(part, offset) = self.locations.get(id).ok_or_else(invalid_layout)?;
        let mut rows = db
            .query(
                "SELECT substr(data,?,?) FROM fallback_vectors WHERE kind=? AND part=?",
                params![
                    (offset * ROW_BYTES + 1) as i64,
                    ROW_BYTES as i64,
                    self.kind,
                    part
                ],
            )
            .await?;
        let bytes: Vec<u8> = rows.next().await?.ok_or_else(invalid_layout)?.get(0)?;
        if bytes.len() != ROW_BYTES {
            return Err(invalid_layout());
        }
        let mut values = Vec::with_capacity(WIDTH);
        crate::retrieval::similarity::append_le_f32(&mut values, &bytes);
        Ok(values)
    }
    async fn extend(&self, db: &Connection, rows: &[Row]) -> Result<()> {
        let mut destinations = vec![None; self.locations.len()];
        let mut pending = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            match row {
                Row::Stored(id) => {
                    if *id >= destinations.len() || destinations[*id].replace(i).is_some() {
                        return Err(invalid_layout());
                    }
                }
                Row::New(v) if v.len() == WIDTH => pending.push((
                    i,
                    v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(),
                )),
                _ => return Err(invalid_layout()),
            }
        }
        let mut order = Vec::with_capacity(rows.len());
        let mut next = 0;
        for (part, ids) in &self.parts {
            next = *part + 1;
            if ids.iter().all(|&id| destinations[id].is_some()) {
                order.extend(ids.iter().map(|&id| destinations[id].unwrap()));
                continue;
            }
            // A beam proposal was retired. Read only the affected chunk.
            let mut removed = db
                .query(
                    "DELETE FROM fallback_vectors WHERE kind=? AND part=? RETURNING data",
                    params![self.kind, *part],
                )
                .await?;
            let bytes: Vec<u8> = removed.next().await?.ok_or_else(invalid_layout)?.get(0)?;
            if bytes.len() != ids.len() * ROW_BYTES {
                return Err(invalid_layout());
            }
            for (&id, bytes) in ids.iter().zip(bytes.chunks_exact(ROW_BYTES)) {
                if let Some(i) = destinations[id] {
                    pending.push((i, bytes.to_vec()));
                }
            }
        }
        pending.sort_unstable_by_key(|(i, _)| *i);
        for chunk in pending.chunks(16384) {
            let mut data = Vec::with_capacity(chunk.len() * ROW_BYTES);
            for (id, bytes) in chunk {
                order.push(*id);
                data.extend_from_slice(bytes);
            }
            db.execute(
                "INSERT INTO fallback_vectors VALUES(?,?,?)",
                params![self.kind, next, data],
            )
            .await?;
            next += 1;
        }
        save_order(db, self.kind, &order).await
    }
}

impl Store {
    pub(crate) async fn extend_artifacts(
        &self,
        artifacts: &[(&Layout, Vec<u8>, Vec<Row>)],
    ) -> Result<()> {
        let tx = self.numerical_transaction().await?;
        for (layout, metadata, rows) in artifacts {
            layout.extend(&tx, rows).await?;
            if tx.execute("UPDATE fallback_artifacts SET generation=?,metadata=?,rows=? WHERE kind=? AND model=?",
                params![self.structure_stamp.clone(),metadata.clone(),rows.len() as i64,layout.kind,crate::language::embedding::ARTIFACT_MODEL]).await?!=1 {
                return Err(invalid_layout());
            }
        }
        tx.commit().await
    }
}

pub(super) async fn read(db: &Connection, kind: &str, rows: usize) -> Result<Matrix> {
    let invalid = || Error::Invalid("invalid numerical projection order or dimensions".into());
    let mut layout = db
        .query("SELECT positions FROM fallback_order WHERE kind=?", [kind])
        .await?;
    let positions: Vec<u8> = layout.next().await?.ok_or_else(invalid)?.get(0)?;
    drop(layout);
    let mut values = Vec::new();
    let count = rows.checked_mul(WIDTH).ok_or_else(invalid)?;
    values
        .try_reserve_exact(count)
        .map_err(|e| Error::Invalid(format!("numerical projection allocation: {e}")))?;
    let order = if positions.is_empty() {
        None
    } else {
        let order: Vec<usize> = serde_json::from_slice(&positions)?;
        let mut seen = vec![false; rows];
        if order.len() != rows
            || order
                .iter()
                .any(|&i| i >= rows || std::mem::replace(&mut seen[i], true))
        {
            return Err(invalid());
        }
        values.resize(count, 0.);
        Some(order)
    };
    let mut result = db
        .query(
            "SELECT data FROM fallback_vectors WHERE kind=? ORDER BY part",
            [kind],
        )
        .await?;
    let mut loaded = 0;
    while let Some(row) = result.next().await? {
        let bytes = row.get::<Vec<u8>>(0)?;
        if bytes.len() % ROW_BYTES != 0 || bytes.len() / ROW_BYTES > rows - loaded {
            return Err(invalid());
        }
        if let Some(order) = &order {
            for (i, source) in bytes.chunks_exact(ROW_BYTES).enumerate() {
                let start = order[loaded + i] * WIDTH;
                let dst = &mut values[start..start + WIDTH];
                #[cfg(target_endian = "little")]
                bytemuck::cast_slice_mut(dst).copy_from_slice(source);
                #[cfg(target_endian = "big")]
                for (value, chunk) in dst.iter_mut().zip(source.chunks_exact(4)) {
                    *value = f32::from_le_bytes(chunk.try_into().unwrap());
                }
            }
        } else {
            crate::retrieval::similarity::append_le_f32(&mut values, &bytes);
        }
        loaded += bytes.len() / ROW_BYTES;
    }
    if loaded != rows {
        return Err(invalid());
    }
    Matrix::from_values(values, rows).ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sparse_extension_preserves_bits_and_only_retires_incomplete_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("extend.db")).await.unwrap();
        let db = &store.db;
        let nan = f32::from_bits(0x7fc12345);
        write(
            db,
            "test",
            &Matrix::owned(vec![vec![nan; WIDTH], vec![-0.; WIDTH]]),
        )
        .await
        .unwrap();
        let layout = Layout::load(db, "test", 2).await.unwrap();
        layout
            .extend(
                db,
                &[Row::Stored(1), Row::New(vec![1.; WIDTH]), Row::Stored(0)],
            )
            .await
            .unwrap();
        let layout = Layout::load(db, "test", 3).await.unwrap();
        assert_eq!(layout.row(db, 2).await.unwrap()[0].to_bits(), nan.to_bits());
        assert_eq!(
            layout.row(db, 0).await.unwrap()[0].to_bits(),
            (-0f32).to_bits()
        );
        db.execute_batch("CREATE TEMP TRIGGER keep_part BEFORE DELETE ON main.fallback_vectors WHEN old.part=1 BEGIN SELECT RAISE(ABORT,'untouched'); END;").await.unwrap();
        layout
            .extend(db, &[Row::Stored(2), Row::Stored(1)])
            .await
            .unwrap();
        let matrix = read(db, "test", 2).await.unwrap();
        assert_eq!(matrix.row(0)[0].to_bits(), nan.to_bits());
        assert_eq!(matrix.row(1)[0], 1.);
    }

    #[tokio::test]
    async fn retained_and_retired_chunks_preserve_permutations_and_multiplicity() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("packed.db")).await.unwrap();
        let db = &store.db;
        let nan = 0x7fc12345;
        let negative_zero = (-0.0_f32).to_bits();
        for bits in [
            vec![nan, 0, negative_zero],
            vec![negative_zero, nan, 0, nan, 1],
            vec![1, nan, 2],
            vec![1, nan, 2, 0],
            vec![],
        ] {
            let matrix = Matrix::owned(
                bits.iter()
                    .map(|&b| vec![f32::from_bits(b); WIDTH])
                    .collect(),
            );
            write(db, "test", &matrix).await.unwrap();
            let restored = read(db, "test", bits.len()).await.unwrap();
            for (i, bit) in bits.into_iter().enumerate() {
                assert!(restored.row(i).iter().all(|v| v.to_bits() == bit));
            }
        }
        let matrix = Matrix::owned(vec![vec![0.; WIDTH], vec![1.; WIDTH]]);
        write(db, "test", &matrix).await.unwrap();
        for invalid in ["[0,0]", "[1]", "[0,2]"] {
            db.execute(
                "UPDATE fallback_order SET positions=? WHERE kind='test'",
                [invalid.as_bytes()],
            )
            .await
            .unwrap();
            assert!(read(db, "test", 2).await.is_err());
            assert!(Layout::load(db, "test", 2).await.is_err());
        }
    }
}
