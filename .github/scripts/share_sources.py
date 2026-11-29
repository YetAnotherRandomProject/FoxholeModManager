#!/usr/bin/env python3
"""Add the sources shared from the app ("Share my sources") to sources.json.

Run by .github/workflows/share-sources.yml when an issue containing the
`fmm-share-sources` marker is opened. Everything in the issue is untrusted input:
only itch.io project URLs are accepted automatically, and the name / author /
description come from the itch.io page itself, not from the issue.

A source is accepted when:
- its URL is an itch.io project page (https://<author>.itch.io/<project>),
- it is not already in sources.json,
- the page exists and is about Foxhole,
- it offers at least one file that can be a mod (.pak, .zip, or an upload whose
  display name has no extension, as the app accepts them).

Outputs (in $RUNNER_TEMP, or ./share-out when run locally):
- report.md: comment posted on the issue,
- commit-message.txt: commit message with the issue author as co-author,
- close: "yes" when nothing is left for a maintainer to review.
GitHub output `added`: number of sources added.

Local test: python .github/scripts/share_sources.py --body-file issue.md --user someone --user-id 1 --dry-run
"""

import argparse
import html
import http.cookiejar
import json
import os
import re
import sys
import urllib.parse
import urllib.request

SOURCES = "sources.json"
BLOCKLIST = ".github/sources-blocklist.txt"
# itch.io tags of software that is not a mod (other mod managers, launchers...)
TOOL_TAGS = {"tool", "tools", "mod-manager", "modmanager", "mod-loader", "launcher", "utility", "software", "modding-tool"}
EXECUTABLES = (".exe", ".msi", ".appimage", ".dmg", ".sh", ".bat", ".apk", ".deb", ".rpm")
MARKER = "fmm-share-sources"
MAX_SOURCES = 25
UA = "FoxholeModManager-share-sources (+https://github.com/YetAnotherRandomProject/FoxholeModManager)"
ITCH_PAGE = re.compile(r"^https?://([a-z0-9][a-z0-9-]*)\.itch\.io/([a-z0-9][a-z0-9_-]*)/?$", re.I)


# ---------------------------------------------------------------- issue parsing

def parse_issue(body: str) -> list:
    """The app puts the sources in a ```json block: {"sources": [{"url": ..., "name": ...}]}."""
    if MARKER not in body:
        return []
    m = re.search(r"```json\s*(\{.*?\})\s*```", body, re.S)
    if not m:
        raise ValueError("no ```json block with the sources")
    data = json.loads(m.group(1))
    items = data.get("sources", [])
    if not isinstance(items, list):
        raise ValueError("`sources` must be a list")
    out = []
    for it in items[:MAX_SOURCES]:
        if isinstance(it, dict) and isinstance(it.get("url"), str):
            out.append({k: str(it.get(k, ""))[:300] for k in ("url", "name", "author")})
    return out


def normalize_itch(url: str):
    m = ITCH_PAGE.match(url.strip())
    if not m:
        return None
    return f"https://{m.group(1).lower()}.itch.io/{m.group(2).lower()}"


# ---------------------------------------------------------------- itch.io

