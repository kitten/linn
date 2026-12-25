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
        let mut audit = Audit::open(&snapshot).await?;
        let mut expected = Validity::default();
        let mut rows = snapshot
            .query(
                "SELECT r.id,r.body,r.body_hash,r.envelope,r.envelope_hash,h.data,h.body_nonblank,
                    i.ordinal,i.eligible,i.expires,t.blocks,t.length
                 FROM records r LEFT JOIN record_headers h ON h.record=r.id
                 LEFT JOIN record_read_index i ON i.record=r.id
                 LEFT JOIN record_index_totals t ON t.record=r.id ORDER BY r.id",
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
                return Err(Error::Invalid(format!(
                    "original record integrity: {}",
                    crate::error::display_record_id(id)?
                )));
            }
            expected.extend([&record]);
            audit.record(&record, &row, navigation.ids.len()).await?;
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
                   OR h.body_bytes IS NOT length(r.body))",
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
        // Check physical ownership as well as the canonical memberships below.
        let mut rows = snapshot
            .query(
                "SELECT EXISTS(SELECT 1 FROM nav_tree_rows r
               LEFT JOIN nav_trees t ON t.kind=r.kind AND t.id=r.tree
               LEFT JOIN sections s ON s.id=r.block
               WHERE t.record IS NULL OR t.record IS NOT s.record)
             OR EXISTS(SELECT 1 FROM nav_trees t WHERE NOT EXISTS(
               SELECT 1 FROM nav_tree_rows r WHERE r.kind=t.kind AND r.tree=t.id))",
                (),
            )
            .await?;
        if rows.next().await?.unwrap().get::<i64>(0)? != 0 {
            return Err(Error::Invalid("tree membership coverage mismatch".into()));
        }
        drop(rows);
        audit.finish(&snapshot, &expected).await?;
        navigation.check(&snapshot).await?;
        check_catalog(&snapshot).await?;
        sync::check_inventory(&snapshot).await?;
        check_pos(&snapshot).await?;
        // The resident handle may predate this snapshot. Bind both readers
        // to the audited generation without refreshing any resident caches.
        let mut rows = snapshot
            .query(
                "SELECT value FROM projections WHERE key='structure' AND typeof(value)='blob'",
                (),
            )
            .await?;
        let mut view = Self::empty(self.database.clone(), self.db.clone(), self.schema_version);
        view.structure_stamp = rows
            .next()
            .await?
            .ok_or_else(|| mismatch("structure"))?
            .get(0)?;
        drop(rows);
        view.check_pos_evidence().await?;
        view.check_fallback_coverage().await?;
        if !lexical_coverage(&snapshot).await? {
            return Err(mismatch("lexical posting"));
        }
        for (name, check) in LEXICAL_CHECKS {
            snapshot
                .execute(check, ())
                .await
                .map_err(|e| Error::Invalid(format!("{name} index integrity: {e}")))?;
        }
        snapshot.rollback().await?;
        Ok(())
    }
}

