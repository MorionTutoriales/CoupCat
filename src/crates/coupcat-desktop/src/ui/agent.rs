// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! The agent mode's switch and instructions (#67), and the loop that runs the
//! server's tool calls against the open project.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use dioxus::prelude::*;
use serde_json::{Value, json};

use super::Ctx;
use crate::{editor, export, mcp, mcp_tools, project_file};

/// A running server and the calls it receives.
pub struct Live {
    server: mcp::Server,
    calls: Receiver<mcp::Call>,
    key: String,
}

/// The agent mode's state. Off until the person turns it on, every time.
#[derive(Clone, Copy)]
pub struct Agent {
    pub open: Signal<bool>,
    pub live: Signal<Option<Rc<Live>>>,
    pub folder: Signal<PathBuf>,
    pub error: Signal<Option<String>>,
    /// What the last copy button did: `(ok, message)`.
    pub notice: Signal<Option<(bool, String)>>,
}

pub fn use_agent() -> Agent {
    Agent {
        open: use_signal(|| false),
        live: use_signal(|| None),
        folder: use_signal(|| {
            saved()["folder"]
                .as_str()
                .map(PathBuf::from)
                .unwrap_or_else(default_folder)
        }),
        error: use_signal(|| None),
        notice: use_signal(|| None),
    }
}

fn default_folder() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("Videos")
}

fn settings_file() -> PathBuf {
    project_file::app_dir().join("agente.json")
}

fn saved() -> Value {
    std::fs::read(settings_file())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}))
}

fn save(key: &str, folder: &std::path::Path) -> std::io::Result<()> {
    let body = json!({ "key": key, "folder": folder.to_string_lossy() });
    std::fs::write(settings_file(), body.to_string())
}

fn new_key() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn turn_on(agent: Agent) {
    let (mut live, mut error) = (agent.live, agent.error);
    // The key is kept, so that an agent set up once stays set up.
    let key = saved()["key"]
        .as_str()
        .filter(|k| k.len() >= 32)
        .map(str::to_string)
        .unwrap_or_else(new_key);
    if let Err(e) = save(&key, &(agent.folder)()) {
        error.set(Some(format!("No se pudo guardar la clave: {e}")));
        return;
    }
    match mcp::start(mcp::PORT, key.clone()) {
        Ok((server, calls)) => {
            error.set(None);
            live.set(Some(Rc::new(Live { server, calls, key })));
        }
        Err(e) => error.set(Some(format!(
            "No se pudo abrir el puerto {}: {e}",
            mcp::PORT
        ))),
    }
}

/// Forget the key: agents set up with it stop getting in.
fn renew_key(agent: Agent) {
    let mut live = agent.live;
    let was_on = live.peek().is_some();
    live.set(None);
    crate::transcripts::cancel();
    let _ = save(&new_key(), &(agent.folder)());
    if was_on {
        turn_on(agent);
    }
}

/// Run one call on the project and show what it changed.
/// The export tools, which drive the interface's own export.
fn export_tool(c: &Ctx, name: &str, args: &Value) -> Result<Value, String> {
    if name == "export_status" {
        return Ok(json!({
            "running": *c.exporting.peek(),
            "percent": c.export_pct.peek().round(),
            "last_result": c.export_msg.peek().clone(),
        }));
    }
    let file = args["name"].as_str().ok_or("Falta el texto «name».")?;
    let path = mcp_tools::export_target(&c.agent.folder.peek(), file)?;
    let mut options = export::Options::of(&c.project.borrow());
    if let Some(r) = args["resolution"].as_u64() {
        options.short = editor::RESOLUTIONS
            .iter()
            .copied()
            .find(|v| u64::from(*v) == r)
            .ok_or("Resolución no admitida.")?;
    }
    if let Some(f) = args["fps"].as_u64() {
        let fps = editor::FRAME_RATES
            .iter()
            .find(|v| u64::from(**v) == f)
            .ok_or("Fotogramas no admitidos.")?;
        options.rate = (i64::from(*fps), 1);
    }
    options.quality = match args["quality"].as_str() {
        Some("low") => export::Quality::Low,
        Some("high") => export::Quality::High,
        _ => export::Quality::Medium,
    };
    let output = path.to_string_lossy().into_owned();
    super::export_dialog::begin(c, output.clone(), options, &[])?;
    Ok(json!({ "started": true, "path": output }))
}

