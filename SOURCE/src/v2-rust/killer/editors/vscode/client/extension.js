// Killer language client: launches `killer lsp` (or `killer_lsp`) over stdio and speaks LSP to it.
// Plain JS with no npm dependencies: only Node built-ins and the `vscode` module that the extension
// host provides. A minimal JSON-RPC/LSP client (Content-Length framing) is built in below.
// Highlighting, snippets and the language configuration are declarative (package.json) and keep
// working when the server cannot be started.
"use strict";

const cp = require("child_process");
const path = require("path");
const vscode = require("vscode");

let child = null;          // the server process, null when not running
let ready = false;         // initialize answered and `initialized` sent
let buffer = Buffer.alloc(0);
let nextId = 1;
const pending = new Map(); // request id -> { resolve, reject }
const opened = new Set();  // URIs announced with didOpen
let diagnostics = null;
let output = null;
let serverCommand = null;
let readyPromise = Promise.resolve(false);

function send(msg) {
  if (!child || !child.stdin.writable) return;
  const body = Buffer.from(JSON.stringify(msg), "utf8");
  child.stdin.write(Buffer.concat([Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, "ascii"), body]));
}

function request(method, params) {
  return new Promise((resolve, reject) => {
    if (!child) { resolve(null); return; }
    const id = nextId++;
    pending.set(id, { resolve, reject });
    send({ jsonrpc: "2.0", id, method, params });
  });
}

// Feature requests resolve to null (not an error popup) when the server is absent or fails.
function featureRequest(method, params) {
  if (!ready) return Promise.resolve(null);
  return request(method, params).catch((e) => {
    if (output) output.appendLine(`${method} failed: ${e.message}`);
    return null;
  });
}

function notify(method, params) {
  send({ jsonrpc: "2.0", method, params });
}

function onData(chunk) {
  buffer = Buffer.concat([buffer, chunk]);
  for (;;) {
    const headerEnd = buffer.indexOf("\r\n\r\n");
    if (headerEnd < 0) return;
    const header = buffer.slice(0, headerEnd).toString("ascii");
    const m = /Content-Length:\s*(\d+)/i.exec(header);
    if (!m) { buffer = buffer.slice(headerEnd + 4); continue; }
    const len = parseInt(m[1], 10);
    if (buffer.length < headerEnd + 4 + len) return;
    const body = buffer.slice(headerEnd + 4, headerEnd + 4 + len).toString("utf8");
    buffer = buffer.slice(headerEnd + 4 + len);
    let msg;
    try { msg = JSON.parse(body); } catch (e) { continue; }
    handle(msg);
  }
}

function toRange(r) {
  return new vscode.Range(r.start.line, r.start.character, r.end.line, r.end.character);
}

function severity(s) {
  switch (s) {
    case 2: return vscode.DiagnosticSeverity.Warning;
    case 3: return vscode.DiagnosticSeverity.Information;
    case 4: return vscode.DiagnosticSeverity.Hint;
    default: return vscode.DiagnosticSeverity.Error;
  }
}

function handle(msg) {
  if (msg.id !== undefined && msg.id !== null && !msg.method) {
    const p = pending.get(msg.id);
    if (p) {
      pending.delete(msg.id);
      if (msg.error) p.reject(new Error(msg.error.message)); else p.resolve(msg.result);
    }
    return;
  }
  if (msg.method === "textDocument/publishDiagnostics" && diagnostics) {
    const uri = vscode.Uri.parse(msg.params.uri);
    const list = (msg.params.diagnostics || []).map((d) => {
      const diag = new vscode.Diagnostic(toRange(d.range), d.message, severity(d.severity));
      diag.source = d.source || "killer";
      return diag;
    });
    diagnostics.set(uri, list);
  } else if ((msg.method === "window/logMessage" || msg.method === "window/showMessage") && output) {
    output.appendLine(msg.params.message);
  } else if (msg.method && msg.id !== undefined) {
    // A server-to-client request we do not implement: answer so the server is not left waiting.
    send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "method not found" } });
  }
}

