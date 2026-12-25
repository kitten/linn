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
        }
    }
}
