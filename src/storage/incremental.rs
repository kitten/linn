//! Writer-only projection of a compatible immutable base.
//! @ref LLP 0001#embedding-publication
use super::*;
use crate::retrieval::fallback::Previous;

impl Store {
    pub(super) async fn replica_base(&mut self) -> Result<Option<Previous>> {
        let mut rows = self
            .db
            .query(
                "SELECT t.value,p.value,(SELECT count(*) FROM block_order),v.value
             FROM projections t JOIN projections p ON p.key='replica-base-v1'
             JOIN projections v ON v.key='validity'
             WHERE t.key='record-totals-v1' AND typeof(t.value)='blob' AND typeof(p.value)='blob'",
                (),
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        self.structure_stamp = row.get(0)?;
        if self.pair_lookup_identity()? != row.get::<Vec<u8>>(1)? {
            return Ok(None);
        }
        // Decode once before choosing the incremental path, even if a
        // stale coverage certificate survived damage to this projection.
        let Some(validity) = decode_validity(&row, 3)? else {
            return Ok(None);
        };
        self.validity = validity;
        let count = row.get::<i64>(2)? as usize;
        drop(rows);
        self.previous_fallbacks(count).await
    }
    pub(super) async fn merge_originals(
        &mut self,
        delta: &sync::Additions,
        old: &mut Previous,
    ) -> Result<()> {
        // Only new originals need segmentation. The existing catalog is still
        // available under the writer lock, despite its invalidated marker.
        let statement = self
            .db
            .prepare("SELECT envelope FROM records WHERE id=?")
            .await?;
        for id in &delta.ids {
            statement.reset();
            let mut rows = statement.query([id.as_str()]).await?;
            let row = rows
                .next()
                .await?
                .ok_or_else(|| Error::Invalid("missing new original".into()))?;
            let record: Record = serde_json::from_slice(&row.get::<Vec<u8>>(0)?)?;
            self.records.insert(id.clone(), record);
        }
        self.make_rows();
        self.records_lazy = true;

        let mut sources = self
            .db
            .query(
                "SELECT id FROM records INDEXED BY record_link_sources WHERE instr(body,x'5d28')>0",
                (),
            )
            .await?;
        let mut links = Vec::new();
        while let Some(row) = sources.next().await? {
            links.push(row.get::<String>(0)?);
        }
        drop(sources);
        self.load_records(links).await?;
        // Old links can acquire new targets. Only links in inserted
        // documents need to resolve against the old catalog.
        let mut targets = HashSet::new();
        let mut paths = HashSet::new();
        for id in &delta.ids {
            let (ids, destinations) = link_destinations(&self.records[id]);
            targets.extend(ids);
            paths.extend(destinations);
        }
        if !paths.is_empty() {
            let mut rows=self.db.query("SELECT id FROM records WHERE json_extract(CAST(envelope AS TEXT),'$.source_path') IN (SELECT value FROM json_each(?))",[serde_json::to_string(&paths)?]).await?;
            while let Some(row) = rows.next().await? {
                targets.insert(row.get::<String>(0)?);
            }
        }
        self.load_record_headers(targets).await?;
        self.finish_header_load();
        let mut blocks: Vec<_> = std::mem::take(&mut self.rows)
            .into_values()
            .map(|b| (None, b))
            .collect();
        let mut rows = self
            .db
            .query("SELECT id,record,start FROM ordered_blocks ORDER BY id", ())
            .await?;
        while let Some(row) = rows.next().await? {
            let record: String = row.get(1)?;
            blocks.push((
                Some(row.get::<i64>(0)? as usize),
                Block {
                    id: 0,
                    record,
                    ordinal: 0,
                    heading: String::new(),
                    path: Vec::new(),
                    start: row.get::<i64>(2)? as usize,
                    end: 0,
                    hash: String::new(),
                    text: String::new(),
                    words: HashSet::new(),
                    surface: HashSet::new(),
                    tf: HashMap::new(),
                    length: 0,
                    body_positions: HashMap::new(),
                    stem_positions: HashMap::new(),
                },
            ));
        }
        blocks.sort_by(|(_, a), (_, b)| a.record.cmp(&b.record).then(a.start.cmp(&b.start)));
        for (idx, (before, mut block)) in blocks.into_iter().enumerate() {
            block.id = idx + 1;
            if let Some(id) = before {
                old.ids.insert(id, block.id);
            }
            self.rows.insert(block.id, block);
        }
        Ok(())
    }

    // Retained documents keep their relative order. Among old terms whose
    // first block is the same, the old surface ordinal breaks the tie.
    pub(super) async fn extend_dictionary(&mut self) -> Result<()> {
        let mut first = BTreeMap::<usize, Vec<String>>::new();
        let mut rows = self
            .db
            .query(
                "SELECT n.surface,s.df,o.id FROM nav_surface s
             JOIN nav_lexemes n ON n.id=s.word JOIN surface_first f ON f.word=s.word
             JOIN block_order o ON o.physical=f.block ORDER BY s.ord",
                (),
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let term: String = row.get(0)?;
            first
                .entry(row.get::<i64>(2)? as usize)
                .or_default()
                .push(term.clone());
            self.df.insert(term, row.get::<i64>(1)? as usize);
        }
        let mut seen = HashSet::new();
        for block in self.rows.values() {
            let terms = if let Some(terms) = first.remove(&block.id) {
                terms
            } else if !block.text.is_empty() {
                for word in &block.surface {
                    *self.df.entry(word.clone()).or_default() += 1;
                }
                query::surface(&format!("{} {}", block.heading, block.text))
            } else {
                continue;
            };
            for term in terms {
                if seen.insert(term.clone()) {
                    self.word_order.push(term);
                }
            }
        }
        Ok(())
    }
}
