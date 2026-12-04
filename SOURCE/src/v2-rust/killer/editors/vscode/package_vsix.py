"""Build the Killer VS Code extension as a .vsix without Node, npm or vsce.

A .vsix is an OPC (Open Packaging Conventions) zip laid out the way `vsce package` lays it out:

    [Content_Types].xml        one <Default> per file extension in the package
    extension.vsixmanifest     PackageManifest 2.0.0 (identity, engine, assets)
    extension/package.json     the extension manifest VS Code reads
    extension/...              the rest of the extension files

The output is deterministic: entries are sorted, timestamps are fixed (1980-01-01), permissions are
fixed and entries are stored uncompressed, so the same sources always give byte-identical files.

Usage:
    python package_vsix.py [--out PATH_OR_DIR] [--check]

`--check` only validates package.json and the client, it writes nothing. Exit code 0 on success,
1 with one `error:` line per problem otherwise.
"""
import argparse
import json
import os
import re
import sys
import zipfile
from xml.sax.saxutils import escape

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(os.path.dirname(HERE))

# Files and folders shipped inside extension/ (everything else - tests, this script - stays out).
INCLUDE_FILES = ["package.json", "README.md", "language-configuration.json"]
INCLUDE_DIRS = ["client", "syntaxes", "snippets"]
LICENSE_SRC = os.path.join(CRATE, "LICENSE")

# Modules an extension may require() with no node_modules folder: Node built-ins and `vscode`.
NODE_BUILTINS = set("""
assert buffer child_process cluster console constants crypto dgram dns events fs http http2 https
module net os path perf_hooks process punycode querystring readline stream string_decoder timers
tls tty url util v8 vm worker_threads zlib
""".split())

CONTENT_TYPES = {
    ".json": "application/json",
    ".js": "application/javascript",
    ".md": "text/markdown",
    ".txt": "text/plain",
    ".vsixmanifest": "text/xml",
    ".xml": "text/xml",
    ".png": "image/png",
}

FIXED_TIME = (1980, 1, 1, 0, 0, 0)
SEMVER = re.compile(r"^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$")
NAME = re.compile(r"^[a-z0-9][a-z0-9-]*$")


