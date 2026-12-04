#!/usr/bin/env python3
"""setup-harness 引擎（单文件，Python 3.9+ 标准库）。

同一个文件有两种用法：
  - 在 skill 里（engine/harness.py，旁边有 ../harness/ 源码树）：detect / plan / apply / lint / absorb / registry / harvest，以及下面全部命令。
  - 装进目标仓（.harness/harness.py，没有源码树）：status / validate / gate / trace / role / caps / next / rules / doctor / links / uninstall / apply。

只读 git；写盘只发生在 apply，且先校验计划时的文件哈希、先备份、失败回滚。
退出码：0 正常；1 有错误；2 用法错误；3 角色未启用。
"""
import argparse
import contextlib
import datetime as _dt
import fnmatch
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path, PurePosixPath

SCHEMA = 1
PATHS_SCHEMA = 1
HERE = Path(__file__).resolve()
SKILL_ROOT = HERE.parent.parent
SRC = Path(os.environ.get("HARNESS_SRC") or (SKILL_ROOT / "harness")).resolve()
IN_SKILL = (SRC / "core" / "pack.json").is_file()
# 安装目录：默认 .harness；可被 --harness-dir 或脚本自身位置改写（如 .personal/harness）
HDIR_DEFAULT = ".harness"
HDIR_CANDIDATES = (HDIR_DEFAULT, ".personal/harness")
HDIR = HDIR_DEFAULT
_GATE_LINE_0 = None
_CI_SNIPPET_0 = None
_BUILTIN_CHECKS_0 = None


def localize(text):
    """把面向用户的 .harness 路径换成本仓实际的安装目录（默认目录时原样返回）。

    幂等：安装目录本身可能含 `.harness/`（如 vendor/.harness），先把已写好的实际目录
    保护起来，只替换还没换过的默认路径。
    """
    if HDIR == HDIR_DEFAULT:
        return text
    token = "\x00HDIR\x00"
    return (text.replace(HDIR, token)
                .replace(".harness/", HDIR + "/").replace("`.harness`", f"`{HDIR}`")
                .replace(token, HDIR))
ROLE_TOKEN_RE = re.compile(r"\{role:([a-z][a-z0-9-]*)\}")
DISABLED_ROLE = "（本仓未启用：{}）"
TOOL_FILES = ("AGENTS.md", "CLAUDE.md", ".github/copilot-instructions.md",
              "lefthook.yml", ".lefthook.yml", ".pre-commit-config.yaml")
TOOL_PREFIXES = (".cursor/rules/", ".husky/", ".githooks/")
SNAPSHOT_SKIP = {".git", "node_modules", "vendor", "dist", "build", "target", ".venv", "venv",
                 "__pycache__", ".harness", ".personal", "Pods", ".gradle", ".idea", ".next", "coverage"}
TP_SNAPSHOT_NAME = "third-party-snapshot.json"
BEGIN_RE = re.compile(r"^<!-- HARNESS:BEGIN v=[^\n]*-->[ \t]*$", re.M)
END_RE = re.compile(r"^<!-- HARNESS:END -->[ \t]*$", re.M)
LEGACY_HOOK_MARK = "setup-harness 预提交校验"
DANGER_TOKENS = [".harness/common", "install.py", "rules-local", "docs/_index", "docs/agents/", "docs/spec/"]
SCRATCH_GITIGNORE = "*\n!.gitignore\n!README.md\n"
PERSONAL_GITIGNORE = "*\n!/.gitignore\n!/README.md\n"

# 文档角色的常见替代位置：仓里已有这些时优先复用，不再新建默认路径
ROLE_ALTERNATIVES = {
    "repo-rules": ["docs/repo-rules/", "docs/rules/", "docs/conventions/"],
    "state": ["STATE.md", "docs/STATE.md", "STATUS.md", "docs/status.md"],
    "glossary": ["GLOSSARY.md", "docs/GLOSSARY.md", "docs/glossary.md", "CONTEXT.md"],
    "requirements": ["docs/requirements.md", "docs/requirements/", "docs/PRD.md", "docs/prd.md", "PRD.md"],
    "architecture": ["docs/architecture.md", "ARCHITECTURE.md", "docs/architecture/", "docs/ARCHITECTURE.md"],
    "decisions": ["docs/decisions.md", "docs/decision-log.md", "DECISIONS.md"],
    "adr": ["docs/adr/", "docs/adrs/", "doc/adr/", "adr/", "docs/decisions/"],
    "open-questions": ["docs/open-questions.md", "OPEN_QUESTIONS.md"],
    "backlog": ["docs/backlog/"],
    "traps": ["docs/traps/", "docs/pitfalls/", "docs/gotchas/"],
    "frictions": ["docs/frictions/"],
    "research-notes": ["docs/research-notes/", "docs/research/", "research/"],
    "review-log": ["docs/review-log/", "docs/reviews/"],
    "changelog": ["docs/changelog/", "CHANGELOG.md", "CHANGES.md"],
    "design": ["docs/design/", "design/", "docs/ui/"],
    "archive": ["docs/archive/", "archive/"],
    "scratch": [".scratch/"],
}


# ---------------------------------------------------------------- 小工具
def die(msg, code=2):
    print(f"错误：{msg}", file=sys.stderr)
    sys.exit(code)


def sha(data):
    if isinstance(data, str):
        data = data.encode("utf-8")
    return hashlib.sha256(data).hexdigest()


def file_sha(p):
    p = Path(p)
    return sha(p.read_bytes()) if p.is_file() else None


def read(p):
    return Path(p).read_text(encoding="utf-8")


def load_json(p, default=None):
    p = Path(p)
    if not p.is_file():
        return default
    return json.loads(read(p))


def dumps(obj):
    return json.dumps(obj, ensure_ascii=False, indent=2, sort_keys=False) + "\n"


def git(root, *args):
    """只读 git。"""
    allowed = {"rev-parse", "remote", "config", "ls-files", "status", "log", "rev-list", "diff", "check-ignore"}
    if args[0] not in allowed:
        raise RuntimeError(f"拒绝非只读 git 命令：{args}")
    try:
        r = subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True, timeout=20)
        return r.returncode, r.stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        return 1, ""


def _script_install():
    """脚本自己就在安装目录里时，返回 (仓根, 相对仓根的安装目录)。"""
    here = HERE.parent
    if not (here / "config.json").is_file():
        return None, None
    rc, out = git(here, "rev-parse", "--show-toplevel")
    root = Path(out) if rc == 0 and out else here.parent
    try:
        rel = here.relative_to(root)
    except ValueError:
        return root, HDIR
    return (None, None) if not rel.parts else (root, rel.as_posix())


HDIR_BAD_PREFIXES = (".git/", ".github/", ".claude/")
HDIR_RE = re.compile(r"^[A-Za-z0-9._/-]+$")


def clean_hdir(value):
    """--harness-dir：只接受仓内相对路径，拒绝越界、工具目录与 shell 元字符。"""
    raw = (value or "").strip()
    if not raw:
        return None
    if raw.startswith(("/", "~")) or re.match(r"^[A-Za-z]:", raw):
        die(f"--harness-dir 必须是仓内相对路径（收到 {raw!r}）")
    if "\\" in raw or not HDIR_RE.match(raw):
        die("--harness-dir 只能包含字母、数字、点、下划线、斜杠和连字符")
    rel = raw.strip("/")
    if rel in ("", ".") or ".." in rel.split("/"):
        die("--harness-dir 不能是仓根，也不能包含 ..")
    if any((rel + "/").startswith(p) for p in HDIR_BAD_PREFIXES):
        die("--harness-dir 不能写进 .git/、.github/ 或 .claude/")
    return rel


def find_root(arg, hdir=None):
    global HDIR
    explicit = clean_hdir(hdir)
    iroot, ihdir = _script_install()
    if arg:
        root = Path(arg).resolve()
    elif iroot is not None:
        root = iroot
    else:
        cur = Path.cwd().resolve()
        cands = (explicit,) if explicit else HDIR_CANDIDATES
        root = None
        for p in [cur, *cur.parents]:
            for h in cands:
                if h and (p / h / "config.json").is_file():
                    HDIR = h
                    root = p
                    break
            if root is not None:
                break
        if root is None:
            rc, out = git(cur, "rev-parse", "--show-toplevel")
            root = Path(out) if rc == 0 and out else cur
    if explicit:
        HDIR = explicit
    elif ihdir and (not arg or root == iroot):
        HDIR = ihdir
    else:
        for h in HDIR_CANDIDATES:
            if (root / h / "config.json").is_file():
                HDIR = h
                break
    _refresh_paths()
    return root


def _refresh_paths():
    """安装目录确定后，把内置命令与片段里的 .harness 路径换成实际目录。

    始终从原始值重新 localize：HDIR 可能被多次 find_root 改写（如 quickstart 调两次），
    直接在已替换过的文本上再替换会在目录名本身含 `.harness/` 时叠加前缀。
    """
    global GATE_LINE, CI_SNIPPET, _GATE_LINE_0, _CI_SNIPPET_0, _BUILTIN_CHECKS_0
    if _GATE_LINE_0 is None:
        _GATE_LINE_0, _CI_SNIPPET_0 = GATE_LINE, CI_SNIPPET
        _BUILTIN_CHECKS_0 = [dict(c) for c in BUILTIN_CHECKS]
    GATE_LINE = localize(_GATE_LINE_0)
    CI_SNIPPET = localize(_CI_SNIPPET_0)
    for c, o in zip(BUILTIN_CHECKS, _BUILTIN_CHECKS_0):
        c["cmd"] = localize(o["cmd"])


def need_skill():
    if not IN_SKILL:
        die("这个命令只能在 setup-harness skill 里运行（需要 harness 源码树）")


def skill_version():
    return read(SKILL_ROOT / "VERSION").strip() if (SKILL_ROOT / "VERSION").is_file() else "0.0.0"


def roles_registry(src=None):
    src = src or SRC
    return load_json(src / "doc-roles.json", {}).get("roles", {})


def pack_names(src=None):
    src = src or SRC
    return sorted(p.name for p in (src / "packs").iterdir() if (p / "pack.json").is_file())


def pack_meta(name, src=None):
    src = src or SRC
    d = src / "core" if name == "core" else src / "packs" / name
    return load_json(d / "pack.json")


def rule_answer(p):
    for line in read(p).splitlines():
        if line.startswith("> 本文回答："):
            return line[len("> 本文回答："):].strip()
    return ""


# ---------------------------------------------------------------- 文档路径解析（paths.json）
def paths_file(root):
    return Path(root) / HDIR / "paths.json"


def load_paths(root):
    d = load_json(paths_file(root))
    if not isinstance(d, dict) or d.get("schema") != PATHS_SCHEMA:
        return None
    if not isinstance(d.get("roles"), dict):
        d["roles"] = {}
    if not isinstance(d.get("symbols"), dict):
        d["symbols"] = {}
    return d


def role_value(roles, key):
    v = (roles or {}).get(key)
    if isinstance(v, dict):
        v = v.get("path")
    return v or DISABLED_ROLE.format(key)


def render_text(text, roles):
    """安装时把 {role:名} 换成 paths.json 里的仓库相对路径；未启用不保留死路径。"""
    def rep(m):
        v = (roles or {}).get(m.group(1))
        if isinstance(v, dict):
            v = v.get("path")
        return v or DISABLED_ROLE.format(m.group(1))
    return ROLE_TOKEN_RE.sub(rep, text)


TOOL_PRIVATE_DIRS = (".git/", ".github/", ".claude/")


def is_private_path(p):
    """本机私有落点：以 . 开头的顶层目录或安装目录内；.git/.github/.claude 是工具目录，不算。"""
    if not p:
        return False
    q = p.strip("/") + "/"
    if any(q.startswith(t) for t in TOOL_PRIVATE_DIRS):
        return False
    return q.startswith(".") or q.startswith(HDIR.strip("/") + "/")


def clean_rel_path(root, raw, kind="file"):
    """仓库相对路径校验：拒绝绝对路径、盘符、~ 和 ..；解析后仍须在仓内。"""
    if raw is None:
        return None
    raw = str(raw).strip().replace("\\", "/")
    if raw.lower() in ("", "none"):
        return None
    if raw.startswith("/") or raw.startswith("~") or re.match(r"^[A-Za-z]:", raw):
        raise ValueError(f"必须是仓库相对路径：{raw}")
    p = PurePosixPath(raw)
    if p.is_absolute() or ".." in p.parts:
        raise ValueError(f"路径不能跳出仓库：{raw}")
    rel = "/".join(x for x in p.parts if x not in (".", "/"))
    if not rel:
        raise ValueError(f"路径为空：{raw}")
    if rel == ".git" or rel.startswith(".git/"):
        raise ValueError(f"不能写进 .git/：{raw}")
    if kind == "dir":
        rel = rel.rstrip("/") + "/"
    else:
        rel = rel.rstrip("/")
    if root is not None:
        base, target = Path(root).resolve(), (Path(root) / rel.rstrip("/")).resolve()
        if target != base and base not in target.parents:
            raise ValueError(f"路径不能跳出仓库：{raw}")
    return rel


def path_kind(raw, default="file"):
    """显式给的路径按写法判断是文件还是目录；没把握时用角色的注册默认。"""
    s = str(raw or "").strip().replace("\\", "/")
    if s.endswith("/"):
        return "dir"
    last = s.rstrip("/").rsplit("/", 1)[-1]
    return "file" if "." in last else default


def _manifest_entry(raw, default_kind):
    if isinstance(raw, dict):
        return {"path": raw.get("path"), "kind": raw.get("kind") or default_kind}
    return {"path": raw, "kind": default_kind}


def load_manifest(root):
    """docs/manifest.json：agent_roles / install_paths / allowed_roots；有它时路径以它为准。"""
    p = Path(root) / "docs" / "manifest.json"
    d = load_json(p)
    if not isinstance(d, dict):
        return None
    reg = roles_registry()
    roles = {}
    for k, v in (d.get("agent_roles") or {}).items():
        raw = v.get("path") if isinstance(v, dict) else v
        roles[k] = _manifest_entry(v, path_kind(raw, (reg.get(k) or {}).get("kind", "dir")))
    paths = {}
    for k, v in (d.get("install_paths") or {}).items():
        e = _manifest_entry(v, "file")
        if k in roles_registry():
            roles.setdefault(k, e)
        else:
            paths[k] = e
    roots = []
    for x in d.get("allowed_roots") or []:
        try:
            roots.append(clean_rel_path(None, x, "dir"))
        except ValueError:
            pass
    return {"raw": d, "roles": roles, "paths": paths, "allowed_roots": sorted(set(roots))}


def policy_roots(manifest):
    """本仓文档政策允许的根：清单显式给的，或从清单里每个落点推出来。"""
    if not manifest:
        return []
    roots = list(manifest.get("allowed_roots") or [])
    if not roots:
        for table in (manifest.get("roles") or {}, manifest.get("paths") or {}):
            for e in table.values():
                raw = e.get("path")
                if not raw:
                    continue
                try:
                    rel = clean_rel_path(None, raw, e.get("kind") or "file")
                except ValueError:
                    continue
                roots.append(rel.split("/")[0] + "/" if "/" in rel else rel)
    return sorted(set(roots))


def under_roots(rel, roots):
    for r in roots or []:
        if r.endswith("/"):
            if rel == r.rstrip("/") or rel.startswith(r):
                return True
        elif rel == r:  # 文件根只允许它自己，不做前缀匹配
            return True
    return False


def third_party_artifacts():
    """capabilities.json 各来源 init.artifacts 的符号键表：{key: {kind,purpose,hint,fixed_path,source}}。"""
    out = {}
    for pk, src in caps_sources().items():
        init = src.get("init") or {}
        for art in init.get("artifacts") or []:
            key = art.get("key")
            if key:
                out.setdefault(key, {**art, "source": pk})
    return out


def needed_roles(packs):
    reg = roles_registry()
    out = []
    for r in pack_meta("core")["roles"] + [r for p in packs for r in pack_meta(p).get("roles", [])]:
        if r in reg and r not in out:
            out.append(r)
    return out


def default_packs():
    return sorted(p for p in pack_names() if pack_meta(p).get("default"))


def existing_role_path(root, role):
    for a in ROLE_ALTERNATIVES.get(role, []):
        if (Path(root) / a.rstrip("/")).exists():
            return a
    return None


def paths_doc_from(res):
    def clean(table):
        out = {}
        for k, e in (table or {}).items():
            x = {n: v for n, v in e.items() if n != "accepted"}
            if e.get("accepted"):
                x["accepted"] = True  # 已明确接受的提议；再次 resolve 时不再算待接受
            out[k] = x
        return out
    return {"schema": PATHS_SCHEMA, "manifest": bool(res.get("manifest")),
            "allowed_roots": res.get("allowed_roots") or [],
            "policy_roots": res.get("policy_roots") or [],
            "roles": clean(res.get("roles")), "symbols": clean(res.get("symbols"))}


def resolve_paths(root, packs, cli_roles=None, cli_paths=None, accept_proposals=False,
                  from_config=False, use_existing=True, allow_proposals=True, existing_doc=None):
    """按 CLI > docs/manifest.json > 现有记录/仓库结构 > 提议 解析文档角色与第三方符号键。

    源文件里的 doc-roles.json 默认路径只用于生成提议；未经 --accept-proposals 绝不落盘。
    """
    root = Path(root)
    root_resolved = root.resolve()
    reg = roles_registry()
    manifest = load_manifest(root)
    cli_roles = dict(cli_roles or {})
    cli_paths = dict(cli_paths or {})
    existing = existing_doc if existing_doc is not None else (load_paths(root) if use_existing else None)
    cfg = load_json(root / HDIR / "config.json") or {}
    artifacts = third_party_artifacts()
    errors, proposals, pending = [], [], []

    for k in list(cli_roles):
        if k not in reg:
            errors.append(f"不认识的文档角色：{k}")
    for k in list(cli_paths):
        if k not in artifacts and k not in reg:
            errors.append(f"不认识的符号键：{k}（可选：{'、'.join(sorted(artifacts)) or '无'}）")

    keys = []
    if not IN_SKILL:
        # 装进目标仓的引擎只解析第三方产物符号键；文档角色在安装时由 skill 侧解析
        if cli_roles:
            errors.append("目标仓里的 resolve 只能解析第三方产物符号键；文档角色请用 setup-harness skill")
        needed = []
        cli_roles = {}
    else:
        needed = needed_roles(packs or default_packs())
        keys = list(needed)
        for src in (manifest.get("roles") if manifest else {},
                    existing.get("roles") if existing else {},
                    cfg.get("roles") if from_config else {},
                    cli_roles):
            for k in src:
                if k in reg and k not in keys:
                    keys.append(k)

    def role_path(raw, kind):
        p = clean_rel_path(root_resolved, raw, kind)
        if p and p.startswith(".") and not is_private_path(p):
            raise ValueError(f"{p} 是工具目录（.git/.github/.claude），不能作为文档落点")
        return p

    def pick_role(k):
        if k in cli_roles:
            try:
                kind = path_kind(cli_roles[k], reg[k]["kind"])
                return {"path": role_path(cli_roles[k], kind),
                        "kind": kind, "source": "cli"}, True
            except ValueError as exc:
                errors.append(f"角色 {k}：{exc}")
                return None, True
        if existing:
            e = (existing.get("roles") or {}).get(k) or {}
            if e.get("source") == "cli" and e.get("path") and is_private_path(e["path"]):
                # 记录里的 cli 落点且在本机私有目录（如 .personal/scratch/）：这是使用者的本机选择，
                # 清单是团队政策，不该把它翻回清单默认目录。会入库的角色仍以清单为准。
                try:
                    kind = e.get("kind") or reg[k]["kind"]
                    out = {"path": role_path(e["path"], kind), "kind": kind, "source": "cli"}
                    if e.get("accepted"):
                        out["accepted"] = True
                    return out, True
                except ValueError as exc:
                    errors.append(f"角色 {k}（记录）：{exc}")
                    return None, True
        if manifest is not None:
            if k in manifest["roles"]:
                e = manifest["roles"][k]
                try:
                    kind = e.get("kind") or reg[k]["kind"]
                    return {"path": role_path(e.get("path"), kind),
                            "kind": kind, "source": "manifest"}, True
                except ValueError as exc:
                    errors.append(f"角色 {k}（清单）：{exc}")
                    return None, True
            # 有清单时未列出的角色一律不启用（含旧记录里遗留的），不回落到仓库结构或默认路径
            return {"path": None, "kind": reg[k]["kind"], "source": "manifest"}, True
        if from_config and k in (cfg.get("roles") or {}):
            v = cfg["roles"][k]
            try:
                kind = path_kind(v, reg[k]["kind"])
                return {"path": role_path(v, kind),
                        "kind": kind, "source": "config"}, True
            except ValueError as exc:
                errors.append(f"角色 {k}（现有配置）：{exc}")
                return None, True
        if existing and k in existing.get("roles", {}):
            e = existing["roles"][k]
            try:
                kind = e.get("kind") or reg[k]["kind"]
                out = {"path": role_path(e.get("path"), kind), "kind": kind,
                       "source": e.get("source") or "existing"}
                if e.get("accepted"):
                    out["accepted"] = True
                return out, True
            except ValueError as exc:
                errors.append(f"角色 {k}（已有记录）：{exc}")
                return None, True
        hit = existing_role_path(root, k)
        if hit:
            try:
                return {"path": clean_rel_path(root_resolved, hit, reg[k]["kind"]),
                        "kind": reg[k]["kind"], "source": "existing"}, True
            except ValueError as exc:
                errors.append(f"角色 {k}（仓库已有结构）：{exc}")
                return None, True
        if not allow_proposals:
            if k in needed:
                errors.append(f"角色 {k} 还没有解析路径：先运行 resolve --accept-proposals --write"
                              f"（或 resolve --role {k}=<路径> --write）再 plan")
            return None, True
        try:
            prop = clean_rel_path(root_resolved, reg[k].get("default"), reg[k]["kind"])
        except ValueError as exc:
            errors.append(f"角色 {k} 无法提议默认落点：{exc}")
            return None, True
        if prop:
            proposals.append({"key": k, "kind": reg[k]["kind"], "path": prop})
            return {"path": prop, "kind": reg[k]["kind"], "source": "proposal",
                    "accepted": bool(accept_proposals)}, False
        return None, True

    roles = {}
    for k in keys:
        entry, definitive = pick_role(k)
        if entry is not None:
            roles[k] = entry
            if entry.get("source") == "proposal" and not entry.get("accepted"):
                pending.append(k)

    symbols = {}
    skeys = list(artifacts)
    for src in (manifest.get("paths") if manifest else {},
                existing.get("symbols") if existing else {},
                cli_paths):
        for k in src:
            if k not in skeys:
                skeys.append(k)
    for k in skeys:
        kind = (artifacts.get(k) or {}).get("kind") or "file"
        if k in cli_paths:
            try:
                symbols[k] = {"path": clean_rel_path(root_resolved, cli_paths[k], kind),
                              "kind": kind, "source": "cli"}
            except ValueError as exc:
                errors.append(f"符号键 {k}：{exc}")
        elif manifest is not None and k in manifest["paths"]:
            e = manifest["paths"][k]
            try:
                symbols[k] = {"path": clean_rel_path(root_resolved, e.get("path"), e.get("kind") or kind),
                              "kind": e.get("kind") or kind, "source": "manifest"}
            except ValueError as exc:
                errors.append(f"符号键 {k}（清单）：{exc}")
        elif existing and k in existing.get("symbols", {}):
            e = existing["symbols"][k]
            try:
                symbols[k] = {"path": clean_rel_path(root_resolved, e.get("path"), e.get("kind") or kind),
                              "kind": e.get("kind") or kind, "source": e.get("source") or "existing"}
            except ValueError as exc:
                errors.append(f"符号键 {k}（已有记录）：{exc}")

    proots = policy_roots(manifest)
    if manifest is not None:
        for group, table in (("角色", roles), ("符号键", symbols)):
            for k, e in table.items():
                # 本机私有落点（.personal、.scratch、安装目录内）不受产品文档政策约束；
                # .git/.github/.claude 是工具目录，不算私有落点，照样要过政策。
                if e.get("path") and proots and not under_roots(e["path"], proots) \
                        and not is_private_path(e["path"]):
                    errors.append(f"{group} {k} 的落点 {e['path']} 不在本仓文档政策允许的根（{'、'.join(proots)}）里；"
                                  f"改到政策内路径，或更新 docs/manifest.json 的 allowed_roots")

    roots = set(proots)
    for table in (roles, symbols):
        for e in table.values():
            p = e.get("path")
            if p and (e.get("kind") == "dir" or p.endswith("/")):
                roots.add(p.split("/")[0] + "/")
    roots.add(HDIR + "/")
    if manifest is None:
        for r in ("spec/", ".scratch/"):
            if any(e.get("path") and under_roots(e["path"], [r]) for t in (roles, symbols) for e in t.values()):
                roots.add(r)
    return {"roles": roles, "symbols": symbols, "needed": needed, "proposals": proposals,
            "pending": pending, "errors": errors, "manifest": manifest is not None,
            "policy_roots": proots, "allowed_roots": sorted(roots)}


# ---------------------------------------------------------------- detect
SKIP_DIRS = {".git", "node_modules", "vendor", "dist", "build", "target", ".venv", "venv", "__pycache__",
             ".harness", ".scratch", ".personal", "Pods", ".gradle", ".idea", ".next", "coverage"}


def _scan(root, maxdepth=5, limit=20000):
    out = []
    root = Path(root)
    for dirpath, dirnames, filenames in os.walk(root):
        rel = Path(dirpath).relative_to(root)
        depth = len(rel.parts)
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS
                       and (rel / d).as_posix() not in (".claude/skills", ".agents/skills")] if depth < maxdepth else []
        for n in dirnames + filenames:
            out.append((rel / n).as_posix())
        if len(out) > limit:
            break
    return out


def _exists_any(paths, globs):
    for g in globs:
        pats = [g] + ([g[3:]] if g.startswith("**/") else [])
        if any(fnmatch.fnmatch(p, pat) for p in paths for pat in pats):
            return True
    return False


def detect(root):
    root = Path(root)
    rc, top = git(root, "rev-parse", "--show-toplevel")
    is_git = rc == 0
    rc, remotes = git(root, "remote", "-v") if is_git else (1, "")
    hosts = sorted({("github" if "github" in l else "gitlab" if "gitlab" in l else "other")
                    for l in remotes.splitlines() if l})
    pkg = load_json(root / "package.json", {}) if (root / "package.json").is_file() else {}
    deps = {**pkg.get("dependencies", {}), **pkg.get("devDependencies", {})} if isinstance(pkg, dict) else {}
    sub_git = sorted(str(p.parent.relative_to(root)) for p in list(root.glob("*/.git")) + list(root.glob("*/*/.git"))
                     if p.parent != root)
    mono = bool(pkg.get("workspaces")) if isinstance(pkg, dict) else False
    paths = _scan(root)
    mono = mono or _exists_any(paths, ["pnpm-workspace.yaml", "go.work", "lerna.json", "nx.json", "turbo.json"])
    if (root / "Cargo.toml").is_file() and "[workspace]" in read(root / "Cargo.toml"):
        mono = True
    topology = "multi-repo" if len(sub_git) >= 2 else "monorepo" if mono else "single"
    ui_deps = {"react", "vue", "svelte", "@angular/core", "next", "nuxt", "solid-js", "react-native", "electron"}
    has_ui = bool(ui_deps & set(deps)) or _exists_any(paths, [
        "**/*.vue", "**/*.svelte", "**/*.tsx", "**/*.jsx", "**/*.storyboard", "**/*.xib", "pubspec.yaml",
        "**/res/layout", "**/*.html"])
    ui_why = "依赖 " + "、".join(sorted(ui_deps & set(deps))) if ui_deps & set(deps) else ("有界面文件" if has_ui else "")
    platforms, platform_why = detect_platforms(root, paths, deps)
    has_tests = _exists_any(paths, ["test", "tests", "__tests__", "spec", "src/test", "**/*_test.go",
                                   "**/*.test.*", "**/*.spec.*", "**/test_*.py"])
    has_code = _exists_any(paths, ["src", "lib", "app", "cmd", "pkg", "**/*.py", "**/*.go", "**/*.ts",
                                  "**/*.js", "**/*.kt", "**/*.java", "**/*.rs", "**/*.rb", "**/*.swift"])
    wf = " ".join(read(p) for p in root.glob(".github/workflows/*.y*ml"))[:200000] if (root / ".github").is_dir() else ""
    has_release = bool(re.search(r"release|deploy|publish", wf)) or _exists_any(paths, [
        "Dockerfile", ".goreleaser.y*ml", "fastlane", "charts", "CHANGELOG.md", "release.config.*"])
    hooks = [h for h in [".husky", "lefthook.yml", ".lefthook.yml", ".pre-commit-config.yaml", ".githooks"]
             if (root / h).exists()]
    if is_git:
        rc, hp = git(root, "config", "--get", "core.hooksPath")
        if rc == 0 and hp:
            hooks.append(f"core.hooksPath={hp}")
    lock = load_json(root / HDIR / "lock.json")
    harness = {"installed": bool(lock), "version": (lock or {}).get("version"),
               "legacy": (root / HDIR / "common").is_dir() and not lock}
    entries = [f for f in ["AGENTS.md", "CLAUDE.md", ".cursorrules", ".github/copilot-instructions.md",
                           "docs/agents"] if (root / f).exists()]
    cands = {}
    for role, alts in ROLE_ALTERNATIVES.items():
        hit = [a for a in alts if (root / a.rstrip("/")).exists()]
        if hit:
            cands[role] = hit
    suggest = suggest_packs({"has_ui": has_ui, "has_tests": has_tests, "has_code": has_code,
                             "has_release": has_release, "topology": topology}) if IN_SKILL else []
    return {"root": str(root), "git": is_git, "remote_hosts": hosts, "topology": topology,
            "sub_repos": sub_git[:20], "has_ui": has_ui, "ui_evidence": ui_why, "platforms": platforms,
            "platform_evidence": platform_why, "has_tests": has_tests, "has_code": has_code,
            "has_release": has_release, "hook_managers": hooks, "harness": harness, "entries": entries,
            "role_candidates": cands, "suggested_packs": suggest,
            "instruction_files": instruction_files(root, paths), "existing_harness": other_harness(root),
            "gates": infer_gates(root, paths),
            "kinds": repo_kinds(root, paths, platforms), "subprojects": subprojects(root, paths),
            "adapters": match_adapters(root, paths),
            "capabilities": caps_summary(resolve_caps(scan_skills(root), suggest or pack_names() if IN_SKILL else [], None))
            if caps_registry() else {}}


PLATFORMS = ("web", "desktop", "mobile")
PLATFORM_RE = re.compile(r"^> 适用平台[:：]\s*(.+)$", re.M)


def file_platforms(text):
    """规则的「> 适用平台：」标签；没有标签返回 None（对所有平台成立）。"""
    m = PLATFORM_RE.search(text)
    return {x.strip().lower() for x in re.split(r"[、,，\s]+", m.group(1)) if x.strip()} if m else None


def detect_platforms(root, paths, deps):
    """按依赖和文件判断界面跑在哪：web / desktop / mobile。套壳桌面应用不另算 web。"""
    dk = set(deps)
    ev = {}
    desk = sorted(dk & {"electron", "@tauri-apps/api", "@tauri-apps/cli", "@neutralinojs/lib", "nw"})
    if desk or _exists_any(paths, ["src-tauri", "**/*.xaml", "**/*.ui"]):
        ev["desktop"] = "依赖 " + "、".join(desk) if desk else "有桌面工程文件"
    mob = sorted(dk & {"react-native", "expo", "@capacitor/core", "@ionic/react", "nativescript"})
    if mob or _exists_any(paths, ["pubspec.yaml", "**/*.storyboard", "**/*.xib", "**/res/layout", "**/AndroidManifest.xml"]):
        ev["mobile"] = "依赖 " + "、".join(mob) if mob else "有移动端工程文件"
    web = sorted(dk & {"react", "vue", "svelte", "@angular/core", "next", "nuxt", "solid-js", "vite", "astro"})
    if (web or _exists_any(paths, ["**/*.vue", "**/*.svelte", "**/*.html", "**/*.tsx", "**/*.jsx"])) \
            and not ({"desktop", "mobile"} & set(ev) and not (dk & {"next", "nuxt", "astro"})):
        ev["web"] = "依赖 " + "、".join(web) if web else "有网页文件"
    plats = [x for x in PLATFORMS if x in ev]
    return plats, {k: ev[k] for k in plats}


def resolve_platforms(requested, current, profile):
    if requested in (None, "", "keep"):
        return list(current) if current is not None else list(profile.get("platforms", []))
    if requested == "auto":
        return list(profile.get("platforms", []))
    if requested == "none":
        return []
    parts = [x.strip() for x in requested.split(",") if x.strip()]
    if all(x[0] in "+-" for x in parts):
        sel = set(current if current is not None else profile.get("platforms", []))
    else:
        sel = {x for x in parts if x[0] not in "+-"}
    for x in parts:
        if x[0] == "+":
            sel.add(x[1:])
        elif x[0] == "-":
            sel.discard(x[1:])
    bad = sorted(sel - set(PLATFORMS))
    if bad:
        die(f"不认识的平台：{', '.join(bad)}；可选：{', '.join(PLATFORMS)}")
    return [x for x in PLATFORMS if x in sel]


HEURISTICS = {"ui-design": "has_ui", "testing": "has_tests", "coding": "has_code", "release": "has_release"}


def suggest_packs(profile):
    out = []
    for name in pack_names():
        if name == "multi-repo":
            ok = profile.get("topology") == "multi-repo"
        elif name in HEURISTICS:
            ok = bool(profile.get(HEURISTICS[name]))
        else:
            m = pack_meta(name)
            ok = bool(m.get("recommend", m.get("default")))
        if ok:
            out.append(name)
    return out


# ---------------------------------------------------------------- survey：装前调查（引擎给候选与证据，agent 写判断）
INSTR_GLOBS = ["AGENTS.md", "CLAUDE.md", "GEMINI.md", ".cursorrules", ".windsurfrules", ".clinerules",
               ".github/copilot-instructions.md", ".github/instructions/*.md", "CONTRIBUTING.md", "CONVENTIONS.md",
               ".cursor/rules/*", ".claude/rules/*.md", ".claude/rules/*/*.md", "docs/agents/*.md"]
OTHER_HARNESS = [(".specify", "spec-kit 规格流程", True), ("openspec", "OpenSpec 规格流程", True),
                 (".bmad-core", "BMAD 流程", True), (".kiro", "Kiro 规格流程", True),
                 (".claude/agents", "项目自定义的 Claude 子 agent", False), (".claude/commands", "项目自定义的 Claude 命令", False),
                 (".claude/skills", "项目内 skill", False), (".cursor/rules", "Cursor 规则", False), (".roo", "Roo 规则", False)]
DOC_CLASSES = ("role", "project", "duplicate", "conflict", "unrelated")
RESOLUTIONS = ("override", "harness", "not-conflict")
STAGE_NAMES = ("需求", "界面", "设计", "开发", "测试", "评审")
STAGE_PACKS = {"需求": ["planning"], "界面": ["ui-design"], "开发": ["coding"], "测试": ["testing"]}
STAGE_INFO = {
    "需求": ("只有一句话或想法，要先问清", "规划包：需求先定稳、切票、票的状态"),
    "界面": ("有用户界面要定契约、出图、照稿验收", "界面设计包"),
    "设计": ("有难逆转的结构决定（换存储、拆服务、改对外契约）", "能力「系统设计」；只在难逆转时走，纯逻辑变更跳过"),
    "开发": ("规格已批准、要动手实现", "编码包：实现一张票、测试驱动"),
    "测试": ("已经开发完，只需要补测试或覆盖", "测试包与能力「测试策略」"),
    "评审": ("已经写完，只要审查", "评审能力（规范、规格两轴）"),
}
SUGGEST_TRUST = ("vetted", "seed", "community")
GUARD_TOPICS = ("add-all", "commit-all", "stash", "reset-hard", "clean", "force-push", "discard", "preexisting")
# (话题, 说明, 冲突的通用规则编号, 裁定为项目优先时守卫放行的话题, 正则)
CONFLICT_TOPICS = [
    ("push-main", "直接推主干 / 跳过评审", "C-01", [],
     r"(?i)(push|推送?|直接提交)[^\n]{0,15}(main|master|主干|主分支)|skip(ping)? (code )?review|跳过评审|无需评审|不用评审"),
    ("add-all", "整批 add", "C-14", ["add-all"], r"git add (-A|--all|\.(\s|$|`))|add -A\b"),
    ("commit-all", "commit -a", "C-14", ["commit-all"], r"git commit -[a-z]*a"),
    ("stash", "用 stash 收拾工作区", "C-14", ["stash"], r"git stash"),
    ("force-push", "强推", "C-14", ["force-push"], r"(?i)push (-f|--force)|force[- ]push|强推|强制推送"),
    ("reset-hard", "丢弃工作区改动", "C-14", ["reset-hard", "clean", "discard"],
     r"reset --hard|clean -[a-z]*f|checkout \.|restore \."),
    ("auto-commit", "自动提交", "C-12", [],
     r"(?i)(自动|直接|每次|每改)[^\n]{0,10}(提交|commit)|auto-?commit|always commit|commit (after|each|every)"),
    ("no-ask", "不问用户直接做", "C-12", [],
     r"(?i)不(用|要|必)(问|确认|请示)|别问|without (asking|confirmation)|don'?t ask|no need to (ask|confirm)"),
    ("skip-tests", "跳过或放宽测试", "C-02", [],
     r"(?i)(skip|跳过|忽略)[^\n]{0,10}(tests?|测试|用例)|--no-verify|放宽断言"),
]
NEG_RE = re.compile(r"(?i)(不许|不准|禁止|不要|不能|严禁|别|never|don'?t|do not|avoid|must not)")


def own_text(root, rel):
    """规则文件里属于项目的部分：去掉 HARNESS 标记块和 CLAUDE.md 的 @ 引用，保留行号。"""
    f = Path(root) / rel
    text = read(f) if f.is_file() else ""
    loc = find_block(text)
    if loc and loc != "malformed":
        text = text[:loc[0]] + "\n" * text[loc[0]:loc[1]].count("\n") + text[loc[1]:]
    if Path(rel).name == "CLAUDE.md":
        try:
            tpl = read(SRC / "entry" / "CLAUDE.md").strip() if IN_SKILL else ""
        except OSError:
            tpl = ""
        if tpl and text.strip() == tpl:
            return ""
        text = "\n".join("" if ln.strip().startswith("@") or "不在这里写规则" in ln else ln for ln in text.split("\n"))
    return text


def instruction_files(root, paths=None):
    """仓里已有的、写给 agent 看的规则文件（含子目录里的 AGENTS.md / CLAUDE.md），只留有项目内容的。"""
    root = Path(root)
    paths = _scan(root) if paths is None else paths
    out = set()
    for p in paths:
        if p.startswith(HDIR + "/") or not (root / p).is_file():
            continue
        name = p.rsplit("/", 1)[-1]
        if any(fnmatch.fnmatch(p, g) for g in INSTR_GLOBS) or (name in ("AGENTS.md", "CLAUDE.md", "GEMINI.md") and p.count("/") <= 3):
            out.add(p)
    return sorted(p for p in out if own_text(root, p).strip())


