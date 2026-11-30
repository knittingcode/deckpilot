//! Terminal sessions in the app (protocol 23, `docs/terminal.md`).
//!
//! The agent owns every session; the app only shows them. One connection
//! of the app's (the *viewer*) carries what the Terminals page does: it
//! attaches to the sessions on screen, so the agent sends their output on
//! it, and it sends what the user types, so typing does not open a
//! connection per key. Output reaches the main window as the
//! `agent-terminal` event; when the viewer's connection ends (the agent
//! stopped or restarted), `agent-terminal-closed` tells the page to attach
//! again, and the next command connects anew.
//!
//! A secret typed into the secure field arrives here as
//! [`SecureText`] (zeroized when dropped) and goes to the agent; it is
//! never logged or kept by the app's process.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Runtime, State};
use tokio::sync::{Mutex, oneshot};

use deckpilot_ipc::terminal::{
    SecureText, TerminalProgram, TerminalSession, TerminalSize, TerminalStart,
};
use deckpilot_ipc::{
    AgentClient, Capability, ClientError, ClientKind, Request, RequestWriter, Response,
    ServerMessage,
};

use super::agent::unexpected;
use crate::error::{CommandError, CommandResult};
use crate::state::AppState;

/// Output and exits of the sessions the Terminals page attached to.
pub const TERMINAL_EVENT: &str = "agent-terminal";
/// The viewer's connection ended: the page attaches again.
pub const TERMINAL_CLOSED_EVENT: &str = "agent-terminal-closed";

/// How long a terminal request may wait for the agent's answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Response, ClientError>>>>>;

/// The viewer's connection, once one is open.
#[derive(Debug, Default)]
pub struct TerminalViewer {
    inner: Mutex<Option<Viewer>>,
}

#[derive(Debug)]
struct Viewer {
    writer: RequestWriter,
    pending: Pending,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

fn agent_error(error: ClientError) -> CommandError {
    match error {
        ClientError::NotRunning => CommandError::invalid(
            "terminalAgentNotRunning",
            "start the DeckPilot agent to use terminals",
        ),
        ClientError::Unsupported { agent, .. } => CommandError::invalid_with(
            "terminalAgentTooOld",
            format!("terminal sessions are not supported by the running agent ({agent})"),
            [("agent", agent.into())],
        ),
        other => other.into(),
    }
}

impl TerminalViewer {
    async fn connect<R: Runtime>(app: &AppHandle<R>, state: &AppState) -> CommandResult<Viewer> {
        let client = AgentClient::connect(&state.paths, ClientKind::Desktop)
            .await
            .map_err(agent_error)?;
        if !client.capabilities().contains(&Capability::Terminal) {
            return Err(CommandError::invalid_with(
                "terminalAgentTooOld",
                format!(
                    "terminal sessions are not supported by the running agent ({})",
                    client.agent_version()
                ),
                [("agent", client.agent_version().to_owned().into())],
            ));
        }
        let (writer, mut messages) = client.split();
        let pending: Pending = Arc::default();
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let pending = pending.clone();
            let closed = closed.clone();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(message) = messages.recv().await {
                    match message {
                        Ok(ServerMessage::Response { id, response }) => {
                            if let Some(reply) = pending.lock().await.remove(&id) {
                                let _ = reply.send(Ok(response));
                            }
                        }
                        Ok(ServerMessage::Error {
                            id: Some(id),
                            error,
                        }) => {
                            if let Some(reply) = pending.lock().await.remove(&id) {
                                let _ = reply.send(Err(ClientError::Agent(error)));
                            }
                        }
                        Ok(ServerMessage::Terminal { message }) => {
                            let _ = app.emit_to(crate::windows::MAIN, TERMINAL_EVENT, message);
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                closed.store(true, std::sync::atomic::Ordering::SeqCst);
                for (_, reply) in pending.lock().await.drain() {
                    let _ = reply.send(Err(ClientError::Closed));
                }
                let _ = app.emit_to(crate::windows::MAIN, TERMINAL_CLOSED_EVENT, ());
            });
        }
        Ok(Viewer {
            writer,
            pending,
            closed,
        })
    }

