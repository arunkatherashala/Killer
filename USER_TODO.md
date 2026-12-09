# Your to-do list (things only you can do)

Claude does everything else. When you finish a step, tell Claude in the chat ("done: 1", for example).
Claude then checks it with read-only requests and ticks it off here.

Rules for every step:

- Use the **personal GitHub account** (arunkatherashala), never the LPL account.
- The office network blocks some GitHub actions. If a button fails at the office, do it from home Wi-Fi or a
  phone.

---

## 1. Stop the leftover mock server (2 minutes)

A test helper server from the Phase 2-3 agent is still running and locks the folder
`C:\Users\skathera\Downloads\wt_p23`. Claude may not stop processes it did not start, so do it yourself:

```powershell
Get-CimInstance Win32_Process -Filter "ProcessId=35852" | Select-Object ProcessId,Name,CommandLine
```

If the command line shows `mock_embed_server.py --port 8799`, stop it:

```powershell
Stop-Process -Id 35852
```

Then tell Claude, and it deletes the `wt_p23` folder.

## 2. Re-run a GitHub job when the macOS runner was not available (only when Claude asks)

Sometimes GitHub has no free macOS machine, and the job ends as "cancelled". This is not a code error. A re-run
is a write action, so you do it:

1. Open the run link that Claude gives you (github.com/arunkatherashala/Killer/actions/runs/...).
2. Click **Re-run jobs**, then **Re-run failed jobs**.
3. Tell Claude. It watches the result.

## 3. Decisions that are yours

Say the word in the chat and Claude starts. Nothing here runs without you.

| Topic | What it means | Say |
|---|---|---|
| #94 next speed idea | obj_methods is still 1.35x slower than Python. Hidden classes were measured and were not faster; the next idea is fused instructions for `this.x += 1`. | "start 94 fused" |
| #86 Ghost on hardware | Needs a low-power board (for example a Raspberry Pi). | Give the board details |
| Branch protection on `main` | GitHub > Settings > Branches: require CI to pass before merging. | "explain branch protection" |

---

## Done

- 2026-12-09: #95 (downloads, web lookups, image/vision on Killer's own HTTP client), #94b (light method calls) and
  the time dilation example merged; CI green; `main` fast-forwarded to dd15419.

- 2026-12-09: v1.0.0 released (https://github.com/arunkatherashala/Killer/releases/tag/v1.0.0). Claude checked the
  Windows archive: checksum, both `--version` outputs and a sample program.

- 2026-12-08: release notes pasted on the v1.0.0-rc.1 page (known-issue line) and the v1.0.0-rc.2 page ("What is
  new" section). Claude checked both pages: text exact, old text kept, both still pre-release.