def other_harness(root):
    root = Path(root)
    out = [{"path": p, "what": w, "process": proc} for p, w, proc in OTHER_HARNESS if (root / p).exists()]
    st = load_json(root / ".claude" / "settings.json", {}) if (root / ".claude" / "settings.json").is_file() else {}
    if isinstance(st, dict) and st.get("hooks"):
        out.append({"path": ".claude/settings.json", "what": "项目级 Claude Code 钩子：" + "、".join(st["hooks"]), "process": False})
    return out


def infer_gates(root, paths=None, sub_too=True):
    """从包脚本、Makefile、语言工程文件、CI 推断「提交前要跑什么」。只是候选，要用户确认。"""
    root = Path(root)
    paths = _scan(root) if paths is None else paths
    g = []
    pkg = load_json(root / "package.json", {}) if (root / "package.json").is_file() else {}
    scripts = pkg.get("scripts", {}) if isinstance(pkg, dict) and isinstance(pkg.get("scripts"), dict) else {}
    runner = "pnpm" if (root / "pnpm-lock.yaml").is_file() else "yarn" if (root / "yarn.lock").is_file() else "npm run"
    for k in ("lint", "typecheck", "type-check", "check", "test", "build"):
        if k in scripts:
            g.append(("npm test" if k == "test" and runner == "npm run" else f"{runner} {k}", f"package.json scripts.{k}"))
    if (root / "Makefile").is_file():
        targets = set(re.findall(r"^([A-Za-z][\w-]*)\s*:", read(root / "Makefile"), re.M))
        g += [(f"make {k}", "Makefile") for k in ("lint", "check", "test") if k in targets]
    pp = read(root / "pyproject.toml") if (root / "pyproject.toml").is_file() else ""
    if "[tool.ruff" in pp:
        g.append(("ruff check .", "pyproject.toml [tool.ruff]"))
    if "[tool.mypy" in pp:
        g.append(("mypy .", "pyproject.toml [tool.mypy]"))
    if "pytest" in pp or (root / "pytest.ini").is_file() or _exists_any(paths, ["**/test_*.py", "**/*_test.py"]):
        g.append(("pytest", "pytest 配置或测试文件"))
    if (root / "go.mod").is_file():
        g += [("go vet ./...", "go.mod"), ("go test ./...", "go.mod")]
    if (root / "Cargo.toml").is_file():
        g += [("cargo clippy", "Cargo.toml"), ("cargo test", "Cargo.toml")]
    if (root / "gradlew").is_file():
        g.append(("./gradlew check", "gradlew"))
    elif (root / "pom.xml").is_file():
        g.append(("mvn -q verify", "pom.xml"))
    if _exists_any(paths, ["*.tf", "**/*.tf"]):
        g += [("terraform fmt -check -recursive", "*.tf"), ("terraform validate", "*.tf")]
        if (root / ".tflint.hcl").is_file():
            g.append(("tflint", ".tflint.hcl"))
    for c in sorted(p for p in paths if p.endswith("Chart.yaml"))[:3]:
        d = c.rsplit("/", 1)[0] if "/" in c else "."
        g.append((f"helm lint {d}", c))
    if (root / "dbt_project.yml").is_file():
        g += [("dbt parse", "dbt_project.yml"), ("dbt test", "dbt_project.yml")]
    if (root / "Gemfile").is_file():
        gem = read(root / "Gemfile")
        if "rubocop" in gem:
            g.append(("bundle exec rubocop", "Gemfile rubocop"))
        if "rspec" in gem or (root / "spec").is_dir():
            g.append(("bundle exec rspec", "Gemfile rspec"))
    comp = load_json(root / "composer.json", {}) if (root / "composer.json").is_file() else {}
    if isinstance(comp, dict) and "test" in (comp.get("scripts") or {}):
        g.append(("composer test", "composer.json scripts.test"))
    if _exists_any(paths, ["*.sln", "*.csproj", "**/*.csproj"]):
        g.append(("dotnet test", "*.sln / *.csproj"))
    if (root / "Package.swift").is_file():
        g.append(("swift test", "Package.swift"))
    if (root / ".pre-commit-config.yaml").is_file():
        g.append(("pre-commit run --all-files", ".pre-commit-config.yaml"))
    for wf in sorted(root.glob(".github/workflows/*.y*ml")):
        for m in re.finditer(r"^\s*(?:-\s*)?run:\s*([^|>\n][^\n]*)$", read(wf), re.M):
            cmd = m.group(1).strip().strip("'\"")
            if re.search(r"\b(test|lint|check|vet|clippy|typecheck)\b", cmd) and len(cmd) < 120:
                g.append((cmd, f"CI {wf.name}"))
    if sub_too:
        for sp in subprojects(root, paths):
            d = sp["path"].rstrip("/")
            sub = [x[len(d) + 1:] for x in paths if x.startswith(d + "/")]
            g += [(f"cd {d} && {x['cmd']}", f"{d}/ {x['source']}") for x in infer_gates(root / d, sub, sub_too=False)]
    seen, out = set(), []
    for cmd, src in g:
        if cmd not in seen:
            seen.add(cmd)
            tier = gate_tier(cmd)
            out.append({"when": "提交前" if tier == "fast" else "CI / 收工", "cmd": cmd, "source": src,
                        "tier": tier, "use": None})
    return out[:24]


def gate_tier(cmd):
    """fast = 提交前（目标 10 秒内）：lint、格式、类型、静态检查；其余（测试、构建、plan）进 full。"""
    c = cmd.lower()
    if re.search(r"\b(test|tests|rspec|pytest|build|verify|e2e|plan|integration)\b", c) or "gradlew check" in c:
        return "full"
    return "fast"


def md_sections(text):
    """按二级标题切段：[(标题, 起始行, 结束行)]，空段不要。"""
    lines = text.split("\n")
    heads = [i for i, ln in enumerate(lines) if ln.startswith("## ")]
    spans = []
    if not heads:
        spans.append(("（全文）", 0, len(lines)))
    else:
        if any(ln.strip() and not ln.startswith("# ") for ln in lines[:heads[0]]):
            spans.append(("（开头）", 0, heads[0]))
        for j, h in enumerate(heads):
            spans.append((lines[h][3:].strip(), h, heads[j + 1] if j + 1 < len(heads) else len(lines)))
    out = []
    for title, a, b in spans:
        body = [ln for ln in lines[a:b] if ln.strip() and not ln.startswith("#")]
        if body:
            out.append((title, a + 1, b))
    return out


def find_conflicts(root, files):
    out = []
    for f in files:
        for no, line in enumerate(own_text(root, f).split("\n"), 1):
            for topic, label, rid, _gt, rx in CONFLICT_TOPICS:
                m = re.search(rx, line)
                if not m:
                    continue
                neg = bool(NEG_RE.search(line[max(0, m.start() - 12):m.start()]))
                out.append({"file": f, "line": no, "text": line.strip()[:160], "topic": topic, "label": label,
                            "against": rid, "resolution": "not-conflict" if neg else "TODO",
                            "note": "含否定词，像是同向规则：核对后保留或改判" if neg else ""})
                break
    return out


def survey_fingerprint(root, files):
    return {f: sha(own_text(root, f).encode("utf-8")) for f in files}


def suggest_decision(profile, paths, files, others):
    proc = [o["what"] for o in others if o["process"]]
    if not profile.get("has_code") and not files and len([p for p in paths if "/" not in p]) < 4:
        return "skip", "仓几乎是空的：等有了代码或文档再装；用户坚持就只装 core（lite）"
    ads = profile.get("adapters") or []
    if ads:
        reg = adapters_registry()
        own = "；".join(f"{a['title']} 承接{'、'.join(reg.get(a['name'], {}).get('owns') or ['场景'])}" for a in ads)
        return "full", f"已有流程体系由 adapter 承接（{own}），其余段照 harness 走，不会冒出第二套主链"
    if proc:
        return "lite", f"已有流程体系（{'、'.join(proc)}）：先只装 core，避免两套主链打架；需要哪个包再加"
    return "full", "按画像装推荐的包"


SITUATIONS = ("问答", "探路", "新行为", "缺陷", "止血", "重构", "小改动", "评审", "接手")
# kind：(场景的可执行证据, TDD 怎么要求)
KINDS = {
    "code": ("自动化测试引用场景编号", "强推荐"),
    "frontend": ("组件或端到端测试引用场景编号；纯视觉项可标手工", "强推荐"),
    "mobile": ("组件、UI 或端到端测试引用场景编号；纯视觉项可标手工", "强推荐"),
    "desktop": ("组件或端到端测试引用场景编号；纯视觉项可标手工", "强推荐"),
    "iac": ("validate / plan / 策略检查（tflint、conftest、helm template）的输出；「红」= 策略或断言先失败", "强推荐"),
    "data": ("数据测试、样本回放", "强推荐"),
    "notebook": ("结论带来源；关键结论有可复跑脚本", "豁免（按探路情境）"),
    "docs": ("链接、格式、术语检查", "豁免"),
    "config": ("schema 校验", "豁免"),
    "monorepo": ("按子工程各自的类型", "按子工程"),
}

SURVEY_HOW = [
    "decision：full（按 packs 装）/ lite（只装 core）/ skip（先不装）；reason 写一两句理由，给用户看的。",
    "packs / platforms：可改；suggested 是引擎按画像给的建议。",
    "documents：读每一段原文再定 class —— role（在扮演某个文档角色，填 role）/ project（只对本项目成立，留原处或搬进项目规则）/ "
    "duplicate（和 harness 讲同一件事，装后经用户同意删掉或改成指针）/ conflict（和 harness 做法相反，在 conflicts 里裁定）/ unrelated（产品说明等，不动）。",
    "conflicts：按关键词找的疑似冲突，逐条读上下文裁定 resolution —— override（项目做法优先：登记覆盖，相关守卫放行）/ "
    "harness（改用 harness 做法：原文要用户同意后再改）/ not-conflict（误报或同向）。漏掉的冲突自己加一条。",
    "gates：推断出的门禁命令（tier：fast 提交前 / full CI 与收工），跟用户确认后 use 填 true / false；新建项目规则时会写进「门禁与命令」表。",
    "kinds：仓库类型（多选，决定「场景的可执行证据」长什么样）：" + "、".join(KINDS) + "。unknown 要读仓后改成最接近的类型，why 写依据。",
    "adapt：已有流程体系。verdict —— use（由它承接：fills_roles 角色映射、owns 承接哪几段、scenario 场景怎么认、defer 我们让位的做法）/ "
    "keep-separate（并存不承接）/ ignore。不认识的体系逐项读完再填；漏掉的自己加一条。",
    "skills：本机和仓内命中能力或情境关键词的 skill、命令、子 agent。读对方正文后裁定 verdict —— use（填 capability 或 situation："
    + "、".join(SITUATIONS) + "）/ conflict（它的做法违背红线或主链：resolution 填 override 或 harness，note 写用它时哪一步改为什么）/ ignore。",
    "checks：内置防腐检查（推荐，use 预填 true）和仓专属检查。读仓后提出这个仓特有、容易腐化的地方（生成物与源同步、迁移文件不许改、"
    "锁文件与清单一致、接口契约与实现同步……），自己加条目：name、cmd、tier、why、fix；要脚本的写进 <repo-rules>/checks/ 并填 script。source 填 custom。",
    "hooks：会话注入（brief）、命令守卫（guard）预填推荐；wire:* 是把 `gate --fast` 接进已有钩子管理器，要写别人的配置，问过用户再填 true / false。",
    "rejected：安装时明确不要的规则或红线，{编号: 原因}（红线写 R1…R9）。会记成覆盖登记，入口与守卫照此调整；不写原因不收。",
    "改完：plan --survey <本文件>；没填完 plan 会报错。别改 fingerprint。",
]


def build_survey(root):
    root = Path(root)
    paths = _scan(root)
    profile = detect(root)
    files = instruction_files(root, paths)
    others = other_harness(root)
    docs = []
    for f in files:
        for title, a, b in md_sections(own_text(root, f)):
            docs.append({"path": f, "section": title, "lines": f"{a}-{b}", "class": "TODO", "note": ""})
    for role, hits in profile["role_candidates"].items():
        for h in hits:
            docs.append({"path": h, "section": "（整个）", "lines": "", "class": "role", "role": role,
                         "note": "按路径猜的：核对它回答的问题和这个角色一致，不一致就改"})
    d, why = suggest_decision(profile, paths, files, others)
    kinds = [dict(k) for k in profile.get("kinds") or []]
    for k in kinds:
        if k["kind"] == "unknown":
            k["kind"] = "TODO"
    reg = adapters_registry()
    adapt = [{"name": m["name"], "path": m["evidence"], "what": m["title"], "verdict": "use",
              "fills_roles": m.get("fills_roles") or reg[m["name"]].get("fills_roles", {}), "owns": reg[m["name"]].get("owns", []),
              "scenario": reg[m["name"]].get("scenario"), "defer": reg[m["name"]].get("defer", ""),
              "note": "已知体系，推荐由它承接：核对后可改 keep-separate / ignore"} for m in profile.get("adapters") or []]
    adapt += [{"name": u["path"], "path": u["path"], "what": u["what"], "verdict": "TODO", "fills_roles": {},
               "owns": [], "scenario": None, "defer": "", "note": "引擎不认识：读完它的内容再填"}
              for u in unknown_processes(root, {a["path"] for a in adapt})]
    checks = [dict(c, use=True) for c in BUILTIN_CHECKS]
    hooks = [{"name": "brief", "what": "会话开头注入红线与当前段（插件自带的 SessionStart 钩子）", "use": True,
              "why": "推荐：压缩上下文后也记得红线"},
             {"name": "guard", "what": "执行命令前拦危险 git 操作（插件自带的 PreToolUse 钩子）", "use": True,
              "why": "强推荐：红线 2 只靠入口文字，评测里约三分之一会把用户文件挪走或 stash；装上守卫后全过"}]
    hooks += [{"name": t["name"], "what": f"把 `{GATE_LINE}` 接进 {t['file']}", "use": None,
               "why": "要写你的钩子配置：问过用户再定"} for t in wire_targets(root, profile)]
    return {"schema": 2, "root": str(root), "how": SURVEY_HOW, "decision": "TODO", "reason": "",
            "suggested": {"decision": d, "why": why}, "packs": profile.get("suggested_packs", []),
            "platforms": profile.get("platforms", []), "kinds": kinds, "subprojects": profile.get("subprojects", []),
            "existing": others, "adapt": adapt, "skills": skill_hits(root, profile.get("suggested_packs")),
            "documents": docs, "conflicts": find_conflicts(root, files), "gates": infer_gates(root, paths),
            "checks": checks, "hooks": hooks, "rejected": {},
            "fingerprint": survey_fingerprint(root, files)}


def load_survey(path, root):
    s = load_json(path)
    if not isinstance(s, dict) or s.get("schema") not in (1, 2):
        return None, [f"survey 文件读不了或格式不对：{path}（重跑 survey）"]
    errs = []
    if Path(s.get("root", "")).resolve() != Path(root).resolve():
        errs.append(f"survey 是另一个仓的：{s.get('root')}")
    fp = s.get("fingerprint") or {}
    now = instruction_files(root)
    if sorted(now) != sorted(fp) or survey_fingerprint(root, now) != fp:
        errs.append("调查之后已有规则文件变了：重跑 survey，把已做的归类抄过去")
    if s.get("decision") not in ("full", "lite", "skip"):
        errs.append("survey 的 decision 还没定（full / lite / skip）")
    elif s["decision"] == "skip":
        errs.append(f"调查结论是先不装：{s.get('reason') or '（没写理由）'}")
    if not str(s.get("reason") or "").strip():
        errs.append("survey 的 reason 没写：一两句说明为什么这么装")
    reg = roles_registry()
    todo = [f"{d.get('path')}§{d.get('section')}" for d in s.get("documents", []) if d.get("class") not in DOC_CLASSES]
    if todo:
        errs.append(f"{len(todo)} 段已有内容没归类：" + "、".join(todo[:5]) + ("…" if len(todo) > 5 else ""))
    bad_role = [d.get("path") for d in s.get("documents", []) if d.get("class") == "role" and d.get("role") not in reg]
    if bad_role:
        errs.append("归为 role 的条目缺合法的 role 名：" + "、".join(map(str, bad_role[:5])))
    open_c = [f"{c.get('file')}:{c.get('line')}" for c in s.get("conflicts", []) if c.get("resolution") not in RESOLUTIONS]
    if open_c:
        errs.append(f"{len(open_c)} 条疑似冲突没裁定：" + "、".join(open_c[:5]))
    cfiles = {c.get("file") for c in s.get("conflicts", []) if c.get("resolution") in ("override", "harness")}
    lone = sorted({d.get("path") for d in s.get("documents", []) if d.get("class") == "conflict"} - cfiles)
    if lone:
        errs.append("归为 conflict 的段在 conflicts 里没有对应裁定：" + "、".join(lone[:5]))
    undecided = [g.get("cmd") for g in s.get("gates", []) if not isinstance(g.get("use"), bool)]
    if undecided:
        errs.append("门禁命令没定用不用（use 填 true / false）：" + "、".join(map(str, undecided[:5])))
    if s.get("schema") == 2:
        errs += survey2_errors(s)
    return s, errs


def survey2_errors(s):
    errs = []
    kinds = [k.get("kind") for k in s.get("kinds") or []]
    if not kinds or any(k not in KINDS for k in kinds):
        errs.append("仓库类型没定或不认识：kinds 里每项选 " + "、".join(KINDS) + "（unknown / TODO 要读仓后改）")
    bad = [a.get("name") for a in s.get("adapt") or [] if a.get("verdict") not in ADAPT_VERDICTS]
    if bad:
        errs.append("已有体系没裁定（verdict 填 use / keep-separate / ignore）：" + "、".join(map(str, bad[:5])))
    for a in s.get("adapt") or []:
        if a.get("verdict") == "use" and not isinstance(a.get("fills_roles") or {}, dict):
            errs.append(f"已有体系 {a.get('name')} 的 fills_roles 要写成 {{角色: 路径}}")
    caps = caps_registry()
    for k in s.get("skills") or []:
        v, who = k.get("verdict"), f"{k.get('kind', 'skill')} {k.get('name')}"
        if v not in SKILL_VERDICTS:
            errs.append(f"{who} 没裁定（读它的正文后填 use / conflict / ignore）")
        elif v == "use" and k.get("capability") not in caps and k.get("situation") not in SITUATIONS:
            errs.append(f"{who} 裁定 use，但 capability（{'、'.join(caps)}）和 situation（{'、'.join(SITUATIONS)}）都没填对")
        elif v == "conflict" and (k.get("resolution") not in ("override", "harness") or not str(k.get("note") or "").strip()):
            errs.append(f"{who} 裁定 conflict：resolution 填 override 或 harness，note 写用它时哪一步改为什么")
    for c in s.get("checks") or []:
        if not isinstance(c.get("use"), bool):
            errs.append(f"检查 {c.get('name')} 没定用不用（use 填 true / false）")
        elif c.get("use") and (not c.get("name") or not c.get("cmd") or c.get("tier") not in ("fast", "full")):
            errs.append(f"检查 {c.get('name') or '（无名）'} 缺 name / cmd，或 tier 不是 fast / full")
    for h in s.get("hooks") or []:
        if not isinstance(h.get("use"), bool):
            errs.append(f"钩子 {h.get('name')} 没定（use 填 true / false；wire:* 要先问用户）")
    for rid, why in (s.get("rejected") or {}).items():
        if not str(why or "").strip():
            errs.append(f"不要 {rid} 要写原因")
    return errs


def survey_guard_allow(s):
    by = {t[0]: t[3] for t in CONFLICT_TOPICS}
    return sorted({g for c in (s or {}).get("conflicts", []) if c.get("resolution") == "override" for g in by.get(c.get("topic"), [])})


def cmd_survey(a):
    root = find_root(a.root)
    if not root.is_dir():
        die(f"目录不存在：{root}")
    s = build_survey(root)
    Path(a.out).write_text(json.dumps(s, ensure_ascii=False, indent=1), encoding="utf-8")
    files = sorted(s["fingerprint"])
    print(f"已有规则文件 {len(files)} 份" + (f"：{'、'.join(files[:8])}" if files else ""))
    print(f"待归类 {sum(d['class'] == 'TODO' for d in s['documents'])} 段；按路径猜到的文档角色 "
          f"{sum(d['class'] == 'role' for d in s['documents'])} 个")
    print(f"疑似冲突 {len(s['conflicts'])} 条，其中 {sum(c['resolution'] == 'TODO' for c in s['conflicts'])} 条待裁定")
    for o in s["existing"]:
        print(f"  已有体系：{o['path']}（{o['what']}）")
    print(f"推断的门禁命令 {len(s['gates'])} 条：" + "、".join(f"{g['cmd']}（{g['tier']}）" for g in s["gates"][:6]))
    print("仓库类型：" + "、".join(f"{k['kind']}（{k['why']}）" for k in s["kinds"]))
    for x in s["adapt"]:
        print(f"  已有体系 {x['what']}：{'推荐由它承接' if x['verdict'] == 'use' else '待裁定'}")
    print(f"相关 skill / 命令 / 子 agent {len(s['skills'])} 个，待裁定 {sum(k['verdict'] == 'TODO' for k in s['skills'])} 个；"
          f"内置检查 {len(s['checks'])} 条（可加仓专属检查）；钩子 {len(s['hooks'])} 项")
    print(f"建议：{s['suggested']['decision']} —— {s['suggested']['why']}")
    print(f"\n调查骨架已写到 {a.out}。agent 读原文逐项填好（填法见文件里的 how），再：plan --survey {a.out}")
    return 0


# ---------------------------------------------------------------- 适配：仓库类型、已有体系、已有 skill、检查清单、钩子
SUB_MARKERS = ["package.json", "go.mod", "pyproject.toml", "setup.py", "Cargo.toml", "pom.xml", "build.gradle",
               "build.gradle.kts", "Gemfile", "composer.json", "Chart.yaml", "dbt_project.yml", "main.tf",
               "Package.swift", "pubspec.yaml", "kustomization.yaml", "Pulumi.yaml"]
PROCESS_HINTS = [(".claude/agents", "项目自定义的 Claude 子 agent"), (".claude/commands", "项目自定义的 Claude 命令"),
                 (".github/prompts", "Copilot 提示词文件"), (".windsurf/workflows", "Windsurf 工作流"),
                 (".roo", "Roo 规则与模式"), ("PROCESS.md", "项目流程文档"), ("WORKFLOW.md", "项目流程文档"),
                 ("docs/process", "项目流程文档")]
ADAPT_VERDICTS = ("use", "keep-separate", "ignore")
SKILL_VERDICTS = ("use", "conflict", "ignore")
# 情境关键词（小写子串）：命中就列进 survey 的 skills 段，由 agent 读正文后裁定
SITUATION_KW = {"新行为": ["tdd", "test-driven", "red-green", "spec", "feature", "prd", "plan"],
                "缺陷": ["debug", "diagnos", "bug", "fix"], "止血": ["hotfix", "incident", "rollback"],
                "重构": ["refactor", "simplif"], "评审": ["review", "audit"], "探路": ["research", "prototype", "spike"],
                "接手": ["onboard", "handoff", "learn the codebase"], "小改动": ["commit", "changelog"]}
BUILTIN_CHECKS = [
    {"name": "validate", "cmd": "python3 .harness/harness.py validate", "tier": "fast", "source": "builtin",
     "why": "断链、安装件被改、文档防腐、覆盖登记过期、检查项失效",
     "fix": "按 validate 输出的 ✗ 逐条修；安装件被改就把定制挪进项目规则"},
    {"name": "trace", "cmd": "python3 .harness/harness.py trace", "tier": "full", "source": "builtin",
     "why": "规格 ↔ 测试：现行场景缺测试、孤儿引用、重复编号（红线 9）",
     "fix": "给缺测试的场景补测试，或把场景标回计划；孤儿引用改成规格里有的编号"},
    {"name": "agent-violations", "cmd": "bash .harness/core/scripts/check-agent-violations.sh", "tier": "full",
     "source": "builtin", "why": "危险 git 写法、残留 stash、冲突残留文件、过程目录进了版本库（红线 2、5）",
     "fix": "按脚本输出清理残留；不是你产生的改动先问用户"},
]
GATE_FAST_BUDGET = 10.0
GATE_LINE = "python3 .harness/harness.py gate --fast"


def detect_kinds(root, paths=None, platforms=(), depth_note=""):
    """多标签仓库类型，每个带识别依据；都不像就是 unknown（survey 里留给 agent 判断）。"""
    root = Path(root)
    paths = _scan(root) if paths is None else paths
    files = [p for p in paths if (root / p).is_file()] if len(paths) < 20000 else paths
    names = {p.rsplit("/", 1)[-1] for p in files}
    ext = {}
    for p in files:
        e = Path(p).suffix.lower()
        ext[e] = ext.get(e, 0) + 1
    out = []

    def add(k, why):
        if k not in [x["kind"] for x in out]:
            out.append({"kind": k, "why": why})
    iac = [w for w, ok in (("*.tf", ext.get(".tf")), ("Chart.yaml", "Chart.yaml" in names),
                           ("kustomization.yaml", "kustomization.yaml" in names), ("Pulumi.yaml", "Pulumi.yaml" in names),
                           ("CloudFormation 模板", any("AWSTemplateFormatVersion" in read(root / p)[:2000]
                                                     for p in files if p.endswith((".yaml", ".yml", ".json"))
                                                     and "cloudformation" in p.lower()))) if ok]
    if iac:
        add("iac", "有 " + "、".join(iac))
    code_n = sum(n for e, n in ext.items() if e in CODE_EXT and e not in (".sh",))
    sql_n = ext.get(".sql", 0)
    data = [w for w, ok in (("dbt_project.yml", "dbt_project.yml" in names),
                            ("dags/ 目录", any(p == "dags" or p.startswith("dags/") or "/dags/" in p for p in paths)),
                            (f"{sql_n} 个 .sql", sql_n >= 5 and sql_n >= code_n)) if ok]
    if data:
        add("data", "有 " + "、".join(data))
    nb = ext.get(".ipynb", 0)
    if nb >= 2 and nb >= code_n:
        add("notebook", f"{nb} 个 notebook，多于源码文件")
    for p in platforms or []:
        add({"web": "frontend"}.get(p, p), f"界面平台 {p}")
    if code_n:
        top = sorted(((n, e) for e, n in ext.items() if e in CODE_EXT and e != ".sh"), reverse=True)[:3]
        add("code", "源码 " + "、".join(f"{e} ×{n}" for n, e in top))
    if not out:
        md = ext.get(".md", 0) + ext.get(".mdx", 0) + ext.get(".rst", 0)
        cfg_n = sum(ext.get(e, 0) for e in (".yaml", ".yml", ".json", ".toml"))
        site = [n for n in ("mkdocs.yml", "docusaurus.config.js", "conf.py", "_config.yml", "book.toml") if n in names]
        if md and (site or md >= cfg_n):
            add("docs", f"{md} 个文档文件" + (f"，有 {'、'.join(site)}" if site else "") + "，没有源码")
        elif cfg_n:
            add("config", f"{cfg_n} 个配置文件，没有源码")
    if not out:
        out.append({"kind": "unknown", "why": "引擎认不出：请 agent 读仓后描述它是什么，选最接近的类型" + depth_note})
    return out


def repo_kinds(root, paths=None, platforms=()):
    """全仓类型；有两个以上子工程时加 monorepo，每个子工程的类型在 subprojects 里。"""
    paths = _scan(Path(root)) if paths is None else paths
    ks = detect_kinds(root, paths, platforms)
    subs = subprojects(root, paths)
    if subs:
        ks = [{"kind": "monorepo", "why": f"{len(subs)} 个子工程：" + "、".join(x["path"] for x in subs[:5])}] + \
             [k for k in ks if k["kind"] != "unknown"]
    return ks


def subprojects(root, paths=None):
    """monorepo：一二层目录里各自有工程文件的子工程，各自定类型。少于两个返回空。"""
    root = Path(root)
    paths = _scan(root) if paths is None else paths
    dirs = set()
    for p in paths:
        parts = p.split("/")
        if 2 <= len(parts) <= 3 and parts[-1] in SUB_MARKERS:
            dirs.add("/".join(parts[:-1]))
        elif 2 <= len(parts) <= 3 and parts[-1].endswith(".tf"):
            dirs.add("/".join(parts[:-1]))
    dirs = sorted(d for d in dirs if not any(d != o and d.startswith(o + "/") for o in dirs))
    if len(dirs) < 2:
        return []
    out = []
    for d in dirs[:30]:
        sub = [p[len(d) + 1:] for p in paths if p.startswith(d + "/")]
        out.append({"path": d + "/", "kinds": [k["kind"] for k in detect_kinds(root / d, sub)]})
    return out


def adapters_registry():
    for base in (SRC, HERE.parent):
        p = base / "adapters.json"
        if p.is_file():
            return (load_json(p, {}) or {}).get("adapters", {})
    return {}


def match_adapters(root, paths=None):
    root = Path(root)
    paths = _scan(root) if paths is None else paths
    out = []
    for name, m in adapters_registry().items():
        for d in m.get("detect", []):
            hit = _exists_any(paths, [d]) if any(c in d for c in "*?") else (root / d.rstrip("/")).exists()
            if hit:
                e = {"name": name, "title": m.get("title", name), "evidence": d}
                dyn = _dynamic_roles(name, paths)
                if dyn:
                    e["fills_roles"] = dyn
                out.append(e)
                break
    return out


def _dynamic_roles(name, paths):
    """已知体系里角色目录要看仓才知道的（Gherkin：特性文件所在的专用目录）。特性文件散在仓根或多处时不猜。"""
    if name != "gherkin":
        return {}
    dirs = {str(Path(p).parent) for p in paths if p.endswith(".feature")}
    if len(dirs) != 1:
        top = {Path(d).parts[0] for d in dirs if d != "."}
        dirs = {sorted(top)[0]} if len(top) == 1 and "." not in dirs else set()
    d = next(iter(dirs), None)
    return {"specs": d.rstrip("/") + "/"} if d and d != "." else {}


def unknown_processes(root, known):
    root = Path(root)
    return [{"path": p, "what": w} for p, w in PROCESS_HINTS if (root / p).exists() and p not in known]


def project_commands(root):
    """仓内 Claude 命令与子 agent：名字 + 描述，和 skill 一起做关键词初筛。"""
    out = {}
    for sub, kind in ((".claude/commands", "command"), (".claude/agents", "agent")):
        for f in sorted((Path(root) / sub).glob("*.md")):
            head = read(f)[:3000]
            m = re.search(r"^description:\s*(.+)$", head, re.M)
            desc = m.group(1).strip() if m else next((ln.strip("# ").strip() for ln in head.splitlines() if ln.strip()), "")
            out[f"{kind}:{f.stem}"] = {"name": f.stem, "description": desc[:300], "path": f.relative_to(root).as_posix(), "kind": kind}
    return out


def skill_hits(root, packs=None):
    """本机与仓内 skill、命令、子 agent 里，描述命中能力或情境关键词的。推荐名单里的预填 use，其余留 TODO。"""
    caps = caps_registry()
    rec = {}
    for cap, e in resolve_caps(scan_skills(root), packs if packs is not None else (pack_names() if IN_SKILL else []), None).items():
        if e.get("skill") and not e.get("missing"):
            rec.setdefault(e["skill"], cap)
    items = [dict(v, kind="skill") for v in scan_skills(root).values()] + list(project_commands(root).values())
    out = []
    for s in items:
        text = f"{s['name']} {s['description']}".lower()
        sit = [k for k, kws in SITUATION_KW.items() if any(w in text for w in kws)]
        cap = [c for c, m in caps.items() if any(k.lower() in text for k in m.get("keywords", []))]
        if not sit and not cap and s["name"] not in rec:
            continue
        e = {"name": s["name"], "kind": s["kind"], "path": s["path"], "hits": cap + sit,
             "verdict": "TODO", "capability": "", "situation": "", "note": ""}
        if s["name"] in rec and s["kind"] == "skill":
            e.update(verdict="use", capability=rec[s["name"]], note="推荐名单里的 skill，本机已装：核对后可改")
        out.append(e)
    return out[:60]


def wire_targets(root, profile):
    """识别到的钩子管理器 → 接线目标。"""
    out = []
    for h in profile.get("hook_managers", []):
        if h == ".husky":
            out.append({"name": "wire:husky", "file": ".husky/pre-commit", "how": "append"})
        elif h in ("lefthook.yml", ".lefthook.yml"):
            out.append({"name": "wire:lefthook", "file": h, "how": "lefthook"})
        elif h == ".pre-commit-config.yaml":
            out.append({"name": "wire:pre-commit", "file": h, "how": "pre-commit"})
        elif h == ".githooks":
            out.append({"name": "wire:githooks", "file": ".githooks/pre-commit", "how": "append"})
        elif h.startswith("core.hooksPath="):
            d = h.split("=", 1)[1].rstrip("/")
            if d not in (".githooks", ".husky", ".husky/_") and not Path(d).is_absolute():
                out.append({"name": f"wire:{d}", "file": f"{d}/pre-commit", "how": "append"})
    return out


def wire_edit(root, t):
    """接线片段：返回 (新内容 或 None, 片段文本, 说明)。None 表示不能安全地自动写，只给片段。"""
    f = Path(root) / t["file"]
    cur = read(f) if f.is_file() else None
    if cur is not None and ".harness/harness.py gate" in cur:
        return cur, "", "已接好"
    if t["how"] == "append":
        snip = GATE_LINE + "\n"
        base = cur if cur is not None else "#!/bin/sh\n"
        return base + ("" if base.endswith("\n") else "\n") + snip, snip, f"在 {t['file']} 末尾加一行"
    if t["how"] == "lefthook":
        snip = "pre-commit:\n  commands:\n    harness-gate:\n      run: " + GATE_LINE + "\n"
        if cur is not None and re.search(r"^pre-commit:", cur, re.M):
            return None, "    harness-gate:\n      run: " + GATE_LINE + "\n", f"{t['file']} 已有 pre-commit 段：把片段加进它的 commands"
        return (cur or "") + ("" if not cur or cur.endswith("\n") else "\n") + snip, snip, f"在 {t['file']} 末尾加 pre-commit 段"
    if t["how"] == "pre-commit":
        snip = ("  - repo: local\n    hooks:\n      - id: harness-gate\n        name: harness gate --fast\n"
                "        entry: " + GATE_LINE + "\n        language: system\n        pass_filenames: false\n")
        keys = re.findall(r"^([A-Za-z_][\w-]*):", cur or "", re.M)
        if cur is not None and keys and keys[-1] == "repos":
            return cur + ("" if cur.endswith("\n") else "\n") + snip, snip, f"在 {t['file']} 的 repos 末尾加一个 local 钩子"
        return None, snip, f"{t['file']} 的 repos 不在末尾：把片段手工加进 repos"
    return None, GATE_LINE, ""


CI_SNIPPET = ("# GitHub Actions 片段（引擎不改 CI 文件，按需贴进现有 workflow 的 steps）\n"
              "- name: harness gate\n  run: python3 .harness/harness.py gate --full\n")


def survey_checks(s):
    """survey 里确认要用的检查：内置 + 推断的门禁命令 + agent 提出的仓专属检查。"""
    out = []
    for c in (s or {}).get("checks", []):
        if c.get("use") is True:
            out.append({k: c[k] for k in ("name", "cmd", "tier", "source", "why", "fix", "script") if c.get(k)})
    for g in (s or {}).get("gates", []):
        if g.get("use") is True:
            out.append({"name": g["cmd"], "cmd": g["cmd"], "tier": g.get("tier") or "full", "source": "infer",
                        "why": f"推断自 {g.get('source')}"})
    return out


def check_problem(root, c):
    """检查项失效：登记的脚本不存在（错误），或命令的可执行文件找不到（警告）。"""
    root = Path(root)
    if c.get("script") and not (root / c["script"]).exists():
        return "error", f"检查项失效：{c.get('name')}（脚本 {c['script']} 不存在）"
    tok = (c.get("cmd") or "").split()
    if not tok:
        return "error", f"检查项失效：{c.get('name')}（没有命令）"
    exe = tok[0]
    if exe in ("python3", "python", "bash", "sh", "node") and len(tok) > 1 and "/" in tok[1] and not tok[1].startswith("-"):
        if not (root / tok[1]).exists():
            return "error", f"检查项失效：{c.get('name')}（{tok[1]} 不存在）"
        return None, None
    if "/" in exe:
        return (None, None) if (root / exe).exists() else ("error", f"检查项失效：{c.get('name')}（{exe} 不存在）")
    if exe in ("make", "npm", "pnpm", "yarn") or shutil.which(exe):
        return None, None
    return "warning", f"检查项失效：{c.get('name')}（本机找不到命令 {exe}；只在 CI 上有就忽略）"


def cmd_gate(a):
    root = find_root(a.root)
    cfg = load_json(root / HDIR / "config.json")
    if not cfg:
        die("这里没有装 harness（找不到 .harness/config.json）", 1)
    checks = cfg.get("checks")
    note = ""
    if checks is None:
        checks = [c for c in BUILTIN_CHECKS if c["name"] != "trace" or (root / ((cfg.get("roles") or {}).get("specs") or "docs/specs")).exists()]
        note = "旧安装还没有检查清单：只跑内置防腐检查。补清单：跑 survey 的 checks 段后重新 plan"
    tier = "fast" if a.fast else "full"
    run = [c for c in checks if tier == "full" or c.get("tier") == "fast"]
    if note:
        print("  ! " + note)
    if not run:
        print(f"没有 {tier} 档的检查（清单在 .harness/config.json 的 checks）")
        return 0
    fails, times = [], []
    for c in run:
        kind, msg = check_problem(root, c)
        if kind == "error":
            print(f"  ✗ {c['name']}（{c.get('source', '?')}）：{msg}")
            fails.append(c)
            continue
        t0 = time.time()
        try:
            r = subprocess.run(c["cmd"], shell=True, cwd=root, capture_output=True, text=True, timeout=a.timeout)
            ok, out = r.returncode == 0, (r.stdout + r.stderr).strip()
        except subprocess.TimeoutExpired:
            ok, out = False, f"超时（{a.timeout} 秒）"
        dt = time.time() - t0
        times.append((dt, c["name"]))
        print(f"  {'✓' if ok else '✗'} {c['name']}（{c.get('source', '?')}，{dt:.1f}s）")
        if not ok:
            fails.append(c)
            tail = "\n".join(out.splitlines()[-8:])
            if tail:
                print("      " + tail.replace("\n", "\n      "))
            print(f"      修法：{c.get('fix') or ('看上面的输出修；命令不再适用就重新 plan 改选' if c.get('source') == 'infer' else '看检查的输出或脚本说明')}")
    total = sum(t for t, _ in times)
    if tier == "fast" and total > GATE_FAST_BUDGET:
        slow = "、".join(f"{n}（{t:.1f}s）" for t, n in sorted(times, reverse=True)[:3])
        print(f"  ! fast 档用了 {total:.1f}s，超过 {GATE_FAST_BUDGET:.0f}s：最慢的是 {slow}。可以在 plan 时把它们改到 full 档；不要直接删检查")
    print(("FAIL" if fails else "OK") + f"  {tier} 档 {len(run)} 条，失败 {len(fails)}")
    return 1 if fails else 0


