//! End-to-end telemetry of two simultaneous persistent workers; no real provider.
use super::*;
use crate::error::LlmError;
use crate::llm::{LlmRequest, LlmStreamEvent};
use crate::progress::{ProgressTarget, TARGET};
use crate::session::FileSessionStore;
use std::{future::Future, pin::Pin};
use tokio::sync::Semaphore;

struct TimedProvider(Arc<Semaphore>);
impl LlmProvider for TimedProvider {
    fn stream<'s, 'f>(
        &'s self,
        request: LlmRequest,
        cancel: CancellationToken,
        sink: mpsc::UnboundedSender<LlmStreamEvent>,
    ) -> Pin<Box<dyn Future<Output = Result<(), LlmError>> + Send + 'f>>
    where
        's: 'f,
        Self: 'f,
    {
        Box::pin(async move {
            let prompt = &request.messages.last().unwrap().content;
            let count = if prompt.contains("slow") {
                400
            } else if prompt.contains("followup") {
                800
            } else {
                1600
            };
            sink.send(LlmStreamEvent::ReasoningDelta(
                "private fixture reasoning".into(),
            ))
            .unwrap();
            tokio::select! { _=cancel.cancelled()=>return Err(LlmError::Cancelled), _=tokio::time::sleep(Duration::from_millis(350))=>{} }
            sink.send(LlmStreamEvent::ReasoningDelta("x".repeat(count)))
                .unwrap();
            tokio::select! {_=cancel.cancelled()=>return Err(LlmError::Cancelled), permit=self.0.acquire()=>permit.unwrap().forget()}
            sink.send(LlmStreamEvent::TextDelta("synthetic result".into()))
                .unwrap();
            sink.send(LlmStreamEvent::Done).unwrap();
            Ok(())
        })
    }
}

#[tokio::test]
async fn persistent_workers_report_separate_raw_stream_rates_and_followup_identities() {
    let ws = tempfile::tempdir().unwrap();
    let db = tempfile::tempdir().unwrap();
    let root = SessionId::generate();
    let store = Arc::new(FileSessionStore::open(db.path()).unwrap());
    let config = AgentConfig::new(ws.path()).with_model("fixture");
    let gates = Arc::new(Semaphore::new(0));
    let worker_gates = gates.clone();
    let manager =
        SessionOrchestrator::new(root, config, store).with_provider_factory(Arc::new(move |_| {
            Arc::new(TimedProvider(worker_gates.clone()))
        }));
    let (events, mut rx) = mpsc::unbounded_channel();
    let (slow, fast) = TARGET
        .scope(
            ProgressTarget {
                turn_id: 7,
                events: events.clone(),
                persistence: None,
            },
            async {
                let a = manager
                    .spawn_worker("builtin:worker".into(), "slow".into(), None, None)
                    .await
                    .unwrap();
                let b = manager
                    .spawn_worker("builtin:worker".into(), "fast".into(), None, None)
                    .await
                    .unwrap();
                (a, b)
            },
        )
        .await;
    let rates = tokio::time::timeout(Duration::from_secs(10), async {
        let mut rates = std::collections::HashMap::new();
        loop {
            if let AgentEvent::WorkUpdated { turn_id: 7, job } = rx.recv().await.unwrap()
                && let Some(rate) = job
                    .details
                    .generation
                    .and_then(|p| p.estimated_milli_tokens_per_sec)
            {
                rates.insert(job.worker.unwrap(), (job.id, rate));
                if rates.len() == 2 {
                    break rates;
                }
            }
        }
    })
    .await
    .expect("both independent worker stream meters publish");
    assert!(
        rates[&fast.session_id].1 > rates[&slow.session_id].1,
        "independent rates {rates:?}"
    );
    assert_ne!(rates[&fast.session_id].0, rates[&slow.session_id].0);
    manager.cancel_worker(&slow.session_id).await.unwrap();
    let cancel = CancellationToken::new();
    let first = manager
        .collect_result(&slow.session_id, Duration::from_secs(5), &cancel)
        .await
        .unwrap();
    assert_eq!(first.status, WorkerStatus::Cancelled);
    gates.add_permits(1);
    let second = manager
        .collect_result(&fast.session_id, Duration::from_secs(5), &cancel)
        .await
        .unwrap();
    assert_eq!(second.status, WorkerStatus::Idle);
    let follow = TARGET
        .scope(
            ProgressTarget {
                turn_id: 8,
                events: events.clone(),
                persistence: None,
            },
            manager.send_message(&fast.session_id, "followup".into()),
        )
        .await
        .unwrap();
    assert_eq!(follow.session_id, fast.session_id);
    let follow_job = tokio::time::timeout(Duration::from_secs(10), async {
        let mut settled = std::collections::HashSet::new();
        loop {
            if let AgentEvent::WorkUpdated { turn_id, job } = rx.recv().await.unwrap() {
                if turn_id == 7 && job.phase.settled() {
                    assert!(job.details.generation.is_none());
                    settled.insert(job.id.clone());
                }
                if turn_id == 8
                    && job
                        .details
                        .generation
                        .is_some_and(|p| p.estimated_milli_tokens_per_sec.is_some())
                {
                    assert_eq!(job.worker.as_ref(), Some(&fast.session_id));
                    assert_eq!(settled.len(), 2, "previous workers must settle first");
                    break job.id;
                }
            }
        }
    })
    .await
    .expect("followup emits only its new identity");
    assert_ne!(follow_job, rates[&fast.session_id].0);
    gates.add_permits(1);
    manager
        .collect_result(&fast.session_id, Duration::from_secs(5), &cancel)
        .await
        .unwrap();
    manager.shutdown_all().await;
}
