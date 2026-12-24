//! Runs the Codex, Antigravity and Claude command line tools as agents that work on the open
//! program. They use the account the user signed in with, and reach the program only through
//! Mirage's own MCP server, where all they can change is to make proposals.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Codex,
    Antigravity,
    Claude,
}

/// Whether a command line tool can be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    SignedOut,
    Missing,
}

/// A model of a provider.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// What the tool calls it. Empty leaves the choice to the tool.
    pub id: String,
    pub name: String,
    pub about: String,
    /// How long it can be told to think.
    pub efforts: Vec<String>,
}

/// The efforts all tools know. Some have more, which start other agents.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

fn model(id: &str, name: &str, about: &str) -> Model {
    Model {
        id: id.into(),
        name: name.into(),
        about: about.into(),
        efforts: EFFORTS.map(String::from).to_vec(),
    }
}

impl Provider {
    pub const ALL: [Provider; 3] = [Self::Codex, Self::Antigravity, Self::Claude];

    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Claude => "Claude",
        }
    }

    pub fn program(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Antigravity => "agy",
            Self::Claude => "claude",
        }
    }

    /// What to type in a terminal to sign in.
    pub fn login(self) -> &'static str {
        match self {
            Self::Codex => "codex login",
            Self::Antigravity => "agy login",
            Self::Claude => "claude auth login",
        }
    }

    /// The models that can be named without asking the tool.
    pub fn known_models(self) -> Vec<Model> {
        let mut models = vec![model(
            "",
            "Default",
            &format!("What {} would use itself", self.name()),
        )];
        match self {
            // Tests do not depend on what is installed here.
            Self::Codex if !cfg!(test) => {
                let folder = std::env::var_os("CODEX_HOME").map(PathBuf::from);
                let folder = folder.unwrap_or_else(|| crate::paths::home().join(".codex"));
                let list = std::fs::read(folder.join("models_cache.json")).ok();
                let list = list.and_then(|list| serde_json::from_slice(&list).ok());
                models.extend(list.iter().flat_map(codex_models));
            }
            Self::Claude => models.extend([
                model("fable", "Claude Fable", "The latest Fable"),
                model("opus", "Claude Opus", "The latest Opus"),
                model("sonnet", "Claude Sonnet", "The latest Sonnet"),
                model("haiku", "Claude Haiku", "The latest Haiku"),
            ]),
            _ => {}
        }
        models
    }

    /// Asks the tool whether someone is signed in, and for its models if it can tell. Takes up to
    /// a few seconds.
    pub fn status(self) -> (Status, Vec<Model>) {
        let (program, paths) = find(self.program());
        let Some(program) = program else {
            return (Status::Missing, Vec::new());
        };
        let args: &[&str] = match self {
            Self::Codex => &["login", "status"],
            // It has no such command, but it only lists models to those who are signed in.
            Self::Antigravity => &["models"],
            Self::Claude => &["auth", "status"],
        };
        let mut command = quiet(program, &paths);
        command.args(args).stdin(Stdio::null());
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        let Ok(mut child) = command.spawn() else {
            return (Status::Missing, Vec::new());
        };
        let output = child.stdout.take();
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = output.map(|output| output.take(1 << 16).read_to_string(&mut text));
            text
        });
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => {
                    let mut models = Vec::new();
                    if self == Self::Antigravity {
                        models = self.known_models();
                        models.extend(listed_models(&reader.join().unwrap_or_default()));
                    }
                    return (Status::Ready, models);
                }
                Ok(None) if start.elapsed() < Duration::from_secs(12) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (Status::SignedOut, Vec::new());
                }
            }
        }
    }
}

/// The list Codex keeps of the models of the account it is signed in to.
fn codex_models(list: &Value) -> Vec<Model> {
    let models = list["models"].as_array().into_iter().flatten();
    let shown = models.filter(|m| m["visibility"] == "list");
    let mut found: Vec<(u64, Model)> = shown
        .filter_map(|m| {
            let id = m["slug"].as_str()?;
            let name = m["display_name"].as_str().unwrap_or(id);
            let mut model = model(id, name, m["description"].as_str().unwrap_or_default());
            if let Some(levels) = m["supported_reasoning_levels"].as_array() {
                let has = |effort: &String| levels.iter().any(|l| l["effort"] == **effort);
                model.efforts.retain(has);
            }
            Some((m["priority"].as_u64().unwrap_or(u64::MAX), model))
        })
        .collect();
    found.sort_by_key(|(priority, _)| *priority);
    found.into_iter().map(|(_, model)| model).collect()
}

