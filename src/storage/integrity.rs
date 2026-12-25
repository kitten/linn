//! Explicit diagnostics over a single publication. Never run during ordinary open.
//! @ref LLP 0001#embedding-publication
use super::*;

impl Store {
    pub async fn integrity(&self) -> Result<()> {
        let snapshot = self.publication_transaction().await?;
        migrations::check(&snapshot).await?;
        let mut rows = snapshot.query("PRAGMA quick_check", ()).await?;
        while let Some(row) = rows.next().await? {
            let result: String = row.get(0)?;
            if result != "ok" {
                return Err(Error::Invalid(format!("database integrity: {result}")));
            }
        }
        drop(rows);
        let mut navigation = Navigation::default();
        let mut rows = snapshot
            .query(
                "SELECT id,body,body_hash,envelope,envelope_hash FROM records ORDER BY id",
                (),
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let id: String = row.get(0)?;
            let body: Vec<u8> = row.get(1)?;
            let envelope: Vec<u8> = row.get(3)?;
            let record: Record = serde_json::from_slice(&envelope)?;
            if hash(&body) != row.get::<String>(2)?
                || hash(&envelope) != row.get::<String>(4)?
                || record.id != id
                || record.body.as_bytes() != body
            {
                return Err(Error::Invalid(format!("original record integrity: {id}")));
            }
            navigation.add(&record);
        }
        drop(rows);
        let mut rows = snapshot.query("SELECT EXISTS(SELECT 1 FROM sections s LEFT JOIN block_order o ON o.physical=s.id WHERE o.id IS NULL) OR EXISTS(SELECT 1 FROM block_order o LEFT JOIN sections s ON s.id=o.physical WHERE s.id IS NULL) OR EXISTS(SELECT 1 FROM sections s LEFT JOIN vectors v ON v.id=s.id WHERE v.id IS NULL OR v.record IS NOT s.record OR v.emb IS NULL OR typeof(v.emb)!='blob' OR length(v.emb)!=2048) OR EXISTS(SELECT 1 FROM vectors v LEFT JOIN sections s ON s.id=v.id WHERE s.id IS NULL)", ()).await?;
        if rows.next().await?.unwrap().get::<i64>(0)? != 0 {
            return Err(Error::Invalid(
                "block/vector index coverage mismatch".into(),
            ));
        }
        drop(rows);
        let mut rows = snapshot
            .query(
                "SELECT (SELECT count(*) FROM record_headers)!=(SELECT count(*) FROM records)
             OR EXISTS(SELECT 1 FROM records r LEFT JOIN record_headers h ON h.record=r.id
                WHERE h.record IS NULL OR h.body_hash IS NOT r.body_hash
                   OR h.body_bytes IS NOT length(r.body) OR h.data IS NULL
                   OR json_extract(CAST(h.data AS TEXT),'$.id') IS NOT r.id)",
                (),
            )
            .await?;
        if rows.next().await?.unwrap().get::<i64>(0)? != 0 {
            return Err(Error::Invalid("record header coverage mismatch".into()));
        }
        drop(rows);
        // Local forget can leave gaps, but never changes the relative order.
        let mut rows = snapshot.query(
            "SELECT EXISTS(SELECT 1 FROM (
                SELECT o.id,lag(o.id,1,0) OVER (ORDER BY s.record,s.start,s.id) AS prev
                FROM sections s JOIN block_order o ON o.physical=s.id
             ) WHERE id<=prev)
             OR (SELECT count(*) FROM section_order)!=(SELECT count(*) FROM nav_sections)
             OR EXISTS(SELECT 1 FROM (
                SELECT o.id,lag(o.id,1,-1) OVER (ORDER BY n.record,n.ordinal) AS prev
                FROM nav_sections n LEFT JOIN section_order o ON o.physical=n.id
             ) WHERE id IS NULL OR id<=prev)
             OR (SELECT count(*) FROM tree_order)!=(SELECT count(*) FROM nav_trees)
             OR EXISTS(SELECT 1 FROM (
                SELECT o.id,lag(o.id,1,-1) OVER (PARTITION BY n.kind ORDER BY n.record,n.id) AS prev
                FROM nav_trees n LEFT JOIN tree_order o ON o.kind=n.kind AND o.physical=n.id
             ) WHERE id IS NULL OR id<=prev)
             OR (SELECT count(*) FROM surface_first)!=(SELECT count(*) FROM nav_surface)
             OR EXISTS(SELECT 1 FROM nav_surface s LEFT JOIN surface_first f ON f.word=s.word
                LEFT JOIN block_order o ON o.physical=f.block
                WHERE o.id IS NULL OR o.id IS NOT (SELECT min(block) FROM ordered_words WHERE word=s.word))",
            (),
        ).await?;
        if rows.next().await?.unwrap().get::<i64>(0)? != 0 {
            return Err(Error::Invalid("canonical index order mismatch".into()));
        }
        drop(rows);
        // Each eligible block belongs to both trees rooted at its own path.
        let mut rows = snapshot.query(
            "SELECT EXISTS(SELECT 1 FROM sections s JOIN record_read_index i ON i.record=s.record
               WHERE (i.eligible & 2)!=0 AND (
                 NOT EXISTS(SELECT 1 FROM nav_tree_rows WHERE block=s.id AND kind=0)
                 OR NOT EXISTS(SELECT 1 FROM nav_tree_rows WHERE block=s.id AND kind=1)))
             OR EXISTS(SELECT 1 FROM nav_tree_rows r
               LEFT JOIN nav_trees t ON t.kind=r.kind AND t.id=r.tree
               LEFT JOIN sections s ON s.id=r.block
               WHERE t.record IS NULL OR t.record IS NOT s.record)
             OR EXISTS(SELECT 1 FROM nav_trees t WHERE NOT EXISTS(
               SELECT 1 FROM nav_tree_rows r WHERE r.kind=t.kind AND r.tree=t.id))",()
        ).await?;
        if rows.next().await?.unwrap().get::<i64>(0)? != 0 {
            return Err(Error::Invalid("tree membership coverage mismatch".into()));
        }
        drop(rows);
        navigation.check(&snapshot).await?;
        check_catalog(&snapshot).await?;
        sync::check_inventory(&snapshot).await?;
        check_pos(&snapshot).await?;
        self.check_pos_evidence().await?;
        self.check_fallback_coverage().await?;
        self.db
            .execute("INSERT INTO fts(fts,rank) VALUES('integrity-check',1)", ())
            .await
            .map_err(|e| Error::Invalid(format!("exact index integrity: {e}")))?;
        let mut rows=snapshot.query("SELECT EXISTS(SELECT 1 FROM sections s LEFT JOIN stem t ON t.rowid=s.id
            WHERE t.text IS NOT (s.heading || char(10) || s.body))
            OR EXISTS(SELECT 1 FROM stem t LEFT JOIN sections s ON s.id=t.rowid WHERE s.id IS NULL)",()).await?;
        if rows.next().await?.unwrap().get::<i64>(0)? != 0 {
            return Err(Error::Invalid("stem posting coverage mismatch".into()));
        }
        drop(rows);
        self.db
            .execute("INSERT INTO stem(stem) VALUES('integrity-check')", ())
            .await?;
        snapshot.rollback().await?;
        Ok(())
    }
}