pub(super) async fn lexical_valid(db: &Connection) -> Result<bool> {
    if !lexical_coverage(db).await? {
        return Ok(false);
    }
    // FTS5 compares content, positions and per-column token counts.
    // Only a reported index mismatch authorizes reconstruction. Propagate
    // I/O, locking and other faults to the publication owner for rollback.
    for (_, check) in LEXICAL_CHECKS {
        match db.execute(check, ()).await {
            Ok(_) => {}
            Err(libsql::Error::SqliteFailure(code, _))
                if code & 255 == libsql::ffi::SQLITE_CORRUPT =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(true)
}

const LEXICAL_CHECKS: [(&str, &str); 2] = [
    (
        "exact",
        "INSERT INTO fts(fts,rank) VALUES('integrity-check',1)",
    ),
    (
        "stem",
        "INSERT INTO stem(stem,rank) VALUES('integrity-check',1)",
    ),
];

// FTS5 shadow tables must not have persistent triggers. Check retained rows
// once under the publication lock before extending an otherwise valid base.
// Equal counts alone miss a substituted row or a changed stem document.
async fn lexical_coverage(db: &Connection) -> Result<bool> {
    let mut rows = db
        .query(
            "SELECT (SELECT count(*) FROM fts_docsize)=(SELECT count(*) FROM sections)
            AND (SELECT count(*) FROM stem_content)=(SELECT count(*) FROM sections)
            AND NOT EXISTS(
                SELECT 1 FROM sections s
                LEFT JOIN fts_docsize f ON f.id=s.id
                LEFT JOIN stem_content t ON t.id=s.id
                WHERE f.id IS NULL OR t.c0 IS NOT (s.heading || char(10) || s.body)
            )",
            (),
        )
        .await?;
    Ok(rows.next().await?.unwrap().get::<i64>(0)? != 0)
}

#[derive(Default)]
struct Navigation {
    ids: HashSet<String>,
    by_path: HashMap<String, Vec<String>>,
    basenames: HashSet<(String, String)>,
    links: Vec<(String, Vec<String>, HashSet<String>)>,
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
        Ok(())
    }
}

// Merge ordered scans against the immutable originals. Only the dictionary
// and the current record's paths need to survive between blocks.
struct Audit {
    validity: Validity,
    blocks: libsql::Rows,
    sections: libsql::Rows,
    words: libsql::Rows,
    flags: libsql::Rows,
    members: libsql::Rows,
    surfaces: HashMap<String, (usize, usize)>,
    next_tree: i64,
}

fn mismatch(index: &str) -> Error {
    Error::Invalid(format!("{index} coverage mismatch"))
}

impl Audit {
    async fn open(db: &Connection) -> Result<Self> {
        let mut rows = db
            .query("SELECT value FROM projections WHERE key='validity'", ())
            .await?;
        let validity = match rows.next().await? {
            Some(row) => serde_json::from_slice(&row.get::<Vec<u8>>(0)?)
                .map_err(|_| mismatch("lifecycle"))?,
            None => Validity::default(),
        };
        Ok(Self {
            validity,
            blocks:db.query("SELECT s.id,s.record,s.start,s.end,s.heading,s.body,s.parts,b.ordinal,b.heading,b.path,d.sz
                FROM sections s JOIN nav_blocks b ON b.id=s.id AND b.record=s.record AND b.start=s.start AND b.end=s.end
                JOIN fts_docsize d ON d.id=s.id ORDER BY s.record,s.start,s.id",()).await?,
            sections:db.query("SELECT id,record,ordinal,data,own_nonempty FROM nav_sections ORDER BY record,ordinal",()).await?,
            words:db.query("SELECT w.block,n.surface FROM nav_block_words w LEFT JOIN nav_lexemes n ON n.id=w.word
                LEFT JOIN sections s ON s.id=w.block ORDER BY s.record,s.start,s.id",()).await?,
            flags:db.query("SELECT w.section,n.surface,w.flags FROM nav_section_words w LEFT JOIN nav_lexemes n ON n.id=w.word
                LEFT JOIN nav_sections s ON s.id=w.section ORDER BY s.record,s.ordinal",()).await?,
            members:db.query("SELECT r.block,r.kind,o.id FROM nav_tree_rows r
                LEFT JOIN tree_order o ON o.kind=r.kind AND o.physical=r.tree
                LEFT JOIN sections s ON s.id=r.block ORDER BY s.record,s.start,s.id",()).await?,
            surfaces:HashMap::new(),next_tree:0,
        })
    }

    async fn record(&mut self, r: &Record, row: &libsql::Row, ordinal: usize) -> Result<()> {
        let eligible = self.validity.eligible(r, "");
        let trees = eligible && r.body_nonblank();
        let mut header = r.clone();
        header.body.clear();
        if row.get::<Option<Vec<u8>>>(5)? != Some(serde_json::to_vec(&header)?)
            || row.get::<i64>(6)? != i64::from(r.body_nonblank())
            || row.get::<Option<i64>>(7)? != Some(ordinal as i64)
            || row.get::<i64>(8)? != i64::from(eligible) + 2 * i64::from(trees)
            || row.get::<String>(9)? != r.stale_after.as_deref().unwrap_or("")
        {
            return Err(mismatch("record header or eligibility"));
        }
        let sections = sections::parse_sections(&r.body);
        let mut paths = HashMap::new();
        if trees {
            for s in &sections {
                if !s.span.is_empty() && !paths.contains_key(&s.path[..]) {
                    paths.insert(&s.path[..], self.next_tree);
                    self.next_tree += 1;
                }
            }
        }
        let mut count = 0;
        let mut length = 0;
        for s in &sections {
            self.section(r, s).await?;
            for span in sections::block_spans(&r.body, s.span.clone(), 1400) {
                let b = self.blocks.next().await?.ok_or_else(|| mismatch("block"))?;
                let id = b.get::<i64>(0)?;
                let text = &r.body[span.clone()];
                let heading = if span.start == s.span.start {
                    s.heading.as_str()
                } else {
                    ""
                };
                if b.get::<String>(1)? != r.id
                    || b.get::<i64>(2)? != span.start as i64
                    || b.get::<i64>(3)? != span.end as i64
                    || b.get::<String>(4)? != heading
                    || b.get::<String>(5)? != text
                    || b.get::<String>(6)? != sections::pieces(text)
                    || b.get::<i64>(7)? != s.ordinal as i64
                    || b.get::<String>(8)? != s.heading
                    || b.get::<Vec<u8>>(9)? != serde_json::to_vec(&s.path)?
                {
                    return Err(mismatch("block metadata"));
                }
                count += 1;
                length += column_lengths(&b.get::<Vec<u8>>(10)?)?;
                let mut words = HashSet::new();
                for word in query::surface(&format!("{} {}", s.heading, text)) {
                    if words.insert(word.clone()) {
                        let next = self.surfaces.len();
                        self.surfaces.entry(word).or_insert((next, 0)).1 += 1;
                    }
                }
                while !words.is_empty() {
                    let w = self
                        .words
                        .next()
                        .await?
                        .ok_or_else(|| mismatch("block posting"))?;
                    if w.get::<i64>(0)? != id || !words.remove(&w.get::<String>(1)?) {
                        return Err(mismatch("block posting"));
                    }
                }
                let mut members = HashSet::new();
                for depth in 0..=s.path.len() {
                    if let Some(&tree) = paths.get(&s.path[..depth]) {
                        members.insert((1i64, tree));
                        if depth + 1 >= s.path.len() {
                            members.insert((0, tree));
                        }
                    }
                }
                while !members.is_empty() {
                    let m = self
                        .members
                        .next()
                        .await?
                        .ok_or_else(|| mismatch("tree membership"))?;
                    if m.get::<i64>(0)? != id || !members.remove(&(m.get(1)?, m.get(2)?)) {
                        return Err(mismatch("tree membership"));
                    }
                }
            }
        }
        if row.get::<Option<i64>>(10)? != Some(count) || row.get::<i64>(11)? != length as i64 {
            return Err(mismatch("record totals"));
        }
        Ok(())
    }

    async fn section(&mut self, r: &Record, s: &Section) -> Result<()> {
        let row = self
            .sections
            .next()
            .await?
            .ok_or_else(|| mismatch("section"))?;
        let id = row.get::<i64>(0)?;
        let mut tokens = SectionTokens::new(r, s);
        if row.get::<String>(1)? != r.id
            || row.get::<i64>(2)? != s.ordinal as i64
            || row.get::<Vec<u8>>(3)? != serde_json::to_vec(s)?
            || row.get::<i64>(4)? != i64::from(tokens.own_nonempty)
        {
            return Err(mismatch("section metadata"));
        }
        while !tokens.own.is_empty() || !tokens.extra.is_empty() {
            let w = self
                .flags
                .next()
                .await?
                .ok_or_else(|| mismatch("section posting"))?;
            let word = w.get::<String>(1)?;
            let flags =
                i64::from(tokens.own.remove(&word)) + 2 * i64::from(tokens.extra.remove(&word));
            if w.get::<i64>(0)? != id || flags == 0 || w.get::<i64>(2)? != flags {
                return Err(mismatch("section posting"));
            }
        }
        Ok(())
    }

    async fn finish(mut self, db: &Connection, expected: &Validity) -> Result<()> {
        for mut rows in [
            self.blocks,
            self.sections,
            self.words,
            self.flags,
            self.members,
        ] {
            if rows.next().await?.is_some() {
                return Err(mismatch("extra navigation row"));
            }
        }
        let mut rows = db
            .query(
                "SELECT EXISTS(SELECT 1 FROM tombstones),
           (SELECT count(*) FROM sections)!=(SELECT count(*) FROM nav_blocks),
           EXISTS(SELECT 1 FROM projections WHERE key='validity'),EXISTS(SELECT 1 FROM records)",
                (),
            )
            .await?;
        let row = rows.next().await?.unwrap();
        if row.get::<i64>(1)? != 0 {
            return Err(mismatch("navigation block"));
        }
        if !self
            .validity
            .consistent_with(expected, row.get::<i64>(0)? != 0)
            || row.get::<i64>(2)? < row.get::<i64>(3)?
        {
            return Err(mismatch("lifecycle"));
        }
        let mut rows=db.query("SELECT n.surface,n.norm,s.ord,s.df FROM nav_lexemes n LEFT JOIN nav_surface s ON s.word=n.id",()).await?;
        while let Some(row) = rows.next().await? {
            let word = row.get::<String>(0)?;
            let actual = match row.get::<Option<i64>>(2)? {
                Some(ord) => Some((ord as usize, row.get::<i64>(3)? as usize)),
                None => None,
            };
            if row.get::<String>(1)? != query::norm(&word) || self.surfaces.remove(&word) != actual
            {
                return Err(mismatch("surface dictionary"));
            }
        }
        if !self.surfaces.is_empty() {
            return Err(mismatch("surface dictionary"));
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