fn run(c: &Ctx, call: mcp::Call) {
    if call.name == "export" || call.name == "export_status" {
        let result = export_tool(c, &call.name, &call.args);
        let _ = call.reply.send(result);
        return;
    }
    if call.name == "propose_moments" {
        let proposed = mcp_tools::proposals(&c.project.borrow(), &call.args);
        let result = proposed.and_then(|(clip, moments)| {
            let shown = moments.len();
            super::highlights::show(c, &clip, moments)?;
            Ok(json!({ "shown": shown, "note": "The user chooses in CoupCat; nothing was changed." }))
        });
        let _ = call.reply.send(result);
        return;
    }
    let slow = mcp_tools::slow(&c.project.borrow(), &call.name, &call.args);
    match slow {
        Some(Ok(task)) => {
            std::thread::spawn(move || {
                let _ = call.reply.send(task());
            });
            return;
        }
        Some(Err(why)) => {
            let _ = call.reply.send(Err(why));
            return;
        }
        None => {}
    }
    let scope = mcp_tools::Scope {
        locked: &c.locked_tracks.peek(),
        folder: &c.agent.folder.peek(),
        playhead: *c.pos.peek(),
        selected: super::selection::current(c),
        names: &c.track_names.peek(),
    };
    let before = project_file::snapshot(&c.project.borrow());
    let result = mcp_tools::call(&mut c.project.borrow_mut(), &scope, &call.name, &call.args);
    if project_file::snapshot(&c.project.borrow()) != before {
        let mut media = c.media;
        media.set(editor::media_list(&c.project.borrow()));
        super::selection::refresh(c);
    }
    let _ = call.reply.send(result);
}

/// Answer the server's calls, one at a time, while the app runs.
pub fn use_bridge(c: &Ctx) {
    let ctx = c.clone();
    use_future(move || {
        let c = ctx.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let live = c.agent.live.peek().clone();
                if let Some(live) = live {
                    while let Ok(call) = live.calls.try_recv() {
                        // Not while a dialog asks what to do with the project:
                        // say so, rather than run it later behind its back.
                        if c.pending.peek().is_some() {
                            let why = "CoupCat está esperando una respuesta del usuario.";
                            let _ = call.reply.send(Err(why.to_string()));
                        } else {
                            run(&c, call);
                        }
                    }
                }
            }
        }
    });
}

/// A request that gets moments with both story and emotion (#79).
const ASK_MOMENTS: &str = "Busca los mejores momentos de mi partida en CoupCat. \
Primero transcribe el clip entero y espera a que termine. Luego cruza dos fuentes: \
1) las reacciones fuertes de find_highlights, leyendo lo que se dijo antes para entender qué las provocó; \
2) las hazañas, tiradas decisivas, chistes, absurdos y giros de la historia que encuentres en el texto, mirando si hay reacción. \
Cada momento debe empezar donde se plantea la situación y terminar después de la reacción. \
Puntúa de 1 a 5 el sentido narrativo y la emoción y quédate con los que tengan 3 o más en ambos. \
Envíamelos con propose_moments, con título, categoría y por qué. \
No recortes la línea de tiempo ni generes archivos: yo elijo en CoupCat.";

/// Copy, and say what happened.
fn copy(agent: Agent, what: &str, text: &str) {
    let mut notice = agent.notice;
    notice.set(Some(match crate::os_clipboard::set_text(text) {
        Ok(()) => (true, format!("✓ Copiado: {what}.")),
        Err(e) => (false, format!("No se pudo copiar: {e}")),
    }));
}

