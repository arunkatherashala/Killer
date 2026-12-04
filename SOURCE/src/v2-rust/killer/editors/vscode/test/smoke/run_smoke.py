"""Install the packaged .vsix into a throw-away VS Code profile and run test/smoke/index.js in it.

Never touches the real VS Code profile: every `code` call gets --extensions-dir and --user-data-dir
pointing below --work, and the settings file written there is the only configuration used.
VS Code opens a window for the duration of the test and closes it itself when run() settles; if it
does not finish within --timeout the process this script started (and only that one) is killed.

    python test/smoke/run_smoke.py --killer PATH/TO/killer.exe [--vsix FILE] [--work DIR] [--code Code.exe]
    python test/smoke/run_smoke.py --no-server      # missing server: language id and snippets still work

Exit code 0 when every check passed. Prints the checks as JSON.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
EXT_ROOT = os.path.dirname(os.path.dirname(HERE))
EXT_ID = "killer-lang.killer-lang"


def find_code_exe():
    cli = shutil.which("code")
    if cli:
        # .../Microsoft VS Code/bin/code(.cmd) -> .../Microsoft VS Code/Code.exe
        root = os.path.dirname(os.path.dirname(os.path.realpath(cli)))
        for name in ("Code.exe", "code"):
            p = os.path.join(root, name)
            if os.path.isfile(p):
                return p
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--killer", default="killer", help="killer executable used as `killer lsp`")
    ap.add_argument("--vsix", help="package to test (default: build one with package_vsix.py)")
    ap.add_argument("--work", default=os.path.join(EXT_ROOT, "dist", "smoke"), help="scratch folder")
    ap.add_argument("--code", help="path to Code.exe (default: next to the `code` CLI on PATH)")
    ap.add_argument("--timeout", type=int, default=180)
    ap.add_argument("--no-server", action="store_true",
                    help="point killer.server.path at a missing file and check the extension still works")
    args = ap.parse_args()

    code_exe = args.code or find_code_exe()
    code_cli = shutil.which("code")
    if not code_exe or not code_cli:
        print("skip: VS Code (`code` on PATH) not found")
        return 2
    work = os.path.abspath(args.work)
    if os.path.exists(work):
        shutil.rmtree(work)
    ext_dir, user_dir, ws = (os.path.join(work, n) for n in ("extensions", "user-data", "workspace"))
    for d in (ext_dir, user_dir, ws):
        os.makedirs(d)

    vsix = args.vsix
    if not vsix:
        subprocess.run([sys.executable, os.path.join(EXT_ROOT, "package_vsix.py"), "--out", work], check=True)
        vsix = next(os.path.join(work, f) for f in os.listdir(work) if f.endswith(".vsix"))
    profile = ["--extensions-dir", ext_dir, "--user-data-dir", user_dir]
    inst = subprocess.run([code_cli, *profile, "--install-extension", vsix], capture_output=True, text=True,
                          timeout=120, shell=os.name == "nt")
    print(inst.stdout.strip())
    listed = subprocess.run([code_cli, *profile, "--list-extensions", "--show-versions"], capture_output=True,
                            text=True, timeout=60, shell=os.name == "nt").stdout.split()
    print("installed:", listed)
    if not any(l.startswith(EXT_ID + "@") for l in listed):
        print("error: extension not listed after install")
        return 1
    installed = next(os.path.join(ext_dir, d) for d in os.listdir(ext_dir) if d.startswith(EXT_ID + "-"))

    settings_dir = os.path.join(user_dir, "User")
    os.makedirs(settings_dir, exist_ok=True)
    with open(os.path.join(settings_dir, "settings.json"), "w", encoding="utf-8") as f:
        json.dump({
            "killer.server.path": os.path.join(work, "no-such-killer.exe") if args.no_server else os.path.abspath(args.killer),
            "killer.server.args": ["lsp"],
            "security.workspace.trust.enabled": False,
            "telemetry.telemetryLevel": "off",
            "update.mode": "none",
            "extensions.autoCheckUpdates": False,
            "extensions.autoUpdate": False,
        }, f, indent=2)

    result_file = os.path.join(work, "smoke_result.json")
    env = dict(os.environ, KILLER_SMOKE_OUT=result_file, KILLER_SMOKE_WS=ws)
    env.pop("ELECTRON_RUN_AS_NODE", None)
    if args.no_server:
        env["KILLER_SMOKE_NO_SERVER"] = "1"
    cmd = [code_exe, *profile, "--extensionDevelopmentPath=" + installed, "--extensionTestsPath=" + HERE,
           "--disable-extensions", "--skip-welcome", "--skip-release-notes", "--disable-workspace-trust",
           "--disable-telemetry", "--disable-updates", "--new-window", ws]
    proc = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                            encoding="utf-8", errors="replace")
    try:
        log, _ = proc.communicate(timeout=args.timeout)
    except subprocess.TimeoutExpired:
        proc.kill()  # the process this script started; VS Code's own children exit with it
        log, _ = proc.communicate()
        print("error: VS Code smoke run timed out")
    with open(os.path.join(work, "vscode_output.log"), "w", encoding="utf-8") as f:
        f.write(log or "")
    if not os.path.isfile(result_file):
        print("error: no result file; VS Code output:\n" + (log or "")[-3000:])
        return 1
    with open(result_file, encoding="utf-8") as f:
        res = json.load(f)
    print(json.dumps(res, indent=2))
    print(f"VS Code exit code {proc.returncode}")
    return 0 if res.get("ok") and proc.returncode == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
