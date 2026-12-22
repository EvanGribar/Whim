//! Opt-in language server navigation. One lazy stdio server per agent.
use crate::{
    mcp::{
        stdio::StdioTransport,
        transport::{McpError, Reply, Transport},
    },
    permissions::Capability,
    text,
    tools::{ErrorClass, ExternalSpec, ExternalTool, ToolEnv, ToolOutput},
    workspace::Workspace,
};
use serde_json::{Map, Value, json};
use std::{
    io::Read,
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

fn uri(path: &Path) -> Result<String, String> {
    use std::fmt::Write;
    let path = path.to_str().ok_or("path is not UTF-8")?;
    #[cfg(windows)]
    let path = path.trim_start_matches(r"\\?\").replace('\\', "/");
    #[cfg(windows)]
    if path.starts_with("UNC/") {
        return Err("UNC paths are unsupported".into());
    }
    let mut result = String::from(if path.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-_./:~".contains(&b) {
            result.push(char::from(b));
        } else {
            let _ = write!(result, "%{b:02X}");
        }
    }
    Ok(result)
}

struct Connection {
    rpc: StdioTransport,
    next: u64,
}

impl Connection {
    fn request(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, McpError> {
        self.next += 1;
        let pending =
            self.rpc
                .start_with_deadline(self.next, method, params, Some(deadline), cancel)?;
        match pending.wait(deadline, cancel) {
            Ok(Reply::Result(v)) => Ok(v),
            Ok(Reply::Error { message, .. }) => Err(McpError::Protocol(message)),
            Err(e) => {
                let cancel_deadline = deadline.min(Instant::now() + Duration::from_millis(250));
                self.rpc
                    .cancel_with_deadline(self.next, "interrupted", Some(cancel_deadline));
                Err(e)
            }
        }
    }
}

pub(crate) struct Navigation {
    program: String,
    args: Vec<String>,
    connection: Mutex<Option<Connection>>,
}

impl Navigation {
    pub fn new(program: &str, args: &[String]) -> Result<Self, String> {
        if !Path::new(program).is_absolute() {
            return Err("--lsp-server requires an absolute executable path".into());
        }
        Ok(Self {
            program: program.to_owned(),
            args: args.to_vec(),
            connection: Mutex::new(None),
        })
    }
    pub fn spec(self) -> ExternalSpec {
        ExternalSpec{
            name:"navigate".into(),
            description:"Inspect a code symbol via the configured language server. Line and UTF-16 column start at 1.".into(),
            parameters:json!({"type":"object","properties":{
                "action":{"enum":["definition","references","hover","callers"],"type":"string"},
                "path":{"type":"string"},"line":{"type":"integer","minimum":1},"column":{"type":"integer","minimum":1}
            },"required":["action","path","line","column"]}),
            capability:Capability::Mcp,core:true,tool:Arc::new(self)
        }
    }
    pub fn query(
        &self,
        ws: &Workspace,
        args: &Map<String, Value>,
        cancel: Option<&AtomicBool>,
    ) -> ToolOutput {
        let invalid = |msg: &str| ToolOutput::err(ErrorClass::InvalidArgs, msg);
        let Some(method) = (match args.get("action").and_then(Value::as_str) {
            Some("definition") => Some("textDocument/definition"),
            Some("references") => Some("textDocument/references"),
            Some("hover") => Some("textDocument/hover"),
            Some("callers") => Some("textDocument/prepareCallHierarchy"),
            _ => None,
        }) else {
            return invalid("expected definition, references, hover or callers");
        };
        let position = |key: &str| {
            args.get(key)?
                .as_u64()?
                .checked_sub(1)
                .and_then(|v| usize::try_from(v).ok())
        };
        let (Some(path), Some(line), Some(column)) = (
            args.get("path").and_then(Value::as_str),
            position("line"),
            position("column"),
        ) else {
            return invalid("expected path, line and column (1-based)");
        };
        let loaded = (|| -> Result<_, String> {
            let real = ws.resolve(path).map_err(|e| e.to_string())?;
            let (file, _) = ws.open_file(&real).map_err(|e| e.to_string())?;
            let mut source = String::new();
            file.take(1024 * 1024 + 1)
                .read_to_string(&mut source)
                .map_err(|e| e.to_string())?;
            if source.len() > 1024 * 1024 || source.contains('\0') {
                return Err("expected UTF-8 source up to 1 MiB".into());
            }
            if source
                .lines()
                .nth(line)
                .is_none_or(|l| column > l.encode_utf16().count())
            {
                return Err("position outside file".into());
            }
            let language = match real.extension().and_then(|s| s.to_str()).unwrap_or("") {
                "rs" => "rust",
                "py" => "python",
                "js" => "javascript",
                "ts" => "typescript",
                "tsx" => "typescriptreact",
                "jsx" => "javascriptreact",
                "cs" => "csharp",
                "rb" => "ruby",
                ext => ext,
            };
            Ok(json!({"uri":uri(&real)?,"languageId":language,"version":1,"text":source}))
        })();
        let doc = match loaded {
            Ok(doc) => doc,
            Err(e) => return invalid(&e),
        };
        let mut slot = self.connection.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + Duration::from_secs(30);
        let result = (|| -> Result<Value, McpError> {
            if slot.as_ref().is_none_or(|c| !c.rpc.alive()) {
                let rpc =
                    StdioTransport::spawn_rpc(&self.program, &self.args, &[], ws.root(), true)?;
                let mut c = Connection { rpc, next: 0 };
                let root = uri(ws.root()).map_err(McpError::Protocol)?;
                c.request("initialize",json!({"processId":std::process::id(),"rootUri":root,
                    "capabilities":{"textDocument":{"callHierarchy":{}}},"workspaceFolders":[{"uri":root,"name":"workspace"}]}),deadline,cancel)?;
                c.rpc
                    .notify_with_deadline("initialized", json!({}), Some(deadline), cancel)?;
                *slot = Some(c);
            }
            let c = slot.as_mut().unwrap();
            let file = json!({"uri":doc["uri"]});
            c.rpc.notify_with_deadline(
                "textDocument/didOpen",
                json!({"textDocument":doc}),
                Some(deadline),
                cancel,
            )?;
            let mut params =
                json!({"textDocument":file,"position":{"line":line,"character":column}});
            if method == "textDocument/references" {
                params["context"] = json!({"includeDeclaration":true});
            }
            let mut response = c.request(method, params, deadline, cancel)?;
            if method == "textDocument/prepareCallHierarchy"
                && let Some(item) = response.get(0)
            {
                response = c.request(
                    "callHierarchy/incomingCalls",
                    json!({"item":item}),
                    deadline,
                    cancel,
                )?;
            }
            c.rpc.notify_with_deadline(
                "textDocument/didClose",
                json!({"textDocument":file}),
                Some(deadline),
                cancel,
            )?;
            Ok(response)
        })();
        if result.is_err() {
            *slot = None;
        }
        match result {
            Ok(value) => ToolOutput::ok(text::clip(&value.to_string(), 16384)),
            Err(McpError::Cancelled) => {
                ToolOutput::err(ErrorClass::Interrupted, "navigation interrupted")
            }
            Err(e) => ToolOutput::err(ErrorClass::ServerError, format!("language server: {e}")),
        }
    }
}

impl ExternalTool for Navigation {
    fn call(&self, env: &ToolEnv<'_>, args: &Map<String, Value>) -> ToolOutput {
        self.query(env.ws, args, env.cancel)
    }
    fn may_change_workspace(&self) -> bool {
        true
    }
}
