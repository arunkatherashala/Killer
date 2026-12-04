// Headless smoke test run inside VS Code's extension host (via --extensionTestsPath).
// Plain JS, only the `vscode` API and Node built-ins. Exported `run()` resolves on success (VS Code
// exits 0) and rejects on failure (exit code 1). Results are also written as JSON to
// $KILLER_SMOKE_OUT so the launcher can report them.
"use strict";

const fs = require("fs");
const path = require("path");
const vscode = require("vscode");

const EXT_ID = "killer-lang.killer-lang";

function sleep(ms) { return new Promise((r) => setTimeout(r, ms)); }

async function waitFor(what, fn, timeoutMs) {
  const end = Date.now() + timeoutMs;
  for (;;) {
    const v = await fn();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(200);
  }
}

async function run() {
  const results = { checks: [] };
  const out = process.env.KILLER_SMOKE_OUT;
  const check = (name, ok, detail) => {
    results.checks.push({ name, ok: !!ok, detail: detail === undefined ? null : detail });
    if (!ok) throw new Error(`${name} failed: ${JSON.stringify(detail)}`);
  };
  try {
    const dir = process.env.KILLER_SMOKE_WS;
    if (!dir) throw new Error("KILLER_SMOKE_WS (folder for the sample files) is not set");
    fs.mkdirSync(dir, { recursive: true });
    const bad = path.join(dir, "bad.killer");
    const good = path.join(dir, "good.killer");
    fs.writeFileSync(bad, "fn add(a, b) {\n  return a + b\n}\nprint(add(1, 2)\n");
    fs.writeFileSync(good, "fn add(a, b) {\n  return a + b\n}\nprint(add(1, 2))\n");

    const ext = vscode.extensions.getExtension(EXT_ID);
    check("extension is installed", ext, EXT_ID);
    check("extension version", ext.packageJSON.version, ext.packageJSON.version);

    const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(bad));
    await vscode.window.showTextDocument(doc);
    check("language id of .killer file", doc.languageId === "killer", doc.languageId);

    await waitFor("activation", () => ext.isActive, 15000);
    check("extension activated on onLanguage:killer", ext.isActive, true);
    const api = ext.exports;
    const up = await api.serverReady();
    if (process.env.KILLER_SMOKE_NO_SERVER) {
      // server path points at a missing executable: the extension must stay usable without it
      check("missing server reported, not started", up === false, api.serverCommand());
      await sleep(1000);
      check("no diagnostics without a server", vscode.languages.getDiagnostics(doc.uri).length === 0, null);
      const comp = await vscode.commands.executeCommand("vscode.executeCompletionItemProvider", doc.uri, new vscode.Position(4, 0));
      const labels = ((comp && comp.items) || []).map((i) => (typeof i.label === "string" ? i.label : i.label.label));
      check("snippets still offered", labels.includes("fn") && labels.includes("class"), labels.slice(0, 20));
      results.ok = true;
      return;
    }
    check("language server started", up, api.serverCommand());

    const diags = await waitFor("diagnostics", () => {
      const d = vscode.languages.getDiagnostics(doc.uri);
      return d.length ? d : null;
    }, 20000);
    check("diagnostics arrive from the server", diags.length > 0,
      diags.map((d) => ({ line: d.range.start.line, message: d.message, source: d.source })));
    check("diagnostic points at the unclosed call", diags[0].range.start.line === 3, diags[0].range.start.line);

    const gdoc = await vscode.workspace.openTextDocument(vscode.Uri.file(good));
    await vscode.window.showTextDocument(gdoc);
    await sleep(1500);
    const gd = vscode.languages.getDiagnostics(gdoc.uri);
    check("valid file has no errors", gd.length === 0, gd.map((d) => d.message));

    const hover = await vscode.commands.executeCommand("vscode.executeHoverProvider", gdoc.uri, new vscode.Position(3, 7));
    const hoverText = (hover || []).map((h) => h.contents.map((c) => c.value || String(c)).join(" ")).join(" ");
    check("hover on a call to add", hoverText.length > 0, hoverText.slice(0, 200));

    const defs = await vscode.commands.executeCommand("vscode.executeDefinitionProvider", gdoc.uri, new vscode.Position(3, 7));
    check("go-to-definition lands on line 0", (defs || []).some((l) => (l.range || l.targetRange).start.line === 0),
      (defs || []).map((l) => (l.range || l.targetRange).start.line));

    const comp = await vscode.commands.executeCommand("vscode.executeCompletionItemProvider", gdoc.uri, new vscode.Position(3, 0));
    const labels = ((comp && comp.items) || []).map((i) => (typeof i.label === "string" ? i.label : i.label.label));
    check("completion offers add", labels.includes("add"), labels.slice(0, 20));

    // edit: fix the bad file in memory and expect its diagnostics to clear (didChange round trip)
    const editor = await vscode.window.showTextDocument(doc);
    await editor.edit((e) => e.insert(new vscode.Position(3, 15), ")"));
    await waitFor("diagnostics to clear after edit", () => vscode.languages.getDiagnostics(doc.uri).length === 0, 20000);
    check("didChange clears diagnostics", true);
    await vscode.commands.executeCommand("workbench.action.files.revert");

    results.ok = true;
  } catch (e) {
    results.ok = false;
    results.error = e.message;
    throw e;
  } finally {
    if (out) fs.writeFileSync(out, JSON.stringify(results, null, 2));
  }
}

module.exports = { run };