    /// Sends `request` on the viewer's connection (opened when there is
    /// none or it ended) and waits for its answer.
    async fn call<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        state: &AppState,
        request: Request,
    ) -> CommandResult<Response> {
        let (id, answer, pending) = {
            let mut inner = self.inner.lock().await;
            if inner
                .as_ref()
                .is_none_or(|v| v.closed.load(std::sync::atomic::Ordering::SeqCst))
            {
                *inner = Some(Self::connect(app, state).await?);
            }
            let viewer = inner.as_mut().expect("connected above");
            let (reply, answer) = oneshot::channel();
            // The map stays locked while the request is sent, so its answer
            // cannot reach the reader before the reader knows where it goes
            // (the id is known only once sent). The reader waits for the
            // lock meanwhile; that cannot deadlock, as the agent reads a
            // request without waiting for its answer to be read.
            let mut pending = viewer.pending.lock().await;
            let id = viewer.writer.send(request).await.map_err(agent_error)?;
            pending.insert(id, reply);
            (id, answer, viewer.pending.clone())
        };
        match tokio::time::timeout(ANSWER_TIMEOUT, answer).await {
            Ok(Ok(result)) => result.map_err(agent_error),
            Ok(Err(_)) => Err(agent_error(ClientError::Closed)),
            Err(_) => {
                // A late answer has nowhere to go.
                pending.lock().await.remove(&id);
                Err(CommandError::invalid(
                    "terminalAgentTimeout",
                    "the agent did not answer in time",
                ))
            }
        }
    }
}

async fn ok<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppState,
    viewer: &TerminalViewer,
    request: Request,
) -> CommandResult<()> {
    match viewer.call(app, state, request).await? {
        Response::Ok => Ok(()),
        other => Err(unexpected(&other)),
    }
}

/// Every session the agent keeps, oldest first.
#[tauri::command]
pub async fn terminal_list<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
) -> CommandResult<Vec<TerminalSession>> {
    match viewer.call(&app, &state, Request::ListTerminals).await? {
        Response::TerminalSessions { sessions } => Ok(sessions),
        other => Err(unexpected(&other)),
    }
}

/// Starts a session the user described in the app.
#[tauri::command]
pub async fn terminal_start<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    start: TerminalStart,
) -> CommandResult<TerminalSession> {
    let request = Request::StartTerminal {
        start: Box::new(start),
    };
    match viewer.call(&app, &state, request).await? {
        Response::TerminalSession { session } => Ok(*session),
        other => Err(unexpected(&other)),
    }
}

/// Which file a program is and whether sessions may run it, so the page can
/// offer to allow exactly that file.
#[tauri::command]
pub async fn terminal_resolve_program<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    program: String,
) -> CommandResult<TerminalProgram> {
    match viewer
        .call(&app, &state, Request::ResolveTerminalProgram { program })
        .await?
    {
        Response::TerminalProgram { program } => Ok(program),
        other => Err(unexpected(&other)),
    }
}

/// What `terminal_attach` answers: the session and the offsets of the
/// output that follows as `agent-terminal` events.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attached {
    session: TerminalSession,
    start: u64,
    end: u64,
}

/// The session's output follows as `agent-terminal` events, from what it
/// kept on.
#[tauri::command]
pub async fn terminal_attach<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    session: u64,
) -> CommandResult<Attached> {
    match viewer
        .call(&app, &state, Request::AttachTerminal { session })
        .await?
    {
        Response::TerminalAttached {
            session,
            start,
            end,
        } => Ok(Attached {
            session: *session,
            start,
            end,
        }),
        other => Err(unexpected(&other)),
    }
}

/// The page hides the session: its output stops coming. The program runs on.
#[tauri::command]
pub async fn terminal_detach<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    session: u64,
) -> CommandResult<()> {
    ok(&app, &state, &viewer, Request::DetachTerminal { session }).await
}

#[tauri::command]
pub async fn terminal_input<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    session: u64,
    data: String,
) -> CommandResult<()> {
    ok(
        &app,
        &state,
        &viewer,
        Request::TerminalInput { session, data },
    )
    .await
}

/// A secret from the secure field: never logged, zeroized here when sent.
#[tauri::command]
pub async fn terminal_secure_input<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    session: u64,
    data: SecureText,
) -> CommandResult<()> {
    ok(
        &app,
        &state,
        &viewer,
        Request::TerminalSecureInput { session, data },
    )
    .await
}

#[tauri::command]
pub async fn terminal_resize<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    session: u64,
    size: TerminalSize,
) -> CommandResult<()> {
    ok(
        &app,
        &state,
        &viewer,
        Request::ResizeTerminal { session, size },
    )
    .await
}

/// Ctrl+C.
#[tauri::command]
pub async fn terminal_interrupt<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    session: u64,
) -> CommandResult<()> {
    ok(
        &app,
        &state,
        &viewer,
        Request::InterruptTerminal { session },
    )
    .await
}

/// Stops the program and what it started.
#[tauri::command]
pub async fn terminal_terminate<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    session: u64,
) -> CommandResult<()> {
    ok(
        &app,
        &state,
        &viewer,
        Request::TerminateTerminal { session },
    )
    .await
}

/// Forgets an ended session and its output.
#[tauri::command]
pub async fn terminal_close<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    viewer: State<'_, TerminalViewer>,
    session: u64,
) -> CommandResult<()> {
    ok(&app, &state, &viewer, Request::CloseTerminal { session }).await
}