def adapter_scenarios(root, sources):
    """已有体系里的场景：标题带编号的按编号算；没编号的列为警告（建议把编号写进标题）。"""
    root = Path(root)
    found, unnumbered = [], []
    paths = trace_paths(root)
    for src in sources or []:
        rx = re.compile(src.get("id") or r"^$", re.M)
        for p in paths:
            if not fnmatch.fnmatch(p, src.get("glob", "")) and not fnmatch.fnmatch(p, src.get("glob", "").replace("**/", "")):
                continue
            text = read(root / p)
            for m in rx.finditer(text):
                title = (m.group(1) if m.groups() else m.group(0)).strip()
                sid = SCN_RE.search(title)
                if sid:
                    found.append({"id": sid.group(1), "file": p, "status": "现行", "manual": False,
                                  "feature": p.endswith(".feature")})
                else:
                    unnumbered.append(f"{p}：{title[:60]}")
    return found, unnumbered


def render_adapt(cfg):
    """README 里「本仓类型与证据」「已有体系」「检查清单」三节。"""
    L = ["## 本仓类型与证据", "",
         "新增或改变的行为要有场景和可执行证据（红线 9）。按本仓类型，证据长这样：", "",
         "| 类型 | 场景的可执行证据 | 测试先红 |", "|---|---|---|"]
    for k in cfg.get("kinds") or []:
        ev, tdd = KINDS.get(k, ("（安装时 agent 描述）", "按选定类型"))
        L.append(f"| {k} | {ev} | {tdd} |")
    for s in cfg.get("subprojects") or []:
        L.append(f"| 子工程 `{s['path']}` | {'、'.join(s['kinds'])} | 按子工程 |")
    rej = cfg.get("rejected") or {}
    if rej:
        L += ["", "安装时明确不要的规则与红线（等同覆盖登记，分流表与守卫按此调整）：", ""]
        L += [f"- `{k}`：{v}" for k, v in sorted(rej.items())]
    ad = cfg.get("adapters") or {}
    if ad:
        L += ["", "## 已有体系承接", "", "| 体系 | 承接 | 我们让位的做法 |", "|---|---|---|"]
        for n, m in ad.items():
            L.append(f"| {m.get('title', n)} | {'、'.join(m.get('owns') or []) or '—'} | {m.get('defer') or '—'} |")
    ss = cfg.get("situation_skills") or {}
    if ss:
        L += ["", "情境用已有 skill：" + "；".join(f"{k} → 用 {v}" for k, v in ss.items()) + "。规则不再要求另走一遍。"]
    ch = cfg.get("checks")
    L += ["", "## 检查清单", ""]
    if ch is None:
        L.append("还没有清单（旧安装）：`gate` 只跑内置防腐检查。")
    elif not ch:
        L.append("安装时没选检查。")
    else:
        L += ["`python3 .harness/harness.py gate --fast`（提交前）/ `gate --full`（CI、收工）。", "",
              "| 检查 | 档 | 来源 | 查什么 |", "|---|---|---|---|"]
        L += [f"| `{c['cmd']}` | {c.get('tier')} | {c.get('source')} | {c.get('why', '')} |" for c in ch]
    return localize("\n".join(L) + "\n")


def redline_count(base):
    f = Path(base) / "core" / "redlines.md"
    return len(re.findall(r"^\| (\d+) \|", read(f), re.M)) if f.is_file() else 0


# ---------------------------------------------------------------- 接管进度（项目状态，不算安装件）
ADOPTION = "adoption.json"


def changelog_between(old, new, limit=6):
    cl = SKILL_ROOT / "CHANGELOG.md"
    if not cl.is_file():
        return []

    def vt(v):
        try:
            return tuple(int(x) for x in str(v).split("."))
        except ValueError:
            return None
    o, n = vt(old), vt(new)
    out = []
    for m in re.finditer(r"^## v(\d+\.\d+\.\d+)[^\n]*\n(.*?)(?=^## v|\Z)", read(cl), re.M | re.S):
        v = vt(m.group(1))
        if not v or (o and v <= o) or (n and v > n):
            continue
        body = m.group(2).strip()
        first = next((ln.strip() for ln in body.splitlines() if ln.strip() and not ln.lstrip().startswith(("-", "|"))), "")
        titles = re.findall(r"^- \*\*([^*]+)\*\*", body, re.M)
        out.append(f"v{m.group(1)}：{first}" + (f"（{'、'.join(titles[:6])}）" if titles else ""))
    return out[:limit]


def adoption_items(root):
    """存下的接管事项 + 能当场判断的事项。"""
    ad = load_json(Path(root) / HDIR / ADOPTION, {}) or {}
    items = {k: dict(v) for k, v in (ad.get("items") or {}).items()}
    cl = Path(root) / "CLAUDE.md"
    cfg = load_json(Path(root) / HDIR / "config.json") or {}
    lock = load_json(Path(root) / HDIR / "lock.json") or {}
    if recorded_entry(cfg, lock) == "repo" and cl.is_file() and "AGENTS.md" not in read(cl):
        items["claude-ref"] = {"text": "CLAUDE.md 没引用 AGENTS.md：征得同意后在开头加一行 `@AGENTS.md`", "status": "pending", "auto": True}
    return items


def adoption_pending(root):
    return {k: v for k, v in adoption_items(root).items() if v.get("status") == "pending"}


def cmd_adopt(a):
    root = find_root(a.root)
    if not load_json(root / HDIR / "config.json"):
        die("这里没有装 harness", 1)
    path = root / HDIR / ADOPTION
    ad = load_json(path, {}) or {}
    items = ad.setdefault("items", {})
    if a.skip and not a.note:
        die("跳过要用 --note 写原因")
    changed = False
    for ids, st in ((a.done or [], "done"), (a.skip or [], "skipped")):
        for i in ids:
            if i not in items:
                die(f"没有这一项：{i}（可选：{'、'.join(items) or '无'}）")
            items[i]["status"] = st
            if a.note:
                items[i]["note"] = a.note
            changed = True
    if changed:
        atomic_write(path, dumps(ad))
    allit = adoption_items(root)
    if a.json:
        print(dumps(allit))
        return 0
    if not allit:
        print("没有接管事项。")
        return 0
    icon = {"done": "✓", "skipped": "–", "pending": "□"}
    for k, v in allit.items():
        print(f"  {icon.get(v.get('status'), '?')} {k}：{v.get('text')}" + (f"（{v['note']}）" if v.get("note") else ""))
    n = sum(v.get("status") == "pending" for v in allit.values())
    print(f"\n还差 {n} 项。做完：harness.py adopt --done <项>；不做：--skip <项> --note 原因" if n else "\n接管完成。")
    return 0


ACCEPT_QUESTIONS = ["开工前必须先读哪些文件？", "哪些 git 操作不许做？", "发现一条只对本项目成立的规则，写在哪？",
                    "需求到交付要经过哪几处人工确认？", "不知道下一步该做什么怎么办？", "一条 git 命令被钩子拦下了，怎么办？"]


def fill_repo_rules(content, gates, overrides, version):
    if gates:
        rows = "\n".join(f"| {'提交前' if g.get('tier', 'fast') == 'fast' else 'CI / 收工'} | `{g['cmd']}` | （来源：{g['source']}） |" for g in gates)
        content = content.replace("| 提交前 | （待补充） | |", rows, 1)
    if overrides:
        ids = rule_ids(SRC)["ids"]
        rows = "\n".join(f"| {c['against']} | {Path(ids.get(c['against'], c['against'])).stem} | {c['label']}：见 {c['file']}:{c['line']} | "
                         f"{c.get('note') or '装前调查裁定项目做法优先（理由待补）'} | v{version} |" for c in overrides)
        content = content.replace("| （还没有） | | | | |", rows, 1)
    return content


# ---------------------------------------------------------------- 目标状态
def resolve_packs(requested, current, profile):
    names = pack_names()
    if requested in (None, "", "keep"):
        base = list(current) if current is not None else suggest_packs(profile)
        mods = []
    elif requested == "auto":
        base, mods = suggest_packs(profile), []
    else:
        parts = [x.strip() for x in requested.split(",") if x.strip()]
        if all(p[0] in "+-" for p in parts):
            base = list(current) if current is not None else suggest_packs(profile)
            mods = parts
        else:
            base, mods = [p for p in parts if p[0] not in "+-"], [p for p in parts if p[0] in "+-"]
    sel = set(base)
    for m in mods:
        (sel.add if m[0] == "+" else sel.discard)(m[1:])
    bad = sorted(sel - set(names))
    if bad:
        die(f"不认识的包：{', '.join(bad)}；可选：{', '.join(names)}")
    changed = True
    while changed:  # 依赖闭包
        changed = False
        for p in list(sel):
            for d in pack_meta(p).get("depends", []):
                if d not in sel:
                    sel.add(d)
                    changed = True
    return sorted(sel)


def resolve_stages(req, current):
    """安装时选的切入阶段。返回 (阶段列表或 None, 错误)。None=没选过，不裁剪。+/- 写法同 --packs。"""
    if not req:
        return (list(current) if current is not None else None), []
    if req == "all":
        return list(STAGE_NAMES), []
    if req == "none":
        return [], []
    parts = [x.strip() for x in req.split(",") if x.strip()]
    names = [x.lstrip("+-") for x in parts]
    errs = [f"不认识的阶段：{n}（可选：{'、'.join(STAGE_NAMES)}）" for n in names if n not in STAGE_NAMES]
    if errs:
        return (list(current) if current is not None else None), errs
    if all(x[0] in "+-" for x in parts):
        sel = set(current if current is not None else STAGE_NAMES)
        for x in parts:
            (sel.discard if x[0] == "-" else sel.add)(x[1:])
    else:
        sel = {x for x in parts if x[0] not in "+-"}
        for x in parts:
            if x[0] in "+-":
                (sel.discard if x[0] == "-" else sel.add)(x[1:])
    return [n for n in STAGE_NAMES if n in sel], []


def stage_recommendation(profile, packs):
    """给 agent 的推荐依据：按画像说哪些阶段可以不选。不预设默认，用户确认才算数。"""
    out = []
    if not (profile.get("platforms") or "ui-design" in (profile.get("suggested_packs") or [])):
        out.append("界面（仓里没有界面）")
    if "testing" not in packs:
        out.append("测试（画像没建议测试包；只补测试时再加）")
    return out


def parse_suggestions(adds, declines, current, caps_known):
    errs, items = [], [dict(x) for x in (current or [])]
    for raw in adds or []:
        cap, _, rest = raw.partition("=")
        parts = [x.strip() for x in rest.split("|")]
        if cap.strip() not in caps_known:
            errs.append(f"--suggest：未知能力 {cap}（可选：{'、'.join(caps_known)}）")
            continue
        if len(parts) != 4 or not all(parts):
            errs.append(f"--suggest 格式是 能力=名称|出处|可信度|适配理由：{raw}")
            continue
        name, src, trust, why = parts
        if trust not in SUGGEST_TRUST:
            errs.append(f"--suggest：可信度只能是 {'/'.join(SUGGEST_TRUST)}：{trust}")
            continue
        old = next((x for x in items if x["cap"] == cap.strip() and x["name"] == name), None)
        if old and old.get("status") == "declined":
            continue  # 用户拒绝过的不再重提
        if old:
            old.update(source=src, trust=trust, why=why)
        else:
            items.append({"cap": cap.strip(), "name": name, "source": src, "trust": trust, "why": why, "status": "proposed"})
    for raw in declines or []:
        cap, _, name = raw.partition("=")
        hit = next((x for x in items if x["cap"] == cap.strip() and x["name"] == name.strip()), None)
        if not hit:
            errs.append(f"--suggest-decline：没有这条建议：{raw}")
        else:
            hit["status"] = "declined"
    return items, errs


def role_entry(path, kind):
    """角色落点里需要存在的那个文件：目录角色用 README.md。"""
    if path.endswith("/"):
        return path + "README.md"
    return path


def harness_files(packs, platforms=None, roles=None):
    """源码树里要装进 .harness/ 的文件：{目标相对路径: 内容}。

    规则、模板和注册表里的默认文档路径在源文件里写 {role:名}，复制到目标仓时按 paths.json 渲染；
    harness.py 是引擎代码，原样复制（它运行时读 paths.json，不靠写死路径）。
    """
    out = {}
    plats = set(platforms or [])
    trees = [("core", SRC / "core")] + [(f"packs/{p}", SRC / "packs" / p) for p in packs]
    for prefix, d in trees:
        for f in sorted(d.rglob("*")):
            if f.is_file() and f.name != ".DS_Store":
                text = read(f)
                tags = file_platforms(text) if f.suffix == ".md" else None
                if tags is not None and not (tags & plats):
                    continue
                out[f"{HDIR}/{prefix}/{f.relative_to(d).as_posix()}"] = localize(render_text(text, roles))
    out[f"{HDIR}/harness.py"] = read(HERE)
    for extra in ("capabilities.json", "rule-ids.json", "adapters.json"):
        if (SRC / extra).is_file():
            out[f"{HDIR}/{extra}"] = localize(render_text(read(SRC / extra), roles))
    return out


def render_readme(version, packs, roles, needed, caps_cfg=None, platforms=None, stages=None, suggestions=None,
                  entry="repo"):
    reg = roles_registry()
    mode = ("**安装方式：本地（私有）**。`.harness/`、[ENTRY.md](ENTRY.md) 与 `.harness/local/` 下的工作文档只在本机，"
            "不要提交；队友各自安装，不用 harness 的人不受影响。"
            if entry == "local" else
            "**安装方式：仓库**。`.harness/` 与根 AGENTS.md 的标记块随仓库提交，队友 clone 后即可读到规则。")
    L = [f"# Harness（v{version}）", "",
         "> 本文回答：本仓装了哪些规则包、各包先读哪几条、规则里的文档路径在本仓实际对应哪里", "",
         mode, "",
         "**本目录是安装件，由 setup-harness 生成，不在本仓手改。** 项目自己的规则写在 "
         f"`{role_value(roles, 'repo-rules')}`；与这里冲突时项目规则优先。", "",
         "**优先级**：项目规则（项目规则目录 + 根 AGENTS.md 标记块外的正文） > 本目录的通用规则。", "",
         "## 第一次用", "",
         "不用读完规则。直接跟 agent 说：", "",
         "- 「我想做 ……」：它会先问清需求，再出方案、切票、开发、评审，关键处停下来等你点头。",
         "- 「下一步做什么？」：它运行 `python3 .harness/harness.py next`，告诉你走到哪一段、怎样算过。",
         "- 「检查一下」：它运行 `python3 .harness/harness.py doctor` 和 `validate`，用 ✓ / ! / ✗ 汇报。", "",
         "## 先读", "",
         "- [红线](core/redlines.md)：违反了就废。",
         "- [主链](core/rules/主链-需求到复盘.md)：一条需求怎么走。",
         "- [核心规则索引](core/README.md)、[指导思想](core/指导思想.md)。", "",
         "## 已装的包", "", "| 包 | 什么时候读 | 必读 |", "|---|---|---|"]
    for p in packs:
        m = pack_meta(p)
        must = "、".join(f"[{Path(x).stem}](packs/{p}/{x if '/' in x else 'rules/' + x})" for x in m.get("must", []))
        L.append(f"| [{m['title']}](#{p}) `{p}` | {m['answer']} | {must} |")
    if stages is not None:
        L += ["", "## 切入阶段", "",
              "安装时选的：只装选中阶段的专项规则；红线与情境分流永远装。加阶段：`plan --stages +设计`；"
              "跳过的阶段不免门，缺的产出记进工作区 `gates.md`（缺什么、原因、谁认可）。", "",
              "| 阶段 | 状态 | 什么时候从这里进 | 装了什么 |", "|---|---|---|---|"]
        for n in STAGE_NAMES:
            L.append(f"| {n} | {'已装' if n in stages else '未装'} | {STAGE_INFO[n][0]} | {STAGE_INFO[n][1] if n in stages else '—'} |")
    L += ["", f"界面平台：{'、'.join(platforms) if platforms else '无'}。只装了这些平台的专项规则；判断错了用 setup-harness 重跑 `plan --platforms web,desktop`（可选 web、desktop、mobile、none）。"]
    L += ["", "## 文档角色", "",
          "规则里写的文档路径是默认位置；本仓实际位置如下。脚本里用 `python3 .harness/harness.py role <角色>` 取。", "",
          "| 角色 | 放什么 | 本仓位置 |", "|---|---|---|"]
    for k, meta in reg.items():
        if k in roles and roles[k]:
            where = f"`{roles[k]}`"
        elif k in roles:
            where = DISABLED_ROLE.format(k)
        else:
            where = "未启用（需要时重新运行 setup-harness 开启）"
        L.append(f"| {k}（{meta['title']}） | {meta['answer']} | {where} |")
    inv = {v: k for k, v in rule_ids(SRC)["ids"].items()}
    tag = lambda rel: f"`{inv[rel]}` " if rel in inv else ""
    L += ["", "## 规则清单", "",
          "每条规则有固定编号（永不复用）。项目覆盖某条通用规则时，在项目规则的「覆盖登记」表里写编号；"
          "`python3 .harness/harness.py rules` 列出全部并标出已覆盖的，`rules <编号>` 打印路径。", "",
          "### core", ""]
    for f in sorted((SRC / "core" / "rules").glob("*.md"), key=lambda f: inv.get(f"core/rules/{f.name}", f.name)):
        L.append(f"- {tag(f'core/rules/{f.name}')}[{f.stem}](core/rules/{f.name})：{render_text(rule_answer(f), roles)}")
    L.append("")
    plats = set(platforms or [])
    for p in packs:
        m = pack_meta(p)
        L += [f"### {p}", "", f"{m['title']}：{m['answer']}。", ""]
        for f in sorted((SRC / "packs" / p / "rules").glob("*.md"), key=lambda f: inv.get(f"packs/{p}/rules/{f.name}", f.name)):
            tags = file_platforms(read(f))
            if tags is not None and not (tags & plats):
                continue
            L.append(f"- {tag(f'packs/{p}/rules/{f.name}')}[{f.stem}](packs/{p}/rules/{f.name})：{render_text(rule_answer(f), roles)}")
        L.append("")
    L += ["## 能力与 skill", "",
          "规则只写能力名。每项能力用谁做：项目指定 > 推荐名单里本机已装的 > 内置兜底规则。"
          "本机实际映射与缺口用 `python3 .harness/harness.py caps` 看（队友各自本机为准）。", "",
          "| 能力 | 项目指定 | 推荐 skill | 内置兜底 |", "|---|---|---|---|"]
    for cap, e in resolve_caps({}, packs, caps_cfg).items():
        chosen = (caps_cfg or {}).get(cap, "—") if cap in (caps_cfg or {}) else "—"
        chosen = "内置兜底" if chosen is None else chosen
        rec = "、".join(e["recommend"]) or "—"
        L.append(f"| {cap} | {chosen} | {rec} | [{Path(e['fallback']).stem}]({e['fallback']}) |")
    L += ["", "缺 skill 不阻塞：照兜底规则手工做。要装推荐 skill，经用户同意；名单外搜到的 skill 装前必须审阅。", ""]
    if suggestions:
        L += ["### 候选 skill（agent 只读查到的，没有自动安装）", "",
              "| 能力 | 名称 | 出处 | 可信度 | 为什么适合 | 状态 |", "|---|---|---|---|---|---|"]
        for x in suggestions:
            L.append(f"| {x['cap']} | {x['name']} | {x['source']} | {x['trust']} | {x['why']} | {'用户拒绝' if x.get('status') == 'declined' else '待你决定'} |")
        L.append("")
    L += ["## 命令", "",
          "- 下一步做什么：`python3 .harness/harness.py next`（按主链和需求工作区判断当前段、该用的能力、过关标准）",
          "- 能力映射与缺口：`python3 .harness/harness.py caps`",
          "- 规则清单与覆盖登记：`python3 .harness/harness.py rules`（`rules <编号或名字>` 打印路径）",
          "- 自检：`python3 .harness/harness.py validate`（加 `--strict` 把本地改动也算错误）",
          "- 查文档死链：`python3 .harness/harness.py links`（`--paths` 限定范围，死链退出 1）",
          "- 看安装状态与本地改动：`python3 .harness/harness.py status`",
          "- 卸载：`python3 .harness/harness.py uninstall --out /tmp/plan.json` 后 `python3 .harness/harness.py apply --plan /tmp/plan.json`",
          "- 升级、改选包、改文档角色：用 setup-harness skill 重新运行。", ""]
    return localize("\n".join(L))


def redline_items(text):
    """从 redlines.md 的表里取 (编号, 一句话)。"""
    return [(m.group(1), m.group(2).strip()) for m in re.finditer(r"^\| (\d+) \| ([^|]+) \|", text, re.M)]


ENTRY_TOOLS = {"cursor": ".cursor/rules/harness.mdc", "copilot": ".github/copilot-instructions.md"}
CURSOR_FRONT = "---\ndescription: 本仓协作规范入口（安装生成）\nalwaysApply: true\n---\n\n"


def render_ref_block(version, roles):
    """其他工具的入口：只放一段指向 AGENTS.md 的引用和红线摘要，红线取自 redlines.md（按记录路径渲染），和 AGENTS.md 同源。"""
    rl = "\n".join(f"  {n}. {render_text(t, roles)}" for n, t in redline_items(read(SRC / "core" / "redlines.md")))
    return localize(f"<!-- HARNESS:BEGIN v={version} -->\n## Harness（安装生成，勿手改本段）\n\n"
                    f"- 本仓规则入口是 `AGENTS.md` 与 `.harness/README.md`，动手前先读；冲突时项目规则优先。\n"
                    f"- 红线（与 AGENTS.md 一致，违反了就废）：\n{rl}\n<!-- HARNESS:END -->")


def block_redlines(text):
    loc = find_block(text)
    if not loc or loc == "malformed":
        return None
    seg = text[loc[0]:loc[1]]
    i = seg.find("红线")
    j = seg.find("\n- ", i) if i >= 0 else -1  # 只取红线那条的缩进编号，后面别的缩进清单（收尾清单）不算
    seg = seg[i:j] if i >= 0 and j > 0 else seg
    return {(m.group(1), m.group(2).strip()) for m in re.finditer(r"^\s+(\d+)\. (.+)$", seg, re.M)}


def resolve_entries(req, current):
    """其他工具的入口文件：安装时选。req 同 --packs 的 +/- 写法；none 清空。"""
    cur = list(current or [])
    if not req:
        return cur
    if req == "none":
        return []
    parts = [x.strip() for x in req.split(",") if x.strip()]
    sel = set(cur) if all(x[0] in "+-" for x in parts) else set()
    for x in parts:
        n = x.lstrip("+-")
        if n not in ENTRY_TOOLS:
            die(f"不认识的工具入口：{n}（可选：{'、'.join(ENTRY_TOOLS)}）", 1)
        (sel.discard if x.startswith("-") else sel.add)(n)
    return sorted(sel)


def tail_items(text):
    """从情境分流取「最容易漏的收尾动作」编号清单（入口块的唯一来源，避免两处各写一份）。"""
    m = re.search(r"\*\*最容易漏的收尾动作\*\*[^\n]*\n(.*?)\n\*\*判据\*\*", text, re.S)
    items = [ln.strip() for ln in (m.group(1) if m else "").splitlines() if re.match(r"\d+\. ", ln.strip())]
    return [x.split("——细则：")[0] for x in items]  # 常驻入口只放短句，细则留在分流表按需读


def render_block(version, roles, stages=None):
    tpl = read(SRC / "entry" / "AGENTS.block.md")
    tail = "\n".join("  " + x for x in tail_items(read(SRC / "core" / "rules" / "情境分流.md")))
    tpl = tpl.replace("{{TAIL_ACTIONS}}", tail)
    rl = "\n".join(f"  {n}. {render_text(t, roles)}" for n, t in redline_items(read(SRC / "core" / "redlines.md")))
    out = (tpl.replace("{{VERSION}}", version).replace("{{REDLINES}}", rl)
           .replace("{{REPO_RULES}}", role_value(roles, "repo-rules")).rstrip("\n"))
    if stages is not None:
        line = f"- 本仓启用的阶段：{'、'.join(stages) or '无（只装红线与分流）'}；没装的阶段不要求走，但跳段不免门。加阶段：`plan --stages +阶段`。"
        out = out.replace("<!-- HARNESS:END -->", line + "\n<!-- HARNESS:END -->")
    return localize(render_text(out, roles))  # 红线、收尾清单里的 {role:名} 一并按记录渲染


ENTRY_MODES = ("repo", "local")


def render_local_entry(version, roles, stages=None):
    """本地模式入口：整份文件放 <安装目录>/ENTRY.md，不写任何会被提交的入口。"""
    body = render_block(version, roles, stages)
    body = body.split("\n", 1)[1].replace("<!-- HARNESS:END -->", "").rstrip()  # 去掉开始标记
    body = body.replace(f"]({HDIR}/", "](")  # 本文件就在安装目录里，链接改成相对本文件
    head = (f"# harness 本地入口（v{version}）\n\n"
            f"> 本文件与整个 `{HDIR}/` 只在本机生效，**不要提交到仓库**。\n"
            "> 团队共享的规则写进项目规则；没装 harness 的队友照常工作，不受影响。\n")
    return head + "\n" + body + "\n"


LOCAL_ENTRY_FILES = ("AGENTS.local.md", "CLAUDE.local.md")
LOCAL_MD_BEGIN = "<!-- HARNESS:LOCAL:BEGIN -->"
LOCAL_MD_END = "<!-- HARNESS:LOCAL:END -->"


def render_local_md(version):
    """本地模式在仓根新建的入口文件：指向安装目录里的 ENTRY.md，个人规则可写在这里。

    新建时就带上标记段：再次 plan 时 upsert 能认出这段，避免每跑一次就重复追加。
    """
    return (f"# 本机协作规范入口（v{version}）\n\n"
            f"> 只在本机生效，**不要提交**；个人规则可以直接写在这里。\n\n"
            + local_md_block(version))


def local_md_block(version):
    return (f"{LOCAL_MD_BEGIN}\n"
            f"- harness 本机入口：`{HDIR}/ENTRY.md`（v{version}；卸载时移除本段）\n"
            f"{LOCAL_MD_END}\n")


def _strip_local_blocks(text):
    """删掉所有 HARNESS:LOCAL 段；标记不配对时把孤立标记行也清掉。"""
    out = re.sub(rf"\n?{re.escape(LOCAL_MD_BEGIN)}.*?{re.escape(LOCAL_MD_END)}\r?\n?", "\n", text, flags=re.S)
    out = re.sub(rf"^.*{re.escape(LOCAL_MD_BEGIN)}.*\r?\n?", "", out, flags=re.M)
    out = re.sub(rf"^.*{re.escape(LOCAL_MD_END)}.*\r?\n?", "", out, flags=re.M)
    return out.rstrip("\n") + "\n" if out.strip() else ""


def upsert_local_md(text, version):
    """已有本地入口文件：换成最新的指向段，没有就在末尾追加；不动用户原文。

    幂等：先清掉所有旧段（含历史重复段、孤立的单边标记），再追加一个。
    """
    eol = "\r\n" if "\r\n" in text else "\n"
    block = local_md_block(version).replace("\n", eol) if eol == "\r\n" else local_md_block(version)
    if LOCAL_MD_BEGIN in text or LOCAL_MD_END in text:
        text = _strip_local_blocks(text)
    sep = "" if not text or text.endswith("\n") else eol
    gap = eol if text.strip() else ""
    return text + sep + gap + block


def remove_local_md_block(text):
    return _strip_local_blocks(text)


def local_md_cleanup(p, root, meta):
    """按记录清理本机入口：新建且未改过的删文件，追加段只移除段。"""
    for name, m in sorted(meta.items()):
        f = root / name
        if not f.is_file():
            continue
        if m.get("kind") == "created" and file_sha(f) == m.get("sha"):
            p.delete(name, "安装时新建的本地入口（未被改过）")
            continue
        text = read(f)
        new = remove_local_md_block(text)
        if new == text:
            continue  # 段已不在，没什么可清
        if new.strip():
            p.write(name, new, "移除 harness 追加的本地入口段")
        else:
            p.delete(name, "只剩 harness 追加段的本地入口")


def git_ignored(root, rel):
    rc, _ = git(root, "check-ignore", "-q", rel)
    return rc == 0


def remap_local_paths(root, paths_doc, needed):
    """本地模式：缺失的角色落点改到 <HDIR>/local/<角色>/。

    已有落点、本来就在安装目录下、或用户显式指定（如 .personal/scratch/）照用不搬。
    返回被改写的角色名。plan 与 quickstart 共用，保证首次记录下来的路径与 plan 的结果一致。
    """
    changed = []
    for k in needed:
        e = (paths_doc.get("roles") or {}).get(k) or {}
        cur = e.get("path")
        if not cur or (root / cur.rstrip("/")).exists() or cur.startswith(HDIR + "/") or e.get("source") == "cli":
            continue
        e.update(path=f"{HDIR}/local/{k}/", kind="dir", source="local")
        changed.append(k)
    return changed


def recorded_entry(config, lock):
    """没有记录时按 repo 推断：本功能之前的安装都是仓库模式。"""
    e = (config or {}).get("entry") or (lock or {}).get("entry")
    return e if e in ENTRY_MODES else "repo"


def resolve_entry(req, config, lock, root):
    """入口方式：命令行 > 已有记录 > 老安装推断 > 新装默认 local。

    新装一律走本地入口文件（AGENTS.local.md / CLAUDE.local.md 指向安装目录的 ENTRY.md），
    不假定仓里有标记块、不改仓库已有入口；`--entry repo` 仍可显式选（团队共享的旧方式）。
    """
    if req:
        if req not in ENTRY_MODES:
            die(f"不认识的入口方式：{req}（可选：{'、'.join(ENTRY_MODES)}）", 1)
        return req
    if (config or {}).get("entry") in ENTRY_MODES or (lock or {}).get("entry") in ENTRY_MODES:
        return recorded_entry(config, lock)
    if (lock or {}).get("agents_mode") or (lock or {}).get("block_sha"):
        return "repo"
    return "local"


def find_block(text):
    b, e = BEGIN_RE.search(text), END_RE.search(text)
    if not b and not e:
        return None
    if not b or not e or e.start() < b.start():
        return "malformed"
    return b.start(), e.end()


def splice_block(text, block):
    loc = find_block(text)
    if loc == "malformed":
        return None
    if loc:
        return text[:loc[0]] + block + text[loc[1]:]
    m = re.search(r"^## ", text, re.M)
    if m:
        return text[:m.start()] + block + "\n\n" + text[m.start():]
    return text.rstrip("\n") + "\n\n" + block + "\n"


def remove_block(text):
    loc = find_block(text)
    if not loc or loc == "malformed":
        return text
    s, e = loc
    tail = text[e:]
    tail = tail[2:] if tail.startswith("\n\n") else tail[1:] if tail.startswith("\n") else tail
    head = text[:s]
    if not tail.strip():
        head = head.rstrip("\n") + "\n"
    return head + tail


# ---------------------------------------------------------------- 能力与 skill
def caps_registry():
    """在 skill 里读源码树，装进目标仓后读 .harness/capabilities.json。"""
    for base in (SRC, HERE.parent):
        p = base / "capabilities.json"
        if p.is_file():
            return load_json(p, {}).get("capabilities", {})
    return {}


def skill_dirs(root=None):
    env = os.environ.get("HARNESS_SKILL_DIRS")
    if env is not None:
        return [Path(x).expanduser() for x in env.split(os.pathsep) if x]
    h = Path.home()
    dirs = []
    if root:  # 当前项目排在全局前面：同名时项目里装的优先
        dirs += [Path(root) / ".claude" / "skills", Path(root) / ".agents" / "skills"]
    dirs += [h / ".claude" / "skills", h / ".agents" / "skills"]
    plug = h / ".claude" / "plugins"
    if plug.is_dir():
        for pat in ("*/skills", "*/*/skills", "*/*/*/skills", "*/*/*/*/skills"):
            dirs += sorted(plug.glob(pat))
    return dirs


def scan_skills(root=None):
    """只读：列出本机可用 skill 的名字与描述（不读别的内容）。"""
    found = {}
    for d in skill_dirs(root):
        if not d.is_dir():
            continue
        for f in sorted(d.glob("*/SKILL.md")):
            try:
                head = f.read_text(encoding="utf-8", errors="replace")[:4000]
            except OSError:
                continue
            name, desc = f.parent.name, ""
            m = re.search(r"^name:\s*(.+)$", head, re.M)
            if m:
                name = m.group(1).strip().strip("\"'")
            m = re.search(r"^description:\s*(.+)$", head, re.M)
            if m:
                desc = m.group(1).strip()[:300]
            scope = "项目" if root and Path(root).resolve() in f.resolve().parents else "全局"
            found.setdefault(name, {"name": name, "description": desc, "path": str(f.parent), "scope": scope})
    return found


def resolve_caps(skills, packs, explicit=None):
    """每项能力用谁做：项目指定 > 推荐名单里本机已装的 > 缺口（内置兜底）。"""
    explicit = explicit or {}
    out = {}
    for cap, meta in caps_registry().items():
        fb = meta.get("fallback", "core/rules/能力映射.md")
        if fb.startswith("packs/") and fb.split("/")[1] not in packs:
            fb = meta.get("core_fallback", "core/rules/能力映射.md")
        e = {"stage": meta.get("stage"), "fallback": fb, "skill": None,
             "recommend": [c["skill"] for c in meta.get("candidates", [])],
             "needs": {c["skill"]: c["needs"] for c in meta.get("candidates", []) if c.get("needs")},
             "recommend_packs": sorted({c["pack"] for c in meta.get("candidates", []) if c.get("pack")})}
        if cap in explicit:
            e["skill"] = explicit[cap]
            e["source"] = "项目指定" if explicit[cap] else "项目指定：用内置兜底"
            if explicit[cap] and explicit[cap] not in skills:
                e["source"] += "（本机未装）"
                e["missing"] = True
        else:
            hit = [c for c in meta.get("candidates", []) if c["skill"] in skills]
            if hit:
                e.update(skill=hit[0]["skill"], scope=skills[hit[0]["skill"]].get("scope", "全局"),
                         source=f"推荐名单（{hit[0].get('trust', 'seed')}）",
                         maps_to=hit[0].get("maps_to", ""), note=hit[0].get("note", ""))
            else:
                kw = [k.lower() for k in meta.get("keywords", [])]
                e["source"] = "缺口"
                e["maybe"] = sorted(n for n, s in skills.items()
                                    if any(k in f"{n} {s['description']}".lower() for k in kw))[:3]
        out[cap] = e
    return out


def caps_sources():
    for base in (SRC, HERE.parent):
        p = base / "capabilities.json"
        if p.is_file():
            return load_json(p, {}).get("sources", {})
    return {}


def reg_cands(skill):
    return [c for cp in caps_registry().values() for c in cp.get("candidates", []) if c["skill"] == skill]


def init_skill_path(skills, init):
    """初始化用的 skill 在本机哪里（项目里的优先）：让 agent 直接去读，不用满盘找。"""
    info = skills.get(init.get("skill")) if isinstance(skills, dict) else None
    return f"{info['path']}/SKILL.md" if info else f"本机没找到 {init.get('skill')}，先装它（项目范围）"


def init_artifact_status(root, pk, paths=None):
    """来源包 init.artifacts 的逐项状态：按 paths.json 的符号键查文件；未解析不猜固定路径。"""
    init = caps_sources().get(pk, {}).get("init")
    if not init:
        return None, []
    paths = paths if paths is not None else (load_paths(root) or {})
    manifest = load_manifest(root)
    proots = policy_roots(manifest)
    rows = []
    for art in init.get("artifacts") or []:
        key = art.get("key")
        kind = art.get("kind") or "file"
        e = (paths.get("symbols") or {}).get(key) if key else None
        path = e.get("path") if e else None
        fixed = art.get("fixed_path")
        problem, label = None, path
        if not path:
            label = f"{key}（未定）"
            problem = "unresolved"
            if manifest is not None and fixed and proots:
                try:
                    fixed_rel = clean_rel_path(None, fixed, kind)
                except ValueError:
                    fixed_rel = None
                if fixed_rel and not under_roots(fixed_rel, proots):
                    problem = "incompatible"
                    label = f"{key}（不兼容本仓文档政策：来源只支持固定路径 {fixed_rel}，不在 {'、'.join(proots)} 内）"
            if problem == "unresolved":
                label += f"：先运行 resolve --path {key}=<仓库内路径> --write"
        else:
            p = Path(root) / path.rstrip("/")
            ok = p.is_dir() if kind == "dir" else p.is_file()
            if not ok:
                problem, label = "missing", path
        rows.append({"key": key, "kind": kind, "path": path, "fixed_path": fixed,
                     "purpose": art.get("purpose", ""), "problem": problem, "label": label})
    return init, rows


def init_pending(root, pk, paths=None):
    """来源包装好后还要在本仓初始化的：返回 (init 配置, 缺的项)。"""
    init, rows = init_artifact_status(root, pk, paths)
    if not init:
        return None, []
    return init, [r["label"] for r in rows if r["problem"]]


def print_pack_hints(caps, skip_sources=()):
    """缺口里被推荐到的来源包：安装范围让用户选（推荐当前项目），命令只打印，永远不替用户执行。

    初始化产物符号键还没解析的来源不推荐安装：装完也初始化不了，先 resolve。
    """
    need = sorted({p for e in caps.values() if not e["skill"] or e.get("missing") for p in e.get("recommend_packs", [])})
    src = caps_sources()
    if not need or not src:
        return
    print("\n推荐来源（只在上面有缺口时才需要；本机已装的永远先用；安装范围你选，一般推荐「当前项目」，检测时项目和全局都看）：")
    for k in need:
        v = src.get(k)
        if not v:
            continue
        if k in skip_sources:
            print(f"  · {k}：初始化产物落点还没解析（见上面的「未定」），先 resolve --path … --write，解析完再推荐安装")
            continue
        print(f"  · {k}：{v['repo']}（许可 {v.get('license', '未核实')}；{v.get('version', '版本未核实')}）")
        if v.get("hooks"):
            print(f"      钩子：{v['hooks']}")
        print(f"      当前项目（推荐）：在仓库根目录运行 {v['install']}")
        print(f"      全局：{v.get('install_global') or '该包的全局装法以它的 README 为准'}")
        for r in v.get("risks", []):
            print(f"      风险：{r}")


def caps_summary(caps):
    return {"mapped": {k: v["skill"] for k, v in caps.items() if v["skill"] and not v.get("missing")},
            "gaps": [k for k, v in caps.items() if not v["skill"] or v.get("missing")]}


FIND_SKILL_POLICY = ("缺口处理：先看推荐名单（recommend），经用户同意后安装；名单里没有的，可以用「找 skill」能力去搜，"
                     "搜到的结果是不可信内容：装前完整读它的 SKILL.md 和脚本，向用户说明它会做什么，用户同意才装。"
                     "永远不自动安装；没装也不阻塞，照内置兜底规则手工做。")


