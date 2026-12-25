//! Read-only replica source requests and final-delta validation.
use super::*;
pub(super) struct ReplicaSource<'a> {
    pub peer: &'a Peer,
    pub remote: &'a str,
    pub run: &'a str,
    pub round: u8,
    pub nul_ids: bool,
    pub delta: bool,
    pub job: Arc<SignedRun>,
    pub stream: source::Stream,
    pub cutoff: u64,
    pub floor: u64,
    pub progress: Progress,
    pub delta_started: bool,
    pub revision: Option<u64>,
}
// A legacy SQLite reader may truncate an ID at the first NUL. Never
// advertise even a tombstone to a receiver without length-aware reads.
fn compatible_ids<'a>(nul_ids: bool, mut ids: impl Iterator<Item = &'a str>) -> Result<()> {
    if !nul_ids && ids.any(|id| id.contains('\0')) {
        return Err(
            Kind::Version.error("legacy record IDs require a newer Linn on the receiving peer")
        );
    }
    Ok(())
}

#[test]
fn require_length_aware_receiver_only_for_legacy_ids() {
    let old: Frame = serde_json::from_str(
        r#"{"type":"replica","body":{"run":"r","round":1,"context":0,"delta":false}}"#,
    )
    .unwrap();
    let Frame::Replica { nul_ids, .. } = old else {
        panic!()
    };
    assert!(!nul_ids);
    assert!(compatible_ids(nul_ids, ["a", "b"].into_iter()).is_ok());
    for id in ["a\0b", "\0"] {
        let error = compatible_ids(nul_ids, ["a", id].into_iter()).unwrap_err();
        assert_eq!(Kind::of(&error), Kind::Version);
        assert!(compatible_ids(true, [id].into_iter()).is_ok());
    }
}

impl ReplicaSource<'_> {
    pub async fn serve(&mut self, send: &mut SendStream, recv: &mut RecvStream) -> Result<()> {
        loop {
            let frame = wire::receive_request(recv).await?;
            {
                let runs = self.peer.runs.lock().unwrap();
                let entry = runs
                    .get(self.run)
                    .ok_or_else(|| Kind::Authentication.error("mesh peer: unknown manual run"))?;
                if !entry.serves_round(self.remote, self.round) {
                    return Err(Kind::Authentication
                        .error("mesh peer: replica request is outside the active job phase"));
                }
            }
            let source = self
                .peer
                .runs
                .lock()
                .unwrap()
                .get(self.run)
                .and_then(|entry| entry.coordinated.clone());
            match frame {
                Frame::DeltaInventory { tombstones, after } if self.round == 2 => {
                    if self
                        .delta_inventory(send, source, tombstones, after)
                        .await?
                    {
                        return Ok(());
                    }
                }
                Frame::Request(Request::Inventory {
                    tombstones,
                    after,
                    resume,
                }) => self.inventory(send, tombstones, after, resume).await?,
                Frame::Request(Request::Get { id }) => self.get(send, id).await?,
                Frame::Request(Request::Finish) => return self.finish(send, source).await,
                _ => return Err(protocol("replica request expected")),
            }
        }
    }
    async fn delta_inventory(
        &mut self,
        send: &mut SendStream,
        source: Option<Arc<coordinated::Node>>,
        tombstones: bool,
        after: Option<String>,
    ) -> Result<bool> {
        if !self.delta || self.stream.fallback {
            return Err(protocol("delta cannot replay a fallback source"));
        }
        let current = source.as_ref().and_then(|node| node.delta_revision());
        if !self.delta_started {
            self.revision = current;
        }
        self.delta_started = true;
        let response = match source
            .as_ref()
            .filter(|_| current.is_some() && current == self.revision)
            .and_then(|node| node.delta_page(self.remote, tombstones, after.as_deref()))
        {
            Some((entries, done)) => {
                let Value::Inventory(page) = self
                    .peer
                    .store
                    .step(Step::Sizes {
                        peer: self.remote.into(),
                        entries,
                    })
                    .await?
                else {
                    return Err(protocol("sized delta inventory expected"));
                };
                compatible_ids(
                    self.nul_ids,
                    page.entries.iter().map(|e| e.entry.id.as_str()),
                )?;
                Frame::DeltaEntries {
                    entries: page.entries,
                    done,
                }
            }
            None => {
                self.stream.fallback()?;
                Frame::DeltaUnavailable
            }
        };
        let unavailable = matches!(response, Frame::DeltaUnavailable);
        wire::send_progress(send, response, &self.progress).await?;
        if unavailable {
            return Ok(true);
        }
        Ok(false)
    }
    async fn inventory(
        &mut self,
        send: &mut SendStream,
        tombstones: bool,
        after: Option<String>,
        resume: Option<[u8; 16]>,
    ) -> Result<()> {
        if self.delta {
            return Err(protocol(
                "delta source cannot switch to full inventories on the same stream",
            ));
        }
        let Value::Inventory(page) = self
            .peer
            .store
            .step(Step::Inventory {
                resume: resume.filter(|_| !tombstones && after.is_none() && self.round == 1),
                floor: self.floor,
                peer: self.remote.into(),
                tombstones,
                after,
                cutoff: self.cutoff,
            })
            .await?
        else {
            return Err(protocol("sized inventory expected"));
        };
        compatible_ids(
            self.nul_ids,
            page.entries.iter().map(|e| e.entry.id.as_str()),
        )?;
        self.floor = page.floor;
        wire::send_progress(send, Frame::InventoryPage(page), &self.progress).await?;
        Ok(())
    }
    async fn get(&self, send: &mut SendStream, id: String) -> Result<()> {
        compatible_ids(self.nul_ids, std::iter::once(id.as_str()))?;
        let scope = self.stream.scope.clone();
        #[cfg(test)]
        wire::metrics::source_read(&self.peer.local);
        match self
            .peer
            .store
            .step(Step::Get {
                peer: self.remote.into(),
                job: self.job.clone(),
                scope: scope.clone(),
                id,
            })
            .await?
        {
            Value::Body(body) => {
                wire::send_body(
                    send,
                    body,
                    &self.peer.store,
                    self.remote,
                    &self.job,
                    &self.progress,
                    &scope,
                )
                .await?;
                if let Some(entry) = self.peer.runs.lock().unwrap().get_mut(self.run) {
                    entry.report.sent += 1;
                }
            }
            Value::Item(None) => {
                wire::send_progress(
                    send,
                    Frame::Response(Response::Item { item: None }),
                    &self.progress,
                )
                .await?
            }
            _ => return Err(protocol("source item expected")),
        }
        Ok(())
    }
    async fn finish(
        &mut self,
        send: &mut SendStream,
        source: Option<Arc<coordinated::Node>>,
    ) -> Result<()> {
        if self.delta_started {
            self.stream.fallback()?;
            if !source.as_ref().is_some_and(|node| {
                node.delta_eligible(self.remote)
                    && self.revision.is_some()
                    && node.delta_revision() == self.revision
            }) {
                wire::send_progress(send, Frame::DeltaUnavailable, &self.progress).await?;
                return Ok(());
            }
        }
        self.peer
            .store
            .step(Step::Finish(Some(self.remote.into())))
            .await?;
        wire::send_progress(send, Frame::Response(Response::Done), &self.progress).await?;
        Ok(())
    }
}