function pos(p) { return { line: p.line, character: p.character }; }
function docId(doc) { return { uri: doc.uri.toString() }; }

function openDoc(doc) {
  if (!ready || doc.languageId !== "killer") return;
  const uri = doc.uri.toString();
  if (opened.has(uri)) return;
  opened.add(uri);
  notify("textDocument/didOpen", {
    textDocument: { uri, languageId: "killer", version: doc.version, text: doc.getText() },
  });
}

function hoverText(c) {
  if (!c) return "";
  if (typeof c === "string") return c;
  if (Array.isArray(c)) return c.map(hoverText).filter((s) => s).join("\n\n");
  if (c.language) return "```" + c.language + "\n" + c.value + "\n```";
  return c.value || "";
}

function failServer(reason) {
  const wasRunning = child !== null;
  child = null;
  ready = false;
  opened.clear();
  for (const p of pending.values()) p.reject(new Error(reason));
  pending.clear();
  return wasRunning;
}

function startServer(context) {
  const cfg = vscode.workspace.getConfiguration("killer");
  const command = (cfg.get("server.path") || "").trim();
  let args = cfg.get("server.args");
  if (!Array.isArray(args)) args = [];
  if (!command) {
    output.appendLine("killer.server.path is empty: language server disabled (highlighting and snippets still work).");
    return Promise.resolve(false);
  }
  // `killer lsp` is the default; a path to the stand-alone `killer_lsp` binary takes no subcommand.
  const base = path.basename(command).toLowerCase().replace(/\.exe$/, "");
  if (base === "killer_lsp" && args.length === 1 && args[0] === "lsp") args = [];
  serverCommand = [command].concat(args).join(" ");
  output.appendLine(`starting language server: ${serverCommand}`);

  return new Promise((resolve) => {
    let settled = false;
    const settle = (v) => { if (!settled) { settled = true; resolve(v); } };
    try {
      child = cp.spawn(command, args, { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
    } catch (e) {
      child = null;
      vscode.window.showWarningMessage(`Killer: cannot start language server '${command}': ${e.message}. Set killer.server.path.`);
      settle(false);
      return;
    }
    const proc = child;
    proc.on("error", (e) => {
      if (proc !== child) return;
      failServer(e.message);
      const hint = e.code === "ENOENT"
        ? `'${command}' was not found. Install Killer (cargo build --release --bin killer) and put it on PATH, or set killer.server.path.`
        : `'${command}' failed to start (${e.message}). Check killer.server.path.`;
      output.appendLine("Killer language server: " + hint);
      vscode.window.showWarningMessage("Killer language server: " + hint + " Highlighting and snippets still work.");
      settle(false);
    });
    proc.on("exit", (code) => {
      if (proc !== child) return;
      output.appendLine(`language server exited (code ${code})`);
      failServer("language server exited");
      settle(false);
    });
    proc.stdin.on("error", () => {});
    proc.stdout.on("data", onData);
    proc.stderr.on("data", (d) => output.append(d.toString()));

    const root = vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders[0];
    request("initialize", {
      processId: process.pid,
      clientInfo: { name: "killer-vscode" },
      rootUri: root ? root.uri.toString() : null,
      capabilities: {
        textDocument: {
          synchronization: { didSave: false },
          publishDiagnostics: {},
          hover: { contentFormat: ["markdown", "plaintext"] },
          completion: { completionItem: {} },
          definition: {},
          documentSymbol: {},
        },
      },
    }).then(() => {
      notify("initialized", {});
      ready = true;
      vscode.workspace.textDocuments.forEach(openDoc);
      settle(true);
    }).catch((e) => {
      output.appendLine("initialize failed: " + e.message);
      settle(false);
    });
  });
}

function activate(context) {
  output = vscode.window.createOutputChannel("Killer Language Server");
  diagnostics = vscode.languages.createDiagnosticCollection("killer");
  context.subscriptions.push(output, diagnostics);

  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument(openDoc),
    vscode.workspace.onDidChangeTextDocument((e) => {
      const doc = e.document;
      if (!ready || doc.languageId !== "killer") return;
      if (!opened.has(doc.uri.toString())) { openDoc(doc); return; }
      notify("textDocument/didChange", {
        textDocument: { uri: doc.uri.toString(), version: doc.version },
        contentChanges: [{ text: doc.getText() }],
      });
    }),
    vscode.workspace.onDidCloseTextDocument((doc) => {
      if (doc.languageId !== "killer") return;
      diagnostics.delete(doc.uri);
      const uri = doc.uri.toString();
      if (!ready || !opened.delete(uri)) return;
      notify("textDocument/didClose", { textDocument: { uri } });
    }),
    vscode.languages.registerCompletionItemProvider("killer", {
      provideCompletionItems(doc, position) {
        return featureRequest("textDocument/completion", { textDocument: docId(doc), position: pos(position) })
          .then((res) => {
            const items = Array.isArray(res) ? res : (res && res.items) || [];
            return items.map((i) => {
              const it = new vscode.CompletionItem(i.label, i.kind ? i.kind - 1 : undefined);
              it.detail = i.detail;
              if (i.insertText) it.insertText = i.insertText;
              if (i.documentation) it.documentation = new vscode.MarkdownString(hoverText(i.documentation));
              return it;
            });
          });
      },
    }),
    vscode.languages.registerHoverProvider("killer", {
      provideHover(doc, position) {
        return featureRequest("textDocument/hover", { textDocument: docId(doc), position: pos(position) })
          .then((res) => {
            const text = res && hoverText(res.contents);
            if (!text) return null;
            return new vscode.Hover(new vscode.MarkdownString(text), res.range ? toRange(res.range) : undefined);
          });
      },
    }),
    vscode.languages.registerDefinitionProvider("killer", {
      provideDefinition(doc, position) {
        return featureRequest("textDocument/definition", { textDocument: docId(doc), position: pos(position) })
          .then((res) => {
            if (!res) return null;
            const locs = Array.isArray(res) ? res : [res];
            return locs.map((l) => new vscode.Location(vscode.Uri.parse(l.uri || l.targetUri), toRange(l.range || l.targetSelectionRange)));
          });
      },
    }),
    vscode.languages.registerDocumentSymbolProvider("killer", {
      provideDocumentSymbols(doc) {
        return featureRequest("textDocument/documentSymbol", { textDocument: docId(doc) })
          .then((res) => (res || []).filter((s) => s.location).map((s) =>
            new vscode.SymbolInformation(s.name, Math.max(0, (s.kind || 1) - 1), s.containerName || "",
              new vscode.Location(vscode.Uri.parse(s.location.uri), toRange(s.location.range)))));
      },
    }),
    vscode.commands.registerCommand("killer.restartServer", () => {
      stopServer().then(() => { readyPromise = startServer(context); });
    })
  );

  readyPromise = startServer(context);
  // Exported API (used by the smoke test): whether the server came up and what was launched.
  return {
    serverReady: () => readyPromise,
    serverCommand: () => serverCommand,
  };
}

function stopServer() {
  if (!child) return Promise.resolve();
  const proc = child;
  const done = new Promise((resolve) => {
    const t = setTimeout(() => { try { proc.kill(); } catch (e) { /* already gone */ } resolve(); }, 2000);
    proc.once("exit", () => { clearTimeout(t); resolve(); });
  });
  request("shutdown", null)
    .catch(() => {})
    .then(() => notify("exit", null));
  return done.then(() => { if (child === proc) failServer("stopped"); });
}

function deactivate() {
  return stopServer();
}

module.exports = { activate, deactivate };