#[derive(Default)]
struct Navigation {
    ids: HashSet<String>,
    by_path: HashMap<String, Vec<String>>,
    basenames: HashSet<(String, String)>,
    links: Vec<(String, Vec<String>, HashSet<String>)>,
    sections: usize,
    postings: usize,
}
impl Navigation {
    fn add(&mut self, record: &Record) {
        self.ids.insert(record.id.clone());
        if let Some(path) = &record.source_path {
            self.by_path
                .entry(path.clone())
                .or_default()
                .push(record.id.clone());
            let name = path.rsplit('/').next().unwrap_or("").to_lowercase();
            if !name.is_empty() {
                self.basenames.insert((name, record.id.clone()));
            }
        }
        let (ids, paths) = link_destinations(record);
        if !ids.is_empty() {
            self.links.push((record.id.clone(), ids, paths));
        }
        for section in sections::parse_sections(&record.body) {
            let tokens = SectionTokens::new(record, &section);
            self.sections += 1;
            self.postings += tokens.own.union(&tokens.extra).count();
        }
    }
    async fn check(mut self, db: &Connection) -> Result<()> {
        let mut links = HashSet::new();
        for (source, ids, paths) in self.links {
            for id in ids.iter().filter(|id| self.ids.contains(*id)).chain(
                paths
                    .iter()
                    .flat_map(|p| self.by_path.get(p).into_iter().flatten()),
            ) {
                links.insert((source.clone(), id.clone()));
            }
        }
        for (query, expected) in [
            ("SELECT source,target FROM nav_links", &mut links),
            (
                "SELECT name,record FROM record_basenames",
                &mut self.basenames,
            ),
        ] {
            let mut rows = db.query(query, ()).await?;
            while let Some(row) = rows.next().await? {
                if !expected.remove(&(row.get(0)?, row.get(1)?)) {
                    return Err(Error::Invalid("unexpected navigation reference".into()));
                }
            }
            if !expected.is_empty() {
                return Err(Error::Invalid("missing navigation reference".into()));
            }
        }
        let mut rows=db.query("SELECT (SELECT count(*) FROM nav_sections),
            (SELECT count(*) FROM nav_section_words w JOIN nav_sections n ON n.id=w.section JOIN nav_lexemes l ON l.id=w.word),
            (SELECT count(*) FROM nav_section_words)",()).await?;
        let row = rows.next().await?.unwrap();
        if row.get::<i64>(0)? != self.sections as i64
            || row.get::<i64>(1)? != self.postings as i64
            || row.get::<i64>(2)? != self.postings as i64
        {
            return Err(Error::Invalid("section posting coverage mismatch".into()));
        }
        Ok(())
    }
}

async fn check_catalog(db: &Connection) -> Result<()> {
    let mut rows=db.query(
        "WITH buckets AS (
            SELECT expires,sum(blocks) AS blocks,sum(length) AS length FROM (
                SELECT expires,blocks,length FROM record_read_index JOIN record_index_totals USING(record) WHERE eligible&1
                UNION ALL SELECT '',0,0
            ) GROUP BY expires
        ), expected AS (
            SELECT expires,sum(blocks) OVER w,sum(length) OVER w FROM buckets
            WINDOW w AS (ORDER BY expires!='',expires DESC)
        )
        SELECT (SELECT count(*) FROM records)!=(SELECT count(*) FROM record_index_totals)
          OR (SELECT count(*) FROM records)!=(SELECT count(*) FROM record_read_index)
          OR EXISTS(SELECT 1 FROM records r LEFT JOIN record_index_totals t ON t.record=r.id
             LEFT JOIN record_read_index i ON i.record=r.id WHERE t.record IS NULL OR i.record IS NULL)
          OR EXISTS(SELECT * FROM expected EXCEPT SELECT * FROM record_expiry_totals)
          OR EXISTS(SELECT * FROM record_expiry_totals EXCEPT SELECT * FROM expected)",()).await?;
    if rows.next().await?.unwrap().get::<i64>(0)? != 0 {
        return Err(Error::Invalid("record catalog coverage mismatch".into()));
    }
    Ok(())
}

async fn check_pos(db: &Connection) -> Result<()> {
    let mut rows=db.query(
        "WITH pairs AS MATERIALIZED (
            SELECT DISTINCT json_extract(r.value,'$.left'),json_extract(r.value,'$.right'),p.block
            FROM pos_relations p,json_each(CAST(p.data AS TEXT)) u,json_each(u.value,'$[2]') r
        )
        SELECT (SELECT count(*) FROM sections)!=(SELECT count(*) FROM pos_relations)
          OR EXISTS(SELECT 1 FROM sections s LEFT JOIN pos_relations p ON p.block=s.id
             JOIN records r ON r.id=s.record WHERE p.record IS NOT s.record OR p.body_hash IS NOT r.body_hash)
          OR EXISTS(SELECT * FROM pairs EXCEPT SELECT * FROM pos_pair_lookup)
          OR EXISTS(SELECT * FROM pos_pair_lookup EXCEPT SELECT * FROM pairs)",()).await?;
    if rows.next().await?.unwrap().get::<i64>(0)? != 0 {
        return Err(Error::Invalid("POS posting coverage mismatch".into()));
    }
    Ok(())
}
