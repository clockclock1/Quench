//! Tokio ↔ GPUI bridge.
//!
//! The agent kernel must never block the GPUI render thread, so every [`quench_core`] runtime
//! lives on its own named OS thread with a multi-thread Tokio scheduler. This module owns that
//! thread, keeps the kernel alive and exposes a non-blocking command sender plus an event
//! receiver that the UI drains with `cx.spawn(...)`.
//!
//! Nothing here touches the filesystem, the shell or the network directly: every effect goes
//! through [`quench_core::UserCommand`] / [`quench_core::AgentEvent`].

use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use quench_core::{AgentConfig, AgentEvent, AgentRuntime, UserCommand};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

/// Name of the background OS thread that owns the agent Tokio runtime.
pub const RUNTIME_THREAD_NAME: &str = "quench-tokio-runtime";

/// The two halves the GUI thread needs to talk to the kernel.
type KernelLink = (UnboundedSender<UserCommand>, UnboundedReceiver<AgentEvent>);

/// Startup signal sent from the background thread back to the GUI thread.
enum Startup {
    /// The kernel is running and these are its channels.
    Ready(Box<KernelLink>),
    /// The runtime could not be created (missing API key, bad config, ...).
    Failed(String),
}

/// A GPUI-facing handle to the agent kernel running on a dedicated Tokio thread.
pub struct TokioAgentBridge {
    /// Non-blocking sender into the agent runtime.
    cmd_tx: UnboundedSender<UserCommand>,
    /// Background OS thread; joined from [`TokioAgentBridge::shutdown`] and `Drop`.
    thread: Option<JoinHandle<()>>,
    /// Graceful-stop signal for the background thread.
    stop_tx: Option<oneshot::Sender<()>>,
}

impl TokioAgentBridge {
    /// Starts the background Tokio runtime and the agent kernel inside it.
    ///
    /// Returns the bridge together with the event receiver the UI should consume. The call
    /// blocks only until the background thread reports itself ready, never for the duration of
    /// a turn.
    pub fn start(config: AgentConfig) -> anyhow::Result<(Self, UnboundedReceiver<AgentEvent>)> {
        let (startup_tx, startup_rx) = mpsc::channel::<Startup>();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();

        let thread = thread::Builder::new()
            .name(RUNTIME_THREAD_NAME.to_string())
            .spawn(move || run_background_thread(config, startup_tx, stop_rx))
            .map_err(|error| anyhow::anyhow!("failed to spawn {RUNTIME_THREAD_NAME}: {error}"))?;

        match startup_rx.recv() {
            Ok(Startup::Ready(link)) => {
                let (cmd_tx, event_rx) = *link;
                Ok((
                    Self {
                        cmd_tx,
                        thread: Some(thread),
                        stop_tx: Some(stop_tx),
                    },
                    event_rx,
                ))
            }
            Ok(Startup::Failed(message)) => {
                let _ = thread.join();
                anyhow::bail!(message);
            }
            Err(error) => {
                let _ = thread.join();
                anyhow::bail!("agent thread exited before starting: {error}");
            }
        }
    }

    /// Sends a command to the agent without blocking; errors once the kernel is gone.
    pub fn send(&self, cmd: UserCommand) -> Result<(), String> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| "agent runtime is no longer running".to_string())
    }

    /// Asks the kernel to stop and joins the background thread.
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        let _ = self.cmd_tx.send(UserCommand::Shutdown);
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                tracing::warn!("the agent thread panicked during shutdown");
            }
        }
    }
}