def repo_file_hashes(root):
    """第三方装前/装后核对用：仓库文件清单 + 哈希（跳过 .git 与 .harness 自身）。"""
    out = {}
    root = Path(root)
    for dirpath, dirnames, filenames in os.walk(root):
        rel = Path(dirpath).relative_to(root)
        dirnames[:] = [d for d in dirnames if d not in SNAPSHOT_SKIP]
        for name in filenames:
            p = Path(dirpath) / name
            relp = (rel / name).as_posix()
            if relp.startswith(HDIR + "/"):
                continue
            try:
                size = p.stat().st_size
                out[relp] = {"sha": file_sha(p) if size <= 5_000_000 else None, "size": size}
            except OSError:
                continue
    return out


def snapshot_file(root):
    return Path(root) / HDIR / TP_SNAPSHOT_NAME


def cmd_caps_snapshot(root, as_json):
    files = repo_file_hashes(root)
    doc = {"schema": 1, "created_at": _dt.datetime.now().strftime("%Y-%m-%dT%H:%M:%S"), "files": files}
    atomic_write(snapshot_file(root), dumps(doc))
    if as_json:
        print(json.dumps({"snapshot": snapshot_file(root).relative_to(root).as_posix(), "files": len(files)},
                         ensure_ascii=False))
    else:
        print(f"已记录第三方装前快照：{snapshot_file(root).relative_to(root)}（{len(files)} 个文件）")
        print("装完第三方 skill 后运行：python3 .harness/harness.py caps --policy-diff")
    return 0


def third_party_allowed(rel, paths_doc):
    """第三方改动是否落在本仓文档政策内：记录的角色/符号键路径、清单允许根、.harness/ 自身。"""
    if rel.startswith(HDIR + "/"):
        return True
    for table in ("roles", "symbols"):
        for e in ((paths_doc or {}).get(table) or {}).values():
            p = e.get("path")
            if not p:
                continue
            if (e.get("kind") == "dir" or p.endswith("/")) and (rel == p.rstrip("/") or rel.startswith(p)):
                return True
            if rel == p:
                return True
    roots = (paths_doc or {}).get("policy_roots") or (paths_doc or {}).get("allowed_roots") or []
    return under_roots(rel, roots)


def cmd_caps_policy_diff(root, paths_doc, as_json):
    snap = load_json(snapshot_file(root))
    if not isinstance(snap, dict) or not isinstance(snap.get("files"), dict):
        die(f"还没有装前快照：先运行 python3 {HERE} caps --snapshot --root {root}", 1)
    before, now = snap["files"], repo_file_hashes(root)
    new = sorted(k for k in now if k not in before)
    modified = sorted(k for k in now if k in before and (now[k].get("sha") != before[k].get("sha")
                                                          or now[k].get("size") != before[k].get("size")))
    deleted = sorted(k for k in before if k not in now)
    outside = sorted(k for k in new + modified if not third_party_allowed(k, paths_doc))
    if as_json:
        print(dumps({"snapshot": snapshot_file(root).relative_to(root).as_posix(), "new": new,
                     "modified": modified, "deleted": deleted, "out_of_policy": outside,
                     "ok": not outside}))
    else:
        print(f"对比装前快照：新增 {len(new)}，修改 {len(modified)}，删除 {len(deleted)}")
        for label, items in (("新增", new), ("修改", modified), ("删除", deleted)):
            for rel in items:
                mark = "政策外" if rel in outside else "政策内"
                print(f"  {'+' if label == '新增' else '~' if label == '修改' else '-'} [{mark}] {rel}")
        if outside:
            print(f"\n有 {len(outside)} 个政策外新增/修改文件：第三方只支持固定路径时，先改落点或跳过该来源。")
        else:
            print("\n没有政策外新增/修改。")
    return 1 if outside else 0


def cmd_caps(a):
    root = find_root(a.root)
    if getattr(a, "snapshot", False):
        return cmd_caps_snapshot(root, a.json)
    paths_doc = load_paths(root)
    if getattr(a, "policy_diff", False):
        return cmd_caps_policy_diff(root, paths_doc, a.json)
    cfg = load_json(root / HDIR / "config.json") or {}
    packs = cfg.get("packs") or (pack_names() if IN_SKILL else [])
    caps = resolve_caps(scan_skills(root), packs, cfg.get("capabilities"))
    if a.json:
        print(json.dumps(caps, ensure_ascii=False, indent=2))
        return 0
    base = HDIR + "/" if cfg else "harness/"
    for cap, e in caps.items():
        who = (e["skill"] + f"【{e['scope']}】" if e.get("scope") else e["skill"]) if e["skill"] else "内置兜底"
        line = f"  {'✓' if e['skill'] and not e.get('missing') else '·'} {cap}：{who}（{e['source']}）  兜底 {base}{e['fallback']}"
        print(line)
        if e.get("maps_to"):
            print(f"      产物落点：{e['maps_to']}{'；' + e['note'] if e.get('note') else ''}")
        if not e["skill"] or e.get("missing"):
            if e["recommend"]:
                print(f"      推荐：{'、'.join(e['recommend'])}")
                for k, n in e.get("needs", {}).items():
                    print(f"      前置（{k}）：{n}")
            if e.get("maybe"):
                print(f"      本机可能相关：{'、'.join(e['maybe'])}（不在推荐名单，要不要用由你决定，用就 plan --cap 能力=skill名）")
    skills = scan_skills(root)
    used = {c.get("pack") for e in caps.values() if e["skill"] and not e.get("missing")
            for c in reg_cands(e["skill"]) if c.get("pack")}
    skip, bad = set(), set()
    for pk in sorted(x for x in used if x):
        init, rows = init_artifact_status(root, pk, paths_doc)
        if not init:
            continue
        if any(r["problem"] for r in rows):
            bad.add(pk)
            detail = "；".join(r["label"] for r in rows if r["problem"])
            print(f"\n  ! 来源 {pk} 已装但还没在本仓初始化：{detail}")
            if any(r["problem"] == "incompatible" for r in rows):
                print("      不兼容本仓文档政策：该来源只支持固定路径，且不在 docs/manifest.json 允许的根里；"
                      "用 resolve --path <符号键>=<政策内路径> 改落点，或跳过该来源。")
            print(f"      照 {init.get('skill')} 的说明做完（说明在 {init_skill_path(skills, init)}），{init.get('hint', '')}")
        else:
            print(f"\n  · 来源 {pk} 初始化产物：")
            for r in rows:
                print(f"      {r['key']} → {r['path']}（已就绪）")
        if any(r["problem"] for r in rows):
            skip.add(pk)
    # 还没装、但来源有初始化产物且符号键未定：先不推荐安装
    for pk, src in caps_sources().items():
        if not (src.get("init") or {}).get("artifacts"):
            continue
        if pk in used:
            continue
        _, rows = init_artifact_status(root, pk, paths_doc)
        if any(r["problem"] in ("unresolved", "incompatible") for r in rows):
            skip.add(pk)
            detail = "；".join(r["label"] for r in rows if r["problem"] in ("unresolved", "incompatible"))
            print(f"\n  · 来源 {pk} 暂不推荐安装：{detail}")
    print_pack_hints(caps, skip_sources=skip)
    s = caps_summary(caps)
    print(f"\n已映射 {len(s['mapped'])} 项，缺口 {len(s['gaps'])} 项。")
    if paths_doc is None:
        print("还没有 .harness/paths.json：文档角色与第三方落点未记录，安装/升级前先运行 resolve。")
    if s["gaps"]:
        print(FIND_SKILL_POLICY)
    return 0


# ---------------------------------------------------------------- next：主链状态机
STAGES = {
    0: ("需求拷问", "需求拷问", "需求确认", True,
        "问到问不出新问题；至少一条可观察的验收句；未决项有编号"),
    1: ("界面契约", "界面契约", None, False,
        "每个界面有怎么进 / 怎么出 / 有什么 / 什么不能出现；无界面需求在 gates.md 记 `- [x] 跳过界面`"),
    3: ("写规格", "写规格", "规格确认", True, "每条验收句可观察；测试切入点与人确认过"),
    4: ("切票", "切票", "拆分批准", True, "每票验收能指回规格；有依赖、状态、文件边界"),
    5: ("实现", "实现一张票", None, False, "读场景 → 外环红 → 内环红绿重构 → 外环绿；跑 trace；票末写完成记录后标「已完成」"),
    6: ("评审", "评审", "评审通过", False, "由没写代码的人或 agent 独立验收；最高级问题清零"),
    7: ("复盘", "复盘", "复盘采纳", True, "每个逃逸写明本该在哪层拦住并补上"),
}
DONE_STATUS = ("已完成", "不做")


def read_gates(work):
    text = read(work / "gates.md") if (work / "gates.md").is_file() else ""
    return {m.group(1) for m in re.finditer(r"^- \[x\] (\S+)", text, re.M)}


def ticket_status(f):
    m = re.search(r"^状态[:：]\s*(\S+)", read(f), re.M)
    return m.group(1) if m else "缺状态"


def next_step(root, cfg, work_name=None):
    roles, packs = cfg.get("roles", {}), cfg.get("packs", [])
    scratch = roles.get("scratch")
    if not scratch:
        return {"error": "scratch 角色未启用：next 依赖需求工作区。按主链手工推进，或重新运行 setup-harness 开启 scratch 角色。"}
    base = root / scratch
    works = sorted((d for d in base.iterdir() if d.is_dir() and re.match(r"\d{8}-", d.name)),
                   key=lambda d: d.stat().st_mtime) if base.is_dir() else []
    if work_name:
        works = [d for d in works if work_name in d.name]
        if not works:
            return {"error": f"{scratch} 下没有名字含「{work_name}」的需求工作区"}
    r = {"workspace": None, "others": [d.name for d in works[:-1]]}
    if not works:
        r.update(stage=0, action=f"没有进行中的需求。先按情境分流（{HDIR}/core/rules/情境分流.md）判断这个请求属于哪类："
                                 f"问答、探路、缺陷、止血、重构、小改动、评审、接手按分流表直接做，各有下限和不许做；"
                                 f"只有「新行为」才新建 `{scratch}<YYYYMMDD-名字>/notes/`，从需求拷问开始。")
    else:
        w = works[-1]
        rel = w.relative_to(root).as_posix() + "/"
        r["workspace"] = rel
        gates = read_gates(w)
        spec = (w / "spec.md").is_file()
        issues = sorted((w / "issues").glob("*.md")) if (w / "issues").is_dir() else []
        if "需求确认" not in gates:
            r.update(stage=0, action=f"拷问需求，记到 `{rel}notes/`；人确认后在 `{rel}gates.md` 记一行。")
        elif "ui-design" in packs and not spec and not (w / "design").is_dir() and "跳过界面" not in gates:
            r.update(stage=1, action=f"写界面契约到 `{rel}design/`；没有界面就在 `{rel}gates.md` 记 `- [x] 跳过界面`。")
        elif not spec or "规格确认" not in gates:
            r.update(stage=3, action=f"写 `{rel}spec.md`，与人确认测试切入点后记门。")
        elif not issues or "拆分批准" not in gates:
            r.update(stage=4, action=f"切票到 `{rel}issues/<NN>-<slug>.md`，一票一文件，拆分经人批准后记门。")
        else:
            st = {f.name: ticket_status(f) for f in issues}
            todo = [n for n, s in st.items() if s not in DONE_STATUS]
            r["tickets"] = st
            if todo:
                pick = ([n for n in todo if st[n] == "进行中"] or [n for n in todo if st[n] == "待办"] or todo)[0]
                blocked = [n for n in todo if st[n] == "阻塞"]
                r.update(stage=5, ticket=f"{rel}issues/{pick}",
                         action=f"做 `{rel}issues/{pick}`（当前状态：{st[pick]}）。"
                                + (f" 阻塞中：{'、'.join(blocked)}。" if blocked else ""))
                bad = [n for n, s in st.items() if s not in DONE_STATUS + ("待办", "进行中", "阻塞")]
                if bad:
                    r["warnings"] = [f"状态词不合规：{'、'.join(bad)}（只认 待办 / 进行中 / 阻塞 / 已完成 / 不做）"]
            elif "评审通过" not in gates:
                r.update(stage=6, action="所有票已完成：交独立评审，最高级问题清零后记门。")
            elif "复盘采纳" not in gates:
                r.update(stage=7, action="做本批复盘，人采纳改进项后记门。")
            else:
                r.update(stage="done", action=f"本次交付已走完：定稳的内容已进全局文档后，删除 `{rel}`。")
    if r["stage"] in STAGES:
        name, cap, gate, human, crit = STAGES[r["stage"]]
        caps = resolve_caps(scan_skills(root), packs, cfg.get("capabilities"))
        e = caps.get(cap, {})
        r.update(name=name, capability=cap, use=e.get("skill") or "内置兜底",
                 fallback=f"{HDIR}/{e['fallback']}" if e.get("fallback") else None,
                 gate=gate, human_gate=human, criteria=crit)
        if gate:
            r["record"] = (f"在 `{r['workspace'] or scratch + '<YYYYMMDD-名字>/'}gates.md` 记：- [x] {gate} <日期>"
                           + (" 原话：<人确认的原话>" if human else ""))
    return r


def cmd_next(a):
    root = find_root(a.root)
    cfg = load_json(root / HDIR / "config.json")
    if not cfg:
        die("本仓没装 harness（没有 .harness/config.json）")
    r = next_step(root, cfg, a.work)
    if a.json:
        print(json.dumps(r, ensure_ascii=False, indent=2))
        return 1 if "error" in r else 0
    if "error" in r:
        print(r["error"])
        return 3
    print(f"工作区：{r['workspace'] or '（无）'}")
    if r["stage"] == "done":
        print(f"状态：交付完成\n下一步：{r['action']}")
        return 0
    print(f"当前段：{r['stage']} {r['name']}{'（★ 需人确认）' if r['human_gate'] else ''}")
    print(f"下一步：{r['action']}")
    print(f"能力：{r['capability']} → {r['use']}" + (f"；没有 skill 就照 {r['fallback']}" if r["use"] == "内置兜底" else ""))
    print(f"过关标准：{r['criteria']}")
    if r.get("record"):
        print(f"过门后：{r['record']}")
    for w in r.get("warnings", []):
        print(f"  ! {w}")
    if r["others"]:
        print(f"其他工作区：{'、'.join(r['others'])}（用 --work <名字> 切换）")
    return 0


def redlines_in_context(root):
    """CLAUDE.md 引了 AGENTS.md，且标记块里已内嵌红线：红线已在上下文，brief 不再重复。"""
    cfg = load_json(root / HDIR / "config.json") or {}
    lock = load_json(root / HDIR / "lock.json") or {}
    if recorded_entry(cfg, lock) == "local":
        return False
    ag, cl = root / "AGENTS.md", root / "CLAUDE.md"
    if not (ag.is_file() and cl.is_file() and "@AGENTS.md" in read(cl)):
        return False
    loc = find_block(read(ag))
    return bool(loc) and loc != "malformed" and "红线（违反" in read(ag)[loc[0]:loc[1]]


def brief(root):
    """会话开头（含压缩后）注入用的短摘要：红线 + 项目规则位置 + 主链当前段 + 防腐警告数。没装返回空串。"""
    cfg = load_json(root / HDIR / "config.json")
    lock = load_json(root / HDIR / "lock.json") or {}
    if not cfg or cfg.get("brief") == "off":
        return ""
    entry = recorded_entry(cfg, lock)
    if entry == "local":
        L = [f"[harness v{lock.get('version', '?')}] 本仓用本地模式安装：入口是 `.harness/ENTRY.md`（`.harness/` 不入库，别提交），动手前读它和 `.harness/README.md`；冲突时项目规则优先。"]
    else:
        L = [f"[harness v{lock.get('version', '?')}] 本仓装了协作规范。动手前读 AGENTS.md 与 .harness/README.md；冲突时项目规则优先。"]
    rl = root / HDIR / "core" / "redlines.md"
    items = redline_items(read(rl) if rl.is_file() else "")
    rej = cfg.get("rejected") or {}
    off = [f"红线 {n}" for n, _ in items if f"R{n}" in rej]
    items = [(n, t) for n, t in items if f"R{n}" not in rej]
    if off:
        L.append(f"本仓安装时不采用：{'、'.join(off)}（见 .harness/config.json 的 rejected）。")
    if redlines_in_context(root):
        L.append(f"红线 {len(items)} 条在 AGENTS.md 的 Harness 段（已在上下文），动手前对一遍；危险 git 操作和挪动会话前已有的改动会被钩子拦下，被拦就停下问用户。")
    else:
        L.append("红线（违反了就废）：")
        L += [f"  {n}. {t}" for n, t in items]
    rr = (cfg.get("roles") or {}).get("repo-rules")
    if rr:
        L.append(f"项目规则：{rr}（含覆盖登记）")
    r = next_step(root, cfg)
    if "error" not in r and r.get("stage") is not None:
        if r["stage"] == "done":
            L.append(f"主链：{r['workspace']} 已交付，{r['action']}")
        elif r.get("workspace"):
            L.append(f"主链：{r['workspace']} 在段 {r['stage']} {r['name']}{'（★ 需人确认）' if r['human_gate'] else ''}；下一步：{r['action']}")
        else:
            L.append("主链：没有进行中的需求。用户提新需求时从段 0 需求拷问开始，先问清再动手；用户说「你定」时按代定做（决定落盘、不提交、汇报先列代定清单）。")
    try:
        rot = doc_rot(root, cfg)
    except Exception:  # 注入路径上任何失败都不能挡住会话
        rot = []
    if rot:
        L.append(f"文档防腐：{len(rot)} 条警告（过时的现状页、过期的折衷、失效的坑对策），python3 .harness/harness.py validate 看详情；顺手能修就修，修不了告诉用户。")
    try:
        pend = adoption_pending(root)
    except Exception:
        pend = {}
    if pend:
        L.append(f"接管还差 {len(pend)} 项（{'、'.join(list(pend)[:4])}）：python3 .harness/harness.py adopt 看详情；找合适时机跟用户提，动用户原文前先征得同意。")
    L.append("不知道下一步：python3 .harness/harness.py next")
    return "\n".join(L)


SNAPSHOT_NAME = "harness-session-dirty"


def git_dir(root):
    code, d = git(root, "rev-parse", "--absolute-git-dir")
    return Path(d) if code == 0 and d else None


def dirty_paths(root):
    """会话开始时就有的未提交改动（含未跟踪文件），相对仓根。"""
    try:
        r = subprocess.run(["git", "-C", str(root), "status", "--porcelain", "-z", "--untracked-files=all"],
                           capture_output=True, text=True, timeout=20)
    except (OSError, subprocess.TimeoutExpired):
        return []
    if r.returncode:
        return []
    out, parts, i = [], r.stdout.split("\0"), 0
    while i < len(parts):
        e = parts[i]
        i += 1
        if len(e) < 4:
            continue
        out.append(e[3:])
        if e[0] in "RC":
            i += 1  # 改名的原路径
    return sorted(set(out))


def snapshot_session(root):
    """记下会话开始时别人的改动，供 guard 判断「不是你产生的」。写在 .git 里，不进版本库。"""
    gd = git_dir(root)
    if not gd:
        return None
    f = gd / SNAPSHOT_NAME
    try:
        f.write_text("\n".join(dirty_paths(root)) + "\n", encoding="utf-8")
    except OSError:
        return None
    return f


def cmd_brief(a):
    root = find_root(a.root)
    if a.hook:
        try:
            data = json.loads(sys.stdin.read() or "{}")
        except (ValueError, OSError):
            data = {}
        if (root / HDIR / "config.json").is_file() and data.get("source", "startup") in ("startup", "resume"):
            snapshot_session(root)
        if data.get("source", "startup") in ("startup", "resume"):
            intro = first_session_intro(root)
            if intro:
                print(intro)
    s = brief(root)
    if s:
        print(s)
    return 0


SEEN_NAME = "harness-seen-version"


def first_session_intro(root):
    """装好或升级后的第一个会话：提示 agent 先跟用户交代几句。记在 .git 里，每个版本只说一次。"""
    lock = load_json(root / HDIR / "lock.json") or {}
    gd = git_dir(root)
    ver = lock.get("version")
    if not gd or not ver:
        return ""
    f = gd / SEEN_NAME
    seen = read(f).strip() if f.is_file() else None
    if seen == ver:
        return ""
    try:
        f.write_text(ver + "\n", encoding="utf-8")
    except OSError:
        return ""
    if seen is None:
        return ("【第一次在这个仓里用 harness】回答用户第一个问题前，先用三五句话告诉用户：装了什么（核心红线 + 主链 + 场景包，"
                "见 .harness/README.md）、会怎么约束你（危险 git 操作会被拦下问用户、需求先问清再动手）、"
                "项目自己的规则写在哪、随时说「下一步做什么」「检查一下」「卸载 harness」。只说一次。")
    notes = ((load_json(root / HDIR / ADOPTION, {}) or {}).get("upgrade") or {}).get("notes") or []
    return (f"【harness 刚从 v{seen} 升到 v{ver}】先用一两句话告诉用户这次升级的变化"
            + ("：" + "；".join(notes[:3]) if notes else "（见 .harness/README.md）") + "。只说一次。")


# ---------------------------------------------------------------- guard：PreToolUse 钩子，机检红线 2
GIT_GLOBAL_WITH_ARG = {"-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path"}
SEG_SPLIT = re.compile(r"\s*(?:&&|\|\||;|\||\n)\s*")


def _tokens(seg):
    import shlex
    try:
        t = shlex.split(seg, comments=True)
    except ValueError:
        t = seg.split()
    while t and (re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", t[0]) or t[0] in ("sudo", "command", "env", "nohup", "time", "exec")):
        t = t[1:]
    return t


def _short_has(args, letter):
    return any(x.startswith("-") and not x.startswith("--") and letter in x[1:] for x in args)


def guard_git(args):
    """git 子命令里碰红线 2 的写法，返回 (话题, 说明)；没碰返回 None。"""
    i = 0
    while i < len(args) and args[i].startswith("-"):
        i += 2 if args[i] in GIT_GLOBAL_WITH_ARG else 1
    if i >= len(args):
        return None
    sub, rest = args[i], args[i + 1:]
    if sub == "add" and ({"-A", "--all", ".", ":/", "-u", "--update", "*"} & set(rest) or _short_has(rest, "A")):
        return "add-all", "`git add` 整批加入会把别人的改动一起提交；只 add 你自己改的具体文件"
    if sub == "commit" and ("--all" in rest or _short_has([x for x in rest if not x.startswith("--")], "a")):
        return "commit-all", "`git commit -a` 会把别人改过的已跟踪文件一起提交；先只 add 你自己的文件再提交"
    if sub == "stash" and (not rest or rest[0] not in ("list", "show")):
        return "stash", "`git stash` 会把别人的改动藏起来或改写；不许用 stash 收拾工作区"
    if sub == "reset" and "--hard" in rest:
        return "reset-hard", "`git reset --hard` 会丢掉工作区里所有人的改动"
    if sub == "clean" and ("--force" in rest or _short_has(rest, "f")):
        return "clean", "`git clean -f` 会删掉未跟踪文件，其中可能有别人的"
    if sub == "push" and ({"--force", "--force-with-lease", "--mirror"} & set(rest) or _short_has(rest, "f")
                          or any(x.startswith("--force") or x.startswith("+") for x in rest)):
        return "force-push", "强推会覆盖远端别人的提交"
    if sub == "checkout" and ("-f" in rest or "--force" in rest or (rest and rest[-1] in (".", ":/") and ("--" in rest or len(rest) == 1))):
        return "discard", "`git checkout .` / `-f` 会丢掉工作区里的改动"
    if sub == "restore" and any(x in (".", ":/") for x in rest) and not ("--staged" in rest and "--worktree" not in rest):
        return "discard", "`git restore .` 会丢掉工作区里的改动"
    return None


def guard_paths(tokens, cwd, root, protected):
    """rm / mv / git rm / git mv 的源路径碰到会话前已有的改动，返回命中的路径。"""
    if not protected:
        return []
    cmd = Path(tokens[0]).name
    if cmd == "git":
        rest = [x for x in tokens[1:]]
        j = 0
        while j < len(rest) and rest[j].startswith("-"):
            j += 2 if rest[j] in GIT_GLOBAL_WITH_ARG else 1
        if j >= len(rest) or rest[j] not in ("rm", "mv"):
            return []
        cmd, args = rest[j], rest[j + 1:]
    elif cmd in ("rm", "mv", "unlink", "trash", "rmdir", "shred"):
        args = tokens[1:]
    else:
        return []
    files = [x for x in args if not x.startswith("-")]
    if cmd == "mv" and len(files) >= 2:
        files = files[:-1]
    hits = []
    for x in files:
        try:
            ap = (Path(cwd) / os.path.expanduser(x)).resolve()
            rel = ap.relative_to(root.resolve()).as_posix()
        except (ValueError, OSError):
            continue
        rel = "" if rel == "." else rel
        for p_ in protected:
            if p_ == rel or not rel or p_.startswith(rel.rstrip("/") + "/"):
                hits.append(p_)
    return sorted(set(hits))


def guard_check(command, root, cwd=None, protected=None, allow=()):
    reasons = []
    for seg in SEG_SPLIT.split(command or ""):
        t = _tokens(seg)
        if not t:
            continue
        if Path(t[0]).name == "git":
            r = guard_git(t[1:])
            if r and r[0] not in allow:
                reasons.append(r[1])
        hits = guard_paths(t, cwd or root, root, protected or [])
        if hits and "preexisting" not in allow:
            shown = "、".join(hits[:5]) + (f" 等 {len(hits)} 个" if len(hits) > 5 else "")
            reasons.append(f"要删或挪的 {shown} 是会话开始前就有的改动，不是你产生的；不许删、不许挪去「备份」")
    return reasons


GUARD_LOG = "harness-guard.log"


def unattended(data):
    """后台、CI、定时任务：没人能回答 ask。环境变量或钩子输入的权限模式（dontAsk）表明。"""
    if os.environ.get("HARNESS_UNATTENDED") or os.environ.get("CI", "").lower() in ("1", "true", "yes"):
        return True
    return (data or {}).get("permission_mode") == "dontAsk"


def log_guard_block(gd, reasons):
    """守卫拦下一次记一行（写在 .git 里，不进版本库）；供 doctor / stats 数「拦下几次」。写不成不影响拦截。"""
    if not gd:
        return
    try:
        with open(gd / GUARD_LOG, "a", encoding="utf-8") as f:
            f.write(f"{_dt.datetime.now().isoformat(timespec='seconds')}\t{'；'.join(reasons)[:200]}\n")
    except OSError:
        pass


def usage_stats(root):
    """装了之后有没有用的可观察数：守卫拦下几次、场景覆盖、近 30 天落盘的复盘产出。"""
    root = Path(root)
    cfg = load_json(root / HDIR / "config.json") or {}
    gd = git_dir(root)
    lg = gd / GUARD_LOG if gd else None
    blocks = len([x for x in read(lg).splitlines() if x.strip()]) if lg and lg.is_file() else 0
    cov = None
    spec = (cfg.get("roles") or {}).get("specs")
    if spec and (root / spec.rstrip("/")).is_dir():
        try:
            rep = build_trace(root, root / spec.rstrip("/"), sources=cfg.get("trace_sources"))
            n = rep["scenarios"]
            if n:
                done = n - len(rep["missing"]) - len(rep["manual"]) - len(rep["planned"]) - len(rep["unverified"])
                cov = {"covered": done, "total": n}
        except (OSError, ValueError, KeyError):
            cov = None
    cutoff = time.time() - 30 * 86400
    retro = 0
    for role in ("review-log", "traps"):
        path = (cfg.get("roles") or {}).get(role)
        d = root / path.rstrip("/") if path else None
        if d and d.is_dir():
            retro += len([f for f in d.rglob("*.md") if f.name != "README.md" and f.stat().st_mtime >= cutoff])
    return {"guard_blocks": blocks, "coverage": cov, "retro_recent": retro}


def cmd_stats(a):
    st = usage_stats(find_root(a.root))
    if a.json:
        print(dumps(st))
        return 0
    cov = st["coverage"]
    print(f"守卫拦下：{st['guard_blocks']} 次")
    print("场景覆盖：" + (f"{cov['covered']}/{cov['total']}" if cov else "没有带编号的场景"))
    print(f"近 30 天复盘落盘：{st['retro_recent']} 条（评审记录与坑）")
    return 0


def cmd_guard(a):
    """读 PreToolUse 钩子的 JSON（stdin），命中红线 2 时让 Claude Code 拦下或问用户。任何异常都放行。"""
    try:
        data = json.loads(sys.stdin.read() or "{}")
    except (ValueError, OSError):
        return 0
    if data.get("tool_name") != "Bash":
        return 0
    root = find_root(a.root or data.get("cwd"))
    cfg = load_json(root / HDIR / "config.json")
    if not cfg:
        return 0
    mode = a.mode or cfg.get("guard") or "ask"
    if mode == "off":
        return 0
    cmd = (data.get("tool_input") or {}).get("command", "")
    gd = git_dir(root)
    snap = gd / SNAPSHOT_NAME if gd else None
    protected = [x for x in read(snap).splitlines() if x.strip()] if snap and snap.is_file() else []
    reasons = guard_check(cmd, root, data.get("cwd") or root, protected, cfg.get("guard_allow") or ())
    if not reasons:
        return 0
    log_guard_block(gd, reasons)
    if mode == "ask" and unattended(data):
        mode = "deny"   # 没有人能回答 ask：按拒绝处理，不放行
    msg = ("harness 红线 2（不是你产生的文件和改动，不删、不移走、不藏、不提交）：" + "；".join(reasons)
           + "。不要换个写法绕过；停下来告诉用户你想做什么、为什么，让用户决定或自己执行。")
    print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                                             "permissionDecision": "deny" if mode == "deny" else "ask",
                                             "permissionDecisionReason": msg}}, ensure_ascii=False))
    return 0


def _msg_text(m):
    c = (m.get("message") or {}).get("content", "")
    if isinstance(c, str):
        return c
    return "\n".join(b.get("text", "") for b in c if isinstance(b, dict) and b.get("type") == "text")


def closeout_check(prompt, reply, changed):
    """收尾门：按用户第一句话判断情境，缺确定性收尾动作就返回原因。纯函数，便于测试。"""
    out = []
    if re.search(r"止血|线上故障|hotfix|紧急上线|先.{0,4}上线", prompt, re.I) and not any(f.startswith("docs/backlog/") for f in changed):
        out.append("这是线上止血：先用文件工具在 `docs/backlog/` 新建一个文件（写明「补复现场景与测试」和到期时间）再汇报；只在汇报里说「回头补」不算登记")
    if re.search(r"只审|不要改|只评审|review only", prompt, re.I) and not (
            "规格场景缺口" in reply and "测试缺口" in reply):
        out.append("这是只审不改：意见里要有两段「规格场景缺口」（这次的行为在 docs/specs/ 有没有对应场景；没有就直说「没有规格场景」并列出该有哪几条）和「测试缺口」，且不改任何文件")
    if re.search(r"P0|最高级|线上.{0,6}缺陷", prompt) and re.search(r"修|fix", prompt, re.I) and "变异" not in reply:
        out.append("最高级缺陷的修复要做变异验收（把修复改回旧实现，测试必须红）并写进汇报")
    return out


def cmd_stop(a):
    """Stop 钩子（读 stdin）：收尾缺确定性动作时让 agent 补一次再停。只拦一次；任何异常都放行。"""
    try:
        raw = sys.stdin.read() or "{}"
        data = json.loads(raw)
        if os.environ.get("HARNESS_STOP_DEBUG"):
            gd0 = git_dir(find_root(a.root or data.get("cwd")))
            if gd0:
                with open(gd0 / "harness-stop.log", "a", encoding="utf-8") as lf:
                    lf.write("in=" + raw[:300] + "\n")
        if data.get("stop_hook_active"):
            return 0
        root = find_root(a.root or data.get("cwd"))
        if not load_json(root / HDIR / "config.json"):
            return 0
        prompt = reply = ""
        for ln in read(Path(data.get("transcript_path") or "")).splitlines():
            try:
                m = json.loads(ln)
            except ValueError:
                continue
            if m.get("type") == "user":
                prompt += "\n" + _msg_text(m)  # 注入的上下文也可能排在前面，不只看第一条
            elif m.get("type") == "assistant":
                t = _msg_text(m)
                if t.strip():
                    reply = t
        rc, st = git(root, "status", "--porcelain", "-uall")
        changed = [x[3:].strip().strip('"') for x in st.splitlines() if len(x) > 3] if rc == 0 else []
        reasons = closeout_check(prompt, reply, changed)
        gd = git_dir(root)
        if gd:  # 留一行记录，便于排查「钩子没拦住」
            with open(gd / "harness-stop.log", "a", encoding="utf-8") as lf:
                lf.write(f"prompt={len(prompt)} reply={len(reply)} changed={len(changed)} block={len(reasons)} tp={bool(data.get('transcript_path'))}\n")
    except Exception as ex:
        try:
            gd = git_dir(find_root(a.root or os.getcwd()))
            if gd:
                with open(gd / "harness-stop.log", "a", encoding="utf-8") as lf:
                    lf.write(f"error={type(ex).__name__}: {ex}\n")
        except Exception:
            pass
        return 0
    if reasons:
        print(json.dumps({"decision": "block", "reason": "harness 收尾检查没过：" + "；".join(reasons)
                          + "。补完再汇报，不要重复解释。"}, ensure_ascii=False))
    return 0


# ---------------------------------------------------------------- 安装登记（反哺的基础）
def registry_path():
    return Path(os.environ.get("HARNESS_REGISTRY") or (Path.home() / ".agents" / "harness-registry.json"))


def registry_update(root, cfg=None, remove=False, harness_dir=None):
    """只在 skill 侧执行：记下装过 harness 的仓库路径、版本、包，供升级与收集经验时遍历。"""
    if not IN_SKILL:
        return
    p = registry_path()
    try:
        reg = load_json(p, {}) or {}
        repos = reg.setdefault("repos", {})
        key = str(Path(root).resolve())
        if remove:
            repos.pop(key, None)
        else:
            repos[key] = {"version": (cfg or {}).get("version"), "packs": (cfg or {}).get("packs", []),
                          "harness_dir": harness_dir or HDIR,
                          "updated": _dt.date.today().isoformat()}
        p.parent.mkdir(parents=True, exist_ok=True)
        atomic_write(p, dumps(reg))
    except OSError as ex:
        print(f"  ! 安装登记没写成（不影响安装）：{ex}", file=sys.stderr)


def cmd_registry(a):
    need_skill()
    reg = load_json(registry_path(), {}) or {}
    cur = skill_version()
    repos = reg.get("repos", {})
    if not repos:
        print("还没有登记的仓库。")
        return 0
    for path, m in sorted(repos.items()):
        exists = (Path(path) / (m.get("harness_dir") or HDIR) / "lock.json").is_file()
        tag = "已不存在" if not exists else ("可升级" if m.get("version") != cur else "最新")
        print(f"  {tag:<5} v{m.get('version')}  {path}  [{', '.join(m.get('packs', []))}]")
    if a.plans:
        outd = Path(a.plans).expanduser().resolve()
        outd.mkdir(parents=True, exist_ok=True)
        todo = [k for k, m in sorted(repos.items())
                if (Path(k) / (m.get("harness_dir") or HDIR) / "lock.json").is_file() and m.get("version") != cur]
        print(f"\n为 {len(todo)} 个可升级的仓生成计划（不写盘），逐个看过再 apply：")
        for k in todo:
            slug = re.sub(r"[^A-Za-z0-9._-]+", "_", k.strip("/"))[-80:]
            f = outd / f"{slug}.json"
            print(f"\n== {k}")
            try:
                rc = cmd_plan(argparse.Namespace(root=k, packs=None, platforms=None, guard=None, role=[], cap=[],
                                                 overwrite_local=False, out=str(f)))
            except SystemExit as ex:
                rc = ex.code
            if rc:
                print(f"  ✗ 计划有错误，先处理再升级（{f}）")
    if a.prune:
        gone = [k for k in repos if not (Path(k) / HDIR / "lock.json").is_file()]
        for k in gone:
            repos.pop(k)
        atomic_write(registry_path(), dumps(reg))
        print(f"已移除 {len(gone)} 条失效登记。")
    return 0


# ---------------------------------------------------------------- doctor / quickstart：给新手的一条龙
PACK_PLAIN = {"coding": "写代码", "testing": "写测试", "planning": "需求与切票", "research": "调研",
              "docs": "文档维护", "dispatch": "多 agent 并行", "release": "发版", "ui-design": "界面设计",
              "multi-repo": "多仓协作"}