pub fn dialog(c: &Ctx) -> Element {
    let agent = c.agent;
    let (mut open, mut live, mut folder) = (agent.open, agent.live, agent.folder);
    if !open() {
        return rsx! {};
    }
    let running = live();
    let on = running.is_some();
    let (url, key) = running
        .as_ref()
        .map(|l| (format!("http://127.0.0.1:{}/mcp", l.server.port), l.key.clone()))
        .unwrap_or_default();
    let claude = format!(
        "claude mcp add --transport http coupcat {url} --header \"Authorization: Bearer {key}\""
    );
    let codex = format!(
        "[mcp_servers.coupcat]\nurl = \"{url}\"\nhttp_headers = {{ Authorization = \"Bearer {key}\" }}"
    );
    let shown = folder().to_string_lossy().into_owned();

    rsx! {
        div { class: "modal-back",
            div { class: "modal rec-modal", id: "agent-modal",
                div { class: "modal-title", "Conectar un agente (MCP)" }
                p { class: "modal-text",
                    "Un agente como Claude o Codex puede ver y editar este proyecto. Solo funciona en este equipo, pide una clave y todo se deshace con Ctrl+Z."
                }
                label { class: "rec-check",
                    input {
                        id: "agent-on", r#type: "checkbox", checked: on,
                        onchange: move |e: FormEvent| {
                            if e.checked() {
                                turn_on(agent);
                            } else {
                                live.set(None);
                                crate::transcripts::cancel();
                            }
                        },
                    }
                    "Modo agente activado (se apaga al cerrar CoupCat)"
                }
                if let Some(why) = (agent.error)() {
                    div { class: "modal-text rec-error", "{why}" }
                }
                div { class: "rec-row",
                    span { "Carpeta" }
                    span { class: "rec-folder", title: "{shown}", "{shown}" }
                    button {
                        class: "tool",
                        onclick: move |_| {
                            spawn_forever(async move {
                                if let Some(dir) = rfd::AsyncFileDialog::new().pick_folder().await {
                                    folder.set(dir.path().to_path_buf());
                                    let key = saved()["key"].as_str().unwrap_or_default().to_string();
                                    let _ = save(&key, dir.path());
                                }
                            });
                        },
                        "Cambiar…"
                    }
                }
                p { class: "modal-text", "El agente solo importa de esa carpeta y, si exporta, crea vídeos nuevos en ella; nunca sobrescribe." }
                if on {
                    div { class: "rec-row",
                        span { "Claude Code" }
                        button {
                            id: "agent-copy-claude", class: "tool",
                            onclick: move |_| copy(agent, "comando para Claude Code", &claude),
                            "Copiar comando"
                        }
                    }
                    div { class: "rec-row",
                        span { "Codex" }
                        button {
                            class: "tool",
                            onclick: move |_| copy(agent, "configuración para Codex", &codex),
                            "Copiar para config.toml"
                        }
                    }
                    div { class: "rec-row",
                        span { "Momentos" }
                        button {
                            id: "agent-copy-moments", class: "tool",
                            onclick: move |_| copy(agent, "pedido de momentos; pégalo en tu agente", ASK_MOMENTS),
                            "Copiar pedido"
                        }
                    }
                    if let Some((ok, message)) = (agent.notice)() {
                        div { id: "agent-notice", class: if ok { "modal-text" } else { "modal-text rec-error" }, "{message}" }
                    }
                    p { class: "modal-text", "Servidor: {url}. Lo copiado incluye la clave: no lo compartas." }
                }
                div { class: "modal-btns",
                    button { class: "tool", onclick: move |_| renew_key(agent), "Cambiar la clave" }
                    button {
                        class: "tool",
                        onclick: move |_| {
                            let mut notice = agent.notice;
                            notice.set(None);
                            open.set(false);
                        },
                        "Cerrar"
                    }
                }
            }
        }
    }
}
