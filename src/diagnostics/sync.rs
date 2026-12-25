//! Request-scoped, fixed-label sync counters. Overlapping intervals are additive.
//! @ref LLP 0007#local-protocol-and-ownership
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
type Totals = BTreeMap<&'static str, (usize, Duration)>;
#[derive(Clone, Default)]
pub(crate) struct Timings(Arc<Mutex<Totals>>);
tokio::task_local! {static CURRENT:Timings;}

pub(crate) fn current() -> Option<Timings> {
    CURRENT.try_with(Clone::clone).ok()
}
pub(crate) async fn scope<T>(trace: Option<Timings>, future: impl Future<Output = T>) -> T {
    match trace {
        Some(trace) => CURRENT.scope(trace, future).await,
        None => future.await,
    }
}
pub(crate) struct Span(Timings, &'static str, Instant);
pub(crate) fn start(stage: &'static str) -> Option<Span> {
    current().map(|t| Span(t, stage, Instant::now()))
}
impl Drop for Span {
    fn drop(&mut self) {
        let elapsed = self.2.elapsed();
        let mut totals = self.0.0.lock().unwrap();
        let value = totals.entry(self.1).or_default();
        value.0 += 1;
        value.1 += elapsed;
    }
}
impl Timings {
    pub(crate) fn line(&self, elapsed: Duration) -> String {
        let stages: BTreeMap<_, _> = self
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|(name, (calls, time))| {
                (
                    *name,
                    serde_json::json!({"calls":calls,"ms":time.as_secs_f64()*1000.}),
                )
            })
            .collect();
        format!(
            "linn sync timing: {}",
            serde_json::json!({"elapsed_ms":elapsed.as_secs_f64()*1000.,"stages":stages})
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn writer_and_reader_spans_are_per_invocation_and_opt_in() {
        assert!(start("disabled").is_none());
        let trace = Timings::default();
        let other = Timings::default();
        let work = scope(Some(trace.clone()), async {
            let _span = start("pull");
            let task = tokio::spawn(scope(current(), async {
                for _ in 0..2 {
                    let _span = start("body");
                }
            }));
            task.await.unwrap();
        });
        tokio::join!(
            work,
            scope(Some(other.clone()), async {
                let _span = start("other");
            })
        );
        let line = trace.line(Duration::from_secs(1));
        let result: serde_json::Value =
            serde_json::from_str(line.strip_prefix("linn sync timing: ").unwrap()).unwrap();
        assert_eq!(result["elapsed_ms"], 1000.);
        assert_eq!(result["stages"]["body"]["calls"], 2);
        assert_eq!(result["stages"]["pull"]["calls"], 1);
        assert!(!line.contains("other"));
        assert!(!other.line(Duration::ZERO).contains("body"));
        assert!(current().is_none());
    }
}