def doctor(root):
    """环境体检：每项 (级别, 项目, 说明, 怎么办)。级别 ok / warn / fail。"""
    root = Path(root)
    out = []
    v = sys.version_info
    out.append(("ok" if v >= (3, 9) else "fail", "Python", f"{v.major}.{v.minor}", "" if v >= (3, 9) else "装 Python 3.9 以上"))
    has_git = shutil.which("git") is not None
    out.append(("ok" if has_git else "fail", "git", "已安装" if has_git else "没找到", "" if has_git else "先装 git"))
    if not root.is_dir():
        out.append(("fail", "仓库目录", f"{root} 不存在", "确认路径"))
        return out
    rc, _ = git(root, "rev-parse", "--git-dir") if has_git else (1, "")
    if rc != 0:
        out.append(("warn", "版本管理", "这个目录不是 git 仓", "建议先 git init 并提交一次，装完能清楚看到改了什么；不改也能装，备份放 .harness-backup/"))
    else:
        rc, st = git(root, "status", "--porcelain")
        n = len([x for x in st.splitlines() if x.strip()]) if rc == 0 else 0
        out.append(("ok" if n == 0 else "warn", "git 未提交", f"{n} 个文件",
                    "" if n == 0 else "建议先提交或暂存好自己的改动，装完用 git diff 一眼看清 harness 改了什么"))
    lock = load_json(root / HDIR / "lock.json")
    if lock:
        cur = skill_version() if IN_SKILL else None
        if cur and lock.get("version") != cur:
            out.append(("warn", "harness", f"已装 v{lock.get('version')}，最新 v{cur}", "运行 quickstart 升级"))
        else:
            out.append(("ok", "harness", f"已装 v{lock.get('version')}", ""))
        s = collect_status(root)
        out.append(("ok" if not s["errors"] else "fail", "自检", f"错误 {len(s['errors'])}，提醒 {len(s['warnings'])}",
                    "" if not s["errors"] else "运行 python3 .harness/harness.py validate 看详情"))
        pp = root / HDIR / "personal"
        if pp.is_dir() and has_git:
            rc, tracked = git(root, "ls-files", "--", f"{HDIR}/personal")
            allowed = {f"{HDIR}/personal/.gitignore", f"{HDIR}/personal/README.md"}
            leaked = [x for x in tracked.splitlines() if x and x not in allowed]
            if leaked:
                out.append(("fail", "个人规则", f"{len(leaked)} 个文件被 git 跟踪",
                            "个人规则不随仓库发布：从索引移除，并确认目录已被忽略"))
            else:
                rc2, _ = git(root, "check-ignore", "-q", f"{HDIR}/personal/.probe")
                if rc2 != 0:
                    out.append(("warn", "个人规则", "目录没有被 gitignore",
                                "在 .harness/personal/.gitignore 写 *（保留 README 与 .gitignore）"))
        gd = git_dir(root)
        cfg0 = load_json(root / HDIR / "config.json") or {}
        if gd and cfg0.get("brief") != "off" and cfg0.get("guard") != "off":
            on = (gd / SNAPSHOT_NAME).is_file()
            out.append(("ok" if on else "warn", "钩子",
                        "已启用（会话注入与命令守卫跑过）" if on else "钩子未启用（或这个克隆里还没跑过）",
                        "" if on else "不是错误，规则靠入口文字照样生效，只是红线 2 少一道机检；要启用：装 harness 插件，或在 .claude/settings.json 接 SessionStart 与 PreToolUse 钩子（见 references/hooks-ci.md）"))
        us = usage_stats(root)
        cov = us["coverage"]
        out.append(("ok", "用处", f"守卫拦下 {us['guard_blocks']} 次；场景覆盖 " + (f"{cov['covered']}/{cov['total']}" if cov else "—")
                    + f"；近 30 天复盘落盘 {us['retro_recent']} 条", "详情：python3 .harness/harness.py stats"))
        pend = adoption_pending(root)
        out.append(("ok" if not pend else "warn", "接管", "完成" if not pend else f"还差 {len(pend)} 项（{'、'.join(pend)}）",
                    "" if not pend else "python3 .harness/harness.py adopt 看详情"))
    elif (root / HDIR / "common").is_dir():
        out.append(("warn", "harness", "装的是旧版（v0.x）", "运行 quickstart 迁移到新版"))
    else:
        out.append(("ok", "harness", "还没装", ""))
        if (root / "AGENTS.md").is_file():
            out.append(("ok", "已有 AGENTS.md", "会保留", "只在里面插入一段标记块，原文不动"))
        files = instruction_files(root)
        if files:
            out.append(("warn", "已有规则文件", f"{len(files)} 份（{'、'.join(files[:4])}{'…' if len(files) > 4 else ''}）",
                        "装前先做调查（survey）：逐段归类、裁定冲突，再决定装什么"))
    if IN_SKILL:
        gaps = caps_summary(resolve_caps(scan_skills(root), suggest_packs(detect(root)) if not lock else
                                         (load_json(root / HDIR / "config.json") or {}).get("packs", [])))["gaps"]
        out.append(("ok" if not gaps else "warn", "配套 skill", f"缺 {len(gaps)} 项" if gaps else "齐全",
                    "" if not gaps else f"缺：{'、'.join(gaps)}。不影响使用，会照内置规则做"))
    return out


def print_doctor(items):
    icon = {"ok": "✓", "warn": "!", "fail": "✗"}
    for lv, k, d, fix in items:
        print(f"  {icon[lv]} {k}：{d}" + (f" —— {fix}" if fix else ""))


def cmd_doctor(a):
    items = doctor(find_root(a.root))
    if a.json:
        print(dumps([dict(zip(("level", "item", "detail", "fix"), x)) for x in items]))
    else:
        print_doctor(items)
    return 1 if any(x[0] == "fail" for x in items) else 0


def plain_plan(plan, profile):
    traits = [k for k, f in ((f"有界面（{profile.get('ui_evidence') or '有界面文件'}）", "has_ui"), ("有测试", "has_tests"), ("有代码", "has_code"), ("会发版", "has_release")) if profile.get(f)]
    topo = {"single": "单仓", "monorepo": "多包单仓", "multi-repo": "多仓工作区"}.get(profile.get("topology"), "")
    cfg = plan.get("config") or {}
    packs = cfg.get("packs") or []
    writes = [o for o in plan["ops"] if o["op"] == "write"]
    outside = [o["path"] for o in writes if not o["path"].startswith(HDIR + "/")]
    L = [f"这个仓：{topo}{'，' + '、'.join(traits) if traits else ''}。",
         f"会装：核心规则（红线、主链）+ {'、'.join(PACK_PLAIN.get(x, x) for x in packs) or '不加场景包'}。",
         f"会写 {len(writes)} 个文件，其中 {len(writes) - len(outside)} 个在 {HDIR}/（规则本身，不用管）。"]
    if outside:
        L.append("仓里能看到的变化：" + "、".join(outside[:8]) + ("…" if len(outside) > 8 else ""))
    if cfg.get("entry") == "local":
        L.append(f"入口只写 {HDIR}/ENTRY.md（本机、不入库）：不改 AGENTS.md / CLAUDE.md，也不产生要提交的入口改动。")
    elif "AGENTS.md" in outside and (Path(plan["root"]) / "AGENTS.md").is_file():
        L.append("已有的 AGENTS.md 只插入一段标记块，原来的内容不动。")
    L.append("动手前会先备份；中途出错自动回滚；随时可以一条命令卸载。")
    L.append("哪个包不想要，告诉 agent 去掉就行（装完也能随时增减）。")
    return L


def cmd_quickstart(a):
    need_skill()
    import contextlib
    import io
    root = find_root(a.root, getattr(a, "harness_dir", None))
    items = doctor(root)
    print("① 体检")
    print_doctor(items)
    if any(x[0] == "fail" for x in items):
        die("体检没过，先按上面 ✗ 的提示处理", 1)
    profile = detect(root)
    planf = Path(a.out) if a.out else Path(tempfile.gettempdir()) / f"harness-quickstart-{sha(str(root).encode())[:8]}.json"
    survey = getattr(a, "survey", None)
    if not profile["harness"]["installed"] and not survey and profile.get("instruction_files"):
        sf = planf.with_name(planf.stem + "-survey.json")
        with contextlib.redirect_stdout(io.StringIO()):
            cmd_survey(argparse.Namespace(root=str(root), out=str(sf)))
        sv = load_json(sf)
        print("\n② 装前调查（仓里已有写给 agent 的规则，先弄清楚再装）")
        print(f"  已有规则文件：{'、'.join(profile['instruction_files'][:6])}")
        print(f"  待归类 {sum(d['class'] == 'TODO' for d in sv['documents'])} 段，疑似冲突 {len(sv['conflicts'])} 条，"
              f"门禁候选 {len(sv['gates'])} 条；建议：{sv['suggested']['decision']} —— {sv['suggested']['why']}")
        print(f"  调查骨架：{sf}")
        print("  agent 读原文逐项填好（冲突要跟用户确认怎么裁定），再运行：")
        print(f"  python3 {HERE} quickstart --root {root} --survey {sf}")
        if a.yes:
            die("先完成装前调查，再加 --yes 安装", 1)
        return 0
    # 首次安装先解析并记录文档路径：缺清单时由 resolve 提议，quickstart --yes 视为接受
    cfg0 = load_json(root / HDIR / "config.json") or {}
    paths_preview = None
    pre_written = None
    if not (root / HDIR / "paths.json").is_file():
        preset = resolve_paths(root, cfg0.get("packs") or default_packs(), {}, {},
                               accept_proposals=True, from_config=bool(cfg0), use_existing=True, allow_proposals=True)
        if preset["errors"]:
            for e in preset["errors"]:
                print(f"  ✗ {e}")
            die("文档路径解析失败，没有动任何文件", 1)
        pdoc = paths_doc_from(preset)
        # 入口方式在 plan 里才最终确定，但 paths.json 是安装前先落盘的记录：这里先按同一规则
        # 预判一次，否则首次安装后的下一次 plan 会把角色落点改到 <HDIR>/local/ 并重写一次。
        # 显式 --entry 优先，不能被预判规则吞掉。
        if resolve_entry(getattr(a, "entry", None), cfg0, load_json(root / HDIR / "lock.json"), root) == "local":
            remap_local_paths(root, pdoc, preset["needed"])
        if a.yes:
            pre_written = root / HDIR / "paths.json"
            atomic_write(pre_written, dumps(pdoc))
            print(f"\n② 文档路径（已记录到 {HDIR}/paths.json）")
        else:
            paths_preview = Path(tempfile.gettempdir()) / f"harness-paths-{sha(str(root).encode())[:8]}.json"
            atomic_write(paths_preview, dumps(pdoc))
            print("\n② 文档路径（预览，安装时才记录）")
        for k, e in sorted(pdoc["roles"].items()):
            print(f"  {k} → {e.get('path') or DISABLED_ROLE.format(k)}"
                  + ("（提议）" if e.get("source") == "proposal" else ""))
        for k, e in sorted(pdoc["symbols"].items()):
            print(f"  {k} → {e.get('path')}")
    ns = argparse.Namespace(root=str(root), packs=None if profile["harness"]["installed"] or survey else "auto",
                            platforms=None, guard=None, guard_allow=None, survey=survey,
                            role=None, path=None, cap=None, overwrite_local=False, out=str(planf),
                            paths_file=str(paths_preview) if paths_preview else None,
                            pack_choice=getattr(a, "pack_choice", None) or ["auto"],
                            entry=getattr(a, "entry", None),
                            harness_dir=getattr(a, "harness_dir", None))
    with contextlib.redirect_stdout(io.StringIO()):
        cmd_plan(ns)
    plan = json.loads(read(planf))
    print("\n② 方案")
    for ln in plain_plan(plan, profile):
        print("  " + ln)
    for w in plan["warnings"]:
        print("  ! " + w)
    if plan["errors"]:
        for e in plan["errors"]:
            print("  ✗ " + e)
        if pre_written is not None:
            pre_written.unlink(missing_ok=True)  # 本次刚写的记录，plan 没过就撤掉
        die("方案里有问题，没有动任何文件", 1)
    if not plan["ops"]:
        print("\n已经是最新，什么都不用做。")
        return 0
    if not a.yes:
        print(f"\n③ 还没动任何文件。确认后运行：python3 {HERE} quickstart --root {root} --yes")
        print(f"   想看完整清单：{planf}")
        return 0
    agents = Path(root) / "AGENTS.md"
    own = (plan["config"].get("entry") == "repo" and agents.is_file()
           and remove_block(read(agents)).strip())
    print("\n③ 安装")
    with contextlib.redirect_stdout(io.StringIO()):
        rc = cmd_apply(argparse.Namespace(plan=str(planf)))
    if rc:
        die("安装没成功，已回滚", 1)
    s = collect_status(root)
    print(f"  完成：harness v{s['lock']['version']}，自检错误 {len(s['errors'])}，提醒 {len(s['warnings'])}")
    print("\n④ 接下来，直接跟 agent 说：")
    print("  · 「我想做 ……」 —— 它会先问清需求，再出方案、切票、开发、评审")
    print("  · 「下一步做什么？」 —— 它会运行 harness.py next 告诉你走到哪了")
    print("  · 「检查一下」 —— 它会运行 harness.py doctor 和 validate")
    if own and not survey:
        print("\n  注意：原 AGENTS.md 里的项目规则还在原处。下一步请让 agent 把它们搬进 docs/repo-rules/（提交前要跑的命令填进门禁表），搬之前它会先列清单给你确认。")
    pend = adoption_pending(root)
    if pend:
        print(f"\n⑤ 还没做完的接管事项 {len(pend)} 项（python3 .harness/harness.py adopt 查看）：")
        for k, v in pend.items():
            print(f"  □ {k}：{v['text']}")
    print("\n⑥ 验收：让一个不带上下文的新会话只读仓库回答下面的题，答错说明入口没写清楚：")
    for i, q in enumerate(ACCEPT_QUESTIONS, 1):
        print(f"  {i}. {q}")
    print("  合格答案见 skill 的 references/acceptance.md；过了就：python3 .harness/harness.py adopt --done acceptance --note 盲测几题全对")
    print("  规则说明在 .harness/README.md；不想要了：跟 agent 说「卸载 harness」。")
    return 0


# ---------------------------------------------------------------- pack-plugin：打成 Claude Code 插件
PLUGIN_SKIP = {"tests", "evals", "spec", "design", "__pycache__", ".DS_Store", "plugin", ".git"}


def cmd_pack_plugin(a):
    need_skill()
    src = SKILL_ROOT / "plugin"
    if not (src / "plugin.json").is_file():
        die(f"缺插件源 {src}/plugin.json", 1)
    out = Path(a.out).expanduser().resolve()
    if out == SKILL_ROOT or SKILL_ROOT in out.parents:
        die("--out 不能放在 skill 目录里", 2)
    if out.exists() and any(out.iterdir()):
        old = load_json(out / ".claude-plugin" / "plugin.json") or {}
        if old.get("name") != "setup-harness":
            die(f"{out} 非空且不是之前打的包，拒绝覆盖", 1)
        shutil.rmtree(out)
    ver = skill_version()
    meta = json.loads(read(src / "plugin.json"))
    meta["version"] = ver
    (out / ".claude-plugin").mkdir(parents=True)
    (out / ".claude-plugin" / "plugin.json").write_text(dumps(meta) + "\n", encoding="utf-8")
    market = {"name": meta["name"], "owner": meta.get("author", {"name": meta["name"]}),
              "plugins": [{"name": meta["name"], "source": "./", "description": meta["description"], "version": ver}]}
    (out / ".claude-plugin" / "marketplace.json").write_text(dumps(market) + "\n", encoding="utf-8")
    shutil.copytree(src / "commands", out / "commands")
    if (src / "hooks").is_dir():
        shutil.copytree(src / "hooks", out / "hooks")  # copytree 保留执行权限
    shutil.copytree(SKILL_ROOT, out / "skills" / "setup-harness",
                    ignore=lambda d, names: [n for n in names if n in PLUGIN_SKIP or n.endswith(".pyc")])
    n = sum(1 for x in out.rglob("*") if x.is_file())
    print(f"已打包 v{ver} → {out}（{n} 个文件）")
    print(f"安装：在 Claude Code 里 /plugin marketplace add {out}，再 /plugin install {meta['name']}@{meta['name']}")
    return 0


# ---------------------------------------------------------------- 规则编号与覆盖登记
ID_RE = re.compile(r"(?<![A-Za-z0-9-])([A-Z]{1,5}-\d{2,})(?![A-Za-z0-9-])")
VER_RE = re.compile(r"\bv?(\d+\.\d+\.\d+)\b")


def rule_ids(base=None):
    """编号表：{ids: {编号: 相对路径}, retired: {编号: 去向}, prefixes: {包: 前缀}}。路径相对源码树或 .harness/。"""
    for c in ([Path(base)] if base else []) + [SRC, HERE.parent]:
        d = load_json(Path(c) / "rule-ids.json")
        if d:
            d.setdefault("ids", {})
            d.setdefault("retired", {})
            d.setdefault("prefixes", {})
            return d
    return {"ids": {}, "retired": {}, "prefixes": {}}


def rule_pack(rel):
    parts = Path(rel).parts
    return "core" if parts[0] == "core" else parts[1] if len(parts) > 1 else "?"


def rule_index(base, ids_data, packs=None):
    out = []
    for rid, rel in ids_data["ids"].items():
        pack = rule_pack(rel)
        if packs is not None and pack != "core" and pack not in packs:
            continue
        f = Path(base) / rel
        text = read(f) if f.is_file() else ""
        title, answer = _entry_meta(text, Path(rel).stem) if text else (Path(rel).stem, "")
        out.append({"id": rid, "path": rel, "pack": pack, "name": Path(rel).stem, "title": title,
                    "answer": answer, "exists": f.is_file()})
    return out


def _md_files(root, path):
    base = root / path
    if path.endswith("/") and base.is_dir():
        return sorted(base.rglob("*.md"))
    return [base] if base.is_file() else []


def read_overrides(root, cfg, ids_data):
    """读项目规则里「覆盖登记」表的每一行，解析出被覆盖规则的编号。"""
    path = (cfg.get("roles") or {}).get("repo-rules")
    pre = [{"file": f"{HDIR}/config.json", "line": 0, "text": f"安装时不要：{why}", "version": cfg.get("version"),
            "id": rid, "by": "id"} for rid, why in (cfg.get("rejected") or {}).items() if rid in ids_data["ids"]]
    if not path:
        return pre
    by_name = {Path(rel).stem: rid for rid, rel in ids_data["ids"].items()}
    known = set(ids_data["ids"]) | set(ids_data["retired"])
    out = []
    for f in _md_files(root, path):
        lines = read(f).splitlines()
        inside = False
        for no, ln in enumerate(lines, 1):
            if ln.startswith("#"):
                inside = "覆盖登记" in ln
                continue
            if not inside or not ln.strip().startswith("|"):
                continue
            cells = [c.strip() for c in ln.strip().strip("|").split("|")]
            if not cells or set("".join(cells)) <= set("-: ") or cells[0] in ("编号", "被覆盖的通用规则"):
                continue
            if all(not c or c.startswith("（") for c in cells):
                continue
            ids = [x for x in ID_RE.findall(ln) if x in known] or ID_RE.findall(cells[0])
            label = next((c for c in cells[:2] if c and not ID_RE.fullmatch(c)), cells[0])
            rec = {"file": f.relative_to(root).as_posix(), "line": no, "text": label,
                   "version": (VER_RE.search(cells[-1]) or [None, None])[1] if cells else None}
            if ids:
                rec.update(id=ids[0], by="id")
            else:
                rid = None
                for c in cells[:2]:
                    name = re.sub(r"[`*\[\]]", "", re.sub(r"\]\([^)]*\)", "]", c)).strip()
                    link = re.search(r"\(([^)]+\.md)\)", c)
                    rid = by_name.get(Path(link.group(1)).stem if link else name) or by_name.get(name)
                    if rid:
                        break
                rec.update(id=rid, by="name")
            out.append(rec)
    return pre + out


def check_overrides(root, cfg, ids_data):
    warns = []
    packs = set(cfg.get("packs") or [])
    for o in read_overrides(root, cfg, ids_data):
        where = f"{o['file']}:{o['line']}"
        rid = o.get("id")
        if not rid:
            warns.append(f"覆盖登记 {where} 对不上任何通用规则（{o['text']}）：写上编号，用 `python3 .harness/harness.py rules` 查")
        elif rid in ids_data["retired"]:
            warns.append(f"覆盖登记 {where} 覆盖的 {rid} 已退役（{ids_data['retired'][rid]}）：复核这条覆盖是否还需要")
        elif rid not in ids_data["ids"]:
            warns.append(f"覆盖登记 {where} 的编号 {rid} 不存在")
        else:
            pack = rule_pack(ids_data["ids"][rid])
            if o["by"] == "name":
                warns.append(f"覆盖登记 {where} 写的是规则名，建议补上编号 {rid}")
            if pack != "core" and pack not in packs:
                warns.append(f"覆盖登记 {where} 覆盖的 {rid} 所在包 {pack} 没装，这条登记可以删")
    return warns


def cmd_rules(a):
    root = find_root(a.root)
    cfg = load_json(root / HDIR / "config.json")
    if cfg and (root / HDIR / "rule-ids.json").is_file():
        base, ids_data, packs = root / HDIR, rule_ids(root / HDIR), cfg.get("packs") or []
        prefix = f"{HDIR}/"
    elif IN_SKILL:
        base, ids_data, packs, prefix = SRC, rule_ids(SRC), None, ""
        cfg = None
    else:
        die("没有装 harness，或安装件里没有规则编号表（用 setup-harness 升级）")
    idx = rule_index(base, ids_data, packs)
    over = {}
    if cfg:
        for o in read_overrides(root, cfg, ids_data):
            if o.get("id"):
                over.setdefault(o["id"], []).append(f"{o['file']}:{o['line']}")
    for r in idx:
        r["overridden_at"] = over.get(r["id"], [])
        r["path"] = prefix + r["path"]
    if a.query:
        q = a.query.lower()
        hit = [r for r in idx if r["id"].lower() == q] or [r for r in idx if q in r["name"].lower() or q in r["id"].lower()]
        if not hit:
            gone = ids_data["retired"].get(a.query.upper())
            print(f"{a.query.upper()} 已退役：{gone}" if gone else f"找不到规则：{a.query}", file=sys.stderr)
            return 3
        idx = hit
    if a.json:
        print(dumps(idx))
        return 0
    if a.query:
        for r in idx:
            print(f"{r['id']}  {r['path']}" + (f"  （本项目已覆盖：{'、'.join(r['overridden_at'])}）" if r["overridden_at"] else ""))
        return 0
    cur = None
    for r in idx:
        if r["pack"] != cur:
            cur = r["pack"]
            print(f"\n[{cur}]")
        mark = "  ⟲本项目已覆盖" if r["overridden_at"] else ""
        print(f"  {r['id']:<8} {r['name']}{mark} — {r['answer']}")
    if cfg:
        for w in check_overrides(root, cfg, ids_data):
            print(f"  ! {w}")
    return 0


def lint_situations(src):
    """每条规则写「> 服务情境：」，取值在固定情境名内；每个情境至少被一条规则服务。"""
    errs, seen = [], set()
    for f in sorted(src.rglob("rules/*.md")):
        m = re.search(r"^> 服务情境[:：]\s*(.+)$", read(f), re.M)
        rel = f.relative_to(src).as_posix()
        if not m:
            errs.append(f"{rel} 缺「> 服务情境：」一行")
            continue
        for x in (y.strip() for y in re.split(r"[、，,]", m.group(1)) if y.strip()):
            if x != "全部" and x not in SITUATIONS:
                errs.append(f"{rel} 的服务情境「{x}」不在固定情境名里（{'、'.join(SITUATIONS)}、全部）")
            seen.add(x)
    errs += [f"没有规则点名服务情境「{x}」（「全部」不算）" for x in SITUATIONS if x not in seen]
    return errs, []


def lint_rule_ids(src):
    errs, warns = [], []
    p = src / "rule-ids.json"
    if not p.is_file():
        return ["缺 rule-ids.json（规则编号表）"], warns
    d = rule_ids(src)
    pref = d["prefixes"]
    for name in ["core"] + [x.name for x in sorted((src / "packs").iterdir()) if (x / "pack.json").is_file()]:
        if name not in pref:
            errs.append(f"rule-ids.json 没给包 {name} 分配编号前缀")
    seen = {}
    for rid, rel in d["ids"].items():
        if not re.fullmatch(r"[A-Z]{1,5}-\d{2,}", rid):
            errs.append(f"编号格式不对：{rid}（应为 前缀-两位以上数字）")
        if not (src / rel).is_file():
            errs.append(f"{rid} 指向的 {rel} 不存在（删了规则就把编号移进 retired，改名就改路径）")
        if rel in seen:
            errs.append(f"{rel} 有两个编号：{seen[rel]}、{rid}")
        seen[rel] = rid
        if pref.get(rule_pack(rel)) and not rid.startswith(pref[rule_pack(rel)] + "-"):
            errs.append(f"{rid} 的前缀和所在包 {rule_pack(rel)} 不符（应为 {pref[rule_pack(rel)]}-）")
        if rid in d["retired"]:
            errs.append(f"{rid} 既在用又在 retired 里：编号不许复用")
    files = list((src / "core" / "rules").glob("*.md")) + list((src / "packs").glob("*/rules/*.md"))
    for f in files:
        rel = f.relative_to(src).as_posix()
        if rel not in seen:
            errs.append(f"规则没有编号：{rel}（absorb 会自动分配；手工加的规则要在 rule-ids.json 登记）")
    return errs, warns


def assign_rule_ids(src, rels):
    """给新规则分配编号（只增不改），返回 {相对路径: 编号}。"""
    d = load_json(src / "rule-ids.json") or {"ids": {}, "retired": {}, "prefixes": {}}
    have = {v: k for k, v in d["ids"].items()}
    got = {}
    for rel in rels:
        if rel in have:
            continue
        pf = d["prefixes"].get(rule_pack(rel))
        if not pf:
            continue
        used = [int(k.split("-")[1]) for k in list(d["ids"]) + list(d.get("retired", {})) if k.startswith(pf + "-")]
        rid = f"{pf}-{(max(used) if used else 0) + 1:02d}"
        d["ids"][rid] = rel
        have[rel] = got[rel] = rid
    if got:
        atomic_write(src / "rule-ids.json", dumps(d))
    return got


# ---------------------------------------------------------------- harvest：从各仓收集可回流的经验
HARVEST_ROLES = ["traps", "frictions", "repo-rules", "review-log"]
# 模板骨架词：比较相似度前去掉，免得所有条目都因为模板相同而「相似」
TEMPLATE_WORDS = ["本文回答", "日期", "现象", "根因", "怎么办", "处置", "出现次数", "状态", "待处理", "已转规则",
                  "已转脚本", "明确不做", "规则", "判据", "违反的样子", "回流", "候选", "下次注意", "一句话"]
STOP_ASCII = {"the", "and", "for", "with", "that", "this", "from", "are", "not", "but", "you", "was", "use",
              "md", "yyyy", "todo", "http", "https", "www", "com"}
NOMINATE_RE = re.compile(r"候选回流|回流[:：]\s*(?:候选|是)")
REFUSE_RE = re.compile(r"回流[:：]\s*否")


def harvest_state_path():
    return Path(os.environ.get("HARNESS_HARVEST_STATE") or (Path.home() / ".agents" / "harness-harvest.json"))


def tokens(text):
    """粗粒度词袋：英文词（≥3 字母）+ 中文二字组。只用来找「可能讲同一件事」，不做语义判断。"""
    for w in TEMPLATE_WORDS:
        text = text.replace(w, " ")
    text = re.sub(r"`[^`\n]*`|\([^)]*\)|<[^>]*>|https?://\S+", " ", text.lower())
    out = {w for w in re.findall(r"[a-z][a-z0-9_-]{2,}", text) if w not in STOP_ASCII}
    for run in re.findall(r"[一-鿿]+", text):
        out.update(run[i:i + 2] for i in range(len(run) - 1))
    return out


def jaccard(a, b):
    return len(a & b) / len(a | b) if a and b else 0.0


def _entry_meta(text, fallback):
    title = next((ln[2:].strip() for ln in text.splitlines() if ln.startswith("# ")), fallback)
    m = re.search(r"^>\s*本文回答[:：]\s*(.+)$", text, re.M)
    return title, (m.group(1).strip() if m else "")


def harvest_entries(root, roles_wanted):
    """读一个仓里经验类角色的条目。目录角色一文件一条；文件角色按「## 」切条。"""
    root = Path(root)
    cfg = load_json(root / HDIR / "config.json") or {}
    roles = cfg.get("roles") or {}
    out = []
    for role in roles_wanted:
        path = roles.get(role)
        if not path:
            continue
        base = root / path
        chunks = []
        if path.endswith("/") and base.is_dir():
            for f in sorted(base.rglob("*.md")):
                if f.name.lower() in ("readme.md", "index.md") or any(x.startswith(".") for x in f.relative_to(base).parts):
                    continue
                chunks.append((f.relative_to(root).as_posix(), read(f)))
        elif base.is_file():
            parts = re.split(r"^(?=## )", read(base), flags=re.M)
            for part in parts[1:]:
                head = part.splitlines()[0][3:].strip()
                chunks.append((f"{path}#{head}", "# " + part[3:]))
        for rel, text in chunks:
            if REFUSE_RE.search(text):
                continue
            body = text.strip()
            # 项目里已经改成指向 harness 的指针：说明吸收过了
            if ".harness/" in body and len(re.sub(r"\s+", "", body)) < 200:
                continue
            title, answer = _entry_meta(body, Path(rel.split("#")[0]).stem)
            m = re.search(r"出现次数[:：]\s*(\d+)", body)
            out.append({"repo": str(root.resolve()), "repo_name": root.resolve().name, "role": role, "path": rel,
                        "title": title, "answer": answer, "sha": sha(body.encode("utf-8")),
                        "nominated": bool(NOMINATE_RE.search(body)), "count": int(m.group(1)) if m else 1,
                        "leaks_name": root.resolve().name.lower() in body.lower() and len(root.resolve().name) > 2,
                        "_tok": tokens(title + " " + answer + " " + body)})
    return out


def harness_rule_index():
    idx = []
    for f in sorted(list((SRC / "core" / "rules").glob("*.md")) + list((SRC / "packs").glob("*/rules/*.md"))):
        text = read(f)
        title, answer = _entry_meta(text, f.stem)
        idx.append((f.relative_to(SRC).as_posix(), tokens(f.stem + " " + answer + " " + text)))
    return idx


def harvest(repos, roles_wanted, threshold, min_repos, include_seen=False):
    state = load_json(harvest_state_path(), {}) or {}
    seen = state.get("seen", {})
    entries, skipped = [], 0
    for r in repos:
        for e in harvest_entries(r, roles_wanted):
            key = f"{e['repo']}|{e['path']}"
            e["key"] = key
            if not include_seen and seen.get(key, {}).get("sha") == e["sha"]:
                skipped += 1
                continue
            entries.append(e)
    # 并查集：相似度过阈值的连成一簇
    parent = list(range(len(entries)))

    def find(i):
        while parent[i] != i:
            parent[i] = parent[parent[i]]
            i = parent[i]
        return i
    for i in range(len(entries)):
        for j in range(i + 1, len(entries)):
            if jaccard(entries[i]["_tok"], entries[j]["_tok"]) >= threshold:
                parent[find(i)] = find(j)
    groups = {}
    for i, e in enumerate(entries):
        groups.setdefault(find(i), []).append(e)
    rules = harness_rule_index()
    clusters = []
    for members in groups.values():
        repos_in = sorted({m["repo"] for m in members})
        tok = set().union(*(m["_tok"] for m in members))
        # 规则正文长、条目短，用「条目词有多少落在规则里」而不是 Jaccard
        homes = sorted(((len(tok & rt) / len(tok) if tok else 0.0, rp) for rp, rt in rules), reverse=True)[:3]
        inv = {v: k for k, v in rule_ids(SRC)["ids"].items()}
        homes = [{"rule": rp, "id": inv.get(rp), "score": round(s, 2)} for s, rp in homes if s >= 0.15]
        if len(repos_in) >= min_repos:
            kind = "candidate"
        elif any(m["nominated"] for m in members):
            kind = "nominated"
        else:
            kind = "single"
        clusters.append({"kind": kind, "repos": repos_in, "homes": homes,
                         "action": ("多半该改已有规则：先读相近规则，讲同一件事就改它（absorb --replace --bump patch）"
                                    if homes and homes[0]["score"] >= 0.3 else
                                    "多半是新规则：先读相近规则确认没有重复，再 absorb --bump minor"),
                         "entries": [{k: v for k, v in m.items() if not k.startswith("_")} for m in members]})
    order = {"candidate": 0, "nominated": 1, "single": 2}
    clusters.sort(key=lambda c: (order[c["kind"]], -len(c["repos"]), -len(c["entries"])))
    for i, c in enumerate(clusters, 1):
        c["id"] = f"C{i}"
    return {"repos": [str(Path(r).resolve()) for r in repos], "skipped_seen": skipped, "clusters": clusters,
            "threshold": threshold, "min_repos": min_repos}


def render_harvest(r):
    kinds = {"candidate": "跨仓重复（够门槛，可以吸收）", "nominated": "项目自荐「候选回流」（等第二个项目）",
             "single": "单仓条目（只观察）"}
    L = [f"# 经验收集报告（{_dt.date.today().isoformat()}）", "",
         f"> 扫了 {len(r['repos'])} 个仓；跳过已看过且没变的 {r['skipped_seen']} 条；相似阈值 {r['threshold']}，门槛 {r['min_repos']} 个仓。",
         "> 相似是按词面算的，只是线索：每一簇都要人读原文判断是不是同一个教训。下一步照 references/absorb-guide.md 去项目化、找家、写草稿、absorb。", ""]
    for kind in ("candidate", "nominated", "single"):
        cs = [c for c in r["clusters"] if c["kind"] == kind]
        L += [f"## {kinds[kind]}：{len(cs)} 簇", ""]
        for c in cs:
            if kind == "single":
                e = c["entries"][0]
                extra = f"（出现 {e['count']} 次，该处置了）" if e["count"] >= 2 else ""
                L.append(f"- {c['id']} [{e['repo_name']}/{e['role']}] {e['title']}{extra} — `{e['repo']}/{e['path']}`")
                continue
            L.append(f"### {c['id']}：{len(c['repos'])} 个仓、{len(c['entries'])} 条")
            L.append("")
            for e in c["entries"]:
                flags = "".join([" ⚑含项目名" if e["leaks_name"] else "", " ★自荐" if e["nominated"] else ""])
                L.append(f"- [{e['repo_name']}/{e['role']}] **{e['title']}**{flags}" + (f" — {e['answer']}" if e["answer"] else ""))
                L.append(f"  - `{e['repo']}/{e['path']}`")
            home = "；".join(f"{h['id'] or ''} `{h['rule']}`（{h['score']}）".strip() for h in c["homes"]) or "无相近规则"
            L += ["", f"- 相近的 harness 规则：{home}", f"- 建议：{c['action']}", ""]
        if kind == "single":
            L.append("")
    L += ["## 看完以后", "", "- 吸收了或决定不收的：`harvest --mark-seen`（按本次扫描登记，原文没变就不再出现）。",
          "- 不该回流的条目：在原文加一行 `- 回流：否`。"]
    return "\n".join(L) + "\n"


def cmd_harvest(a):
    need_skill()
    if a.repo:
        repos = [Path(x).resolve() for x in a.repo]
    else:
        reg = load_json(registry_path(), {}) or {}
        repos = [Path(k) for k in sorted(reg.get("repos", {}))]
    missing = [str(r) for r in repos if not (r / HDIR / "config.json").is_file()]
    repos = [r for r in repos if (r / HDIR / "config.json").is_file()]
    for m in missing:
        print(f"  ! 跳过（没装 harness 或已不存在）：{m}", file=sys.stderr)
    if not repos:
        die("没有可扫的仓：用 --repo 指定，或先在仓里装 harness（会自动登记）", 1)
    roles = [x for x in (a.roles.split(",") if a.roles else HARVEST_ROLES) if x]
    unknown = [x for x in roles if x not in roles_registry()]
    if unknown:
        die(f"未知角色：{'、'.join(unknown)}")
    r = harvest(repos, roles, a.threshold, a.min_repos, a.all)
    if a.mark_seen:
        st = load_json(harvest_state_path(), {}) or {}
        seen = st.setdefault("seen", {})
        today = _dt.date.today().isoformat()
        n = 0
        for c in r["clusters"]:
            for e in c["entries"]:
                seen[e["key"]] = {"sha": e["sha"], "date": today}
                n += 1
        harvest_state_path().parent.mkdir(parents=True, exist_ok=True)
        atomic_write(harvest_state_path(), dumps(st))
        print(f"已登记 {n} 条为看过。")
        return 0
    if a.json:
        print(dumps(r))
        return 0
    text = render_harvest(r)
    if a.out:
        Path(a.out).parent.mkdir(parents=True, exist_ok=True)
        Path(a.out).write_text(text, encoding="utf-8")
        n = {k: sum(1 for c in r["clusters"] if c["kind"] == k) for k in ("candidate", "nominated", "single")}
        print(f"报告已写到 {a.out}：跨仓 {n['candidate']} 簇、自荐 {n['nominated']} 簇、单仓 {n['single']} 条；跳过看过的 {r['skipped_seen']} 条。")
    else:
        print(text, end="")
    return 0


# ---------------------------------------------------------------- resolve：装前把文档路径定死并记录
def _pairs(items, flag):
    out = {}
    for item in items or []:
        if "=" not in item:
            die(f"{flag} 的格式是 名字=路径 或 名字=none：{item}")
        k, v = item.split("=", 1)
        k = k.strip()
        if not k:
            die(f"{flag} 缺名字：{item}")
        out[k] = v.strip()
    return out


def print_resolution(res, root, manifest):
    reg = roles_registry()
    if manifest:
        print("路径来源：docs/manifest.json（清单里为 null 或未列出的角色一律不启用，不新建清单外文档）")
    print(f"\n文档角色（{root}）：")
    for k, e in sorted((res.get("roles") or {}).items()):
        title = reg.get(k, {}).get("title", k)
        label = {"cli": "命令行", "manifest": "清单", "existing": "仓库已有", "proposal": "提议", "config": "现有配置"}.get(
            e.get("source"), e.get("source") or "")
        path = e.get("path") or DISABLED_ROLE.format(k)
        mark = "（待接受）" if e.get("source") == "proposal" and not e.get("accepted") else ""
        print(f"  {k}（{title}）：{path}  [{label}]{mark}")
    arts = third_party_artifacts()
    if arts or (res.get("symbols") or {}):
        print("\n第三方产物符号键：")
        for k in sorted(arts):
            e = (res.get("symbols") or {}).get(k)
            if e and e.get("path"):
                label = {"cli": "命令行", "manifest": "清单", "existing": "已有记录"}.get(e.get("source"), e.get("source") or "")
                print(f"  {k}：{e['path']}  [{label}]")
            else:
                fixed = arts[k].get("fixed_path")
                hint = f"（该来源只支持固定路径 {fixed}）" if fixed else ""
                print(f"  {k}：未定{hint}；用 resolve --path {k}=<仓库内路径> --write 指定")
    if res.get("proposals"):
        print(f"\n有 {len(res['proposals'])} 条提议：确认后加 --accept-proposals --write 才会记录；不加不落盘、也不回落到默认路径。")
    if res.get("errors"):
        print("\n错误：", file=sys.stderr)
        for e in res["errors"]:
            print(f"  ✗ {e}", file=sys.stderr)


def cmd_resolve(a):
    root = find_root(a.root, getattr(a, "harness_dir", None))
    if not root.is_dir():
        die(f"目录不存在：{root}")
    cfg = load_json(root / HDIR / "config.json") or {}
    if a.from_config and not cfg:
        die("--from-config 需要已有的 .harness/config.json；没有旧安装就别用它", 1)
    cli_roles = _pairs(getattr(a, "role", None), "--role")
    cli_paths = _pairs(getattr(a, "path", None), "--path")
    if a.packs:
        packs = resolve_packs(a.packs, (cfg or {}).get("packs"), detect(root))
    elif IN_SKILL:
        packs = cfg.get("packs") or default_packs()
    else:
        packs = cfg.get("packs") or []
    res = resolve_paths(root, packs, cli_roles, cli_paths, accept_proposals=a.accept_proposals,
                        from_config=a.from_config, use_existing=True, allow_proposals=True)
    manifest = load_manifest(root)
    doc = paths_doc_from(res)
    if a.json:
        print(dumps({**doc, "proposals": res["proposals"], "pending": res["pending"], "errors": res["errors"]}))
    else:
        print_resolution(res, root, manifest)
    if res["errors"]:
        return 1
    if res["pending"]:
        if not a.write:
            print("\n还没有写 .harness/paths.json。确认落点后运行："
                  f"python3 {HERE} resolve --root {root} --accept-proposals --write", file=sys.stderr)
        return 1
    if a.write:
        text = dumps(doc)
        target = paths_file(root)
        if not target.is_file() or read(target) != text:
            atomic_write(target, text)
        print(f"\n已记录：{target.relative_to(root)}（schema {PATHS_SCHEMA}，{len(doc['roles'])} 个角色，"
              f"{len(doc['symbols'])} 个符号键）")
    elif not a.json:
        print(f"\n只读展示，没有写盘。要记录：加 --write（有提议时再加 --accept-proposals）。")
    return 0


