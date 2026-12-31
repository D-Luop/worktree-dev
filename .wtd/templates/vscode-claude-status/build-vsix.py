#!/usr/bin/env python3
"""Package this extension into a .vsix (a zip with the VSCode extension layout) using only the
stdlib — no vsce/npm needed. install.sh runs it and installs the result; run it by hand to test:

    python build-vsix.py [--version X.Y.Z] [--out <file.vsix>]

The version is derived: package.json's version with its patch raised by the number of commits that
touched this folder, so it moves whenever the source does. Don't bump package.json by hand, and
don't commit the .vsix (it's gitignored). Writes claude-status-<version>.vsix next to this script,
replacing any older build. The release pipeline passes --version (the release's X.Y.Z) and --out."""
import argparse
import json
import os
import re
import subprocess
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))

ap = argparse.ArgumentParser()
ap.add_argument("--version", help="explicit X.Y.Z instead of the git-derived version")
ap.add_argument("--out", help="output .vsix path")
ap.add_argument("--instance", help="build the extension of the isolated install with this name: its own id and commands")
args = ap.parse_args()
if args.instance and not re.fullmatch(r"[a-z0-9]{1,24}", args.instance):
    sys.exit("ABORT: --instance takes lowercase letters and digits")

# Gate: the webviews' inline <script> blocks must parse. A syntax error there (e.g. an unescaped
# apostrophe in a concatenated HTML string) ships a panel that renders but is silently dead.
if subprocess.call(["node", os.path.join(HERE, "check-webview.js")]) != 0:
    sys.exit("ABORT: webview script parse check failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-wslpath.js")]) != 0:
    sys.exit("ABORT: WSL path/command checks failed — not building the vsix")

if subprocess.call(["node", os.path.join(HERE, "check-peers.js")]) != 0:
    sys.exit("ABORT: peer worktree checks failed — not building the vsix")

if subprocess.call(["node", os.path.join(HERE, "check-boards.js")]) != 0:
    sys.exit("ABORT: board grouping checks failed — not building the vsix")

if subprocess.call(["node", os.path.join(HERE, "check-markdown.js")]) != 0:
    sys.exit("ABORT: markdown / preview checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-costs.js")]) != 0:
    sys.exit("ABORT: cost checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-sharedshell.js")]) != 0:
    sys.exit("ABORT: shared shell checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-termlog.js")]) != 0:
    sys.exit("ABORT: shell log checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-codexinstall.js")]) != 0:
    sys.exit("ABORT: Codex install checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-accountsides.js")]) != 0:
    sys.exit("ABORT: account checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-login.js")]) != 0:
    sys.exit("ABORT: account sign-in checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-newsession.js")]) != 0:
    sys.exit("ABORT: New Session paste checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-pickicons.js")]) != 0:
    sys.exit("ABORT: New Session icon checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-gitrun.js")]) != 0:
    sys.exit("ABORT: git runner checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-wslfs.js")]) != 0:
    sys.exit("ABORT: WSL file checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-openreq.js")]) != 0:
    sys.exit("ABORT: open request checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-update.js")]) != 0:
    sys.exit("ABORT: update checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-syntax.js")]) != 0:
    sys.exit("ABORT: syntax color checks failed — not building the vsix")
if subprocess.call(["node", os.path.join(HERE, "check-diff.js")]) != 0:
    sys.exit("ABORT: diff checks failed — not building the vsix")

pkg = json.load(open(os.path.join(HERE, "package.json"), encoding="utf-8"))


def derived_version(base):
    try:
        n = int(subprocess.check_output(["git", "rev-list", "--count", "HEAD", "--", "."], cwd=HERE,
                                        stderr=subprocess.DEVNULL, text=True).strip())
    except (OSError, subprocess.CalledProcessError, ValueError):
        return base
    major, minor, patch = base.split(".")
    return f"{major}.{minor}.{int(patch) + n}"


VERSION = args.version or derived_version(pkg["version"])
pkg["version"] = VERSION
INSTANCE = args.instance