impl Drop for TokioAgentBridge {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Body of the dedicated OS thread: build a Tokio runtime, spawn the kernel and hold it open.
fn run_background_thread(
    config: AgentConfig,
    startup_tx: mpsc::Sender<Startup>,
    stop_rx: oneshot::Receiver<()>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("quench-agent-worker")
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = startup_tx.send(Startup::Failed(format!(
                "failed to build the agent tokio runtime: {error}"
            )));
            return;
        }
    };

    runtime.block_on(async move {
        let handle = match AgentRuntime::spawn_handle(config) {
            Ok(handle) => handle,
            Err(error) => {
                let _ = startup_tx.send(Startup::Failed(format!(
                    "failed to start the agent runtime: {error}"
                )));
                return;
            }
        };
        // Split the handle so the GUI owns the event stream and the command sender; the loop task
        // keeps running inside this runtime until `Shutdown` or channel closure.
        let (cmd_tx, event_rx, runtime_task) = handle.into_parts();
        if startup_tx
            .send(Startup::Ready(Box::new((cmd_tx.clone(), event_rx))))
            .is_err()
        {
            // The GUI gave up before we were ready; stop the kernel instead of leaking it.
            let _ = cmd_tx.send(UserCommand::Shutdown);
            drop(cmd_tx);
            let _ = runtime_task.await;
            return;
        }
        // Keep the runtime alive until the GUI asks to stop: dropping the runtime would abort the
        // kernel task while the UI is still holding channels.
        let _ = stop_rx.await;
        let _ = cmd_tx.send(UserCommand::Shutdown);
        drop(cmd_tx);
        let _ = runtime_task.await;
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use super::*;
    use quench_core::AgentState;

    /// A bridge configured for a throwaway workspace with no API key, so the kernel starts but
    /// every LLM request fails fast — enough to prove both channels work without any network.
    fn test_config() -> (tempfile::TempDir, AgentConfig) {
        let dir = tempfile::tempdir().expect("temp dir");
        let config = AgentConfig::new(dir.path())
            .with_api_key("")
            .with_model("test-model")
            .with_max_steps(3);
        (dir, config)
    }

    #[test]
    fn bridge_starts_on_a_named_thread_and_round_trips_events() {
        let (_dir, config) = test_config();
        let (bridge, mut event_rx) = TokioAgentBridge::start(config).expect("bridge starts");

        // Sending must not block the calling (GUI) thread; use a bounded budget to prove it.
        let started = Instant::now();
        bridge
            .send(UserCommand::SendMessage {
                content: "hello".to_string(),
            })
            .expect("command channel is open");
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "send must not block the UI thread (took {:?})",
            started.elapsed()
        );

        // The kernel reports Thinking, fails fast without an API key, and returns to Idle.
        let thinking = wait_for(&mut event_rx, Duration::from_secs(5), |event| {
            matches!(
                event,
                AgentEvent::StateChanged {
                    state: AgentState::Thinking
                }
            )
        });
        assert!(matches!(
            thinking,
            AgentEvent::StateChanged {
                state: AgentState::Thinking
            }
        ));

        let error = wait_for(&mut event_rx, Duration::from_secs(10), |event| {
            matches!(
                event,
                AgentEvent::Error { .. } | AgentEvent::TurnCompleted { .. }
            )
        });
        assert!(
            matches!(error, AgentEvent::Error { .. }),
            "a kernel without an API key must report an error, got {error:?}"
        );

        let idle = wait_for(&mut event_rx, Duration::from_secs(5), |event| {
            matches!(
                event,
                AgentEvent::StateChanged {
                    state: AgentState::Idle
                }
            )
        });
        assert!(matches!(
            idle,
            AgentEvent::StateChanged {
                state: AgentState::Idle
            }
        ));

        bridge.shutdown();
    }

    #[test]
    fn drop_stops_the_background_thread_without_leaking_it() {
        let (_dir, config) = test_config();
        let (bridge, mut event_rx) = TokioAgentBridge::start(config).expect("bridge starts");

        // Confirm the runtime loop is actively consuming commands before dropping.
        bridge
            .send(UserCommand::SendMessage {
                content: String::new(),
            })
            .expect("command channel is open");
        wait_for(&mut event_rx, Duration::from_secs(5), |event| {
            matches!(event, AgentEvent::Error { .. })
        });

        let exited = Arc::new(AtomicBool::new(false));
        let flag = exited.clone();
        let watcher = std::thread::spawn(move || {
            // Draining until the channel closes proves the kernel task really ended.
            while event_rx.blocking_recv().is_some() {}
            flag.store(true, Ordering::SeqCst);
        });

        drop(bridge);

        let deadline = Instant::now() + Duration::from_secs(10);
        while !exited.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            exited.load(Ordering::SeqCst),
            "dropping the bridge must close the event stream and stop the kernel"
        );
        watcher.join().expect("watcher thread");
    }

    #[test]
    fn send_after_shutdown_reports_the_dead_kernel() {
        let (_dir, config) = test_config();
        let (bridge, _event_rx) = TokioAgentBridge::start(config).expect("bridge starts");
        let cmd_tx = bridge.cmd_tx.clone();
        bridge.shutdown();
        assert!(
            cmd_tx.send(UserCommand::CancelCurrentTurn).is_err(),
            "the command channel must be closed after shutdown"
        );
    }

    /// Reads events until `stop` matches or the timeout expires.
    fn wait_for(
        event_rx: &mut UnboundedReceiver<AgentEvent>,
        timeout: Duration,
        mut stop: impl FnMut(&AgentEvent) -> bool,
    ) -> AgentEvent {
        let deadline = Instant::now() + timeout;
        loop {
            match event_rx.try_recv() {
                Ok(event) => {
                    if stop(&event) {
                        return event;
                    }
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for the expected kernel event"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    panic!("kernel event stream closed before the expected event");
                }
            }
        }
    }
}