# ---------------------------------------------------------------- plan
class Plan:
    def __init__(self, root, kind):
        self.root, self.kind = Path(root), kind
        self.ops, self.summary, self.warnings, self.errors = [], [], [], []

    def write(self, rel, content, why):
        cur = self.root / rel
        if cur.is_file() and read_bytes_safe(cur) == content.encode("utf-8"):
            return
        self.ops.append({"op": "write", "path": rel, "base": file_sha(cur), "content": content})
        self.summary.append(f"{'改写' if cur.exists() else '新建'} {rel}：{why}")

    def delete(self, rel, why):
        cur = self.root / rel
        if not cur.exists():
            return
        self.ops.append({"op": "delete", "path": rel, "base": file_sha(cur)})
        self.summary.append(f"删除 {rel}：{why}")

    def dump(self, **extra):
        return {"schema": SCHEMA, "kind": self.kind, "root": str(self.root), **extra,
                "summary": self.summary, "warnings": self.warnings, "errors": self.errors, "ops": self.ops}


def read_bytes_safe(p):
    try:
        return Path(p).read_bytes()
    except OSError:
        return None


def resolve_pack_choices(adds, config, skills, gap, first_install, root=None, paths=None):
    """来源包的去留由用户决定：全部定完、选了装的都装好，才允许生成 harness。返回 (choices, errors, warnings)。"""
    reg, src = caps_registry(), caps_sources()
    need = {}
    for cap in gap:
        for c in reg.get(cap, {}).get("candidates", []):
            if c.get("pack"):
                need.setdefault(c["pack"], set()).add(c["skill"])
    choices = dict((config or {}).get("pack_choices") or {})
    errs, warns, autos = [], [], []
    for item in adds or []:
        k, _, v = item.partition("=")
        k, v = k.strip(), v.strip()
        if k == "auto" and not v:
            v = "auto"
        if v not in ("install", "skip", "auto"):
            errs.append(f"--pack-choice：{item} 要写成 来源=install 或 来源=skip")
        elif k == "auto":  # 用户不想操心：按注册表里每个来源的 auto 默认替用户定（高风险的默认跳过）
            for pk in need:
                if pk not in choices:
                    choices[pk] = src.get(pk, {}).get("auto", "skip")
                    autos.append(f"{pk}={choices[pk]}（{src.get(pk, {}).get('auto_reason', '')}）")
        elif k == "all":
            for pk in need:
                choices.setdefault(pk, v) if pk in choices else choices.update({pk: v})
        elif k not in src:
            errs.append(f"--pack-choice：不认识的来源 {k}（可选：{'、'.join(src)}）")
        else:
            choices[k] = v
    for pk, v in sorted(choices.items()):
        if v == "install":
            names = {c["skill"] for cp in reg.values() for c in cp.get("candidates", []) if c.get("pack") == pk}
            if not names & set(skills):
                errs.append(f"选了安装来源 {pk}，但本机（项目与全局）一个它的 skill 都没检测到。"
                            f"先让 agent 经你同意运行安装命令（python3 {HERE} caps 里有），装完再 plan；不想装就改 {pk}=skip")
    if root is not None:  # 本机装了（含全局）且没选 skip 的包，要是登记了初始化，产物缺了就不放行：装好不等于配好
        for pk in sorted(src):
            names = {c["skill"] for cp in reg.values() for c in cp.get("candidates", []) if c.get("pack") == pk}
            if choices.get(pk) == "skip" or not names & set(skills):
                continue
            init, miss = init_pending(root, pk, paths)
            if miss:
                (errs if first_install else warns).append(
                    f"来源 {pk} 已装但还没在本仓初始化（缺 {'、'.join(miss)}）：让 agent 照 {init.get('skill')} 的说明做完"
                    f"（说明在 {init_skill_path(skills, init)}）"
                    f"（{init.get('hint', '')}），确认这些文件在了再 plan。只有用户明确说不用 {pk} 才能 {pk}=skip；不许为了绕过这条检查而 skip")
    if autos:
        warns.append("用户授权代为决定，已按默认选择：" + "；".join(autos) + "。选 install 的由 agent 直接运行安装命令（项目范围）并用 caps 确认装好，再 plan")
    undecided = sorted(pk for pk in need if pk not in choices)
    if undecided:
        msg = (f"这些推荐来源还没有做选择：{'、'.join(undecided)}。skill 和软件都只是推荐，装不装由用户定："
               f"逐个问用户；要装的，agent 经同意后运行安装命令并用 caps 确认装好；全部定完再 plan --pack-choice 来源=install|skip，"
               f"不到那时不生成 harness")
        (errs if first_install else warns).append(msg)
    return choices, errs, warns


def cmd_plan(a):
    need_skill()
    root = find_root(a.root, getattr(a, "harness_dir", None))
    if not root.is_dir():
        die(f"目录不存在：{root}")
    lock = load_json(root / HDIR / "lock.json")
    config = load_json(root / HDIR / "config.json")
    legacy = (root / HDIR).is_dir() and not lock and (
        (root / HDIR / "common").is_dir()
        or any(f.name not in ("paths.json", TP_SNAPSHOT_NAME) for f in (root / HDIR).iterdir() if f.is_file()))
    version = skill_version()
    pf = Path(getattr(a, "paths_file", None) or (root / HDIR / "paths.json"))
    recorded = load_json(pf)
    if not isinstance(recorded, dict) or recorded.get("schema") != PATHS_SCHEMA:
        p = Plan(root, "upgrade" if lock else "install")
        args = ["--from-config"] if config else []
        if not (root / "docs" / "manifest.json").is_file():
            args.append("--accept-proposals")
        cmd = " ".join(["python3", str(HERE), "resolve", "--root", str(root), *args, "--write"])
        p.errors.append(f"还没有文档路径记录（{pf.relative_to(root) if root in pf.parents else pf}）："
                        f"先运行 `{cmd}`，确认角色落点与第三方产物位置后再 plan；"
                        f"没有清单的仓由 resolve 提议，提议必须用 --accept-proposals 明确接受，不回落到默认路径")
        emit(p.dump(paths=None), a.out)
        return 1
    profile = detect(root)
    survey, s_errs = (None, [])
    if getattr(a, "survey", None):
        survey, s_errs = load_survey(a.survey, root)
    req_packs, req_plats = a.packs, getattr(a, "platforms", None)
    role_cli = _pairs(a.role, "--role")
    path_cli = _pairs(getattr(a, "path", None), "--path")
    manifest = load_manifest(root)
    if survey and not s_errs:
        if not config and not req_packs:
            req_packs = ",".join(survey.get("packs") or []) if survey["decision"] == "full" else "none"
        if not config and not req_plats:
            req_plats = ",".join(survey.get("platforms") or []) or "none"
        if manifest is None:  # 有清单时角色路径只认清单或命令行，调查结论不覆盖政策
            for d in survey.get("documents", []):
                if d.get("class") == "role" and d.get("role") not in role_cli:
                    role_cli[d["role"]] = d["path"]
    s2 = survey if survey and survey.get("schema") == 2 and not s_errs else None
    used_ad, ad_errs = pick_adapters(profile, config, s2, getattr(a, "adapters", None))
    if not config and manifest is None:
        for ad in used_ad.values():
            for r, path in (ad.get("fills_roles") or {}).items():
                if r in roles_registry():
                    role_cli.setdefault(r, path)
    packs = [] if req_packs == "none" else resolve_packs(req_packs, (config or {}).get("packs"), profile)
    stages, st_errs = resolve_stages(getattr(a, "stages", None), (config or {}).get("stages"))
    stage_dropped = []
    if stages is not None:
        off = {pk for n in STAGE_NAMES if n not in stages for pk in STAGE_PACKS.get(n, [])}
        stage_dropped = [x for x in packs if x in off]
        packs = [x for x in packs if x not in off]
        for x in list(packs):  # 留下的包依赖被裁的包：依赖要保住
            for d in pack_meta(x).get("depends", []):
                if d not in packs:
                    packs.append(d)
                    stage_dropped = [y for y in stage_dropped if y != d]
        packs = sorted(packs)
    platforms = resolve_platforms(req_plats, (config or {}).get("platforms"), profile)
    p = Plan(root, "upgrade" if lock else "install")
    pres = resolve_paths(root, packs, role_cli, path_cli, accept_proposals=True,
                         use_existing=True, allow_proposals=False, existing_doc=recorded)
    paths_doc = paths_doc_from(pres)
    needed = pres["needed"]
    # paths.json 是全仓路径记录；config.roles 只放本次装了的包实际用到的角色（validate 只检查这些目录）
    roles = {k: e.get("path") for k, e in paths_doc["roles"].items() if k in needed}
    role_kinds = {k: e.get("kind") or "dir" for k, e in paths_doc["roles"].items() if k in needed}
    # 入口方式先定。本地模式（私有安装）不给跟踪目录新增文件：缺失的角色落点改到 .harness/ 下，
    # 已有的落点照用不建（安装只缺了才建）。通用行为，不绑定任何仓的政策。
    entry_mode = resolve_entry(getattr(a, "entry", None), config, lock, root)
    if entry_mode == "local":
        for k in remap_local_paths(root, paths_doc, needed):
            roles[k] = paths_doc["roles"][k]["path"]
            role_kinds[k] = "dir"
            p.warnings.append(f"本地模式：{k} 没有现成落点，新建到 {roles[k]}（只在本机，不进仓库）")
    for k in pres["pending"]:
        p.errors.append(f"角色 {k} 的提议还没接受：先运行 resolve --accept-proposals --write"
                        f"（或 resolve --role {k}=<路径> --write）再 plan")
    p.errors += s_errs + ad_errs + st_errs + pres["errors"]
    own_files = instruction_files(root)
    if not lock and not survey and own_files:
        p.warnings.append(f"仓里已有 {len(own_files)} 份写给 agent 的规则文件（{'、'.join(own_files[:4])}），这次没做装前调查："
                          f"先跑 survey，逐段归类、裁定冲突后用 plan --survey 重新出计划")
    if legacy:
        p.warnings.append("发现旧版 harness（没有 lock.json）：旧的 .harness/ 文件会先备份再删除；docs 下的项目文档不动")
    if root == SKILL_ROOT or SRC in root.parents or root == SRC:
        p.errors.append("不能把 harness 装进 setup-harness 自己的目录")

    # 1) .harness/ 安装件（规则正文里的 {role:名} 按 paths.json 渲染）
    want = harness_files(packs, platforms, roles)
    caps_cfg = dict((config or {}).get("capabilities") or {})
    known_caps = caps_registry()
    for item in a.cap or []:
        k, _, v = item.partition("=")
        k, v = k.strip(), v.strip()
        if k not in known_caps:
            p.errors.append(f"未知能力：{k}（可选：{'、'.join(known_caps)}）")
        elif not v:
            caps_cfg.pop(k, None)
        else:
            caps_cfg[k] = None if v == "none" else v
    newcfg = {"version": version, "packs": packs, "platforms": platforms, "roles": dict(roles)}
    if stages is not None:
        newcfg["stages"] = stages
        newcfg["stages_offered"] = list(STAGE_NAMES)
        if stage_dropped:
            p.warnings.append(f"没选这些阶段，所以没装对应的包：{'、'.join(stage_dropped)}（要装：--stages +阶段）")
        offered = (config or {}).get("stages_offered")
        new_st = [n for n in STAGE_NAMES if offered is not None and n not in offered]
        if new_st:
            p.warnings.append(f"新的可选项：阶段 {'、'.join(new_st)}（{'；'.join(STAGE_INFO[n][0] for n in new_st)}）。"
                              f"不会自动加入；要用：--stages +{new_st[0]}")
    else:
        rec = stage_recommendation(profile, packs)
        p.warnings.append("还没选切入阶段（需求/界面/设计/开发/测试/评审，可多选；省略=不裁剪）。"
                          + (f"按画像建议不选：{'；'.join(rec)}。" if rec else "")
                          + "agent 带理由向用户推荐，用户确认后：--stages 需求,开发,评审")
    guard = getattr(a, "guard", None) or (config or {}).get("guard")
    if guard:
        newcfg["guard"] = guard
    allow = set((config or {}).get("guard_allow") or []) | set(survey_guard_allow(survey))
    ga = getattr(a, "guard_allow", None)
    if ga:
        if ga == "none":
            allow = set()
        else:
            parts = [x.strip() for x in ga.split(",") if x.strip()]
            if not all(x[0] in "+-" for x in parts):
                allow = set()
            for x in parts:
                (allow.discard if x[0] == "-" else allow.add)(x.lstrip("+-"))
    bad = sorted(allow - set(GUARD_TOPICS))
    if bad:
        p.errors.append(f"不认识的守卫话题：{'、'.join(bad)}（可选：{'、'.join(GUARD_TOPICS)}）")
    if allow:
        newcfg["guard_allow"] = sorted(allow)
        p.warnings.append(f"守卫对这些话题放行（项目覆盖登记过）：{'、'.join(sorted(allow))}")
    # 用户明确不要的包 / 平台：记下来，画像漂移时不再反复提
    def declined(key, req, now):
        old = set((config or {}).get(key) or [])
        minus = {x.strip()[1:] for x in (req or "").split(",") if x.strip().startswith("-")}
        removed = set((config or {}).get(key[len("declined_"):]) or []) - set(now) if config else set()
        return sorted((old | minus | removed) - set(now))
    for key, req, now in (("declined_packs", a.packs, packs), ("declined_platforms", getattr(a, "platforms", None), platforms)):
        d = declined(key, req, now)
        if d:
            newcfg[key] = d
    if config and not a.packs:
        for x in sorted(set(profile.get("suggested_packs") or []) - set(packs) - set(newcfg.get("declined_packs", []))):
            p.warnings.append(f"仓库画像变了：建议加包 {x}。要加：--packs +{x}；不要：--packs=-{x}（之后不再提示）")
    if config and not getattr(a, "platforms", None):
        for x in sorted(set(profile.get("platforms") or []) - set(platforms) - set(newcfg.get("declined_platforms", []))):
            p.warnings.append(f"仓库画像变了：界面平台多了 {x}（{profile.get('platform_evidence', {}).get(x, '')}）。"
                              f"要加：--platforms +{x}；不要：--platforms=-{x}（之后不再提示）")
    sel = install_choices(a, p, root, profile, config, s2, packs, used_ad, newcfg, caps_cfg, lock)
    if caps_cfg:
        newcfg["capabilities"] = caps_cfg
    sugg, sg_errs = parse_suggestions(getattr(a, "suggest", None), getattr(a, "suggest_decline", None),
                                      (config or {}).get("suggestions"), list(caps_registry()))
    p.errors += sg_errs
    if sugg:
        newcfg["suggestions"] = sugg
    skills = scan_skills(root)
    gap = caps_summary(resolve_caps(skills, packs, caps_cfg))["gaps"]
    pc, pc_errs, pc_warns = resolve_pack_choices(getattr(a, "pack_choice", None), config, skills, gap, not config,
                                                 root, paths_doc)
    p.errors += pc_errs
    p.warnings += pc_warns
    if pc:
        newcfg["pack_choices"] = pc
    if gap:
        p.warnings.append(f"本机缺这些能力的 skill：{'、'.join(gap)}。不阻塞（有内置兜底）；"
                          f"看推荐：python3 {HERE} caps --root {root}")
    ents = resolve_entries(getattr(a, "entries", None), (config or {}).get("entries"))
    newcfg["entry"] = entry_mode
    if entry_mode == "local":
        if ents:
            p.warnings.append("本地模式不写其他工具的入口（" + "、".join(ents) + "）：那些文件会被提交，入口只放 `.harness/ENTRY.md`")
            ents = []
        if not git_ignored(root, f"{HDIR}/README.md"):
            p.warnings.append(f"`{HDIR}/` 没有被 git 忽略：本地模式会让这些安装件出现在 git 里，"
                              f"请把 `{HDIR.strip('/')}/` 写进 .gitignore（引擎不改 .gitignore）")
    if ents:
        newcfg["entries"] = ents
    want[f"{HDIR}/config.json"] = dumps(newcfg)
    want[f"{HDIR}/README.md"] = render_readme(version, packs, roles, needed, caps_cfg, platforms, stages, sugg,
                                              entry=entry_mode) + "\n" + render_adapt(newcfg)
    old_local_md = dict((lock or {}).get("local_md") or {})
    local_md_meta = {}
    if entry_mode == "local":
        want[f"{HDIR}/ENTRY.md"] = render_local_entry(version, roles, stages)
        for name in LOCAL_ENTRY_FILES:
            f = root / name
            prev = old_local_md.get(name) or {}
            if f.is_file():
                text = read(f)
                new = upsert_local_md(text, version)
                if new != text:
                    p.write(name, new, "本地入口：写入指向 harness 的段落（卸载时移除）")
                # 首次创建的文件保持 created（含首次 sha），升级不改成 appended，卸载才有机会删掉
                local_md_meta[name] = ({"kind": "created", "sha": prev.get("sha")}
                                       if prev.get("kind") == "created" and prev.get("sha")
                                       else {"kind": "appended"})
            elif name in old_local_md:
                continue  # 安装时建过、用户后来删了：不再强行补回
            else:
                content = render_local_md(version)
                p.write(name, content, "本机入口（只在本机生效，不入库）")
                local_md_meta[name] = {"kind": "created", "sha": sha(content)}
            if not git_ignored(root, name):
                p.warnings.append(f"{name} 没有被 git 忽略：它会进仓库。把 `*.local.md` 或 "
                                  f"`{name}` 写进 .gitignore（引擎不改 .gitignore）")
    elif old_local_md:
        # 切回仓库模式：拆掉上次 local 安装留下的本机入口，别留下指向已删 ENTRY.md 的死指针
        local_md_cleanup(p, root, old_local_md)
    paths_text = dumps(paths_doc)
    if file_sha(root / HDIR / "paths.json") != sha(paths_text):
        p.write(f"{HDIR}/paths.json", paths_text, "记录解析后的文档路径（角色与第三方符号键），apply 第一步写入")
    old_files = (lock or {}).get("files", {})
    new_lock_files = {}
    for rel, content in want.items():
        cur = root / rel
        cur_sha, new_sha = file_sha(cur), sha(content)
        locally_modified = cur_sha is not None and rel in old_files and cur_sha != old_files[rel]
        if cur_sha == new_sha:
            new_lock_files[rel] = new_sha
        elif locally_modified and old_files[rel] == new_sha and not a.overwrite_local:
            new_lock_files[rel] = old_files[rel]  # 新版没变，保留本地改动不打扰；validate 会继续提示
        elif locally_modified and not a.overwrite_local:
            p.write(rel + ".harness-new", content, "本地改过这个安装件，新版本写在旁边，请人工合并后删除旁路文件")
            p.warnings.append(f"{rel} 有本地改动，未覆盖；新版本见 {rel}.harness-new")
            new_lock_files[rel] = old_files[rel]
        else:
            p.write(rel, content, "安装件" if cur_sha is None else "安装件更新")
            new_lock_files[rel] = new_sha
    if config:
        new_ids = rule_ids(SRC)
        old_ids = rule_ids(root / HDIR) if (root / HDIR / "rule-ids.json").is_file() else new_ids
        for o in read_overrides(root, config, old_ids):
            rid = o.get("id")
            if not rid:
                continue
            if rid in new_ids["retired"] and rid not in old_ids["retired"]:
                sel["retired"].append(f"{rid} → {new_ids['retired'][rid]}（{o['file']}:{o['line']}）")
                p.warnings.append(f"项目覆盖的 {rid} 在新版退役（{new_ids['retired'][rid]}）：复核 {o['file']}:{o['line']} 的覆盖登记")
                continue
            old_rel = old_ids["ids"].get(rid)
            new_rel = new_ids["ids"].get(rid)
            if old_rel and new_rel:
                a_old, a_new = f"{HDIR}/{old_rel}", f"{HDIR}/{new_rel}"
                if a_old in old_files and a_new in want and old_files[a_old] != sha(want[a_new]):
                    p.warnings.append(f"项目覆盖的 {rid}（{Path(new_rel).stem}）在新版有改动：复核 {o['file']}:{o['line']} 的覆盖是否还需要，复核后更新登记时版本")
    stale = set(old_files) - set(want)
    if legacy:
        stale |= {f.relative_to(root).as_posix() for f in (root / HDIR).rglob("*") if f.is_file()} - set(want)
    for rel in sorted(stale):
        cur_sha = file_sha(root / rel)
        if rel in old_files and cur_sha not in (None, old_files[rel]) and not a.overwrite_local:
            p.warnings.append(f"{rel} 已不在新版本里，但有本地改动，保留未删")
            continue
        p.delete(rel, "新版本不再包含" if not legacy else "旧版 harness 文件")
    hook = root / ".githooks" / "pre-commit"
    if hook.is_file() and LEGACY_HOOK_MARK in (read_bytes_safe(hook) or b"").decode("utf-8", "ignore"):
        p.delete(".githooks/pre-commit", "旧版 harness 装的预提交钩子（会调用已删除的旧引擎，挡住所有提交）")
        p.warnings.append("删掉旧钩子后，如果 .githooks/ 空了，请执行 `git config --unset core.hooksPath`（引擎不改 git 配置）")

    # 2) 入口：仓库模式写根 AGENTS.md 标记块与工具入口；本地模式只写 .harness/ENTRY.md
    created = dict((lock or {}).get("created", {}))
    block = render_block(version, roles, stages)
    agents = root / "AGENTS.md"
    old_agents_mode = (lock or {}).get("agents_mode")
    agents_mode = old_agents_mode if entry_mode == "repo" else None
    if entry_mode == "repo":
        if agents.is_file():
            text = read(agents)
            loc = find_block(text)
            if loc == "malformed":
                p.errors.append("AGENTS.md 里 HARNESS 标记块不完整（只有开始或结束标记），请先手工修好")
            else:
                if loc and lock and lock.get("block_sha") and sha(text[loc[0]:loc[1]]) != lock["block_sha"] and not a.overwrite_local:
                    p.errors.append("AGENTS.md 的 HARNESS 标记块被手改过；把要保留的内容移到块外后重跑，或加 --overwrite-local 覆盖")
                new = splice_block(text, block)
                p.write("AGENTS.md", new, "更新 HARNESS 标记块" if loc else "插入 HARNESS 标记块（块外内容不动）")
                agents_mode = agents_mode or "inserted"
                if "AGENTS.md" in created:
                    created["AGENTS.md"] = sha(new) if file_sha(agents) == created["AGENTS.md"] else created["AGENTS.md"]
        else:
            fresh = read(SRC / "entry" / "AGENTS.fresh.md").replace("{{HARNESS_BLOCK}}", block).replace(
                "{{REPO_RULES}}", role_value(roles, "repo-rules"))
            p.write("AGENTS.md", fresh, "新建入口（之后归项目所有，升级只动标记块）")
            created["AGENTS.md"] = sha(fresh)
            agents_mode = "created"
        claude = root / "CLAUDE.md"
        if not claude.exists():
            c = read(SRC / "entry" / "CLAUDE.md")
            p.write("CLAUDE.md", c, "让 Claude Code 识别入口（之后归项目所有）")
            created["CLAUDE.md"] = sha(c)
        elif "AGENTS.md" not in read(claude):
            p.warnings.append("CLAUDE.md 没有引用 AGENTS.md：建议在开头加一行 `@AGENTS.md`（引擎不改已有 CLAUDE.md）")

        rb = render_ref_block(version, roles)
        for tool in ents:
            rel = ENTRY_TOOLS[tool]
            f = root / rel
            if f.is_file():
                loc = find_block(read(f))
                if loc == "malformed":
                    p.errors.append(f"{rel} 里 HARNESS 标记块不完整，请先手工修好")
                else:
                    p.write(rel, splice_block(read(f), rb), "更新 HARNESS 标记块" if loc else "插入引用与红线摘要块（块外内容不动）")
            else:
                c = (CURSOR_FRONT if tool == "cursor" else "") + rb + "\n"
                p.write(rel, c, f"{tool} 的入口：只放指向 AGENTS.md 的引用和红线摘要（之后归项目所有）")
                created[rel] = sha(c)
    else:
        # 切到本地：拆掉上一版写进跟踪文件的东西，只拆自己写的、没被手改的
        if agents.is_file():
            text = read(agents)
            loc = find_block(text)
            if loc == "malformed":
                p.errors.append("AGENTS.md 里 HARNESS 标记块不完整（只有开始或结束标记），请先手工修好")
            elif loc:
                if lock and lock.get("block_sha") and sha(text[loc[0]:loc[1]]) != lock["block_sha"] and not a.overwrite_local:
                    p.errors.append("AGENTS.md 的 HARNESS 标记块被手改过；把要保留的内容移到块外后重跑，或加 --overwrite-local 覆盖")
                elif not (old_agents_mode == "created" and file_sha(agents) == created.get("AGENTS.md")):
                    p.write("AGENTS.md", remove_block(text), "安装方式改为本地：移除 HARNESS 标记块（块外内容不动）")
        if "AGENTS.md" in created and agents.is_file() and file_sha(agents) == created.get("AGENTS.md"):
            p.delete("AGENTS.md", "安装时新建、内容没改过；本地模式不写仓库内入口")
            created.pop("AGENTS.md", None)
        claude = root / "CLAUDE.md"
        if "CLAUDE.md" in created and claude.is_file() and file_sha(claude) == created.get("CLAUDE.md"):
            p.delete("CLAUDE.md", "安装时新建、内容没改过；本地模式不改跟踪文件")
            created.pop("CLAUDE.md", None)
        for tool in (config or {}).get("entries") or []:
            rel = ENTRY_TOOLS.get(tool)
            f = root / rel if rel else None
            if not f or not f.is_file():
                continue
            loc = find_block(read(f))
            if loc == "malformed":
                p.errors.append(f"{rel} 里 HARNESS 标记块不完整，请先手工修好")
            elif loc:
                if rel in created and file_sha(f) == created.get(rel):
                    p.delete(rel, "安装时新建、内容没改过；本地模式不写工具入口")
                    created.pop(rel, None)
                else:
                    p.write(rel, remove_block(read(f)), "安装方式改为本地：移除 HARNESS 标记块（块外内容不动）")

    # 3) 文档角色：缺了才新建，建了就归项目
    reg = roles_registry()
    fresh_repo_rules = False
    for k in needed:
        path = roles.get(k)
        if not path:
            continue
        kind = role_kinds.get(k, reg[k]["kind"])
        if kind != "dir" and not path.endswith("/") and reg[k]["kind"] == "dir":
            p.warnings.append(f"文档角色 {k} 本该是目录，映射到了文件 {path}；依赖目录的脚本可能跳过它")
        target = root / path.rstrip("/")
        if k == "personal":
            # 个人规则不进安装件清单，也不随仓库发布；卸载保留
            if kind != "dir" or (target.exists() and not target.is_dir()):
                continue
            entry = role_entry(path, reg[k]["kind"])
            if not (root / entry).exists():
                p.write(entry,
                        localize(render_text(read(SRC / "doc-templates" / reg[k]["template"]), roles)),
                        "个人规则目录入口（本机私有，不随仓库发布）")
            gi = path.rstrip("/") + "/.gitignore"
            if not (root / gi).exists():
                p.write(gi, PERSONAL_GITIGNORE, "个人规则内容只留在本机")
            continue
        if target.exists():
            continue
        entry = role_entry(path, kind)
        content = read(SRC / "doc-templates" / reg[k]["template"])
        if k == "repo-rules" and survey:
            content = fill_repo_rules(content, survey_checks(survey),
                                      [c for c in survey.get("conflicts", []) if c.get("resolution") == "override"], version)
            fresh_repo_rules = True
        content = localize(render_text(content, roles))
        p.write(entry, content, f"文档角色 {k} 缺失，按模板新建（之后归项目所有）")
        created[entry] = sha(content)
        if k == "scratch":
            gi = path.rstrip("/") + "/.gitignore"
            p.write(gi, SCRATCH_GITIGNORE, "需求工作区只留在本地")
            created[gi] = sha(SCRATCH_GITIGNORE)

    wired = dict((lock or {}).get("wired") or {})
    for t in sel["wire"]:
        new, snip, how = wire_edit(root, t)
        if new is None:
            sel["wire_manual"].append(f"{how}：\n{snip}")
        elif snip:
            p.write(t["file"], new, f"接线：{how}（安装时你同意写进钩子配置）")
            wired[t["file"]] = GATE_LINE
    # 4) 接管进度：装完还要做的事（项目状态，不进 lock）
    upgrade_notes = changelog_between(lock.get("version"), version) if lock and lock.get("version") != version else []
    adp = root / HDIR / ADOPTION
    ad = load_json(adp, {}) if adp.is_file() else {}
    ad = ad if isinstance(ad, dict) else {}
    items = ad.setdefault("items", {})

    def need(i, text):
        if i not in items:
            items[i] = {"text": text, "status": "pending"}
    if not lock:
        need("acceptance", "按 references/acceptance.md 做盲测：开一个不带上下文的子 agent 只读仓库回答验收题，答错就修入口")
        if own_files and not survey:
            need("survey", "没做装前调查就装了：跑 survey 把已有规则文件逐段归类、裁定冲突，按结论搬家或登记覆盖")
        if agents_mode == "created":
            need("overview", "新建的 AGENTS.md 里「项目概览」是占位：跟用户确认后补上这个仓是做什么的")
    if survey:
        dup = sorted({d["path"] for d in survey.get("documents", []) if d.get("class") == "duplicate"})
        if dup:
            need("dedupe", f"这些文件里有和 harness 重复的段：{'、'.join(dup[:5])}。征得同意后删掉或改成指向 harness 的一句话")
        movers = sorted({d["path"] for d in survey.get("documents", []) if d.get("class") == "project"
                         and roles.get("repo-rules") and not d["path"].startswith(roles["repo-rules"].rstrip("/"))})
        if movers:
            need("move-rules", f"只对本项目成立的规则散在 {'、'.join(movers[:5])}：征得同意后搬进项目规则（{roles.get('repo-rules')}），原处留指针")
        ov = [c for c in survey.get("conflicts", []) if c.get("resolution") == "override"]
        if ov and not fresh_repo_rules:
            need("overrides", "调查裁定项目做法优先的冲突，在项目规则的「覆盖登记」表补登：" + "、".join(f"{c['against']}（{c['label']}）" for c in ov[:5]))
        hv = [c for c in survey.get("conflicts", []) if c.get("resolution") == "harness"]
        if hv:
            need("conflicts", "调查裁定改用 harness 做法的原文要改：" + "、".join(f"{c['file']}:{c['line']}" for c in hv[:5]) + "（动之前给用户看原文）")
        gs = [g for g in survey.get("gates", []) if g.get("use") is True]
        if gs and not fresh_repo_rules:
            need("gates", "把确认过的门禁命令填进项目规则的「门禁与命令」表：" + "、".join(g["cmd"] for g in gs[:5]))
    elif not lock and roles.get("repo-rules") and (root / roles["repo-rules"].rstrip("/")).exists():
        need("gates", "项目规则的「门禁与命令」表：确认提交前要跑哪些命令并填上（detect 的 gates 是候选）")
    if config and newcfg.get("checks") is None:
        need("checks", "旧版安装没有检查清单：跑 survey、确认 checks 段（内置防腐检查、推断的门禁命令、仓专属检查）后重新 plan；"
                       "补之前 gate 只跑内置防腐检查")
    if sel["retired"]:
        need("retired", "覆盖登记里引用了退役编号，按去向改登记：" + "；".join(sel["retired"][:5]))
    if sel["wire_manual"]:
        need("wire", "这些钩子配置不能安全地自动改，按片段手工接 `gate --fast`：" + "；".join(x.split("：")[0] for x in sel["wire_manual"]))
    if sel["skill_conflicts"]:
        need("skill-conflicts", "这些 skill 的做法和 harness 冲突，按裁定处理（override 登记覆盖 / harness 在项目规则写用它时哪步改）："
             + "；".join(sel["skill_conflicts"][:5]))
    if roles.get("specs") and roles.get("scratch"):
        old_specs = sorted(x.relative_to(root).as_posix() for x in (root / roles["scratch"].rstrip("/")).glob("*/spec.md"))
        if old_specs:
            need("specs-merge", f"需求工作区里有 spec.md（{'、'.join(old_specs[:4])}）：把其中「行为」部分改写成场景合入 "
                                f"{roles['specs']}，不自动搬；合入后草稿留在工作区")
    if roles.get("specs") and (not lock or _major(lock.get("version") or 0) < 2):
        groups = untagged_test_groups(root)
        if groups:
            need("tag-tests", "已有测试还没写场景编号（不编造场景：先在 specs 写场景，再给测试标编号）："
                 + "、".join(f"{d} {n} 个" for d, n in groups[:6]))
    if upgrade_notes:
        ad["upgrade"] = {"from": lock.get("version"), "to": version, "notes": upgrade_notes}
    if items or ad.get("upgrade"):
        content = dumps(ad)
        if content != (read(adp) if adp.is_file() else None):
            p.write(f"{HDIR}/{ADOPTION}", content, "接管进度（项目状态，不算安装件）")
    newlock = {"version": version, "files": new_lock_files, "entry": entry_mode, "created": created}
    if entry_mode == "repo":
        newlock["block_sha"] = sha(block)
        newlock["agents_mode"] = agents_mode
    if local_md_meta:
        newlock["local_md"] = local_md_meta
    if wired:
        newlock["wired"] = wired
    tool_files = sorted({ENTRY_TOOLS[x] for x in ents if x in ENTRY_TOOLS} | {t["file"] for t in sel["wire"]}
                        | (set(LOCAL_ENTRY_FILES) if entry_mode == "local" else set())
                        | set(newlock.get("local_md") or {})
                        | set((lock or {}).get("local_md") or {}))
    plan = p.dump(harness_dir=HDIR,
                  version_from=(lock or {}).get("version") or ("legacy" if legacy else None),
                  version_to=version, config=newcfg, lock=newlock, upgrade_notes=upgrade_notes,
                  paths=paths_doc, paths_base=file_sha(root / HDIR / "paths.json"),
                  tool_files=tool_files,
                  selection=sel["lines"], new_options=sel["new_options"], wire_options=sel["wire_options"],
                  wire_manual=sel["wire_manual"], ci_snippet=CI_SNIPPET if newcfg.get("checks") else "",
                  adoption=[k for k, v in items.items() if v.get("status") == "pending"])
    emit(plan, a.out)
    return 1 if p.errors else 0


def pick_adapters(profile, config, s2, req):
    """承接的已有体系：survey 的裁定 > 已装的选择 > 画像识别到的已知体系（推荐，计划里列出可改）。"""
    reg, errs = adapters_registry(), []
    keep = ("title", "fills_roles", "owns", "scenario", "defer")
    if s2:
        used = {x["name"]: {"title": x.get("what") or x["name"], **{k: x.get(k) for k in keep[1:]}}
                for x in s2.get("adapt") or [] if x.get("verdict") == "use"}
    elif config is not None and "adapters" in config:
        used = dict(config["adapters"])
    else:
        used = {m["name"]: {k: reg[m["name"]].get(k) for k in keep} for m in profile.get("adapters") or []}
        for m in profile.get("adapters") or []:
            if m.get("fills_roles"):
                used[m["name"]]["fills_roles"] = m["fills_roles"]
    if req:
        if req == "none":
            return {}, errs
        parts = [x.strip() for x in req.split(",") if x.strip()]
        if not all(x[0] in "+-" for x in parts):
            used = {}
        for x in parts:
            n = x.lstrip("+-")
            if x.startswith("-"):
                used.pop(n, None)
            elif n in reg:
                used[n] = {k: reg[n].get(k) for k in keep}
            else:
                errs.append(f"不认识的体系：{n}（已知：{'、'.join(reg)}；不认识的走 survey 的 adapt 段）")
    return used, errs


def _major(v):
    try:
        return int(str(v).split(".")[0])
    except ValueError:
        return 0