def renamed(text):
    """An isolated install's extension sits beside the regular one: no id may be shared."""
    if not INSTANCE:
        return text
    text = text.replace("claudeStatus.", f"claudeStatus_{INSTANCE}.").replace("'claudeStatus'", f"'claudeStatus_{INSTANCE}'")
    text = text.replace("local.claude-status", f"local.claude-status-{INSTANCE}")
    return text


if INSTANCE:
    pkg["wtdInstance"] = INSTANCE
    pkg["name"] += f"-{INSTANCE}"
    pkg["displayName"] = f"WorkTreeDev ({INSTANCE})"
    for c in pkg["contributes"]["viewsContainers"]["secondarySidebar"]:
        old, c["id"] = c["id"], f"{c['id']}_{INSTANCE}"
        c["title"] += f" ({INSTANCE})"
        pkg["contributes"]["views"][c["id"]] = pkg["contributes"]["views"].pop(old)
    for views in pkg["contributes"]["views"].values():
        for v in views:
            v["name"] = v["contextualTitle"] = f"{v['name']} ({INSTANCE})"
            v["when"] = "claudeStatus.active"
    for c in pkg["contributes"]["commands"]:
        c["category"] = f"WorkTreeDev ({INSTANCE})"
        c["enablement"] = "claudeStatus.active"
    for k in pkg["contributes"]["keybindings"]:
        k["when"] += " && claudeStatus.active"
NAME, PUBLISHER = pkg["name"], pkg["publisher"]

CONTENT_TYPES = (
    '<?xml version="1.0" encoding="utf-8"?>\n'
    '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
    '<Default Extension="json" ContentType="application/json"/>'
    '<Default Extension="js" ContentType="application/javascript"/>'
    '<Default Extension="md" ContentType="text/markdown"/>'
    '<Default Extension="vsixmanifest" ContentType="text/xml"/>'
    '<Default Extension="txt" ContentType="text/plain"/>'
    '<Default Extension="css" ContentType="text/css"/>'
    '<Default Extension="html" ContentType="text/html"/>'
    '<Default Extension="ttf" ContentType="font/ttf"/></Types>'
)
MANIFEST = (
    '<?xml version="1.0" encoding="utf-8"?>\n'
    '<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">'
    "<Metadata>"
    f'<Identity Language="en-US" Id="{NAME}" Version="{VERSION}" Publisher="{PUBLISHER}"/>'
    f"<DisplayName>{pkg['displayName']}</DisplayName>"
    "<Description>Worktree status + dev workflow summary (cross-platform).</Description>"
    "</Metadata>"
    '<Installation><InstallationTarget Id="Microsoft.VisualStudio.Code"/></Installation>'
    '<Assets><Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true"/></Assets>'
    "</PackageManifest>"
)

if args.out:
    out = os.path.abspath(args.out)
else:
    out = os.path.join(HERE, f"{NAME}-{VERSION}.vsix")
    for f in os.listdir(HERE):
        if f.startswith(f"{NAME}-") and f.endswith(".vsix"):
            os.remove(os.path.join(HERE, f))
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("[Content_Types].xml", CONTENT_TYPES)
    z.writestr("extension.vsixmanifest", MANIFEST)
    z.writestr("extension/package.json", renamed(json.dumps(pkg, indent=2, ensure_ascii=False)) + "\n")
    for f in ("extension.js", "gitview.js", "gitparse.js", "changespanel.js", "changes.html", "markdown.js", "mddiff.js", "previews.js", "wslfiles.js", "fileicons.js", "settings.js", "codexinstall.js", "accountsides.js", "identities.js", "resources.js", "wslpath.js", "peers.js", "boards.js", "termlog.js", "sharedshell.js", "costs.js", "newsession.js", "pickicons.js", "login.js", "base.js", "gitrun.js", "wslfs.js", "openreq.js", "generated.js", "comments.js", "syntax.js", "README.md", "LICENSE"):
        z.writestr(f"extension/{f}", renamed(open(os.path.join(HERE, f), encoding="utf-8").read()))
    # bundled codicons (toolbar / row icons) + their licenses
    for f in sorted(os.listdir(os.path.join(HERE, "media"))):
        z.write(os.path.join(HERE, "media", f), f"extension/media/{f}")

print(f"wrote {out}")