class Itch:
    def __init__(self):
        self.opener = urllib.request.build_opener(
            urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

    def get(self, url, data=None):
        req = urllib.request.Request(url, data=data, headers={"User-Agent": UA})
        with self.opener.open(req, timeout=30) as r:
            return r.read().decode("utf-8", "replace")

    def page(self, url):
        return self.get(url)

    def file_names(self, url, page_html):
        """Names of the uploads, through the public download page (as the app does)."""
        page = page_html
        if "data-upload_id" not in page:
            csrf = re.search(r'name="csrf_token" value="([^"]+)"', page)
            if not csrf:
                return []
            data = urllib.parse.urlencode({"csrf_token": csrf.group(1)}).encode()
            j = json.loads(self.get(url.rstrip("/") + "/download_url", data=data))
            if not j.get("url"):
                return []
            page = self.get(j["url"])
        names = re.findall(r'<strong\b[^>]*\bclass="name"[^>]*>([^<]*)</strong>', page)
        return [html.unescape(n).strip() for n in names]


def meta(page, prop):
    m = re.search(rf'<meta content="([^"]*)" (?:property|name)="{prop}"', page)
    return html.unescape(m.group(1)).strip() if m else ""


def page_info(page, url):
    title = re.search(r'<h1[^>]*class="game_title"[^>]*>([^<]+)<', page)
    name = html.unescape(title.group(1)).strip() if title else ""
    author = re.search(r"<td>Authors?</td><td><a[^>]*>([^<]+)</a>", page)
    author = html.unescape(author.group(1)).strip() if author else ITCH_PAGE.match(url).group(1)
    description = meta(page, "og:description")
    tags = [html.unescape(t).strip().lower() for t in re.findall(r'href="https://itch\.io/[^"]*tag-[^"]*">([^<]+)</a>', page)]
    category = re.search(r"<td>Category</td><td>(.*?)</td>", page)
    category = re.sub(r"<[^>]+>", "", category.group(1)).strip() if category else ""
    return name, author, description, tags, category


def about_foxhole(page, name, description, tags):
    text = " ".join([name, description, " ".join(tags), meta(page, "twitter:title")]).lower()
    if "foxhole" in text:
        return True
    # otherwise the author's description of the project must talk about it
    i = page.find("formatted_description")
    if i < 0:
        return False
    section = page[i:]
    end = min([j for j in (section.find(m) for m in ("more_information_toggle", "game_info_panel_widget")) if j > 0] or [len(section)])
    return "foxhole" in section[:end].lower()


def is_mod_file(name: str) -> bool:
    """Same rule as providers::is_supported_name in the app."""
    l = name.strip().lower()
    if l.endswith(".pak"):
        return len(l.rsplit("/", 1)[-1]) > 4
    if l.endswith(".zip"):
        return True
    if "." in l:
        ext = l.rsplit(".", 1)[1]
        return not (1 <= len(ext) <= 8) or ext.isdigit()
    return True


def strip_game_prefix(s: str) -> str:
    """Same rules as strip_game_prefix in src/providers/info.rs."""
    t = "".join(ch for ch in s if ch not in "​‌‍﻿").strip()
    for p in ("foxhole:", "foxhole |", "foxhole -", "foxhole –", "[foxhole]"):
        if t.lower().startswith(p) and t[len(p):].strip():
            t = t[len(p):].strip()
            break
    for p in (" - foxhole mod", " | foxhole mod", " - foxhole", " | foxhole", " – foxhole mod", " – foxhole"):
        if t.lower().endswith(p) and len(t) > len(p):
            t = t[: -len(p)].strip()
            break
    return t.lstrip("|-– ").strip()


def make_id(url: str, used: set) -> str:
    m = ITCH_PAGE.match(url)
    base = re.sub(r"[^a-z0-9-]+", "-", m.group(2).lower()).strip("-") or "mod"
    out, k = base, 2
    while out in used:
        out = f"{base}-{m.group(1).lower()}" if k == 2 else f"{base}-{k}"
        k += 1
    return out


# ---------------------------------------------------------------- main

def esc(text: str) -> str:
    """Untrusted text in the issue comment: inline code, no mentions or markup."""
    t = " ".join(text.replace("`", "'").split())[:200]
    return f"`{t}`" if t else "`?`"


def known_keys(reg):
    keys = set()
    for m in reg["mods"]:
        url = m.get("source", {}).get("url", "")
        n = normalize_itch(url)
        keys.add(n or url.strip().rstrip("/").lower())
    return keys


def run(body, user, user_id, issue, dry_run, out_dir, itch=None):
    itch = itch or Itch()
    reg = json.load(open(SOURCES, encoding="utf-8"))
    known = known_keys(reg)
    blocked = set()
    if os.path.exists(BLOCKLIST):
        for line in open(BLOCKLIST, encoding="utf-8"):
            line = line.split("#", 1)[0].strip()
            if line:
                blocked.add(normalize_itch(line) or line.rstrip("/").lower())
    used_ids = {m["id"] for m in reg["mods"]}
    added, rejected, review = [], [], []

    try:
        items = parse_issue(body)
    except ValueError as e:
        items = []
        rejected.append(("—", f"issue illisible : {e}"))

    for it in items:
        url = it["url"].strip()
        label = it["name"] or url
        norm = normalize_itch(url)
        if not norm:
            review.append((label, url, "pas une page itch.io : vérification manuelle"))
            continue
        if norm in known:
            rejected.append((label, "déjà dans la liste"))
            continue
        if norm in blocked:
            rejected.append((label, "refusée par les mainteneurs"))
            continue
        try:
            page = itch.page(norm)
        except Exception as e:  # 404, network...
            rejected.append((label, f"page inaccessible ({e})"))
            continue
        name, author, description, tags, category = page_info(page, norm)
        if not about_foxhole(page, name, description, tags):
            rejected.append((label, "la page ne concerne pas Foxhole"))
            continue
        if TOOL_TAGS & set(tags):
            rejected.append((label, "c'est un outil, pas un mod (tags : " + ", ".join(sorted(TOOL_TAGS & set(tags))) + ")"))
            continue
        try:
            files = itch.file_names(norm, page)
        except Exception as e:
            rejected.append((label, f"liste des fichiers inaccessible ({e})"))
            continue
        usable = [f for f in files if is_mod_file(f)]
        if not usable:
            rejected.append((label, "aucun fichier de mod (.pak ou .zip)"))
            continue
        if any(f.lower().endswith(EXECUTABLES) for f in files):
            review.append((label, norm, "propose aussi des programmes (.exe…) : vérification manuelle"))
            continue
        if category and category.lower() != "game mod":
            review.append((label, norm, f"catégorie itch.io « {category} » : vérification manuelle"))
            continue
        entry = {
            "id": make_id(norm, used_ids),
            "name": strip_game_prefix(name or it["name"] or norm.rsplit("/", 1)[1]),
            "author": author or it["author"],
            "description": strip_game_prefix(description)[:300],
            "source": {"type": "itch", "url": norm},
            "tags": [t for t in tags if t != "foxhole"][:8],
        }
        if not entry["description"]:
            del entry["description"]
        used_ids.add(entry["id"])
        known.add(norm)
        reg["mods"].append(entry)
        added.append((entry["name"], norm, len(usable)))

    if added and not dry_run:
        with open(SOURCES, "w", encoding="utf-8", newline="\n") as f:
            json.dump(reg, f, ensure_ascii=False, indent=2)
            f.write("\n")

    # commit message, with the person who shared as co-author
    lines = [f"Add {len(added)} source(s) shared in #{issue}", ""]
    lines += [f"- {n} ({u})" for n, u, _ in added]
    if user and user_id:
        lines += ["", f"Co-authored-by: {user} <{user_id}+{user}@users.noreply.github.com>"]
    commit = "\n".join(lines) + "\n"

    report = ["Merci pour le partage ! / Thanks for sharing!", ""]
    if added:
        report += ["**Ajoutées à la liste / Added:**", ""]
        report += [f"- {esc(n)} — {u} ({k} fichier(s))" for n, u, k in added]
        report.append("")
    if review:
        report += ["**À vérifier par un mainteneur / Needs a maintainer review:**", ""]
        report += [f"- {esc(n)} — {esc(u)} — {why}" for n, u, why in review]
        report.append("")
    if rejected:
        report += ["**Non ajoutées / Not added:**", ""]
        report += [f"- {esc(n)} — {why}" for n, why in rejected]
        report.append("")
    if added:
        report.append("Les apps les verront à la prochaine actualisation de la liste. / Apps will see them on the next list refresh.")

    os.makedirs(out_dir, exist_ok=True)
    open(os.path.join(out_dir, "report.md"), "w", encoding="utf-8").write("\n".join(report) + "\n")
    open(os.path.join(out_dir, "commit-message.txt"), "w", encoding="utf-8").write(commit)
    open(os.path.join(out_dir, "close"), "w").write("no" if review else "yes")
    gh_out = os.environ.get("GITHUB_OUTPUT")
    if gh_out:
        with open(gh_out, "a") as f:
            f.write(f"added={len(added)}\n")
    return added, rejected, review


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--body-file")
    ap.add_argument("--user", default=os.environ.get("ISSUE_USER", ""))
    ap.add_argument("--user-id", default=os.environ.get("ISSUE_USER_ID", ""))
    ap.add_argument("--issue", default=os.environ.get("ISSUE_NUMBER", "0"))
    ap.add_argument("--dry-run", action="store_true")
    a = ap.parse_args()
    body = open(a.body_file, encoding="utf-8").read() if a.body_file else os.environ.get("ISSUE_BODY", "")
    out_dir = os.environ.get("RUNNER_TEMP") or "share-out"
    added, rejected, review = run(body, a.user, a.user_id, a.issue, a.dry_run, out_dir)
    print(f"added {len(added)}, rejected {len(rejected)}, to review {len(review)}")
    for x in added + rejected + review:
        print(" ", x)


if __name__ == "__main__":
    sys.exit(main())
