//! Validation and writer-side extension of numerical projections.
//! @ref LLP 0001#query-independent-numerical-projections
use super::*;
use crate::storage::packed::{Layout, Row};

pub(crate) struct Previous {
    pub(crate) ids: HashMap<usize, usize>,
    pub(super) forms: Vec<Form>,
    beam: Vec<String>,
    sentences: SentenceDictionary,
    form_rows: Layout,
    beam_rows: Layout,
    dictionary: Layout,
}

fn fingerprint(row: &[f32]) -> u64 {
    use sha2::{Digest, Sha256};
    #[cfg(target_endian = "little")]
    let digest = Sha256::digest(bytemuck::cast_slice::<_, u8>(row));
    #[cfg(target_endian = "big")]
    let digest = Sha256::digest(row.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
    u64::from_le_bytes(digest[..8].try_into().unwrap())
}

pub(super) fn fingerprints(matrix: &Matrix) -> Vec<u64> {
    (0..matrix.row_count())
        .map(|i| fingerprint(matrix.row(i)))
        .collect()
}

impl Store {
    pub(crate) async fn previous_fallbacks(&self, count: usize) -> Result<Option<Previous>> {
        let Some((forms, nf)) = self.fallback_metadata::<Vec<Form>>("forms").await? else {
            return Ok(None);
        };
        let Some((beam, nb)) = self.fallback_metadata::<Vec<String>>("beam").await? else {
            return Ok(None);
        };
        let Some((mut sentences, ns)) = self
            .fallback_metadata::<SentenceDictionary>(SENTENCE_DICTIONARY)
            .await?
        else {
            return Ok(None);
        };
        let valid = |id: &usize| (1..=count).contains(id);
        if nf != forms.len()
            || nb != beam.len()
            || !forms.iter().all(|f| f.rows.iter().all(valid))
            || sentences.blocks.len() != sentences.order.len()
            || !sentences.blocks.iter().all(valid)
            || ns > sentences.order.len()
            || sentences.order.iter().any(|&i| i as usize >= ns)
            || !self.fallback_reads_ready().await?
        {
            return Ok(None);
        }
        // Legacy manifests need one read of the exact dictionary.
        if sentences.fingerprints.len() != ns {
            sentences.fingerprints =
                fingerprints(&self.fallback_matrix(SENTENCE_DICTIONARY, ns).await?);
        }
        Ok(Some(Previous {
            ids: HashMap::new(),
            forms,
            beam,
            sentences,
            form_rows: Layout::load(&self.db, "forms", nf).await?,
            beam_rows: Layout::load(&self.db, "beam", nb).await?,
            dictionary: Layout::load(&self.db, SENTENCE_DICTIONARY, ns).await?,
        }))
    }

    fn text_rows<'a, 'b>(
        &mut self,
        before: impl Iterator<Item = &'a str>,
        after: impl Iterator<Item = &'b str>,
    ) -> Result<Vec<Row>> {
        let saved: HashMap<_, _> = before.enumerate().map(|(i, text)| (text, i)).collect();
        after
            .map(|text| {
                Ok(match saved.get(text) {
                    Some(&i) => Row::Stored(i),
                    None => Row::New(self.encoder()?.encode(text)),
                })
            })
            .collect()
    }

    async fn merge_sentences(&mut self, old: &Previous) -> Result<(SentenceDictionary, Vec<Row>)> {
        // Deduplicate only the new sentences. A hash is a candidate filter.
        // Compare every bit of a possible match before reusing its row.
        let new = self.sentence_data().await?;
        let (unique, indices) = new.1.dictionary();
        let meta = &old.sentences;
        let mut candidates = HashMap::<_, Vec<_>>::new();
        for (i, &key) in meta.fingerprints.iter().enumerate() {
            candidates.entry(key).or_default().push(i);
        }
        let mut keys = meta.fingerprints.clone();
        let mut additions = Vec::new();
        let mut ids = Vec::new();
        for i in 0..unique.row_count() {
            let row = unique.row(i);
            let key = fingerprint(row);
            let mut found = None;
            for &id in candidates.get(&key).into_iter().flatten() {
                let other = old.dictionary.row(&self.db, id).await?;
                if bytemuck::cast_slice::<_, u32>(&other) == bytemuck::cast_slice::<_, u32>(row) {
                    found = Some(id);
                    break;
                }
            }
            ids.push(found.unwrap_or_else(|| {
                additions.push(i);
                keys.push(key);
                keys.len() - 1
            }));
        }
        let mut occurrences: Vec<_> = meta
            .blocks
            .iter()
            .zip(&meta.order)
            .map(|(id, &i)| (old.ids[id], i as usize))
            .collect();
        occurrences.extend(
            new.0
                .iter()
                .zip(indices)
                .map(|(&id, i)| (id, ids[i as usize])),
        );
        occurrences.sort_by_key(|(id, _)| *id);
        let mut positions = vec![None; keys.len()];
        let mut rows = Vec::new();
        let mut fingerprints = Vec::new();
        let (blocks, order) = occurrences
            .into_iter()
            .map(|(id, i)| {
                let pos = *positions[i].get_or_insert_with(|| {
                    let index = u32::try_from(rows.len()).expect("dictionary rows");
                    fingerprints.push(keys[i]);
                    rows.push(if i < meta.fingerprints.len() {
                        Row::Stored(i)
                    } else {
                        Row::New(unique.row(additions[i - meta.fingerprints.len()]).to_vec())
                    });
                    index
                });
                (id, pos)
            })
            .unzip();
        Ok((
            SentenceDictionary {
                blocks,
                order,
                fingerprints,
            },
            rows,
        ))
    }

    pub(crate) async fn extend_fallbacks(&mut self, old: Previous) -> Result<()> {
        let forms = self.form_metadata(Some(&old));
        let proposals = self.beam_proposals();
        let vectors = self.text_rows(
            old.forms.iter().map(|f| f.text.as_str()),
            forms.iter().map(|f| f.text.as_str()),
        )?;
        let beam = self.text_rows(
            old.beam.iter().map(String::as_str),
            proposals.iter().map(String::as_str),
        )?;
        let (sentences, dictionary) = self.merge_sentences(&old).await?;
        let mut prior: HashMap<_, _> = mean_inputs(&old.forms)
            .into_iter()
            .map(|(id, indices)| (old.ids[&id], indices))
            .collect();
        let mut blocks = Vec::new();
        let mut changes = Vec::new();
        let mut loaded = HashMap::new();
        for (id, indices) in mean_inputs(&forms) {
            blocks.push(id);
            if let Some(before) = prior.remove(&id)
                && before.len() == indices.len()
                && before
                    .iter()
                    .zip(&indices)
                    .all(|(&a, &b)| matches!(vectors[b],Row::Stored(i) if i==a))
            {
                continue;
            }
            for &index in &indices {
                if let Row::Stored(i) = vectors[index]
                    && let std::collections::hash_map::Entry::Vacant(entry) = loaded.entry(i)
                {
                    entry.insert(old.form_rows.row(&self.db, i).await?);
                }
            }
            changes.push((
                id,
                mean(indices.iter().map(|&index| match &vectors[index] {
                    Row::Stored(i) => loaded[i].as_slice(),
                    Row::New(row) => row.as_slice(),
                })),
            ));
        }
        self.extend_artifacts(&[
            (&old.form_rows, serde_json::to_vec(&forms)?, vectors),
            (&old.beam_rows, serde_json::to_vec(&proposals)?, beam),
            (&old.dictionary, serde_json::to_vec(&sentences)?, dictionary),
        ])
        .await?;
        self.publish_changed_fallback_reads(&blocks, &changes, &proposals)
            .await?;
        self.sentence_cache = None;
        Ok(())
    }
}

impl Store {
    pub(crate) async fn check_fallback_coverage(&self) -> Result<()> {
        let invalid = || crate::error::Error::Invalid("fallback index coverage mismatch".into());
        // A local forget may leave gaps. Validate references against surviving
        // canonical keys without requiring the dense replica certificate.
        let mut rows = self.db.query("SELECT id FROM block_order", ()).await?;
        let mut ids = HashSet::new();
        while let Some(row) = rows.next().await? {
            ids.insert(row.get::<i64>(0)? as usize);
        }
        drop(rows);
        let old = self
            .previous_fallbacks(ids.iter().max().copied().unwrap_or_default())
            .await?
            .ok_or_else(invalid)?;
        if old
            .forms
            .iter()
            .flat_map(|f| &f.rows)
            .chain(&old.sentences.blocks)
            .any(|id| !ids.contains(id))
        {
            return Err(invalid());
        }
        let mut rows = self
            .db
            .query("SELECT term,ordinal FROM beam_terms ORDER BY ordinal", ())
            .await?;
        for (ordinal, term) in old.beam.iter().enumerate() {
            let row = rows.next().await?.ok_or_else(invalid)?;
            if row.get::<String>(0)? != *term || row.get::<i64>(1)? != ordinal as i64 {
                return Err(invalid());
            }
        }
        if rows.next().await?.is_some() {
            return Err(invalid());
        }
        drop(rows);
        let mut rows = self
            .db
            .query(
                "SELECT block,ordinal,length(emb) FROM ordered_means ORDER BY ordinal",
                (),
            )
            .await?;
        for (ordinal, (block, _)) in mean_inputs(&old.forms).into_iter().enumerate() {
            let row = rows.next().await?.ok_or_else(invalid)?;
            if row.get::<i64>(0)? != block as i64
                || row.get::<i64>(1)? != ordinal as i64
                || row.get::<i64>(2)? != 2048
            {
                return Err(invalid());
            }
        }
        if rows.next().await?.is_some() {
            return Err(invalid());
        }
        Ok(())
    }
}