def read_json(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def required_modules(js_text):
    """Every module name passed to require("...") in a JS source."""
    return re.findall(r"""\brequire\(\s*["']([^"']+)["']\s*\)""", js_text)


def validate(pkg):
    """Check the package.json fields VS Code (and vsce) require. Returns a list of error strings."""
    errors = []
    for field in ("name", "version", "publisher", "engines", "main", "displayName", "description"):
        if field not in pkg:
            errors.append(f"package.json: missing '{field}'")
    if errors:
        return errors
    if not NAME.match(pkg["name"]):
        errors.append(f"package.json: name '{pkg['name']}' must be lowercase letters, digits and '-'")
    if not NAME.match(pkg["publisher"]):
        errors.append(f"package.json: publisher '{pkg['publisher']}' must be lowercase letters, digits and '-'")
    if not SEMVER.match(pkg["version"]):
        errors.append(f"package.json: version '{pkg['version']}' is not semver")
    engine = pkg["engines"].get("vscode") if isinstance(pkg["engines"], dict) else None
    if not engine or not re.match(r"^[\^~]?\d+\.\d+\.\d+$", engine):
        errors.append("package.json: engines.vscode must be a version range like ^1.60.0")
    events = pkg.get("activationEvents")
    contributes = pkg.get("contributes")
    if not events and not contributes:
        errors.append("package.json: needs activationEvents or contributes")
    if pkg.get("main") and not events:
        errors.append("package.json: 'main' is set but activationEvents is empty")
    if not isinstance(events or [], list):
        errors.append("package.json: activationEvents must be a list")

    main = os.path.normpath(os.path.join(HERE, pkg["main"]))
    if not os.path.isfile(main):
        errors.append(f"package.json: main '{pkg['main']}' does not exist")
    else:
        with open(main, encoding="utf-8") as f:
            js = f.read()
        for mod in required_modules(js):
            if mod != "vscode" and mod not in NODE_BUILTINS and not mod.startswith("node:") and not mod.startswith("."):
                errors.append(f"{pkg['main']}: require('{mod}') needs an npm package; the extension must have no dependencies")
        if "activate" not in js:
            errors.append(f"{pkg['main']}: does not export activate")
    if pkg.get("dependencies"):
        errors.append("package.json: 'dependencies' would need node_modules, which this packager does not bundle")

    contrib = contributes or {}
    paths = []
    for lang in contrib.get("languages", []):
        if "configuration" in lang:
            paths.append(lang["configuration"])
    for key in ("grammars", "snippets"):
        for item in contrib.get(key, []):
            paths.append(item.get("path", ""))
    for rel in paths:
        if not os.path.isfile(os.path.join(HERE, rel)):
            errors.append(f"package.json: contributed file '{rel}' does not exist")
    for cmd in contrib.get("commands", []):
        if f"onCommand:{cmd['command']}" not in (events or []):
            errors.append(f"package.json: command {cmd['command']} has no onCommand activation event")
    return errors


def collect_files():
    """(archive path under extension/, absolute source path) for every shipped file, sorted."""
    files = []
    for rel in INCLUDE_FILES:
        files.append((rel, os.path.join(HERE, rel)))
    for d in INCLUDE_DIRS:
        for dirpath, _dirs, names in os.walk(os.path.join(HERE, d)):
            for n in names:
                full = os.path.join(dirpath, n)
                files.append((os.path.relpath(full, HERE).replace(os.sep, "/"), full))
    if os.path.isfile(LICENSE_SRC):
        files.append(("LICENSE.txt", LICENSE_SRC))
    return sorted(files)


def vsixmanifest(pkg, has_license):
    engine = pkg["engines"]["vscode"]
    tags = sorted(set(["killer", "__ext_killer"] + [l["id"] for l in pkg.get("contributes", {}).get("languages", [])]
                      + (["snippet"] if pkg.get("contributes", {}).get("snippets") else [])))
    repo = pkg.get("repository", {})
    repo_url = repo.get("url", "") if isinstance(repo, dict) else str(repo)
    props = [
        ("Microsoft.VisualStudio.Code.Engine", engine),
        ("Microsoft.VisualStudio.Code.ExtensionDependencies", ""),
        ("Microsoft.VisualStudio.Code.ExtensionPack", ""),
        ("Microsoft.VisualStudio.Code.ExtensionKind", "workspace"),
        ("Microsoft.VisualStudio.Code.LocalizedLanguages", ""),
    ]
    if repo_url:
        props += [("Microsoft.VisualStudio.Services.Links.Source", repo_url),
                  ("Microsoft.VisualStudio.Services.Links.GitHub", repo_url)]
    props += [("Microsoft.VisualStudio.Services.GitHubFlavoredMarkdown", "true"),
              ("Microsoft.VisualStudio.Services.Content.Pricing", "Free")]
    lines = [
        '<?xml version="1.0" encoding="utf-8"?>',
        '<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011" '
        'xmlns:d="http://schemas.microsoft.com/developer/vsx-schema-design/2011">',
        "  <Metadata>",
        f'    <Identity Language="en-US" Id="{escape(pkg["name"])}" Version="{escape(pkg["version"])}" '
        f'Publisher="{escape(pkg["publisher"])}" />',
        f"    <DisplayName>{escape(pkg['displayName'])}</DisplayName>",
        f'    <Description xml:space="preserve">{escape(pkg["description"])}</Description>',
        f"    <Tags>{escape(','.join(tags))}</Tags>",
        f"    <Categories>{escape(','.join(pkg.get('categories', [])))}</Categories>",
        "    <GalleryFlags>Public</GalleryFlags>",
        "    <Properties>",
    ]
    lines += [f'      <Property Id="{k}" Value="{escape(v, {chr(34): "&quot;"})}" />' for k, v in props]
    lines.append("    </Properties>")
    if has_license:
        lines.append("    <License>extension/LICENSE.txt</License>")
    lines += [
        "  </Metadata>",
        "  <Installation>",
        '    <InstallationTarget Id="Microsoft.VisualStudio.Code" />',
        "  </Installation>",
        "  <Dependencies />",
        "  <Assets>",
        '    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true" />',
        '    <Asset Type="Microsoft.VisualStudio.Services.Content.Details" Path="extension/README.md" Addressable="true" />',
    ]
    if has_license:
        lines.append('    <Asset Type="Microsoft.VisualStudio.Services.Content.License" Path="extension/LICENSE.txt" Addressable="true" />')
    lines += ["  </Assets>", "</PackageManifest>", ""]
    return "\n".join(lines)


def content_types(names):
    exts = sorted({os.path.splitext(n)[1].lower() for n in names if os.path.splitext(n)[1]})
    lines = ['<?xml version="1.0" encoding="utf-8"?>',
             '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">']
    for ext in exts:
        ctype = CONTENT_TYPES.get(ext, "application/octet-stream")
        lines.append(f'  <Default Extension="{ext}" ContentType="{ctype}" />')
    lines += ["</Types>", ""]
    return "\n".join(lines)


def add(zf, name, data):
    info = zipfile.ZipInfo(name, date_time=FIXED_TIME)
    info.compress_type = zipfile.ZIP_STORED
    info.create_system = 3  # unix, so the mode below is honoured everywhere
    info.external_attr = 0o100644 << 16
    zf.writestr(info, data)


def build(out_path, pkg):
    files = collect_files()
    entries = [("extension/" + rel, open(src, "rb").read()) for rel, src in files]
    manifest = vsixmanifest(pkg, any(rel == "LICENSE.txt" for rel, _ in files))
    names = ["extension.vsixmanifest"] + [n for n, _ in entries]
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    tmp = out_path + ".tmp"
    with zipfile.ZipFile(tmp, "w") as zf:
        add(zf, "[Content_Types].xml", content_types(names).encode("utf-8"))
        add(zf, "extension.vsixmanifest", manifest.encode("utf-8"))
        for name, data in entries:
            add(zf, name, data)
    os.replace(tmp, out_path)
    return names


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--out", help="output .vsix file or directory (default: editors/vscode/dist/)")
    ap.add_argument("--check", action="store_true", help="validate only, write nothing")
    args = ap.parse_args(argv)

    pkg = read_json(os.path.join(HERE, "package.json"))
    errors = validate(pkg)
    for rel, src in collect_files():
        if rel.endswith(".json"):
            try:
                read_json(src)
            except ValueError as e:
                errors.append(f"{rel}: invalid JSON: {e}")
    if errors:
        for e in errors:
            print("error: " + e, file=sys.stderr)
        return 1
    if args.check:
        print("ok: package.json and client validated")
        return 0

    file_name = f"{pkg['name']}-{pkg['version']}.vsix"
    out = args.out or os.path.join(HERE, "dist")
    if os.path.isdir(out) or out.endswith(("/", "\\")) or not out.lower().endswith(".vsix"):
        out = os.path.join(out, file_name)
    names = build(out, pkg)
    print(f"wrote {os.path.abspath(out)} ({len(names) + 1} entries, {os.path.getsize(out)} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