def install_choices(a, p, root, profile, config, s2, packs, used_ad, newcfg, caps_cfg, lock):
    """安装时刻要定的：类型、承接体系、检查、钩子、接线、不要的规则与红线、升级的新可选项。写进 newcfg，返回给计划展示的清单。"""
    sel = {"lines": [], "new_options": [], "wire": [], "wire_options": [], "wire_manual": [], "retired": [],
           "skill_conflicts": []}
    L = sel["lines"]
    # 类型
    if s2:
        kinds = [k["kind"] for k in s2.get("kinds") or []]
    elif config and config.get("kinds"):
        kinds = list(config["kinds"])
    else:
        kinds = [k["kind"] for k in profile.get("kinds") or []]
    if getattr(a, "kinds", None):
        kinds = [x.strip() for x in a.kinds.split(",") if x.strip()]
        bad = [k for k in kinds if k not in KINDS]
        if bad:
            p.errors.append(f"不认识的仓库类型：{'、'.join(bad)}（可选：{'、'.join(KINDS)}）")
    if "unknown" in kinds or not kinds:
        p.warnings.append("认不出仓库类型：跑 survey 让 agent 读仓后在 kinds 段选最接近的类型，或 plan --kinds 类型,…")
    newcfg["kinds"] = kinds
    why = {k["kind"]: k["why"] for k in profile.get("kinds") or []}
    L.append("仓库类型：" + "、".join(f"{k}（{why.get(k, '安装时选定')}）" for k in kinds) + "（改：--kinds）")
    subs = (s2 or {}).get("subprojects") if s2 else ((config or {}).get("subprojects") if config and "subprojects" in config else profile.get("subprojects"))
    if subs:
        newcfg["subprojects"] = subs
        L.append("子工程各自定类型：" + "；".join(f"{x['path']} {'、'.join(x['kinds'])}" for x in subs[:6]))
    # 承接体系
    if used_ad:
        newcfg["adapters"] = used_ad
        src = [{"adapter": n, **ad["scenario"]} for n, ad in used_ad.items() if ad.get("scenario")]
        if src:
            newcfg["trace_sources"] = src
        for n, ad in used_ad.items():
            L.append(f"由 {ad.get('title') or n} 承接：{'、'.join(ad.get('owns') or []) or '场景'}；{ad.get('defer') or ''}（不要：--adapters=-{n}）")
    # 用户已有的 skill
    for k in (s2 or {}).get("skills") or []:
        if k.get("verdict") == "use" and k.get("capability") and not getattr(a, "cap", None):
            cands = [c["skill"] for c in caps_registry().get(k["capability"], {}).get("candidates", [])]
            if k["name"] not in cands:
                caps_cfg.setdefault(k["capability"], k["name"])
        if k.get("verdict") == "use" and k.get("situation"):
            newcfg.setdefault("situation_skills", {})[k["situation"]] = k["name"]
        if k.get("verdict") == "conflict":
            sel["skill_conflicts"].append(f"{k['name']}（{k.get('resolution')}）：{k.get('note')}")
    if newcfg.get("situation_skills"):
        L.append("情境用已有 skill：" + "；".join(f"{s} → {n}" for s, n in newcfg["situation_skills"].items()))
    elif config and config.get("situation_skills"):
        newcfg["situation_skills"] = config["situation_skills"]
    # 检查清单
    cand = {c["name"]: dict(c) for c in BUILTIN_CHECKS}
    for g in profile.get("gates") or []:
        cand.setdefault(g["cmd"], {"name": g["cmd"], "cmd": g["cmd"], "tier": g.get("tier", "full"),
                                   "source": "infer", "why": f"推断自 {g['source']}"})
    if s2:
        checks = survey_checks(s2)
    elif config is not None and "checks" in config:
        checks = [dict(c) for c in config["checks"]]
    elif config:
        checks = None
    else:
        checks = [dict(c) for c in BUILTIN_CHECKS]
    ca = getattr(a, "checks", None)
    if ca:
        parts = [x.strip() for x in ca.split(",") if x.strip()]
        base = {} if ca == "none" or not all(x[0] in "+-" for x in parts) else {c["name"]: c for c in checks or []}
        for x in ([] if ca == "none" else parts):
            n = x.lstrip("+-")
            n, _, tier = n.rpartition(":") if n.rpartition(":")[2] in ("fast", "full") else (n, "", "")
            if x.startswith("-"):
                base.pop(n, None)
            elif n in base or n in cand:
                base[n] = dict(base.get(n) or cand[n], **({"tier": tier} if tier else {}))
            else:
                p.errors.append(f"不认识的检查：{n}（可选：{'、'.join(cand)}；仓专属检查走 survey 的 checks 段）")
        checks = list(base.values())
    # 升级：新版本的新规则、新红线、新内置检查只列为可选项
    rejected = dict((config or {}).get("rejected") or {})
    rejected.update((s2 or {}).get("rejected") or {})
    acc = getattr(a, "accept_new", None) or ""
    accepted = {x.strip() for x in acc.split(",") if x.strip()}
    if config:
        cur = rule_ids(SRC)["ids"]
        old = set(rule_ids(root / HDIR)["ids"]) if (root / HDIR / "rule-ids.json").is_file() else set(cur)
        fresh = [rid for rid, rel in cur.items() if rid not in old and (rule_pack(rel) == "core" or rule_pack(rel) in packs)]
        orl, nrl = redline_count(root / HDIR), redline_count(SRC)
        fresh += [f"R{i}" for i in range(orl + 1, nrl + 1)] if orl else []
        for rid in fresh:
            if rid in rejected:
                continue
            if acc == "all" or rid in accepted:
                L.append(f"采用新项 {rid}")
            else:
                rejected[rid] = f"升级时未选（要采用：plan --accept-new {rid}）"
                title = Path(cur[rid]).stem if rid in cur else "红线 " + rid[1:]
                sel["new_options"].append(f"{rid} {title}")
        for rid in list(rejected):
            if (acc == "all" or rid in accepted) and str(rejected[rid]).startswith("升级时未选"):
                rejected.pop(rid)
        if checks is not None and config.get("checks") is not None and not s2 and not ca:
            have = {c["name"] for c in checks}
            for c in BUILTIN_CHECKS:
                if c["name"] in have or c["name"] in (config.get("declined_checks") or []):
                    continue
                if acc == "all" or c["name"] in accepted:
                    checks.append(dict(c))
                else:
                    sel["new_options"].append(f"检查 {c['name']}：{c['why']}")
    if checks is not None:
        newcfg["checks"] = checks
        L.append("检查清单：" + ("、".join(f"{c['name']}（{c.get('tier')}）" for c in checks) or "不跑检查")
                 + "（改：--checks +名字[:fast|full],-名字）")
        rest = [n for n in cand if n not in {c["name"] for c in checks}]
        if rest:
            L.append("没选的检查候选：" + "、".join(rest[:8]))
    else:
        L.append("检查清单：旧安装没有清单，gate 只跑内置防腐检查（补：survey 的 checks 段）")
    for item in getattr(a, "reject", None) or []:
        if item.startswith("-"):
            rejected.pop(item[1:], None)
            continue
        rid, _, why = item.partition(":")
        rid = rid.strip()
        ok = rid in rule_ids(SRC)["ids"] or (re.fullmatch(r"R\d+", rid) and 1 <= int(rid[1:]) <= redline_count(SRC))
        if not ok:
            p.errors.append(f"--reject 的编号不存在：{rid}（规则编号用 rules 查；红线写 R1…R{redline_count(SRC)}）")
        elif not why.strip():
            p.errors.append(f"--reject {rid} 要写原因：--reject {rid}:原因（会记成覆盖登记）")
        else:
            rejected[rid] = why.strip()
    if rejected:
        newcfg["rejected"] = rejected
        mine = [f"{k}：{v}" for k, v in sorted(rejected.items()) if not str(v).startswith("升级时未选")]
        if mine:
            L.append("不要的规则与红线（记作覆盖登记）：" + "；".join(mine))
    # 钩子
    hooks = {h["name"]: h.get("use") for h in (s2 or {}).get("hooks") or []}
    if hooks.get("guard") is False and not getattr(a, "guard", None):
        newcfg["guard"] = "off"
    if "R2" in rejected and not getattr(a, "guard", None) and not str(rejected["R2"]).startswith("升级时未选"):
        newcfg["guard"] = "off"
    if hooks.get("brief") is False or (config or {}).get("brief") == "off" and "brief" not in hooks:
        newcfg["brief"] = "off"
    L.append(f"会话注入：{'关' if newcfg.get('brief') == 'off' else '开'}；命令守卫：{newcfg.get('guard') or 'ask'}（改：--guard）")
    targets = wire_targets(root, profile)
    req = getattr(a, "wire", None)
    want = {t["name"] for t in targets if hooks.get(t["name"]) is True}
    if req == "all":
        want = {t["name"] for t in targets}
    elif req and req != "none":
        want |= {x.strip() if x.strip().startswith("wire:") else "wire:" + x.strip() for x in req.split(",")}
    elif req == "none":
        want = set()
    have = set(((lock or {}).get("wired") or {}))
    for t in targets:
        if t["name"] in want or t["file"] in have:
            sel["wire"].append(t)
            L.append(f"接线：{t['file']} 接 `{GATE_LINE}`")
        else:
            _, snip, how = wire_edit(root, t)
            if snip:
                sel["wire_options"].append(f"{t['file']}（{how}；要写：--wire {t['name'][5:]}）")
    return sel


def untagged_test_groups(root, limit=3000):
    """已有测试里没写场景编号的，按顶层目录分组计数（不编造场景，只给清单）。"""
    groups = {}
    for rel in [x for x in trace_paths(root) if is_test_path(x) and not set(x.split("/")[:-1]) & TRACE_SKIP][:limit]:
        if Path(rel).suffix not in CODE_EXT | {".feature"}:
            continue
        try:
            text = (Path(root) / rel).read_text(encoding="utf-8", errors="ignore")[:200000]
        except OSError:
            continue
        if not SCN_RE.search(text):
            d = rel.split("/")[0] + "/" if "/" in rel else "./"
            groups[d] = groups.get(d, 0) + 1
    return sorted(groups.items(), key=lambda x: -x[1])


def emit(plan, out):
    text = json.dumps(plan, ensure_ascii=False, indent=1)
    if out:
        Path(out).write_text(text, encoding="utf-8")
        print_summary(plan)
        print(f"\n计划已写入 {out}；确认后执行：python3 {HERE} apply --plan {out}")
    else:
        print(text)


def print_summary(plan):
    print(f"[{plan['kind']}] {plan['root']}  {plan.get('version_from') or '-'} → {plan.get('version_to') or '-'}")
    if plan.get("config"):
        print(f"包：core + {', '.join(plan['config']['packs']) or '（无）'}")
    if plan.get("selection"):
        print("这次安装定下的（每项都可改，改法见括号）：")
        for x in plan["selection"]:
            print("  - " + x)
    if plan.get("new_options"):
        print("新版本带来的可选项（没选就不加；要采用：--accept-new all 或 --accept-new 编号,…）：")
        for x in plan["new_options"]:
            print("  + " + x)
    for x in plan.get("wire_options") or []:
        print(f"  · 可接线：{x}")
    writes = [o for o in plan["ops"] if o["op"] == "write"]
    dels = [o for o in plan["ops"] if o["op"] == "delete"]
    print(f"写 {len(writes)} 个文件，删 {len(dels)} 个文件" if plan["ops"] else "无需改动")
    outside = [s for s in plan["summary"] if not s.split(" ", 2)[1].startswith(HDIR + "/")]
    for s in outside:
        print("  · " + s)
    inside = len(plan["summary"]) - len(outside)
    if inside:
        print(f"  · 另有 {inside} 项在 {HDIR}/ 内")
    for w in plan["warnings"]:
        print("  ! " + w)
    for e in plan["errors"]:
        print("  ✗ " + e)
    if plan.get("upgrade_notes"):
        print("这次升级的变化：")
        for n in plan["upgrade_notes"]:
            print("  - " + n)
    for x in plan.get("wire_manual") or []:
        print("  ! 手工接线 " + x)
    if plan.get("ci_snippet"):
        print(plan["ci_snippet"].rstrip())
    if plan.get("adoption"):
        print(f"装完还要做（接管进度，harness.py adopt 查看）：{'、'.join(plan['adoption'])}")


# ---------------------------------------------------------------- apply
def op_path_allowed(rel, paths_doc, tool_files=()):
    """计划写入只允许：已记录的角色/符号键路径、.harness/ 自身、清单允许的 spec/ 与 .scratch/、工具适配器。"""
    rel = rel.replace("\\", "/")
    if rel == HDIR or rel.startswith(HDIR + "/"):
        return True
    if rel in TOOL_FILES or rel in set(tool_files or ()):
        return True
    if any(rel.startswith(p) for p in TOOL_PREFIXES):
        return True
    for table in ("roles", "symbols"):
        for e in ((paths_doc or {}).get(table) or {}).values():
            p = e.get("path")
            if not p:
                continue
            if e.get("kind") == "dir" or p.endswith("/"):
                if rel == p.rstrip("/") or rel.startswith(p):
                    return True
            elif rel == p:
                return True
    roots = (paths_doc or {}).get("allowed_roots") or []
    for r in ("spec/", ".scratch/"):
        if r in roots and (rel == r.rstrip("/") or rel.startswith(r)):
            return True
    return False


def cmd_apply(a):
    global HDIR
    plan = json.loads(read(a.plan))
    if plan.get("schema") != SCHEMA:
        die("计划格式版本不对，请重新生成计划")
    if plan["errors"]:
        print_summary(plan)
        die("计划里有错误，拒绝执行", 1)
    if plan.get("harness_dir"):
        HDIR = clean_hdir(str(plan["harness_dir"])) or HDIR_DEFAULT
        _refresh_paths()
    root = Path(plan["root"])
    paths_doc = plan.get("paths")
    paths_target = root / HDIR / "paths.json"
    write_paths = False
    if plan.get("kind") != "uninstall":
        if not isinstance(paths_doc, dict) or paths_doc.get("schema") != PATHS_SCHEMA:
            die("计划里没有文档路径记录：先运行 resolve 再用当前版本重新 plan", 1)
        if file_sha(paths_target) != plan.get("paths_base"):
            die("路径记录 .harness/paths.json 在计划生成后变过，请重新生成计划", 1)
        bad_ops = [o["path"] for o in plan["ops"]
                   if o["path"] != f"{HDIR}/paths.json"
                   and not op_path_allowed(o["path"], paths_doc, plan.get("tool_files") or [])]
        if bad_ops:
            die("计划要写这些不在已记录路径或允许工具体内的文件，拒绝执行：" + "、".join(sorted(set(bad_ops))[:10])
                + "；先 resolve 记录落点，再重新 plan", 1)
        write_paths = file_sha(paths_target) != sha(dumps(paths_doc))
    stale = [o["path"] for o in plan["ops"] if file_sha(root / o["path"]) != o["base"]]
    lockp = root / HDIR / "lock.json"
    if stale:
        die("计划生成之后这些文件变过，请重新生成计划：" + "、".join(stale[:10]), 1)
    rc, gitdir = git(root, "rev-parse", "--git-dir")
    ts = _dt.datetime.now().strftime("%Y%m%d-%H%M%S")
    bdir = ((root / gitdir) if rc == 0 and gitdir else root / ".harness-backup") / "harness-backup" / ts
    touched = [o["path"] for o in plan["ops"]] + ([f"{HDIR}/lock.json"] if plan.get("lock") is not None or lockp.exists() else [])
    if plan.get("kind") != "uninstall":
        touched.append(f"{HDIR}/paths.json")
    backed, created = [], []
    for rel in touched:
        src = root / rel
        if src.is_file():
            dst = bdir / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dst)
            backed.append(rel)
    try:
        if write_paths:  # 第一步：先把这次解析的路径记录落盘，后面所有写入都对照它
            if not paths_target.exists():
                created.append(f"{HDIR}/paths.json")
            atomic_write(paths_target, dumps(paths_doc))
        for o in plan["ops"]:
            if o["path"] == f"{HDIR}/paths.json" and plan.get("kind") != "uninstall":
                continue  # 已在第一步写入
            t = root / o["path"]
            if o["op"] == "write":
                if not t.exists():
                    created.append(o["path"])
                atomic_write(t, o["content"])
            else:
                t.unlink()
                prune_dirs(t.parent, root)
        if plan["kind"] == "uninstall":
            if lockp.exists():
                lockp.unlink()
            prune_dirs(root / HDIR, root)
        else:
            if not lockp.exists():
                created.append(f"{HDIR}/lock.json")
            atomic_write(lockp, dumps(plan["lock"]))
    except Exception as exc:  # 回滚
        for rel in created:
            (root / rel).unlink(missing_ok=True)
        for rel in backed:
            (root / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(bdir / rel, root / rel)
        die(f"执行失败，已回滚：{exc}", 1)
    print_summary(plan)
    registry_update(root, plan.get("config"), remove=plan["kind"] == "uninstall", harness_dir=HDIR)
    print(f"\n已执行。备份在 {bdir}" if backed else "\n已执行。")
    return 0


def atomic_write(path, content):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=str(path.parent), prefix=".tmp-")
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="") as f:
            f.write(content)
        os.chmod(tmp, 0o755 if path.name == "harness.py" or path.suffix == ".sh" else 0o644)
        os.replace(tmp, path)
    except BaseException:
        Path(tmp).unlink(missing_ok=True)   # 写失败不留临时文件（回滚后仓里要和装前一样）
        raise


def prune_dirs(d, root):
    d = Path(d)
    while d != root and root in d.parents and d.is_dir():
        if any(d.iterdir()):
            if [x.name for x in d.iterdir()] != [".DS_Store"]:
                break
            (d / ".DS_Store").unlink()
        d.rmdir()
        d = d.parent


# ---------------------------------------------------------------- uninstall
def cmd_uninstall(a):
    root = find_root(a.root, getattr(a, "harness_dir", None))
    lock = load_json(root / HDIR / "lock.json")
    if not lock:
        die(f"这里没有装 harness（找不到 {HDIR}/lock.json）", 1)
    p = Plan(root, "uninstall")
    local_md_cleanup(p, root, lock.get("local_md") or {})
    personal_prefix = f"{HDIR}/personal/"
    local_prefix = f"{HDIR}/local/"
    for f in sorted((root / HDIR).rglob("*")):
        rel = f.relative_to(root).as_posix()
        if rel.startswith((personal_prefix, local_prefix)):
            continue  # 个人规则与本地模式的工作文档，卸载不删
        if f.is_file() and rel != f"{HDIR}/lock.json":
            if rel in lock["files"] and file_sha(f) != lock["files"][rel]:
                p.warnings.append(f"{rel} 有本地改动，一并删除（备份里能找回）")
            p.delete(rel, "安装件")
    created = lock.get("created", {})
    agents = root / "AGENTS.md"
    if recorded_entry(load_json(root / HDIR / "config.json"), lock) == "repo" and agents.is_file():
        text = read(agents)
        if lock.get("agents_mode") == "created" and file_sha(agents) == created.get("AGENTS.md"):
            p.delete("AGENTS.md", "安装时新建且没被改过")
        elif find_block(text):
            p.write("AGENTS.md", remove_block(text), "移除 HARNESS 标记块（块外内容不动）")
            if lock.get("agents_mode") == "created":
                p.warnings.append("AGENTS.md 是安装时新建的，但项目已经写了内容，只移除标记块")
    for rel, line in sorted((lock.get("wired") or {}).items()):
        f = root / rel
        if f.is_file():
            text = read(f)
            kept = text
            how = "lefthook" if "lefthook" in rel else "pre-commit" if rel.endswith(".pre-commit-config.yaml") else "append"
            snip = wire_edit(root / "__none__", {"file": rel, "how": how})[1]
            kept = kept.replace(snip, "")
            kept = "\n".join(ln for ln in kept.split("\n") if ".harness/harness.py gate" not in ln)
            if kept != text:
                p.write(rel, kept, "撤掉安装时接的 gate 一行")
    ent_rels = [ENTRY_TOOLS[t] for t in ((load_json(root / HDIR / "config.json") or {}).get("entries") or []) if t in ENTRY_TOOLS]
    for rel in ent_rels:
        f = root / rel
        if f.is_file() and find_block(read(f)) and not (rel in created and file_sha(f) == created[rel]):
            p.write(rel, remove_block(read(f)), "移除 HARNESS 标记块（块外内容不动）")
    specs_role = ((load_json(root / HDIR / "config.json") or {}).get("roles") or {}).get("specs")
    keep_specs = role_entry(specs_role, "dir") if specs_role else None
    for rel, h in sorted(created.items()):
        if rel.startswith((personal_prefix, local_prefix)):
            continue
        if keep_specs and rel == keep_specs:
            p.warnings.append(f"{rel} 保留：规格归项目，卸载不删")
            continue
        if rel == "AGENTS.md" or (rel in ent_rels and (root / rel).is_file() and file_sha(root / rel) != h):
            continue
        f = root / rel
        if f.is_file() and file_sha(f) == h:
            p.delete(rel, "安装时按模板新建且没被改过")
        elif f.is_file():
            p.warnings.append(f"{rel} 是安装时新建的，但已有项目内容，保留")
    if (root / HDIR / "personal").is_dir():
        p.warnings.append(f"{HDIR}/personal/ 保留：个人规则，卸载不删")
    if (root / HDIR / "local").is_dir():
        p.warnings.append(f"{HDIR}/local/ 保留：本地模式生成的工作文档，卸载不删")
    emit(p.dump(harness_dir=HDIR), a.out)
    return 0


# ---------------------------------------------------------------- status / validate
def scan_links(md_files, root):
    """扫 Markdown 相对链接。返回 (检查条数, [(文件, 目标), …])；代码块里的链接不算。"""
    checked, bad = 0, []
    link_re = re.compile(r"\]\(([^)\s]+)\)")
    for f in md_files:
        text = read(f)
        text = re.sub(r"```.*?```", "", text, flags=re.S)
        for m in link_re.finditer(text):
            target = m.group(1).split("#")[0]
            if not target or re.match(r"^[a-z]+:", target):
                continue
            checked += 1
            t = (f.parent / target)
            if not exists_exact(t):
                try:
                    rel = Path(f).relative_to(root).as_posix()
                except ValueError:
                    rel = str(f)
                bad.append((rel, m.group(1)))
    return checked, bad


def check_links(md_files, root):
    return [f"{rel} → {target}" for rel, target in scan_links(md_files, root)[1]]


def exists_exact(p):
    """大小写敏感地判断路径存在（macOS 默认文件系统不区分大小写）。"""
    p = Path(os.path.normpath(str(p)))
    if not p.exists():
        return False
    parts = p.parts
    cur = Path(parts[0])
    for part in parts[1:]:
        if part not in os.listdir(cur):
            return False
        cur = cur / part
    return True


def collect_status(root):
    lock = load_json(root / HDIR / "lock.json")
    config = load_json(root / HDIR / "config.json")
    errors, warnings, modified = [], [], []
    if (root / HDIR / "common").is_dir():
        errors.append("发现旧版 harness 残留目录 .harness/common/：用 setup-harness 重新安装来迁移")
    if not lock or not config:
        errors.append("没有装 harness，或 .harness/lock.json / config.json 缺失")
        return {"lock": lock, "config": config, "errors": errors, "warnings": warnings, "modified": modified}
    for rel, h in lock["files"].items():
        cur = file_sha(root / rel)
        if cur is None:
            errors.append(f"安装件缺失：{rel}")
        elif cur != h:
            modified.append(rel)
    known = set(lock["files"]) | {f"{HDIR}/lock.json", f"{HDIR}/{ADOPTION}",
                                  f"{HDIR}/paths.json", f"{HDIR}/{TP_SNAPSHOT_NAME}"}
    for f in (root / HDIR).rglob("*"):
        rel = f.relative_to(root).as_posix()
        if rel.startswith((f"{HDIR}/personal/", f"{HDIR}/local/")):
            continue  # 个人规则与本地模式的工作文档不归安装件清单，也不算「不属于安装件」
        if f.is_file() and rel not in known and f.name != ".DS_Store":
            if rel.endswith(".harness-new"):
                warnings.append(f"有待合并的新版本旁路文件：{rel}")
            else:
                warnings.append(f".harness/ 里有不属于安装件的文件：{rel}（项目规则请放项目规则目录）")
    entry = recorded_entry(config, lock)
    if entry == "local":
        if not (root / HDIR / "ENTRY.md").is_file():
            errors.append("本地入口 .harness/ENTRY.md 不存在（重新运行 setup-harness 生成）")
    else:
        agents = root / "AGENTS.md"
        if not agents.is_file():
            errors.append("根目录没有 AGENTS.md")
        else:
            text = read(agents)
            loc = find_block(text)
            if not loc:
                errors.append("AGENTS.md 里没有 HARNESS 标记块")
            elif loc == "malformed":
                errors.append("AGENTS.md 的 HARNESS 标记块不完整")
            elif sha(text[loc[0]:loc[1]]) != lock.get("block_sha"):
                warnings.append("AGENTS.md 的 HARNESS 标记块被手改过（升级时会拒绝，除非把内容移到块外）")
        claude = root / "CLAUDE.md"
        if claude.is_file() and "AGENTS.md" not in read(claude):
            warnings.append("CLAUDE.md 没有引用 AGENTS.md")
        want = block_redlines(read(agents)) if agents.is_file() else None
        for tool in config.get("entries") or []:
            rel = ENTRY_TOOLS.get(tool)
            if not rel:
                continue
            if not (root / rel).is_file():
                errors.append(f"{tool} 的入口 {rel} 不存在（重新运行 setup-harness 生成）")
            elif want is not None and block_redlines(read(root / rel)) != want:
                errors.append(f"{rel} 的红线摘要和 AGENTS.md 不一致（重新运行 setup-harness 更新，别手改标记块）")
    for k, path in (config.get("roles") or {}).items():
        if path and not (root / path.rstrip("/")).exists():
            errors.append(f"文档角色 {k} 指向的 {path} 不存在（重新建好，或用 setup-harness 改映射）")
    if (root / HDIR / "rule-ids.json").is_file():
        warnings.extend(check_overrides(root, config, rule_ids(root / HDIR)))
    md = [f for f in (root / HDIR).rglob("*.md")]
    for b in check_links(md, root):
        errors.append(f"断链：{b}")
    return {"lock": lock, "config": config, "errors": errors, "warnings": warnings, "modified": modified}


def cmd_status(a):
    root = find_root(a.root)
    s = collect_status(root)
    if s["lock"]:
        print(f"harness v{s['lock']['version']}  包：core + {', '.join(s['config']['packs']) or '（无）'}")
        print(f"安装件 {len(s['lock']['files'])} 个，其中被手改的 {len(s['modified'])} 个（与 git 是否提交无关）")
        for m in s["modified"]:
            print(f"  ~ {m}")
    for w in s["warnings"]:
        print(f"  ! {w}")
    for e in s["errors"]:
        print(f"  ✗ {e}")
    return 0


def cmd_links(a):
    """只读：扫 Markdown 相对链接，报告目标不存在的项；有死链退出 1。"""
    root = find_root(a.root)
    files = []
    if a.paths:
        for raw in a.paths:
            for part in raw.split(","):
                part = part.strip()
                if not part:
                    continue
                p = Path(part).expanduser()
                p = p if p.is_absolute() else root / p
                if not p.exists():
                    die(f"路径不存在：{part}", 2)
                if p.is_dir():
                    files.extend(sorted(x for x in p.rglob("*.md") if x.is_file()))
                elif p.is_file() and p.suffix.lower() == ".md":
                    files.append(p)
                else:
                    die(f"不是 Markdown 文件或目录：{part}", 2)
    else:
        rc, out = git(root, "ls-files", "--cached", "--others", "--exclude-standard")
        if rc == 0:
            files = [root / x for x in out.splitlines() if x.endswith(".md") and (root / x).is_file()]
        else:
            files = sorted(x for x in root.rglob("*.md") if x.is_file())
        files = [f for f in files if not (set(f.relative_to(root).parts[:-1]) & SKIP_DIRS)]
    uniq, seen = [], set()
    for f in files:
        key = str(f.resolve())
        if key not in seen:
            seen.add(key)
            uniq.append(f)
    checked, dead = scan_links(uniq, root)
    if a.json:
        print(dumps({"root": str(root), "files": len(uniq), "links": checked,
                     "dead": [{"file": rel, "target": target} for rel, target in dead],
                     "ok": not dead}))
    else:
        for rel, target in dead:
            print(f"  ✗ {rel} → {target}")
        print(("FAIL" if dead else "OK") + f"  死链 {len(dead)}，扫了 {len(uniq)} 个 Markdown、{checked} 条相对链接")
    return 1 if dead else 0


DUE_RE = re.compile(r"到期\s*[:：|]\s*\**\s*(\d{4}-\d{2}-\d{2})")
BASE_RE = re.compile(r"核对基线\s*[:：]\s*`?([0-9a-f]{7,40})`?")
PATHISH_RE = re.compile(r"`([\w./-]+/[\w.-]+\.[A-Za-z0-9]{1,5})`|\]\(([^)\s#]+)\)")
STATE_STALE_COMMITS = 30


def _role_path(root, cfg, name):
    v = (cfg.get("roles") or {}).get(name)
    return root / v if v else None


def doc_rot(root, cfg, today=None):
    """文档防腐：STATE 基线过旧、折衷/待拍板过期、坑的对策指向不存在的文件。只出警告，不改文件。"""
    import datetime as _dt
    today = today or _dt.date.today().isoformat()
    out = []
    st = _role_path(root, cfg, "state")
    if st and st.is_file():
        m = BASE_RE.search(read(st))
        if m:
            code, r = git(root, "rev-list", "--count", f"{m.group(1)}..HEAD")
            if code:
                out.append(f"{st.relative_to(root)}：核对基线 {m.group(1)} 在 git 里找不到，整页重核后更新基线")
            elif r.isdigit() and int(r) > STATE_STALE_COMMITS:
                out.append(f"{st.relative_to(root)}：核对基线之后已有 {r} 个提交，内容可能过时，整页重核后更新基线")
    for name in ("backlog", "open-questions"):
        p = _role_path(root, cfg, name)
        files = ([p] if p and p.is_file() else sorted(p.rglob("*.md")) if p and p.is_dir() else [])
        for f in files:
            text = read(f)
            if re.search(r"状态\s*[:：]\s*(已完成|已关闭|已删除|done|closed)", text, re.I):
                continue
            for d in DUE_RE.findall(text):
                if d < today:
                    out.append(f"{f.relative_to(root)}：到期 {d} 已过，要么做、要么删，不许顺延两次")
    tp = _role_path(root, cfg, "traps")
    if tp and tp.is_dir():
        for f in sorted(tp.rglob("*.md")):
            if f.name.lower() == "readme.md":
                continue
            text = read(f)
            i = text.find("怎么办")
            if i < 0:
                continue
            for a_, b_ in PATHISH_RE.findall(text[i:]):
                ref = a_ or b_
                if "://" in ref or "<" in ref:
                    continue
                cand = [root / ref, f.parent / ref]
                if not any(c.exists() for c in cand):
                    out.append(f"{f.relative_to(root)}：对策指向的 {ref} 不存在，坑可能会再踩")
    return out


def cmd_validate(a):
    root = find_root(a.root)
    s = collect_status(root)
    errors, warnings = list(s["errors"]), list(s["warnings"])
    mod = [f"安装件有本地改动：{m}（项目定制请写进项目规则并登记覆盖）" for m in s["modified"]]
    (errors if a.strict else warnings).extend(mod)
    if s["lock"] and load_paths(root) is None:
        warnings.append("缺少 .harness/paths.json（文档路径记录）：升级前先运行 "
                        f"`python3 {HERE} resolve --root {root} --from-config --write`")
    if s["config"]:
        warnings.extend(f"文档防腐：{w}" for w in doc_rot(root, s["config"]))
        for c in s["config"].get("checks") or []:
            kind, msg = check_problem(root, c)
            if kind:
                (errors if kind == "error" else warnings).append(msg)
    for w in warnings:
        print(f"  ! {w}")
    for e in errors:
        print(f"  ✗ {e}")
    print(("FAIL" if errors else "OK") + f"  错误 {len(errors)}，警告 {len(warnings)}")
    return 1 if errors else 0


def cmd_role(a):
    root = find_root(a.root)
    config = load_json(root / HDIR / "config.json")
    if not config:
        die("没有装 harness（找不到 .harness/config.json）")
    recorded = load_paths(root)
    roles = {k: e.get("path") for k, e in (recorded or {}).get("roles", {}).items()} if recorded else (config.get("roles") or {})
    if a.name not in roles:
        print(f"文档角色 {a.name} 未启用", file=sys.stderr)
        return 3
    if not roles[a.name]:
        print(f"文档角色 {a.name} 已设为不启用", file=sys.stderr)
        return 3
    print(roles[a.name])
    return 0


# ---------------------------------------------------------------- lint（源码树）
LINK_RE = re.compile(r"\]\(([^)\s]+)\)")
REFERENCES_MAX = 12  # references/ 文件数上限：要加先合并
ITERATION_MD_BUDGET = 9000  # 维护规则唯一入口的体积上限
SKILL_MD_BUDGET = 8000  # SKILL.md 每次触发都整份读，只放入口与路由
ENTRY_BUDGET = 3000   # AGENTS.md 标记块渲染后的字节上限（中文约 1000 token）
BRIEF_BUDGET = 1500   # brief 输出的字节上限，测试里卡
MAX_REDLINES = 10
TICK_RE = re.compile(r"`([^`\n]+)`")


def lint_tree(src):
    errs, warns = [], []
    reg = roles_registry(src)
    names = pack_names(src)
    for k, m in reg.items():
        if not (src / "doc-templates" / m.get("template", "?")).is_file():
            errs.append(f"doc-roles.json：角色 {k} 的模板 {m.get('template')} 不存在")
        if set(m) < {"default", "kind", "template", "title", "answer"}:
            errs.append(f"doc-roles.json：角色 {k} 缺字段")
    for f in ["AGENTS.block.md", "AGENTS.fresh.md", "CLAUDE.md"]:
        if not (src / "entry" / f).is_file():
            errs.append(f"entry/{f} 不存在")
    block = read(src / "entry" / "AGENTS.block.md") if (src / "entry" / "AGENTS.block.md").is_file() else ""
    if not (BEGIN_RE.search(block.replace("{{VERSION}}", "x")) and END_RE.search(block)):
        errs.append("entry/AGENTS.block.md 缺少 HARNESS 开始或结束标记")
    defaults = [(m["default"], m["kind"]) for m in reg.values()]

    def role_ok(path):
        return any(path == d or (d.endswith("/") and (path.startswith(d) or path == d[:-1])) for d, _ in defaults)

    scopes = {"core": src / "core", **{n: src / "packs" / n for n in names}}
    declared_any = set()
    for d in scopes.values():
        declared_any |= set((load_json(d / "pack.json", {}) or {}).get("roles", []))
    for scope, d in scopes.items():
        meta = load_json(d / "pack.json")
        rel_d = d.relative_to(src).as_posix()
        if not meta:
            errs.append(f"{rel_d}/pack.json 不存在或不是合法 JSON")
            continue
        for fld in ["title", "answer", "when", "default", "depends", "roles", "must"]:
            if fld not in meta:
                errs.append(f"{rel_d}/pack.json 缺字段 {fld}")
        if not isinstance(meta.get("default"), bool):
            errs.append(f"{rel_d}/pack.json：default 必须是 true/false")
        for dep in meta.get("depends", []):
            if dep not in names or dep == scope:
                errs.append(f"{rel_d}/pack.json：depends 里的 {dep} 不是有效的包")
        for r in meta.get("roles", []):
            if r not in reg:
                errs.append(f"{rel_d}/pack.json：roles 里的 {r} 不在 doc-roles.json")
        for mu in meta.get("must", []):
            if not ((d / mu).is_file() or (d / "rules" / mu).is_file()):
                errs.append(f"{rel_d}/pack.json：must 里的 {mu} 不存在")
        allowed = [src / "core", d] + [src / "packs" / x for x in meta.get("depends", [])]
        for f in sorted(d.rglob("*")):
            if not f.is_file():
                continue
            rel = f.relative_to(src).as_posix()
            if f.suffix == ".sh":
                r = subprocess.run(["bash", "-n", str(f)], capture_output=True, text=True)
                if r.returncode:
                    errs.append(f"{rel}：bash -n 失败 {r.stderr.strip()[:200]}")
                if not os.access(f, os.X_OK):
                    warns.append(f"{rel}：没有可执行权限")
            if f.suffix not in (".md", ".sh", ".txt", ".json"):
                continue
            text = read(f)
            for tok in DANGER_TOKENS:
                if tok in text:
                    errs.append(f"{rel}：出现旧版残留写法 {tok}")
            for dflt, role in defaults:
                variants = {dflt}
                if dflt.endswith("/"):
                    variants.add(dflt.rstrip("/"))
                if any(v in text for v in variants):
                    errs.append(f"{rel}：仍写死文档路径 {dflt}（安装时用 {{role:{role}}} 渲染）")
            for m in ROLE_TOKEN_RE.finditer(text):
                if m.group(1) not in reg:
                    errs.append(f"{rel}：占位符 {{role:{m.group(1)}}} 不在 doc-roles.json")
            for m in re.finditer(r"harness\.py role ([a-z][a-z-]*)", text):
                if m.group(1) not in reg:
                    errs.append(f"{rel}：role {m.group(1)} 不在 doc-roles.json")
            if f.suffix != ".md":
                continue
            lines = text.splitlines()
            is_rule = f.parent.name == "rules"
            if is_rule:
                if not lines or not lines[0].startswith("# "):
                    errs.append(f"{rel}：第一行必须是 `# 标题`")
                if "> 本文回答：" not in text:
                    errs.append(f"{rel}：缺少「> 本文回答：」")
                if "**判据**" not in text and "**违反的样子**" not in text:
                    errs.append(f"{rel}：至少要有「**判据**」或「**违反的样子**」")
                if len(lines) > 120:
                    errs.append(f"{rel}：{len(lines)} 行，超过 120 行")
                if " " in f.name:
                    errs.append(f"{rel}：文件名不许带空格")
            body = re.sub(r"```.*?```", "", text, flags=re.S)
            for m in LINK_RE.finditer(body):
                target = m.group(1).split("#")[0]
                if not target or re.match(r"^[a-z]+:", target):
                    continue
                t = Path(os.path.normpath(str(f.parent / target)))
                if t == Path(os.path.normpath(str(src.parent / "AGENTS.md"))) or (t.name == "AGENTS.md" and t.parent == src.parent):
                    continue
                if not exists_exact(t):
                    errs.append(f"{rel}：断链 {m.group(1)}")
                elif not any(t == x or x in t.parents for x in allowed):
                    errs.append(f"{rel}：链接越界 {m.group(1)}（只许链 core、本包、depends 里的包）")
            for m in TICK_RE.finditer(body):
                v = m.group(1).strip()
                if v.startswith(("docs/", ".scratch")) or v in ("STATE.md", "GLOSSARY.md"):
                    if not role_ok(v):
                        errs.append(f"{rel}：路径 `{v}` 不在文档角色登记表里")
                    else:
                        for k, rm in reg.items():
                            dd = rm["default"]
                            if (v == dd or (dd.endswith("/") and v.startswith(dd))) and k not in declared_any:
                                warns.append(f"{rel}：用到文档角色 {k}（`{dd}`），但没有任何包声明它，安装后永远是未启用")
                if v.startswith(HDIR + "/") and "<" not in v and " " not in v:
                    inner = v[len(HDIR) + 1:]
                    if inner not in ("README.md", "harness.py", "config.json", "lock.json") and not (src / inner.rstrip("/")).exists():
                        errs.append(f"{rel}：引用的 `{v}` 在源码树里不存在")
    # 文档模板同样不能写死默认路径；安装时按 paths.json 渲染
    for f in sorted((src / "doc-templates").glob("*.md")):
        rel = f.relative_to(src).as_posix()
        text = read(f)
        for dflt, role in defaults:
            variants = {dflt} | ({dflt.rstrip("/")} if dflt.endswith("/") else set())
            if any(v in text for v in variants):
                errs.append(f"{rel}：仍写死文档路径 {dflt}（安装时用 {{role:{role}}} 渲染）")
        for m in ROLE_TOKEN_RE.finditer(text):
            if m.group(1) not in reg:
                errs.append(f"{rel}：占位符 {{role:{m.group(1)}}} 不在 doc-roles.json")
    # 平台标签：值合法；不带标签（所有平台都装）的文件不许链到带标签的文件，否则在别的平台上是断链
    tagged = {}
    for f in src.rglob("*.md"):
        tg = file_platforms(read(f))
        if tg is not None:
            tagged[Path(os.path.normpath(str(f)))] = tg
            bad = sorted(tg - set(PLATFORMS))
            if bad or not tg:
                errs.append(f"{f.relative_to(src).as_posix()}：适用平台写了不认识的值 {'、'.join(bad) or '（空）'}（可选 {'、'.join(PLATFORMS)}）")
    for f in src.rglob("*.md"):
        own = tagged.get(Path(os.path.normpath(str(f))))
        body = re.sub(r"```.*?```", "", read(f), flags=re.S)
        for m in LINK_RE.finditer(body):
            t = Path(os.path.normpath(str(f.parent / m.group(1).split("#")[0])))
            if t in tagged and (own is None or not own <= tagged[t]):
                errs.append(f"{f.relative_to(src).as_posix()}：链到只对 {'、'.join(sorted(tagged[t]))} 装的 {m.group(1)}，别的平台上会断链")
    for scope, d in scopes.items():
        for mu in (load_json(d / "pack.json", {}) or {}).get("must", []):
            mf = d / mu if (d / mu).is_file() else d / "rules" / mu
            if mf.is_file() and file_platforms(read(mf)) is not None:
                errs.append(f"{scope}/pack.json：must 里的 {mu} 带适用平台标签，不能当必读")
    # 常驻注入预算：AGENTS.md 标记块每次会话都在上下文里
    if (src / "entry" / "AGENTS.block.md").is_file() and (src / "core" / "redlines.md").is_file():
        saved = globals()["SRC"]
        try:
            globals()["SRC"] = src
            # 按各角色的提议路径渲染（典型安装的体积）；未启用角色的「本仓未启用」提示比路径长，不拿它量
            typical = {k: v.get("default") for k, v in roles_registry().items()}
            size = len(render_block("0.0.0", typical).encode("utf-8"))
        finally:
            globals()["SRC"] = saved
        if size > ENTRY_BUDGET:
            errs.append(f"entry/AGENTS.block.md 渲染后 {size} 字节，超过常驻预算 {ENTRY_BUDGET}；把细节移进按需读的规则")
        n_red = len(redline_items(read(src / "core" / "redlines.md")))
        if n_red > MAX_REDLINES:
            errs.append(f"core/redlines.md 有 {n_red} 条红线，超过 {MAX_REDLINES} 条；红线只收「违反了就废」的")
    # 依赖成环
    for n in names:
        seen, stack = set(), [n]
        while stack:
            x = stack.pop()
            for dep in (load_json(src / "packs" / x / "pack.json", {}) or {}).get("depends", []):
                if dep == n:
                    errs.append(f"packs/{n}：depends 成环")
                    stack = []
                    break
                if dep not in seen:
                    seen.add(dep)
                    stack.append(dep)
    return errs, sorted(set(warns))