/// Models from a list with one on each line, which may say more after the name.
fn listed_models(text: &str) -> Vec<Model> {
    let lines = text
        .lines()
        .map(|line| line.trim_start_matches(['*', '-', '•', ' ']));
    let named = lines.filter_map(|line| {
        let (id, about) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let is_name = id.contains('-') && !id.ends_with(':') && !id.contains(['/', '<']);
        is_name.then(|| model(id, id, about.trim()))
    });
    named.collect()
}

/// Looks where installers put these tools, because apps started from a desktop have a short `PATH`.
fn find(name: &str) -> (Option<PathBuf>, OsString) {
    let home = crate::paths::home();
    let mut folders = vec![
        home.join(".local/bin"),
        home.join(".bun/bin"),
        home.join(".npm-global/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    folders.extend(std::env::split_paths(&inherited).filter(|p| p.is_absolute()));
    // npm installs `.cmd` shims on Windows, which `Command` only runs by their full name.
    let extensions: &[&str] = if cfg!(windows) {
        &["exe", "cmd", "bat"]
    } else {
        &[""]
    };
    let found = folders.iter().find_map(|folder| {
        let mut names = extensions.iter();
        names.find_map(|extension| {
            let file = folder.join(name).with_extension(extension);
            file.is_file().then_some(file)
        })
    });
    let paths = std::env::join_paths(folders).unwrap_or(inherited);
    (found, paths)
}

/// A command that opens no console window and does not think it runs inside of another agent.
fn quiet(program: PathBuf, paths: &OsString) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.env("PATH", paths);
    command.env_remove("CLAUDECODE");
    command.env_remove("CLAUDE_CODE_ENTRYPOINT");
    command
}

/// One question, and everything needed to answer it.
pub struct Request {
    pub provider: Provider,
    pub model: String,
    /// Empty leaves it to the tool.
    pub effort: String,
    pub prompt: String,
    /// Continues this conversation of the same provider.
    pub session: Option<String>,
    /// Arguments that make this program serve the open file over MCP.
    pub server: Vec<String>,
    /// Where the agent runs. It holds nothing but its configuration.
    pub folder: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The provider's name for this conversation.
    Session(String),
    /// The next piece of the answer.
    Text(String),
    /// What follows is a new paragraph.
    Break,
    Tool {
        id: String,
        name: String,
        arguments: Value,
    },
    ToolDone {
        id: String,
        failed: bool,
    },
    Done,
    Failed(String),
}

/// An agent at work. Dropping it stops the agent.
pub struct Run {
    events: Receiver<Event>,
    child: Arc<Mutex<Child>>,
}

impl Run {
    pub fn next(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub fn stop(&self) {
        kill(&self.child);
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop();
    }
}

fn kill(child: &Mutex<Child>) {
    let mut child = child.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    // A `.cmd` shim is only the parent of the real program.
    #[cfg(windows)]
    {
        let mut command = quiet(
            "taskkill".into(),
            &std::env::var_os("PATH").unwrap_or_default(),
        );
        let _ = command
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

impl Request {
    fn command(&self) -> Result<Command, String> {
        let name = self.provider.name();
        let (program, paths) = find(self.provider.program());
        let program = program.ok_or_else(|| {
            format!(
                "{name} is not installed. Mirage looks for a program called `{}`.",
                self.provider.program()
            )
        })?;
        let this = std::env::current_exe().map_err(|e| e.to_string())?;
        let this = this.to_string_lossy();
        std::fs::create_dir_all(&self.folder).map_err(|e| e.to_string())?;
        let mut command = quiet(program, &paths);
        command.current_dir(&self.folder);
        let session = self.session.as_deref();
        let servers = json!({ "mcpServers": { "mirage": {
            "command": this, "args": self.server,
        }}});
        match self.provider {
            Provider::Codex => {
                command.args(["exec", "--json"]);
                command.args(["--ignore-user-config", "--skip-git-repo-check"]);
                let settings = [
                    // JSON strings and lists are TOML too.
                    ("mcp_servers.mirage.command", json!(this)),
                    ("mcp_servers.mirage.args", json!(self.server)),
                    ("mcp_servers.mirage.tool_timeout_sec", json!(120)),
                    // Its tools only read, or make proposals that a person decides on.
                    (
                        "mcp_servers.mirage.default_tools_approval_mode",
                        json!("approve"),
                    ),
                    ("sandbox_mode", json!("read-only")),
                    ("web_search", json!("disabled")),
                    ("features.shell_tool", json!(false)),
                    ("features.plugins", json!(false)),
                    ("features.apps", json!(false)),
                ];
                for (key, value) in settings {
                    command.args(["-c", &format!("{key}={value}")]);
                }
                if !self.effort.is_empty() {
                    let effort = format!("model_reasoning_effort={}", json!(self.effort));
                    command.args(["-c", &effort]);
                }
                if !self.model.is_empty() {
                    command.args(["--model", &self.model]);
                }
                if let Some(session) = session {
                    command.args(["resume", session]);
                }
                command.arg("-");
            }
            Provider::Claude => {
                let config = self.folder.join("mcp.json");
                std::fs::write(&config, servers.to_string()).map_err(|e| e.to_string())?;
                command.args(["-p", "--verbose", "--output-format", "stream-json"]);
                command.args(["--include-partial-messages", "--strict-mcp-config"]);
                command.arg("--mcp-config").arg(config);
                command.args(["--tools", "", "--allowedTools", "mcp__mirage__*"]);
                command.args(["--setting-sources", ""]);
                if !self.effort.is_empty() {
                    command.args(["--effort", &self.effort]);
                }
                if !self.model.is_empty() {
                    command.args(["--model", &self.model]);
                }
                if let Some(session) = session {
                    command.args(["--resume", session]);
                }
            }
            Provider::Antigravity => {
                let config = self.folder.join(".agents");
                std::fs::create_dir_all(&config).map_err(|e| e.to_string())?;
                std::fs::write(config.join("mcp_config.json"), servers.to_string())
                    .map_err(|e| e.to_string())?;
                let permissions = json!({ "permissions": {
                    "allow": ["mcp(mirage/*)"],
                    "deny": ["command(*)", "write_file(*)"],
                }});
                command.args(["--output-format", "stream-json", "--sandbox"]);
                command.args(["--settings", &permissions.to_string()]);
                if !self.effort.is_empty() {
                    command.args(["--effort", &self.effort]);
                }
                if !self.model.is_empty() {
                    command.args(["--model", &self.model]);
                }
                if let Some(session) = session {
                    command.args(["--conversation", session]);
                }
                command.args(["-p", &self.prompt]);
            }
        }
        Ok(command)
    }

    pub fn start(self) -> Result<Run, String> {
        let mut command = self.command()?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let name = self.provider.name();
        let mut child = command
            .spawn()
            .map_err(|err| format!("{name} did not start: {err}"))?;
        let (input, output, errors) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let child = Arc::new(Mutex::new(child));
        let (sender, events) = mpsc::channel();

        let prompt = match self.provider {
            Provider::Antigravity => String::new(),
            _ => self.prompt,
        };
        std::thread::spawn(move || {
            // Closing the pipe is what tells the tool that the question is complete.
            let _ = input.map(|mut input| input.write_all(prompt.as_bytes()));
        });

        let notes = Arc::new(Mutex::new(String::new()));
        if let Some(errors) = errors {
            let (notes, child) = (notes.clone(), child.clone());
            std::thread::spawn(move || read_errors(errors, &notes, &child));
        }
        if let Some(output) = output {
            let (provider, child) = (self.provider, child.clone());
            std::thread::spawn(move || {
                let is_over = read_events(provider, output, &sender);
                let status = child.lock().unwrap_or_else(|e| e.into_inner()).wait();
                if !is_over {
                    let notes = notes.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = sender.send(match status {
                        Ok(status) if status.success() => Event::Done,
                        _ => Event::Failed(explain(provider, &notes)),
                    });
                }
            });
        }
        Ok(Run { events, child })
    }
}

/// Keeps the end of what a tool complains about.
fn read_errors(errors: impl Read, notes: &Mutex<String>, child: &Mutex<Child>) {
    for line in BufReader::new(errors).lines().map_while(Result::ok) {
        let must_sign_in = line.contains("Authentication required");
        let mut notes = notes.lock().unwrap_or_else(|e| e.into_inner());
        notes.push_str(&line);
        notes.push('\n');
        let excess = notes.len().saturating_sub(4000);
        let start = (excess..=notes.len()).find(|&at| notes.is_char_boundary(at));
        notes.drain(..start.unwrap_or(0));
        drop(notes);
        // It would wait a minute for someone to paste a code.
        if must_sign_in {
            return kill(child);
        }
    }
}

/// Reports what the tool prints. Returns whether it said that it was done.
fn read_events(provider: Provider, output: impl Read, sender: &Sender<Event>) -> bool {
    let mut is_over = false;
    for line in BufReader::new(output).lines().map_while(Result::ok) {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        for event in parse(provider, &value) {
            let event = match event {
                Event::Failed(text) => Event::Failed(explain(provider, &text)),
                event => event,
            };
            is_over |= matches!(event, Event::Done | Event::Failed(_));
            if sender.send(event).is_err() {
                return is_over;
            }
        }
    }
    is_over
}

/// A message for the user, from what a tool printed when it gave up.
fn explain(provider: Provider, text: &str) -> String {
    let lower = text.to_lowercase();
    let is_login = [
        "authentication",
        "log in",
        "login",
        "logged in",
        "sign in",
        "401",
    ];
    let (name, login) = (provider.name(), provider.login());
    if is_login.iter().any(|word| lower.contains(word)) {
        return format!(
            "{name} needs you to sign in. Run `{login}` in a terminal, then try again."
        );
    }
    let mut lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let skip = lines.len().saturating_sub(6);
    lines.drain(..skip);
    match lines.is_empty() {
        true => format!("{name} stopped without an answer."),
        false => format!("{name} stopped. {}", lines.join("\n")),
    }
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

/// What one line of a tool's output means.
fn parse(provider: Provider, value: &Value) -> Vec<Event> {
    match provider {
        Provider::Codex => parse_codex(value),
        Provider::Claude => parse_claude(value),
        Provider::Antigravity => parse_antigravity(value),
    }
}

fn parse_codex(value: &Value) -> Vec<Event> {
    let item = &value["item"];
    let is_done = value["type"] == "item.completed";
    match value["type"].as_str().unwrap_or_default() {
        "thread.started" => vec![Event::Session(text(value, "thread_id"))],
        "item.started" | "item.completed" => match item["type"].as_str().unwrap_or_default() {
            "agent_message" if is_done => vec![Event::Text(text(item, "text")), Event::Break],
            "mcp_tool_call" if is_done => vec![Event::ToolDone {
                id: text(item, "id"),
                failed: !item["error"].is_null() || item["result"]["isError"] == true,
            }],
            "mcp_tool_call" => vec![Event::Tool {
                id: text(item, "id"),
                name: text(item, "tool"),
                arguments: item["arguments"].clone(),
            }],
            _ => Vec::new(),
        },
        "turn.completed" => vec![Event::Done],
        "turn.failed" => vec![Event::Failed(text(&value["error"], "message"))],
        // Also used for problems it recovers from, such as a lost connection.
        _ => Vec::new(),
    }
}

fn parse_claude(value: &Value) -> Vec<Event> {
    let content = || value["message"]["content"].as_array().into_iter().flatten();
    match value["type"].as_str().unwrap_or_default() {
        "system" if value["subtype"] == "init" => vec![Event::Session(text(value, "session_id"))],
        "stream_event" => {
            let event = &value["event"];
            match event["type"].as_str().unwrap_or_default() {
                "content_block_delta" if event["delta"]["type"] == "text_delta" => {
                    vec![Event::Text(text(&event["delta"], "text"))]
                }
                "content_block_stop" => vec![Event::Break],
                _ => Vec::new(),
            }
        }
        // The text of these came in pieces before.
        "assistant" => content()
            .filter(|block| block["type"] == "tool_use")
            .map(|block| Event::Tool {
                id: text(block, "id"),
                name: text(block, "name").replace("mcp__mirage__", ""),
                arguments: block["input"].clone(),
            })
            .collect(),
        "user" => content()
            .filter(|block| block["type"] == "tool_result")
            .map(|block| Event::ToolDone {
                id: text(block, "tool_use_id"),
                failed: block["is_error"] == true,
            })
            .collect(),
        "result" if value["is_error"] == true => {
            vec![Event::Failed(match value["result"].as_str() {
                Some(text) => text.to_string(),
                None => text(value, "subtype"),
            })]
        }
        "result" => vec![Event::Done],
        _ => Vec::new(),
    }
}

/// Follows <https://antigravity.google/docs/cli/headless>.
fn parse_antigravity(value: &Value) -> Vec<Event> {
    match value["event"].as_str().unwrap_or_default() {
        "init" => vec![Event::Session(text(value, "conversation_id"))],
        "step_update" => {
            let step = &value["step_update"];
            let is_done = step["state"] == "DONE";
            let mut events = Vec::new();
            match step["step_type"].as_str().unwrap_or_default() {
                "agent_response" => {
                    events.extend(step["text_delta"].as_str().map(|t| Event::Text(t.into())));
                    if is_done {
                        events.push(Event::Break);
                    }
                }
                "tool" => {
                    let info = &step["tool_info"];
                    let id = step["step_index"].to_string();
                    let given = &info["parameters"];
                    // Tools of servers are called through a tool of its own.
                    let (name, arguments) = match given["ToolName"].as_str() {
                        Some(name) => (name.to_string(), given["Arguments"].clone()),
                        None => (text(step, "tool_name"), given.clone()),
                    };
                    let arguments = match arguments.as_str() {
                        Some(text) => serde_json::from_str(text).unwrap_or(Value::Null),
                        None => arguments,
                    };
                    let name = name.replace("mcp_mirage_", "");
                    // A quick tool is only reported once.
                    events.push(Event::Tool {
                        id: id.clone(),
                        name,
                        arguments,
                    });
                    if is_done {
                        let failed = !info["error"].is_null();
                        events.push(Event::ToolDone { id, failed });
                    }
                }
                _ => {}
            }
            events
        }
        "result" => {
            let result = &value["result"];
            match result["status"].as_str().unwrap_or_default() {
                "SUCCESS" => vec![Event::Done],
                status => {
                    let problem = text(result, "error");
                    vec![Event::Failed(match problem.is_empty() {
                        true => status.to_string(),
                        false => problem,
                    })]
                }
            }
        }
        _ => Vec::new(),
    }
}

/// Where the agents work on a program. The same place each time, or they forget the conversation.
pub fn folder(hash: &str) -> PathBuf {
    let short = hash.get(..16).unwrap_or(hash);
    crate::paths::data_dir().join("Agents").join(short)
}

/// Arguments for this program to serve the open file, as understood by `mirage_mcp::cli`.
pub fn server(binary: &str, db: &Path) -> Vec<String> {
    [
        "mcp",
        "--binary",
        binary,
        "--db",
        &db.to_string_lossy(),
        "--signatures",
        &crate::paths::signatures().to_string_lossy(),
    ]
    .map(String::from)
    .to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(provider: Provider, lines: &str) -> Vec<Event> {
        let (sender, receiver) = mpsc::channel();
        assert!(read_events(provider, lines.as_bytes(), &sender));
        drop(sender);
        receiver.iter().collect()
    }

    fn expected(id: &str) -> Vec<Event> {
        vec![
            Event::Session("s1".into()),
            Event::Tool {
                id: id.into(),
                name: "get_decompile".into(),
                arguments: json!({ "addr": "0x1001870" }),
            },
            Event::ToolDone {
                id: id.into(),
                failed: false,
            },
            Event::Text("It sums.".into()),
            Event::Break,
            Event::Done,
        ]
    }

    #[test]
    fn understands_codex() {
        let lines = r#"{"type":"thread.started","thread_id":"s1"}
{"type":"turn.started"}
{"type":"item.started","item":{"id":"item_2","type":"tool_call","tool":"exec"}}
{"type":"item.started","item":{"id":"item_3","type":"mcp_tool_call","server":"mirage","tool":"get_decompile","arguments":{"addr":"0x1001870"},"result":null,"error":null,"status":"in_progress"}}
{"type":"item.completed","item":{"id":"item_3","type":"mcp_tool_call","server":"mirage","tool":"get_decompile","arguments":{"addr":"0x1001870"},"result":{"content":[]},"error":null,"status":"completed"}}
{"type":"item.completed","item":{"id":"item_4","type":"agent_message","text":"It sums.","phase":"final_answer"}}
{"type":"turn.completed","usage":{"input_tokens":46454}}"#;
        assert_eq!(events(Provider::Codex, lines), expected("item_3"));
    }

    #[test]
    fn understands_claude() {
        let lines = r#"{"type":"system","subtype":"init","session_id":"s1"}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"mcp__mirage__get_decompile","input":{"addr":"0x1001870"}}]}}
{"type":"user","message":{"role":"user","content":[{"tool_use_id":"t1","type":"tool_result","content":"{}"}]}}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"It sums."}}}
{"type":"assistant","message":{"content":[{"type":"text","text":"It sums."}]}}
{"type":"stream_event","event":{"type":"content_block_stop","index":0}}
{"type":"result","subtype":"success","is_error":false,"result":"It sums."}"#;
        assert_eq!(events(Provider::Claude, lines), expected("t1"));
    }

    #[test]
    fn understands_antigravity() {
        let lines = r#"{"event":"init","conversation_id":"s1","init":{"cwd":"/","tools":[]}}
{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"ServerName":"mirage","ToolName":"get_decompile","Arguments":{"addr":"0x1001870"}},"output":"{}"}}}
{"event":"step_update","step_update":{"step_index":4,"state":"DONE","step_type":"agent_response","text_delta":"It sums."}}
{"event":"result","result":{"conversation_id":"s1","status":"SUCCESS","response":"It sums."}}"#;
        assert_eq!(events(Provider::Antigravity, lines), expected("3"));
        let failed = r#"{"event":"result","result":{"status":"ERROR","error":"authentication failed or timed out"}}"#;
        let failed = events(Provider::Antigravity, failed);
        assert!(matches!(&failed[..], [Event::Failed(text)] if text.contains("agy login")));
    }

    /// Asks the real tools, with whatever accounts are signed in on this computer.
    #[test]
    fn models_are_read_from_the_lists_of_the_tools() {
        let list = json!({ "models": [
            { "slug": "small-1", "display_name": "Small", "visibility": "list", "priority": 2,
              "supported_reasoning_levels": [{ "effort": "low" }, { "effort": "ultra" }] },
            { "slug": "review", "visibility": "hide", "priority": 0 },
            { "slug": "big-1", "description": "The big one", "visibility": "list", "priority": 1 },
        ]});
        let models = codex_models(&list);
        let names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["big-1", "Small"]);
        assert_eq!(models[1].efforts, ["low"]);
        assert_eq!(models[0].efforts.len(), EFFORTS.len());
        assert!(codex_models(&Value::Null).is_empty());

        let models = listed_models("Available models:\n* fast-1  For small things\n  deep-2\n\n");
        assert_eq!(models.len(), 2);
        assert_eq!(
            (models[0].id.as_str(), models[0].about.as_str()),
            ("fast-1", "For small things")
        );
        assert_eq!(models[1].id, "deep-2");
    }

    #[test]
    #[ignore]
    fn real_tools_answer() {
        for provider in Provider::ALL {
            let request = Request {
                provider,
                model: String::new(),
                effort: String::new(),
                prompt: "Reply with just the word MIRAGE.".into(),
                session: None,
                server: vec!["mcp".into()],
                folder: folder("test"),
            };
            let run = request.start().unwrap();
            let (start, mut answer) = (Instant::now(), String::new());
            while start.elapsed().as_secs() < 90 {
                match run.next() {
                    Some(Event::Done | Event::Failed(_)) => break,
                    Some(Event::Text(text)) => answer.push_str(&text),
                    _ => std::thread::sleep(Duration::from_millis(20)),
                }
            }
            eprintln!("{}: {answer}", provider.name());
        }
    }
}