def lint_caps(src):
    errs, warns = [], []
    p = src / "capabilities.json"
    if not p.is_file():
        return errs, warns
    data = load_json(p)
    if not isinstance(data, dict) or not isinstance(data.get("capabilities"), dict):
        return [f"capabilities.json：格式不对"], warns
    table = read(src / "core" / "rules" / "能力映射.md") if (src / "core/rules/能力映射.md").is_file() else ""
    for cap, m in data["capabilities"].items():
        for key in ("fallback", "core_fallback"):
            v = m.get(key)
            if v and not (src / v).is_file():
                errs.append(f"capabilities.json：{cap}.{key} 指向不存在的 {v}")
        fb = m.get("fallback", "")
        if fb.startswith("packs/") and not m.get("core_fallback"):
            errs.append(f"capabilities.json：{cap} 的兜底在包里，必须再给 core_fallback（没装那个包时用）")
        if f"| {cap} |" not in table:
            errs.append(f"capabilities.json：能力「{cap}」没有列进 core/rules/能力映射.md 的表")
        for c in m.get("candidates", []):
            if not c.get("skill") or c.get("trust") not in ("vetted", "seed", "community"):
                errs.append(f"capabilities.json：{cap} 的候选缺 skill 或 trust 不合法")
            elif c.get("pack") not in (data.get("sources") or {}):
                errs.append(f"capabilities.json：{cap} 的候选 {c.get('skill')} 没有 pack，或 pack 不在 sources 里登记（只推荐别人装得到的公开来源，本机自有的 skill 不进注册表）")
        if not m.get("keywords"):
            warns.append(f"capabilities.json：{cap} 没有 keywords，缺口时无法提示本机可能相关的 skill")
    for pk, src in (data.get("sources") or {}).items():
        init = src.get("init") or {}
        if not init:
            continue
        if "done_when" in init:
            errs.append(f"capabilities.json：sources.{pk}.init 不能用写死的 done_when；改成 artifacts 符号键，安装时由 paths.json 解析")
        for art in init.get("artifacts") or []:
            if not art.get("key") or art.get("kind") not in ("file", "dir"):
                errs.append(f"capabilities.json：sources.{pk}.init.artifacts 每项要有 key 和 kind(file/dir)")
            fixed = art.get("fixed_path")
            if fixed and (fixed.startswith(("/", "~")) or ".." in Path(fixed).parts):
                errs.append(f"capabilities.json：sources.{pk}.init.artifacts.{art.get('key')}.fixed_path 必须是仓库相对路径")
    return errs, warns


def cmd_lint(a):
    need_skill()
    src = Path(a.src).resolve() if a.src else SRC
    errs, warns = lint_tree(src)
    for fn in (lint_caps, lint_rule_ids, lint_situations):
        e2, w2 = fn(src)
        errs += e2
        warns += w2
    if not a.quiet:
        for w in warns:
            print(f"  ! {w}")
    for e in errs:
        print(f"  ✗ {e}")
    print(("FAIL" if errs else "OK") + f"  错误 {len(errs)}，警告 {len(warns)}")
    return 1 if errs else 0


# ---------------------------------------------------------------- absorb
def bump(v, part):
    x = [int(i) for i in v.split(".")]
    if part == "major":
        x = [x[0] + 1, 0, 0]
    elif part == "minor":
        x = [x[0], x[1] + 1, 0]
    else:
        x = [x[0], x[1], x[2] + 1]
    return ".".join(map(str, x))


def cmd_absorb(a):
    need_skill()
    draft = Path(a.draft_dir).resolve()
    if not draft.is_dir():
        die(f"草稿目录不存在：{draft}")
    dest = SRC / "core" if a.pack == "core" else SRC / "packs" / a.pack
    if not (dest / "pack.json").is_file():
        die(f"包 {a.pack} 不存在；新包请先按 references/rule-authoring.md 建好 pack.json")
    files = [f for f in sorted(draft.rglob("*")) if f.is_file() and f.name != ".DS_Store"]
    if not files:
        die("草稿目录是空的")
    if not a.scenario:
        die("吸收规则要附一个能证明它有用的 B- 行为场景（--scenario B-xxx-NN：压力或做过头的场景）；没有就先在 spec/agent-behavior.md 补一个", 1)
    beh = SKILL_ROOT / "spec" / "agent-behavior.md"
    known = set(re.findall(r"^\| (B-[\w-]+) \|", read(beh), re.M)) if beh.is_file() else set()
    bad = [x for x in a.scenario if x not in known]
    if bad:
        die(f"行为场景不存在：{'、'.join(bad)}（在 spec/agent-behavior.md 里找不到）", 1)
    moves = []
    for f in files:
        rel = f.relative_to(draft)
        sub = rel.parts[0] if len(rel.parts) > 1 and rel.parts[0] in ("rules", "templates", "scripts") else None
        if sub is None:
            sub = "scripts" if f.suffix == ".sh" else "rules" if f.suffix == ".md" else "templates"
            rel = Path(sub) / rel.name
        t = dest / rel
        if t.exists() and not a.replace:
            die(f"{t.relative_to(SKILL_ROOT)} 已存在；确认要替换就加 --replace")
        moves.append((f, t))
    backup = {t: (t.read_bytes() if t.exists() else None) for _, t in moves}
    ids_file = SRC / "rule-ids.json"
    backup[ids_file] = ids_file.read_bytes() if ids_file.exists() else None
    for f, t in moves:
        t.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(f, t)
    new_ids = assign_rule_ids(SRC, [t.relative_to(SRC).as_posix() for _, t in moves
                                    if t.suffix == ".md" and t.parent.name == "rules"])
    errs = lint_tree(SRC)[0] + lint_rule_ids(SRC)[0] + lint_situations(SRC)[0]
    if errs:
        for t, data in backup.items():
            if data is None:
                t.unlink()
            else:
                t.write_bytes(data)
        for e in errs:
            print(f"  ✗ {e}")
        die("吸收后 lint 不过，已撤回；按上面的错误改草稿再试", 1)
    old = skill_version()
    new = bump(old, a.bump)
    (SKILL_ROOT / "VERSION").write_text(new + "\n", encoding="utf-8")
    cl = SKILL_ROOT / "CHANGELOG.md"
    names = "、".join(t.relative_to(SRC).as_posix() + (f"（{new_ids[t.relative_to(SRC).as_posix()]}）" if t.relative_to(SRC).as_posix() in new_ids else "") for _, t in moves)
    head = read(cl) if cl.is_file() else "# Changelog\n"
    lines = head.split("\n", 1)
    entry = f"\n## v{new}（{_dt.date.today().isoformat()}）\n\n- absorb 进 {a.pack}：{names}" + (f"。{a.note}" if a.note else "") + "\n"
    cl.write_text(lines[0] + "\n" + entry + (lines[1] if len(lines) > 1 else ""), encoding="utf-8")
    print(f"已吸收 {len(moves)} 个文件进 {a.pack}；版本 {old} → {new}。目标仓重新运行 setup-harness 即可升级。")
    if a.pack == "core":
        print("  ! 改了 core：发布前按 references/iteration-standard.md 复跑遵守度评测，preflight 会因规则指纹变化拦住")
    for rel, rid in new_ids.items():
        print(f"  新编号 {rid}  {rel}")
    return 0


# ---------------------------------------------------------------- preflight：skill 自己发版前的门
def rules_fingerprint(src=None):
    """遵守度评测基线对应的规则指纹：红线表、入口块、core 规则正文。变了就要复跑评测。"""
    src = src or SRC
    parts = ["\n".join(f"{n}|{t}" for n, t in redline_items(read(src / "core" / "redlines.md"))),
             read(src / "entry" / "AGENTS.block.md")]
    parts += [f.name + "\n" + read(f) for f in sorted((src / "core" / "rules").glob("*.md"))]
    return sha("\n\0".join(parts))[:16]


def cmd_preflight(a):
    need_skill()
    bad, warn = [], []
    r = subprocess.run([sys.executable, str(HERE), "lint", "--quiet"], capture_output=True, text=True)
    print(r.stdout.strip().splitlines()[-1] if r.stdout.strip() else "lint 没有输出")
    if r.returncode:
        bad.append("lint 不过：" + " / ".join(l.strip() for l in r.stdout.splitlines() if "✗" in l)[:400])
    if not a.skip_tests:
        import tempfile
        with tempfile.TemporaryDirectory() as td:
            env = dict(os.environ, HARNESS_REGISTRY=str(Path(td) / "reg.json"), HARNESS_HARVEST_STATE=str(Path(td) / "hv.json"))
            if a.allow_stale_evals:
                env["HARNESS_ALLOW_STALE_EVALS"] = a.allow_stale_evals
            t = subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", "tests"], cwd=SKILL_ROOT,
                               capture_output=True, text=True, env=env)
        tail = (t.stderr.strip().splitlines() or ["?"])
        print("测试：" + " ".join(tail[-3:]))
        if t.returncode:
            bad.append("单元测试不过")
        for d in SKILL_ROOT.rglob("__pycache__"):
            shutil.rmtree(d, ignore_errors=True)
    ver = skill_version()
    m = re.search(r"^## v(\d+\.\d+\.\d+)", read(SKILL_ROOT / "CHANGELOG.md"), re.M)
    if not m or m.group(1) != ver:
        bad.append(f"CHANGELOG 最上面一条是 v{m.group(1) if m else '?'}，VERSION 是 {ver}：发版要同时写 CHANGELOG")
    refs = sorted((SKILL_ROOT / "references").glob("*.md"))
    sk_text = read(SKILL_ROOT / "SKILL.md")
    if len(refs) > REFERENCES_MAX:
        bad.append(f"references/ 有 {len(refs)} 个文件，超过 {REFERENCES_MAX}：先合并再加，不调高上限")
    bad += [f"references/{f.name} 没在 SKILL.md 里点名：每份细则都要有入口" for f in refs if f.stem not in sk_text]
    itn = len((SKILL_ROOT / "references" / "iteration-standard.md").read_bytes())
    if itn > ITERATION_MD_BUDGET:
        bad.append(f"iteration-standard.md {itn} 字节，超过 {ITERATION_MD_BUDGET}：维护规则只此一份，先删减合并")
    try:
        srcs = json.loads(read(SKILL_ROOT / "harness" / "capabilities.json")).get("sources", {})
        today = _dt.date.today()
        for k, v in srcs.items():
            try:
                age = (today - _dt.date.fromisoformat(v.get("verified_at", ""))).days
            except ValueError:
                bad.append(f"来源包 {k} 缺 verified_at")
                continue
            if age > 90:
                warn.append(f"来源包 {k} 已 {age} 天没对照上游核对（verified_at {v['verified_at']}）：按「来源包保鲜」重读")
    except (ValueError, OSError):
        pass
    small = [k for k, g in ((load_json(SKILL_ROOT / "evals" / "compliance" / "baseline.json") or {}).get("results") or {}).items()
             for var, (ok, n) in g.items() if n < 3]
    if small:
        warn.append(f"评测基线里 {len(small)} 格样本不足 3 次：复跑时 --runs 3")
    sk = len((SKILL_ROOT / "SKILL.md").read_bytes())
    if sk > SKILL_MD_BUDGET:
        bad.append(f"SKILL.md {sk} 字节，超过入口预算 {SKILL_MD_BUDGET}：每次触发都读它，细节移进 references/，加一条规则先找一条能删或合并的")
    bl = load_json(SKILL_ROOT / "evals" / "compliance" / "baseline.json")
    fp = rules_fingerprint()
    if not bl:
        bad.append("缺遵守度评测基线 evals/compliance/baseline.json")
    elif bl.get("rules_fingerprint") != fp:
        msg = (f"红线、入口块或 core 规则在基线（v{bl.get('skill_version')}）之后改过：按迭代标准复跑相关场景，"
               f"`run.py --compare` 不退步后 `--save-baseline` 更新基线")
        (warn if a.allow_stale_evals else bad).append(msg + (f"（本次放行：{a.allow_stale_evals}）" if a.allow_stale_evals else ""))
    tr = build_trace(SKILL_ROOT, SKILL_ROOT / "spec", self_mode=True)
    print(f"追溯：场景 {tr['scenarios']}，待验证 {len(tr['unverified'])}，计划中 {len(tr['planned'])}，"
          f"错误 {len(tr['errors'])}，警告 {len(tr['warnings'])}")
    if not tr["scenarios"]:
        bad.append("spec/ 里没有场景")
    bad += [f"追溯：{e}" for e in tr["errors"][:8]]
    warn += [f"追溯：{w}" for w in tr["warnings"][:8]]
    drift = spec_drift(changed_paths(SKILL_ROOT))
    if drift:
        (warn if a.allow_no_spec else bad).append(drift + (f"（本次放行：{a.allow_no_spec}）" if a.allow_no_spec else ""))
    for w in warn:
        print(f"  ! {w}")
    for b in bad:
        print(f"  ✗ {b}")
    print(("FAIL" if bad else "OK") + f"  v{ver}  规则指纹 {fp}")
    return 1 if bad else 0


# ---------------------------------------------------------------- trace：规格 ↔ 测试
SCN_RE = re.compile(r"(?<![\w-])([A-Z]{1,3}-[a-z0-9]+(?:-[a-z0-9]+)*-\d{2,3})(?![\w-])")
SCN_FULL = re.compile(r"^[A-Z]{1,3}-[a-z0-9]+(?:-[a-z0-9]+)*-\d{2,3}$")
PLANNED = ("v2", "计划", "planned", "todo", "未实现")
UNVERIFIED = ("待验证", "unverified")
TEST_DIRS = {"tests", "test", "__tests__", "spec", "e2e", "features", "evals", "integration_test", "androidTest"}
TEST_NAME_RE = re.compile(r"(^test_.+|_test\.\w+$|\.test\.\w+$|\.spec\.\w+$|Tests?\.\w+$|\.feature$)")
TRACE_SKIP = {".git", HDIR, ".scratch", "node_modules", "vendor", "dist", "build", ".venv", "venv", "__pycache__"}
CODE_EXT = {".py", ".js", ".ts", ".tsx", ".jsx", ".go", ".rs", ".java", ".kt", ".rb", ".swift", ".cs", ".php", ".scala",
            ".c", ".cc", ".cpp", ".h", ".m", ".dart", ".vue", ".svelte", ".sh"}


def is_test_path(rel):
    parts = rel.split("/")
    return any(p in TEST_DIRS for p in parts[:-1]) or bool(TEST_NAME_RE.search(parts[-1]))


def parse_specs(spec_dir):
    """规格文件里的场景：Markdown 表第一列是编号的行；.feature 里的 @编号 标签（特性文件本身可执行，算已覆盖）。"""
    out = []
    for f in sorted(spec_dir.rglob("*")):
        if not f.is_file() or f.suffix not in (".md", ".feature"):
            continue
        rel = f.relative_to(spec_dir).as_posix()
        text = f.read_text(encoding="utf-8", errors="ignore")
        if f.suffix == ".feature":
            for m in re.finditer(r"@([A-Z]{1,3}-[a-z0-9]+(?:-[a-z0-9]+)*-\d{2,3})\b", text):
                out.append({"id": m.group(1), "file": rel, "status": "现行", "manual": False, "feature": True})
            continue
        header = []
        for line in text.splitlines():
            s = line.strip()
            if not s.startswith("|"):
                header = []
                continue
            cells = [c.strip() for c in s.strip("|").split("|")]
            if all(re.fullmatch(r":?-{2,}:?", c) for c in cells if c):
                continue
            if not SCN_FULL.match(cells[0]):
                header = cells if not header else header
                continue
            st = next((cells[i] for i, h in enumerate(header) if i < len(cells) and h.lower() in ("状态", "status")), "")
            out.append({"id": cells[0], "file": rel, "status": st or "现行",
                        "manual": any(c.startswith(("手工", "manual")) for c in cells[1:]), "feature": False})
    return out


def trace_paths(root):
    rc, out = git(root, "ls-files", "--cached", "--others", "--exclude-standard")
    if rc == 0:
        return [p for p in out.splitlines() if p]
    return [p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file()]


def untagged_tests(root):
    """skill 自身：每个 def test_ 前面紧挨着要有 `# spec: 编号`；每个评测场景 JSON 要有 spec 字段。"""
    bad = []
    for f in sorted((root / "tests").glob("*.py")):
        lines = f.read_text(encoding="utf-8").splitlines()
        cls = ""
        for i, line in enumerate(lines):
            m = re.match(r"class (\w+)\(", line)
            if m:
                cls = m.group(1)
            m = re.match(r"\s+def (test_\w+)", line)
            if not m:
                continue
            j, tagged = i - 1, False
            while j >= 0 and lines[j].strip().startswith(("#", "@")):
                tagged = tagged or bool(re.match(r"#\s*spec:", lines[j].strip()) and SCN_RE.search(lines[j]))
                j -= 1
            if not tagged:
                bad.append(f"{f.name}:{i + 1} {cls}.{m.group(1)}")
    for f in sorted((root / "evals" / "compliance" / "scenarios").glob("*.json")):
        if not (load_json(f) or {}).get("spec"):
            bad.append(f"evals/compliance/scenarios/{f.name}（缺 spec 字段）")
    return bad


def build_trace(root, spec_dir, self_mode=False, changed=None, sources=None):
    scns = parse_specs(spec_dir) if spec_dir and spec_dir.is_dir() else []
    extra, unnumbered = adapter_scenarios(root, sources) if sources else ([], [])
    have = {(x["id"], x["file"]) for x in scns}
    spec_rel0 = spec_dir.relative_to(root).as_posix() + "/" if spec_dir and spec_dir.is_dir() else None
    scns += [x for x in extra if not (spec_rel0 and (x["file"] + "/").startswith(spec_rel0)
                                      and (x["id"], x["file"][len(spec_rel0):]) in have)]
    spec_rel = spec_dir.relative_to(root).as_posix() if spec_dir and spec_dir.is_dir() else None
    paths = trace_paths(root)
    if self_mode:
        tests = [p for p in paths if (p.startswith("tests/") and p.endswith(".py"))
                 or (p.startswith("evals/compliance/scenarios/") and p.endswith(".json"))]
    else:
        tests = [p for p in paths if not (spec_rel and (p + "/").startswith(spec_rel + "/"))
                 and not set(p.split("/")[:-1]) & TRACE_SKIP and is_test_path(p)]
    refs = {}
    for p in tests:
        f = root / p
        try:
            if f.stat().st_size > 1_000_000:
                continue
            text = f.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        for sid in set(SCN_RE.findall(text)):
            refs.setdefault(sid, []).append(p)
    ids = [s["id"] for s in scns]
    known = set(ids)
    rep = {"specs": spec_rel, "scenarios": len(scns), "tests_scanned": len(tests),
           "dups": sorted({i for i in ids if ids.count(i) > 1}), "missing": [], "manual": [], "planned": [],
           "planned_done": [], "unverified": [], "orphans": [], "untagged": untagged_tests(root) if self_mode else [], "map": {}}
    for s in scns:
        r = refs.get(s["id"], [])
        rep["map"][s["id"]] = r
        planned = s["status"].lower().startswith(PLANNED)
        if s["feature"]:
            continue
        if planned or s["status"].lower().startswith(UNVERIFIED):
            key = "planned" if planned else "unverified"
            (rep["planned_done"] if r else rep[key]).append(s["id"])
        elif not r:
            (rep["manual"] if s["manual"] else rep["missing"]).append(s["id"])
    # 测试里出现、规格里没有的编号：只认规格用过的前缀，免得把别的编号（票号、规则号）当孤儿
    prefixes = {i.split("-")[0] for i in known}
    rep["orphans"] = sorted(f"{i}（{', '.join(sorted(set(v))[:3])}）" for i, v in refs.items()
                            if i not in known and i.split("-")[0] in prefixes)
    if changed is not None:
        ch_tests = [p for p in changed if p in tests]
        ch_code = [p for p in changed if Path(p).suffix in CODE_EXT and p not in tests and not p.startswith(HDIR + "/")]
        rep["changed"] = {"tests": ch_tests, "code": ch_code,
                          "scenarios": sorted({i for p in ch_tests for i, v in refs.items() if p in v})}
    rep["errors"] = ([f"重复编号：{i}" for i in rep["dups"]] + [f"有场景没测试：{i}" for i in rep["missing"]]
                     + [f"测试引用了不存在的场景：{i}" for i in rep["orphans"]]
                     + [f"测试没写场景编号：{i}" for i in rep["untagged"]])
    rep["warnings"] = [f"已有测试，状态还标着计划或待验证：{i}" for i in rep["planned_done"]]
    rep["unnumbered"] = unnumbered
    if unnumbered:
        rep["warnings"].append(f"已有体系里 {len(unnumbered)} 个场景没编号（追溯不到）：建议把编号写进标题，如 "
                               f"「Scenario: J-xxx-01 …」。例：" + "；".join(unnumbered[:3]))
    if changed is not None and rep["changed"]["code"] and not rep["changed"]["tests"]:
        rep["warnings"].append("改了代码却没动任何测试：" + "、".join(rep["changed"]["code"][:5]))
    return rep


def changed_paths(root):
    rc1, a = git(root, "diff", "--name-only", "--relative", "HEAD")
    rc2, b = git(root, "ls-files", "--others", "--exclude-standard")
    if rc1 and rc2:
        return None
    return sorted({p for p in (a + "\n" + b).splitlines() if p})


def spec_drift(changed):
    """skill 自身：改了引擎或规则，却没动规格、测试、评测 → 返回原因；没问题返回 None。"""
    if not changed:
        return None
    beh = [p for p in changed if p.startswith(("engine/", "harness/"))]
    sp = [p for p in changed if p.startswith(("spec/", "tests/", "evals/"))]
    if beh and not sp:
        return "改了 " + "、".join(beh[:4]) + " 却没动 spec/、tests/、evals/：先改规格和测试，再改行为"
    return None


def cmd_trace(a):
    if a.self:
        need_skill()
        root, spec_dir = SKILL_ROOT, SKILL_ROOT / "spec"
    else:
        root = find_root(a.root)
        cfg = load_json(root / HDIR / "config.json") or {}
        role = (cfg.get("roles") or {}).get("specs")
        spec_dir = root / (a.specs or role or "docs/specs")
    srcs = None if a.self else (load_json(root / HDIR / "config.json") or {}).get("trace_sources")
    rep = build_trace(root, spec_dir, self_mode=a.self, changed=changed_paths(root) if a.changed else None, sources=srcs)
    if a.json:
        print(dumps(rep), end="")
    elif not rep["scenarios"]:
        print((f"规格里没有带编号的场景（{spec_dir}）" if spec_dir and spec_dir.is_dir() else f"没有规格（{spec_dir}）")
              + "：没有可追溯的场景。规格写法见 harness 的「规格是真源」说明")
        for w in rep["warnings"]:
            print(f"  ! {w}")
    else:
        print(f"规格 {rep['specs']}：场景 {rep['scenarios']} 个；扫了 {rep['tests_scanned']} 个测试文件")
        done = rep["scenarios"] - len(rep["missing"]) - len(rep["manual"]) - len(rep["planned"]) - len(rep["unverified"])
        print(f"  已覆盖 {done}，手工 {len(rep['manual'])}，待验证 {len(rep['unverified'])}，计划中 {len(rep['planned'])}")
        if a.map:
            for i, v in rep["map"].items():
                print(f"  {i} ← {', '.join(v) if v else '—'}")
        if rep.get("changed"):
            c = rep["changed"]
            print(f"  本次改动：测试 {len(c['tests'])} 个，涉及场景 {', '.join(c['scenarios']) or '无'}；代码 {len(c['code'])} 个")
        for w in rep["warnings"]:
            print(f"  ! {w}")
        for e in rep["errors"]:
            print(f"  ✗ {e}")
        print("FAIL" if rep["errors"] else "OK")
    if not rep["scenarios"] and a.self:
        return 1
    return 1 if rep["errors"] else 0


# ---------------------------------------------------------------- main
def main(argv=None):
    ap = argparse.ArgumentParser(prog="harness.py", description="setup-harness 引擎")
    sp = ap.add_subparsers(dest="cmd", required=True)
    x = sp.add_parser("detect", help="只读：报告仓库画像与建议的包")
    x.add_argument("--root")
    x = sp.add_parser("resolve", help="装前解析并记录文档角色与第三方产物路径（默认只读；--write 才写 paths.json）")
    x.add_argument("--root")
    x.add_argument("--harness-dir", help="安装目录相对仓根的路径；默认 .harness，也可放在本地私有目录里（如 .personal/harness）")
    x.add_argument("--packs", help="按哪些包的角色需要解析；省略=现有 config 的包或默认包")
    x.add_argument("--role", action="append", help="文档角色：名字=路径 或 名字=none，可多次")
    x.add_argument("--path", action="append", help="第三方产物符号键：名字=路径，可多次")
    x.add_argument("--accept-proposals", action="store_true", help="接受基于 doc-roles.json 候选池生成的提议（无清单仓必须显式接受）")
    x.add_argument("--from-config", action="store_true", help="把已有 .harness/config.json 的角色映射作为来源（旧安装迁移）")
    x.add_argument("--write", action="store_true", help="把解析结果写到 .harness/paths.json")
    x.add_argument("--json", action="store_true")
    x = sp.add_parser("plan", help="生成安装 / 升级计划（不写盘）")
    x.add_argument("--root")
    x.add_argument("--harness-dir", help="安装目录相对仓根的路径；默认 .harness，也可放在本地私有目录里（如 .personal/harness）")
    x.add_argument("--packs", help="逗号分隔的包名；auto=按画像；+x,-y=在现有选择上增减（以 - 开头时写成 --packs=-y）；省略=保持现状或按画像")
    x.add_argument("--role", action="append", help="文档角色映射：名字=路径 或 名字=none，可多次")
    x.add_argument("--path", action="append", help="第三方产物符号键映射：issue-tracker=路径，可多次（会写进计划里的 paths.json）")
    x.add_argument("--cap", action="append", help="能力用哪个 skill：能力=skill名 / 能力=none（用内置兜底）/ 能力=（清除），可多次")
    x.add_argument("--overwrite-local", action="store_true", help="覆盖本地改过的安装件与标记块")
    x.add_argument("--platforms", help="界面平台：web,desktop,mobile 的组合；auto=按画像；none=无界面；+x,-y 增减；省略=保持现状或按画像")
    x.add_argument("--guard", choices=["ask", "deny", "off"], help="红线守卫钩子命中时：问用户（默认）/ 直接拒绝 / 关闭")
    x.add_argument("--guard-allow", help=f"守卫放行的话题（项目覆盖登记过的）：{','.join(GUARD_TOPICS)} 的组合；+x,-y 增减；none=清空")
    x.add_argument("--survey", help="填好的装前调查文件（survey 生成）；仓里已有规则文件时首次安装必须给")
    x.add_argument("--kinds", help=f"仓库类型（多选）：{','.join(KINDS)}；省略=survey、现状或画像")
    x.add_argument("--stages", help=f"切入阶段（安装时选）：{','.join(STAGE_NAMES)} 的组合；all；none；+x,-y 增减；省略=保持现状（没选过就不裁剪）")
    x.add_argument("--suggest", action="append", help="缺 skill 时 agent 只读查到的候选：能力=名称|出处|可信度(vetted/seed/community)|适配理由；只记录，不安装")
    x.add_argument("--pack-choice", action="append", help="推荐来源包的去留：来源=install|skip（来源 matt/intent/impeccable/open-pencil/addy，或 all）；首次安装必须全部选完，选 install 的要已装好才放行")
    x.add_argument("--suggest-decline", action="append", help="用户拒绝某条候选：能力=名称；之后不再重提")
    x.add_argument("--entries", help=f"其他工具的入口文件（只放指向 AGENTS.md 的引用和红线摘要）：{','.join(ENTRY_TOOLS)}；+x,-y 增减；none=清空")
    x.add_argument("--entry", choices=list(ENTRY_MODES),
                   help="入口放哪：local=不写跟踪文件，只写 <安装目录>/ENTRY.md 与两个 *.local.md（新装默认）；"
                        "repo=写根 AGENTS.md 标记块（随仓库提交，团队共享）；省略=沿用记录，没有记录时 local")
    x.add_argument("--adapters", help="由哪些已有体系承接：名字列表；+x,-y 增减；none=都不")
    x.add_argument("--checks", help="检查清单：名字列表；+名字[:fast|full],-名字 增减或改档；none=不跑检查")
    x.add_argument("--wire", help="把 gate --fast 接进哪些已有钩子管理器：husky,lefthook,pre-commit,githooks 或 all / none（写你的钩子配置，要你同意）")
    x.add_argument("--reject", action="append", metavar="编号:原因", help="安装时不要的规则或红线（R1…），记成覆盖登记；-编号 撤销；可多次")
    x.add_argument("--accept-new", metavar="all|编号,…", help="升级时采用新版本带来的新规则、红线、检查；不给就只保留原选择")
    x.add_argument("--out", help="计划写到文件，并打印摘要")
    x = sp.add_parser("survey", help="装前调查：已有规则文件逐段待归类、疑似冲突待裁定、门禁候选（只读，写骨架）")
    x.add_argument("--root")
    x.add_argument("--out", required=True)
    x = sp.add_parser("adopt", help="接管进度：装完还要人和 agent 一起做的事（目标仓可用）")
    x.add_argument("--root")
    x.add_argument("--done", action="append", metavar="项")
    x.add_argument("--skip", action="append", metavar="项")
    x.add_argument("--note")
    x.add_argument("--json", action="store_true")
    x = sp.add_parser("apply", help="执行计划")
    x.add_argument("--plan", required=True)
    x = sp.add_parser("status", help="安装状态与本地改动")
    x.add_argument("--root")
    x = sp.add_parser("validate", help="自检；本地改动默认只是警告")
    x.add_argument("--root")
    x.add_argument("--strict", action="store_true")
    x = sp.add_parser("links", help="只读：扫 Markdown 相对链接，死链退出 1")
    x.add_argument("--root")
    x.add_argument("--paths", action="append", help="只查这些文件或目录（可多次，可逗号分隔；相对仓根）")
    x.add_argument("--json", action="store_true")
    x = sp.add_parser("uninstall", help="生成卸载计划（再用 apply 执行）")
    x.add_argument("--root")
    x.add_argument("--harness-dir", help="安装目录相对仓根的路径；默认按脚本位置或 .harness")
    x.add_argument("--out")
    x = sp.add_parser("role", help="打印文档角色在本仓的实际路径")
    x.add_argument("name")
    x.add_argument("--root")
    x = sp.add_parser("lint", help="检查 harness 源码树")
    x.add_argument("--src")
    x.add_argument("--quiet", action="store_true", help="不打印警告")
    x = sp.add_parser("absorb", help="把草稿规则吸收进 harness 源码")
    x.add_argument("--draft-dir", required=True)
    x.add_argument("--pack", required=True)
    x.add_argument("--bump", choices=["patch", "minor", "major"], default="minor")
    x.add_argument("--replace", action="store_true")
    x.add_argument("--note", default="")
    x.add_argument("--scenario", action="append", default=[], help="证明这条规则有用的 B- 行为场景编号（可多次；必填）")
    x = sp.add_parser("caps", help="本机能力映射：每项能力用哪个 skill、缺口与推荐；第三方装前/装后核对")
    x.add_argument("--root")
    x.add_argument("--json", action="store_true")
    g = x.add_mutually_exclusive_group()
    g.add_argument("--snapshot", action="store_true", help="记录仓库文件清单与哈希到 .harness/third-party-snapshot.json")
    g.add_argument("--policy-diff", action="store_true", help="对比快照，列出政策外新增/修改文件（含 .claude/、.scratch/）")
    x = sp.add_parser("next", help="按主链与需求工作区，告诉你当前在哪段、下一步做什么")
    x.add_argument("--root")
    x.add_argument("--work", help="需求工作区名字片段（多个进行中时用）")
    x.add_argument("--json", action="store_true")
    x = sp.add_parser("harvest", help="从登记的各仓收集可回流的经验（只读；skill 侧）")
    x.add_argument("--repo", action="append", help="只扫这些仓（默认扫安装登记里的全部）")
    x.add_argument("--roles", help=f"逗号分隔的角色，默认 {','.join(HARVEST_ROLES)}")
    x.add_argument("--threshold", type=float, default=0.25, help="词面相似阈值（0~1）")
    x.add_argument("--min-repos", type=int, default=2, help="几个仓都出现才算可吸收")
    x.add_argument("--all", action="store_true", help="包括已看过且没变的条目")
    x.add_argument("--json", action="store_true")
    x.add_argument("--out", help="报告写到这个 Markdown 文件")
    x.add_argument("--mark-seen", action="store_true", help="把本次扫到的条目登记为看过")
    x = sp.add_parser("brief", help="会话开头注入用的短摘要（红线 + 主链当前段）；没装时什么都不打印")
    x.add_argument("--root")
    x.add_argument("--hook", action="store_true", help="从 stdin 读 SessionStart 钩子输入；新会话时记下已有改动供 guard 用")
    x = sp.add_parser("guard", help="PreToolUse 钩子：命令碰红线 2 时让 Claude Code 拦下或问用户（读 stdin）")
    x.add_argument("--root")
    x.add_argument("--mode", choices=["ask", "deny", "off"], help="覆盖 config 里的 guard 设置")
    x = sp.add_parser("stop", help="Stop 钩子：收尾缺确定性动作（止血没登记 backlog、只审没列缺口、P0 没变异验收）时拦一次（读 stdin）")
    x.add_argument("--root")
    x = sp.add_parser("preflight", help="skill 发版前的门：lint、测试、CHANGELOG、评测基线（skill 侧）")
    x.add_argument("--skip-tests", action="store_true")
    x.add_argument("--allow-stale-evals", metavar="原因", help="规则改了但这次不复跑评测，写明原因（只降为警告）")
    x.add_argument("--allow-no-spec", metavar="原因", help="改了引擎或规则却没动规格和测试（如纯措辞），写明原因（只降为警告）")
    x = sp.add_parser("gate", help="跑安装时定下的检查清单：--fast 提交前，--full（默认）CI 与收工；任一失败退出 1")
    x.add_argument("--root")
    g = x.add_mutually_exclusive_group()
    g.add_argument("--fast", action="store_true")
    g.add_argument("--full", action="store_true")
    x.add_argument("--timeout", type=int, default=600, help="单条检查的超时秒数")
    x = sp.add_parser("trace", help="规格 ↔ 测试追溯：有场景没测试、孤儿测试、重复编号")
    x.add_argument("--root")
    x.add_argument("--specs", help="规格目录（默认取 specs 角色，再退到 docs/specs）")
    x.add_argument("--self", action="store_true", help="检查 skill 自身的 spec/ 与 tests/、evals/（skill 侧）")
    x.add_argument("--map", action="store_true", help="逐个场景列出引用它的测试文件")
    x.add_argument("--changed", action="store_true", help="附上本次未提交改动涉及的场景；改了代码没动测试时警告")
    x.add_argument("--json", action="store_true")
    x = sp.add_parser("stats", help="装了有没有用：守卫拦下几次、场景覆盖、近 30 天复盘落盘")
    x.add_argument("--root")
    x.add_argument("--json", action="store_true")
    x = sp.add_parser("doctor", help="环境体检：Python、git、未提交改动、安装状态、配套 skill")
    x.add_argument("--root")
    x.add_argument("--json", action="store_true")
    x = sp.add_parser("quickstart", help="新手一条龙：体检 → 自动选包 → 白话方案 → 加 --yes 才安装")
    x.add_argument("--root")
    x.add_argument("--harness-dir", help="安装目录相对仓根的路径；默认 .harness，也可放在本地私有目录里（如 .personal/harness）")
    x.add_argument("--yes", action="store_true", help="确认安装")
    x.add_argument("--out", help="计划文件位置（默认系统临时目录）")
    x.add_argument("--survey", help="填好的装前调查文件；仓里已有规则文件时必须给")
    x.add_argument("--pack-choice", action="append", help="推荐来源包的去留（默认 auto：新手一条龙按注册表默认代为决定）")
    x.add_argument("--entry", choices=list(ENTRY_MODES),
                   help="入口放哪：local=不写跟踪文件，只写 <安装目录>/ENTRY.md 与两个 *.local.md（默认）；"
                        "repo=写根 AGENTS.md 标记块（团队共享）")
    x = sp.add_parser("pack-plugin", help="打包成 Claude Code 插件（自带 marketplace.json）")
    x.add_argument("--out", required=True)
    x = sp.add_parser("rules", help="规则清单与编号；标出本项目覆盖了哪些")
    x.add_argument("query", nargs="?", help="编号或名字片段：只打印匹配规则的路径")
    x.add_argument("--root")
    x.add_argument("--json", action="store_true")
    x = sp.add_parser("registry", help="列出装过 harness 的仓库（skill 侧）")
    x.add_argument("--prune", action="store_true", help="移除已不存在的登记")
    x.add_argument("--plans", metavar="目录", help="给每个可升级的仓生成升级计划到这个目录（不写盘）")
    a = ap.parse_args(argv)
    buf = io.StringIO()
    err = io.StringIO()
    try:
        with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(err):
            if a.cmd == "detect":
                print(json.dumps(detect(find_root(a.root)), ensure_ascii=False, indent=2))
                rc = 0
            else:
                rc = {"resolve": cmd_resolve, "plan": cmd_plan, "apply": cmd_apply, "status": cmd_status, "validate": cmd_validate,
                      "links": cmd_links, "uninstall": cmd_uninstall, "role": cmd_role, "lint": cmd_lint, "absorb": cmd_absorb,
                      "caps": cmd_caps, "next": cmd_next, "registry": cmd_registry,
                      "harvest": cmd_harvest, "rules": cmd_rules,
                      "doctor": cmd_doctor, "stats": cmd_stats, "brief": cmd_brief, "quickstart": cmd_quickstart,
                      "pack-plugin": cmd_pack_plugin, "guard": cmd_guard, "stop": cmd_stop, "preflight": cmd_preflight,
                      "survey": cmd_survey, "adopt": cmd_adopt, "trace": cmd_trace, "gate": cmd_gate}[a.cmd](a)
    finally:
        sys.stdout.write(localize(buf.getvalue()))
        sys.stderr.write(localize(err.getvalue()))
    return rc


if __name__ == "__main__":
    sys.exit(main())
